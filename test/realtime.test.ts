import assert from 'node:assert/strict';
import { test } from 'node:test';
import { WebSocket } from 'ws';
import { P } from '../server/permissions.ts';
import { ORIGIN, start } from './helpers.ts';

test('entrega mensagens só a quem vê o canal, inclusive depois de perder o acesso', async (t) => {
  const { call, owner, join, live } = await start(t);
  const dona = await owner();
  const ana = await join('ana', await dona.invite());
  const { channels, roles } = (await call('GET', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie })).body;
  const extra = (await call('POST', `/api/spaces/${dona.spaceId}/channels`, {
    cookie: dona.cookie, body: { name: 'aberto', kind: 'text' },
  })).body.channel;
  const say = (channelId: number, body: string) =>
    call('POST', `/api/channels/${channelId}/messages`, { cookie: dona.cookie, body: { body } });
  const got = (body: string) => (event: any) => event.type === 'message.created' && event.message.body === body;

  const a = await live(ana.cookie);
  const d = await live(dona.cookie);
  await say(channels[0].id, 'antes');
  await Promise.all([a.until(got('antes')), d.until(got('antes'))]);

  await call('PUT', `/api/channels/${channels[0].id}/overrides`, {
    cookie: dona.cookie, body: { target: 'role', targetId: roles[0].id, deny: P.VIEW },
  });
  await a.until((event) => event.type === 'space.changed');
  await say(channels[0].id, 'segredo');
  // A segunda mensagem sai depois: se ela chegou, a primeira já teria chegado.
  await say(extra.id, 'marco');
  await a.until(got('marco'));
  assert.ok(!a.events.some(got('segredo')));
  await d.until(got('segredo'));
});

test('recusa conexão sem sessão ou de outro endereço, e sair fecha a conexão', async (t) => {
  const { base, call, owner, live } = await start(t);
  const { cookie } = await owner();
  const refused = (options: object) =>
    new Promise<number>((resolve, reject) => {
      const ws = new WebSocket(`${base.replace('http', 'ws')}/ws`, options);
      ws.on('unexpected-response', (_req, res) => { res.resume(); resolve(res.statusCode!); });
      ws.on('open', () => reject(new Error('a conexão deveria ser recusada')));
      ws.on('error', () => {});
    });
  assert.equal(await refused({ origin: ORIGIN }), 401);
  assert.equal(await refused({ origin: 'http://outro.test', headers: { cookie } }), 403);

  const session = await live(cookie);
  await call('POST', '/api/logout', { cookie });
  assert.equal(await session.closed, 4001);
});

test('com duas abas, fechar uma mantém a pessoa online', async (t) => {
  const { owner, join, live, call } = await start(t);
  const dona = await owner();
  const ana = await join('ana', await dona.invite());
  const d = await live(dona.cookie);
  const first = await live(ana.cookie);
  await d.until((event) => event.type === 'presence' && event.userId === ana.id && event.mode);
  const second = await live(ana.cookie);
  assert.deepEqual(second.events[0].presence, { [dona.id]: 'online', [ana.id]: 'online' });

  first.ws.close();
  await first.closed;
  const { channels } = (await call('GET', `/api/spaces/${dona.spaceId}`, { cookie: ana.cookie })).body;
  await call('POST', `/api/channels/${channels[0].id}/typing`, { cookie: ana.cookie });
  await d.until((event) => event.type === 'typing' && event.userId === ana.id);
  assert.ok(!d.events.some((event) => event.type === 'presence' && !event.mode));

  second.ws.close();
  await d.until((event) => event.type === 'presence' && event.userId === ana.id && !event.mode);
});
