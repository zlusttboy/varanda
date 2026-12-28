import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, type TestContext } from 'node:test';
import { alertedBy } from '../server/alerts.ts';
import { backup } from '../server/backup.ts';
import { openDb } from '../server/db.ts';
import { P } from '../server/permissions.ts';
import { start } from './helpers.ts';

async function setup(t: TestContext) {
  const app = await start(t);
  const dona = await app.owner();
  const [ana, leo] = [await app.join('ana', await dona.invite()), await app.join('leo', await dona.invite())];
  const space = `/api/spaces/${dona.spaceId}`;
  const as = (who: { cookie: string }) => (method: string, path: string, body?: unknown) => app.call(method, path, { cookie: who.cookie, body });
  const channelId = (await as(dona)('GET', space)).body.channels.find((c: any) => c.kind === 'text').id as number;
  const say = (who: { cookie: string }, body = 'oi') => as(who)('POST', `/api/channels/${channelId}/messages`, { body });
  /** Dá a Ana um cargo com estas permissões. */
  const promote = async (perms: number) => {
    const { body } = await as(dona)('POST', `${space}/roles`, { name: 'Moderação', perms });
    assert.equal((await as(dona)('PUT', `/api/roles/${body.role.id}/members/${ana.id}`)).status, 200);
  };
  return { ...app, dona, ana, leo, space, as, channelId, say, promote };
}

test('expulsar respeita permissão e hierarquia e corta o acesso na hora', async (t) => {
  const { as, dona, ana, leo, space, promote, live, say } = await setup(t);
  assert.equal((await as(ana)('DELETE', `${space}/members/${leo.id}`)).status, 403);
  await promote(P.KICK);
  assert.equal((await as(ana)('DELETE', `${space}/members/${dona.id}`)).status, 403);
  assert.equal((await as(ana)('DELETE', `${space}/members/${ana.id}`)).status, 403);
  const own = (await as(leo)('POST', `${space}/invites`, {})).body.code;
  const leoLive = await live(leo.cookie);
  assert.equal((await as(ana)('DELETE', `${space}/members/${leo.id}`)).status, 200);
  await leoLive.until((event) => event.type === 'space.changed');
  assert.equal((await as(leo)('GET', space)).status, 404);
  assert.equal((await say(leo)).status, 404);
  assert.equal((await as(leo)('POST', '/api/invites/accept', { code: own })).status, 404);
  assert.equal((await as(ana)('GET', `${space}/audit`)).status, 403);
  assert.match((await as(dona)('GET', `${space}/audit`)).body.entries[0].action, /^expulsou leo/);
});

test('quem foi banido não volta, nem com convite novo, até ser perdoado', async (t) => {
  const { as, dona, leo, space } = await setup(t);
  assert.equal((await as(dona)('PUT', `${space}/bans/${leo.id}`, { reason: 'briga' })).status, 200);
  assert.deepEqual((await as(dona)('GET', `${space}/bans`)).body.bans.map((b: any) => [b.username, b.reason]), [['leo', 'briga']]);
  const code = await dona.invite();
  assert.equal((await as(leo)('POST', '/api/invites/accept', { code })).status, 403);
  assert.equal((await as(leo)('GET', `${space}/bans`)).status >= 403, true);
  assert.equal((await as(dona)('DELETE', `${space}/bans/${leo.id}`)).status, 200);
  assert.equal((await as(leo)('POST', '/api/invites/accept', { code })).status, 200);
});

test('silêncio deixa ler, mas não escrever, reagir nem usar poderes, e acaba sozinho', async (t) => {
  const { as, db, dona, ana, leo, space, say, promote, channelId } = await setup(t);
  await promote(P.TIMEOUT | P.MANAGE_CHANNELS);
  const { id } = (await say(dona)).body.message;
  assert.equal((await as(ana)('PUT', `${space}/mutes/${leo.id}`, { minutes: 40321 })).status, 400);
  assert.equal((await as(ana)('PUT', `${space}/mutes/${dona.id}`, { minutes: 5 })).status, 403);
  assert.equal((await as(ana)('PUT', `${space}/mutes/${leo.id}`, { minutes: 10 })).status, 200);
  const refused = await say(leo);
  assert.equal(refused.status, 403);
  assert.match(refused.body.error, /silêncio/);
  assert.equal((await as(leo)('GET', `/api/channels/${channelId}/messages`)).status, 200);
  assert.equal((await as(leo)('PUT', `/api/messages/${id}/reactions`, { emoji: '👍' })).status, 403);

  await as(dona)('PUT', `${space}/mutes/${ana.id}`, { minutes: 10 });
  assert.equal((await as(ana)('POST', `${space}/channels`, { kind: 'text', name: 'x' })).status, 403);
  assert.equal((await as(ana)('PUT', `${space}/mutes/${leo.id}`, { minutes: 0 })).status, 403);

  db.prepare('UPDATE members SET muted_until = ? WHERE user_id = ?').run(Date.now() - 1, leo.id);
  assert.equal((await say(leo)).status, 201);
});

test('convites: cada um vê os seus, quem administra vê todos, e apagado não vale mais', async (t) => {
  const { as, dona, ana, leo, space, call } = await setup(t);
  const mine = (await as(ana)('POST', `${space}/invites`, {})).body.code;
  const codes = async (who: { cookie: string }) => (await as(who)('GET', `${space}/invites`)).body.invites.map((i: any) => i.code);
  assert.deepEqual(await codes(ana), [mine]);
  assert.deepEqual(await codes(leo), []);
  assert.equal((await codes(dona)).includes(mine), true);
  assert.equal((await as(leo)('DELETE', `/api/invites/${mine}`)).status, 404);
  assert.equal((await as(dona)('DELETE', `/api/invites/${mine}`)).status, 200);
  assert.equal((await call('POST', '/api/register', { body: { username: 'bia', password: 'senha-de-teste', invite: mine } })).status >= 400, true);
});

test('robô usa só as rotas dele, no servidor dele, e perde o acesso ao ser apagado', async (t) => {
  const { as, dona, ana, space, base, channelId, call } = await setup(t);
  assert.equal((await as(ana)('POST', `${space}/bots`, { name: 'Lembrete' })).status, 403);
  const { body: bot } = await as(dona)('POST', `${space}/bots`, { name: 'Lembrete' });
  const ask = async (method: string, path: string, body?: unknown) =>
    fetch(base + path, { method, headers: { authorization: `Bot ${bot.token}` }, body: body ? JSON.stringify(body) : undefined });
  const sent = await ask('POST', `/api/channels/${channelId}/messages`, { body: 'hora da feira' });
  assert.equal(sent.status, 201);
  assert.equal(((await sent.json()) as any).message.author_bot, 1);
  for (const [method, path] of [['POST', '/api/spaces'], ['POST', '/api/me/password'], ['GET', '/api/people'], ['POST', `${space}/invites`], ['GET', '/api/push'], ['PATCH', '/api/me'], ['DELETE', space], [`GET`, `${space}/bots`]]) {
    assert.equal((await ask(method, path, method === 'GET' ? undefined : {})).status, 403, path);
  }
  const { username } = (await as(dona)('GET', space)).body.members.find((m: any) => m.id === bot.id);
  assert.equal((await call('POST', '/api/login', { body: { username, password: '' } })).status >= 400, true);
  assert.equal((await as(ana)('POST', '/api/friends', { username })).status, 404);
  assert.equal((await as(dona)('DELETE', `${space}/bots/${bot.id}`)).status, 200);
  assert.equal((await ask('GET', '/api/me')).status, 401);
});

test('webhook publica só no canal dele, com limite por minuto', async (t) => {
  const { as, dona, space, channelId, call, base } = await setup(t);
  const { body: hook } = await as(dona)('POST', `${space}/bots`, { name: 'Placar', channelId });
  const post = (body: object) => call('POST', `/api/webhooks/${hook.token}`, { body });
  const { status, body } = await post({ body: '2 a 1' });
  assert.deepEqual([status, body.message.channel_id, body.message.author_name], [201, channelId, 'Placar']);
  assert.equal((await fetch(`${base}/api/me`, { headers: { authorization: `Bot ${hook.token}` } })).status, 401);
  assert.equal((await call('POST', `/api/webhooks/${'x'.repeat(43)}`, { body: { body: 'oi' } })).status, 404);
  for (let i = 0; i < 29; i++) await post({ body: `${i}` });
  assert.equal((await post({ body: 'demais' })).status, 429);
});

test('avisos: canal vale mais que servidor, menção passa por "só menções" e não perturbe cala tudo', async (t) => {
  const { as, db, dona, ana, leo, space, say, channelId } = await setup(t);
  const spaceId = dona.spaceId;
  const told = async (body: string) => alertedBy(db, (await say(dona, body)).body.message).sort();
  assert.deepEqual(await told('oi'), [ana.id, leo.id].sort());
  await as(ana)('PUT', '/api/alerts', { target: 'space', targetId: spaceId, level: 'mentions' });
  await as(leo)('PUT', '/api/alerts', { target: 'channel', targetId: channelId, level: 'none' });
  assert.deepEqual(await told('oi'), []);
  assert.deepEqual(await told('@ana @leo'), [ana.id]);
  await as(ana)('PUT', '/api/alerts', { target: 'channel', targetId: channelId, level: 'all' });
  assert.deepEqual(await told('oi'), [ana.id]);
  await as(ana)('PATCH', '/api/me', { mode: 'dnd' });
  assert.deepEqual(await told('@ana'), []);
  const spaces = (await as(leo)('GET', '/api/spaces')).body.spaces;
  assert.equal(Boolean(spaces[0].unread), false);
  assert.equal((await as(leo)('PUT', '/api/alerts', { target: 'space', targetId: 999, level: 'none' })).status, 404);
  assert.equal((await as(leo)('GET', space)).body.channels.find((c: any) => c.id === channelId).alert, 'none');
});

test('aviso no aparelho só aceita os serviços dos navegadores', async (t) => {
  const { as, dona, ana, leo, db } = await setup(t);
  const keys = { p256dh: 'a', auth: 'b' };
  for (const endpoint of ['http://fcm.googleapis.com/x', 'https://127.0.0.1/x', 'https://fcm.googleapis.com.mal.test/x', 'https://fcm.googleapis.com:8443/x', 'nada']) {
    assert.equal((await as(ana)('POST', '/api/push', { endpoint, keys })).status, 400, endpoint);
  }
  const endpoint = 'https://updates.push.services.mozilla.com/wpush/v2/abc';
  assert.equal((await as(ana)('POST', '/api/push', { endpoint, keys })).status, 200);
  assert.equal((await as(ana)('DELETE', '/api/push', { endpoint })).status, 200);
  assert.equal((db.prepare('SELECT COUNT(*) AS n FROM push').get() as { n: number }).n, 0);
  await as(ana)('POST', '/api/push', { endpoint, keys });
  await as(ana)('POST', '/api/logout');
  assert.equal((db.prepare('SELECT COUNT(*) AS n FROM push').get() as { n: number }).n, 0);
  assert.equal((await as(leo)('GET', '/api/push')).body.key, (await as(dona)('GET', '/api/push')).body.key);
});

test('backup copia banco aberto e arquivos', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'varanda-backup-'));
  t.after(() => rmSync(dir, { recursive: true }));
  mkdirSync(join(dir, 'arquivos'));
  writeFileSync(join(dir, 'arquivos', 'a'), 'foto');
  const db = openDb(join(dir, 'varanda.db'));
  db.prepare("INSERT INTO users (username, display_name, password, created_at) VALUES ('dona', 'Dona', 'x', 0)").run();
  const folder = backup(dir, join(dir, 'copias'));
  db.close();
  const copy = openDb(join(folder, 'varanda.db'));
  assert.equal((copy.prepare('SELECT username FROM users').get() as any).username, 'dona');
  copy.close();
  assert.equal(readFileSync(join(folder, 'arquivos', 'a'), 'utf8'), 'foto');
  assert.throws(() => backup(join(dir, 'nada'), dir), /Não há dados/);
});

test('mover canal conta só os que a pessoa vê, e sempre sai do lugar', async (t) => {
  const { as, db, dona, ana, space, promote } = await setup(t);
  await promote(P.MANAGE_CHANNELS);
  const everyone = (await as(dona)('GET', space)).body.roles.find((r: any) => r.everyone).id;
  const ids: number[] = [];
  for (const name of ['x', 'segredo', 'y']) ids.push((await as(dona)('POST', `${space}/channels`, { kind: 'text', name })).body.channel.id);
  await as(dona)('PUT', `/api/channels/${ids[1]}/overrides`, { target: 'role', targetId: everyone, allow: 0, deny: P.VIEW });
  const seen = async () => (await as(ana)('GET', space)).body.channels.map((c: any) => c.id).filter((id: number) => ids.includes(id));
  const index = async (id: number) => (await as(ana)('GET', space)).body.channels.findIndex((c: any) => c.id === id);
  assert.deepEqual(await seen(), [ids[0], ids[2]]);
  await as(ana)('PATCH', `/api/channels/${ids[0]}`, { position: await index(ids[2]) });
  assert.deepEqual(await seen(), [ids[2], ids[0]]);
  await as(ana)('PATCH', `/api/channels/${ids[0]}`, { position: await index(ids[2]) });
  assert.deepEqual(await seen(), [ids[0], ids[2]]);
  assert.equal((db.prepare('SELECT COUNT(*) AS n FROM channels').get() as { n: number }).n >= 4, true);
});
