import assert from 'node:assert/strict';
import { createHmac } from 'node:crypto';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { test } from 'node:test';
import { P } from '../server/permissions.ts';
import { start } from './helpers.ts';

/** Varanda ligado a um LiveKit simulado, que guarda os pedidos de remoção. */
async function setup(t: Parameters<typeof start>[0], calls = true) {
  const removed: { room: string; identity: string; grant: any }[] = [];
  const media = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const token = String(req.headers.authorization).slice('Bearer '.length);
    removed.push({ ...JSON.parse(Buffer.concat(chunks).toString()), grant: read(token).video });
    res.end('{}');
  });
  await new Promise<void>((done) => media.listen(0, '127.0.0.1', done));
  t.after(() => media.close());
  const secret = 'segredo-de-teste';
  const app = await start(t, calls ? { url: 'ws://media.test', api: `http://127.0.0.1:${(media.address() as AddressInfo).port}`, key: 'chave', secret } : null);
  function read(token: string) {
    const [head, body, signature] = token.split('.');
    assert.equal(signature, createHmac('sha256', secret).update(`${head}.${body}`).digest('base64url'));
    return JSON.parse(Buffer.from(body, 'base64url').toString());
  }
  const dona = await app.owner();
  const ana = await app.join('ana', await dona.invite());
  const { channels, roles } = (await app.call('GET', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie })).body;
  const textId = channels.find((c: any) => c.kind === 'text').id as number;
  const voiceId = channels.find((c: any) => c.kind === 'voice').id as number;
  const join = (cookie: string, id = voiceId) => app.call('POST', `/api/channels/${id}/call`, { cookie });
  const deny = (perm: number) => app.call('PUT', `/api/channels/${voiceId}/overrides`, {
    cookie: dona.cookie, body: { target: 'role', targetId: roles.at(-1).id, deny: perm },
  });
  const say = (ws: { ws: { send: (data: string) => void } }, message: object) => ws.ws.send(JSON.stringify(message));
  const until = async (check: () => boolean) => { for (let i = 0; !check(); i++) { assert.ok(i < 100); await new Promise((r) => setTimeout(r, 20)); } };
  return { ...app, dona, ana, textId, voiceId, join, deny, read, removed, say, until };
}

test('passe da chamada vale para um canal, é curto e respeita as permissões', async (t) => {
  const { ana, textId, voiceId, join, deny, read } = await setup(t);
  const { body } = await join(ana.cookie);
  const claims = read(body.token);
  assert.deepEqual([claims.iss, claims.sub, claims.video.room, claims.video.canPublish], ['chave', String(ana.id), `canal-${voiceId}`, true]);
  assert.ok(claims.exp - Date.now() / 1000 <= 61);
  assert.ok(!('roomAdmin' in claims.video) && !JSON.stringify(body).includes('segredo'));
  assert.equal((await join(ana.cookie, textId)).status, 403);
  await deny(P.SPEAK);
  assert.equal(read((await join(ana.cookie)).body.token).video.canPublish, false);
  await deny(P.CONNECT);
  assert.equal((await join(ana.cookie)).status, 403);
  await deny(P.VIEW);
  assert.equal((await join(ana.cookie)).status, 404);
});

test('sem LiveKit configurado, a chamada explica o motivo', async (t) => {
  const { ana, join } = await setup(t, false);
  const res = await join(ana.cookie);
  assert.equal(res.status, 503);
  assert.match(res.body.error, /LiveKit/);
});

test('quem está na chamada aparece para quem vê o canal, e sai ao cair a conexão', async (t) => {
  const { dona, ana, textId, voiceId, live, say } = await setup(t);
  const [d, a] = [await live(dona.cookie), await live(ana.cookie)];
  say(a, { type: 'voice', state: { channelId: textId } });
  a.ws.send('isto não é json');
  say(a, { type: 'voice', state: { channelId: voiceId, muted: true, extra: 'x' } });
  const { state } = await d.until((e) => e.type === 'voice' && e.userId === ana.id);
  assert.deepEqual(state, { channelId: voiceId, muted: true, deafened: false, camera: false, screen: false });
  const late = await live(dona.cookie);
  assert.deepEqual(late.events[0].voice, [[ana.id, state]]);
  a.ws.close();
  await d.until((e) => e.type === 'voice' && e.userId === ana.id && e.state === null);
});

test('perder o acesso ao canal tira da chamada também no servidor de mídia', async (t) => {
  const { ana, voiceId, live, say, deny, removed, until } = await setup(t);
  const a = await live(ana.cookie);
  say(a, { type: 'voice', state: { channelId: voiceId } });
  await a.until((e) => e.type === 'voice' && e.state);
  await deny(P.CONNECT);
  await a.until((e) => e.type === 'call.lost');
  await until(() => removed.length > 0);
  assert.deepEqual(removed, [{ room: `canal-${voiceId}`, identity: String(ana.id), grant: { room: `canal-${voiceId}`, roomAdmin: true } }]);
});

test('som do painel só chega a quem está na mesma chamada, um por segundo', async (t) => {
  const { dona, ana, voiceId, live, say } = await setup(t);
  const [d, a] = [await live(dona.cookie), await live(ana.cookie)];
  say(a, { type: 'sound', sound: 'sino' });
  say(a, { type: 'voice', state: { channelId: voiceId } });
  say(a, { type: 'sound', sound: 'inventado' });
  say(a, { type: 'sound', sound: 'sino' });
  say(a, { type: 'sound', sound: 'tambor' });
  say(a, { type: 'voice', state: { channelId: voiceId, muted: true } });
  await d.until((e) => e.type === 'voice' && e.state?.muted);
  await a.until((e) => e.type === 'voice' && e.state?.muted);
  assert.deepEqual(a.events.filter((e) => e.type === 'sound').map((e) => e.sound), ['sino']);
  assert.equal(d.events.filter((e) => e.type === 'sound').length, 0);
});

test('conversa direta aceita chamada, e o bloqueio a encerra', async (t) => {
  const { call, dona, ana, join, live, say } = await setup(t);
  await call('POST', '/api/direct', { cookie: dona.cookie, body: { userIds: [ana.id] } });
  const { channel_id: channelId } = (await call('GET', '/api/direct', { cookie: ana.cookie })).body.direct[0];
  assert.equal((await join(ana.cookie, channelId)).status, 200);
  const a = await live(ana.cookie);
  say(a, { type: 'voice', state: { channelId } });
  await a.until((e) => e.type === 'voice' && e.state);
  await call('PUT', `/api/blocks/${ana.id}`, { cookie: dona.cookie });
  await a.until((e) => e.type === 'call.lost');
  assert.equal((await join(ana.cookie, channelId)).status, 403);
});
