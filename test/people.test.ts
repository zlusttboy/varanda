import assert from 'node:assert/strict';
import { test } from 'node:test';
import { start } from './helpers.ts';

/** Dona, Ana e Leo no mesmo servidor; Bia em nenhum deles. */
async function setup(t: Parameters<typeof start>[0]) {
  const app = await start(t);
  const dona = await app.owner();
  const [ana, leo, bia] = [await app.join('ana', await dona.invite()), await app.join('leo', await dona.invite()), await app.join('bia', await dona.invite())];
  await app.call('POST', `/api/spaces/${dona.spaceId}/leave`, { cookie: bia.cookie });
  type Who = { cookie: string; id: number };
  const people = async (who: Who) => {
    const { body } = await app.call('GET', '/api/people', { cookie: who.cookie });
    return Object.fromEntries(Object.entries(body).map(([key, list]) => [key, (list as any[]).map((p) => p.username)]));
  };
  const ask = async (who: Who, username: string) => (await app.call('POST', '/api/friends', { cookie: who.cookie, body: { username } })).status;
  const befriend = async (a: Who, b: Who, name: string) => {
    await ask(a, name);
    return (await app.call('PUT', `/api/friends/${a.id}`, { cookie: b.cookie })).status;
  };
  const direct = (who: Who, userIds: unknown, name?: string) => app.call('POST', '/api/direct', { cookie: who.cookie, body: { userIds, name } });
  const list = async (who: Who) => (await app.call('GET', '/api/direct', { cookie: who.cookie })).body.direct;
  const say = async (who: Who, channelId: number, body = 'oi') =>
    (await app.call('POST', `/api/channels/${channelId}/messages`, { cookie: who.cookie, body: { body } })).status;
  return { ...app, dona, ana, leo, bia, people, ask, befriend, direct, list, say };
}

test('pedido de amizade: enviar, aceitar, cruzar e desfazer', async (t) => {
  const { call, ana, leo, bia, people, ask, befriend } = await setup(t);
  assert.equal(await ask(ana, 'ANA'), 400);
  assert.equal(await ask(ana, 'ninguem'), 404);
  assert.equal(await ask(ana, 'Leo'), 200);
  assert.deepEqual((await people(ana)).outgoing, ['leo']);
  assert.deepEqual((await people(leo)).incoming, ['ana']);
  assert.equal((await call('PUT', `/api/friends/${leo.id}`, { cookie: ana.cookie })).status, 404);
  assert.equal(await ask(leo, 'ana'), 200);
  assert.deepEqual((await people(ana)).friends, ['leo']);
  assert.equal(await ask(ana, 'leo'), 409);
  await call('DELETE', `/api/friends/${ana.id}`, { cookie: leo.cookie });
  assert.deepEqual((await people(ana)).friends, []);
  assert.equal(await befriend(bia, ana, 'ana'), 200);
});

test('conversa a dois é única, privada e não aparece como servidor', async (t) => {
  const { call, dona, ana, leo, bia, direct, list, say } = await setup(t);
  assert.equal((await direct(ana, [bia.id])).status, 403);
  assert.equal((await direct(ana, [ana.id])).status, 400);
  assert.equal((await direct(ana, [])).status, 400);
  const first = await direct(ana, [leo.id]);
  assert.equal((await direct(leo, [ana.id])).body.id, first.body.id);

  const [chat] = await list(ana);
  assert.deepEqual([chat.group, chat.members.map((m: any) => m.username)], [false, ['ana', 'leo']]);
  assert.equal(await say(ana, chat.channel_id), 201);
  assert.equal((await list(leo))[0].unread, true);
  assert.equal(await say(dona, chat.channel_id), 404);
  assert.equal((await call('GET', `/api/spaces/${chat.id}`, { cookie: dona.cookie })).status, 404);
  assert.deepEqual((await call('GET', '/api/spaces', { cookie: ana.cookie })).body.spaces.map((s: any) => s.name), ['Quintal']);

  // Quem abriu a conversa não ganha poderes de dono de servidor.
  for (const [method, path] of [
    ['DELETE', ''], ['PATCH', ''], ['POST', '/leave'], ['POST', '/transfer'], ['POST', '/invites'], ['POST', '/channels'], ['POST', '/roles'],
  ]) {
    const res = await call(method, `/api/spaces/${chat.id}${path}`, { cookie: ana.cookie, body: { name: 'x', kind: 'text', userId: leo.id } });
    assert.ok([403, 404].includes(res.status), `${method} ${path}: ${res.status}`);
  }
  assert.equal((await call('DELETE', `/api/channels/${chat.channel_id}`, { cookie: ana.cookie })).status, 403);
});

test('bloqueio impede mensagens e pedidos dos dois lados, mas mantém o histórico', async (t) => {
  const { call, ana, leo, people, ask, befriend, direct, list, say } = await setup(t);
  await befriend(ana, leo, 'leo');
  await direct(ana, [leo.id]);
  const { channel_id: channelId } = (await list(ana))[0];
  await say(leo, channelId);
  assert.equal((await call('PUT', `/api/blocks/${leo.id}`, { cookie: ana.cookie })).status, 200);
  assert.deepEqual([(await people(ana)).friends, (await people(ana)).blocked, (await people(leo)).blocked], [[], ['leo'], []]);
  assert.deepEqual([await say(leo, channelId), await say(ana, channelId)], [403, 403]);
  assert.deepEqual([await ask(leo, 'ana'), await ask(ana, 'leo')], [404, 404]);
  assert.equal((await call('GET', `/api/channels/${channelId}/messages`, { cookie: ana.cookie })).body.messages.length, 1);
  await call('DELETE', `/api/blocks/${leo.id}`, { cookie: ana.cookie });
  assert.equal(await say(leo, channelId), 201);
});

test('grupo só aceita amigos de quem convida e continua quando o dono sai', async (t) => {
  const { db, call, dona, ana, leo, bia, befriend, direct, list, say } = await setup(t);
  await befriend(ana, leo, 'leo');
  assert.equal((await direct(ana, [leo.id, bia.id])).status, 403);
  await befriend(ana, bia, 'bia');
  const { id } = (await direct(ana, [leo.id, bia.id], 'Viagem')).body;
  const [group] = await list(bia);
  assert.deepEqual([group.name, group.group, group.members.length], ['Viagem', true, 3]);

  assert.equal((await call('PUT', `/api/direct/${id}/members/${dona.id}`, { cookie: ana.cookie })).status, 403);
  await befriend(leo, dona, 'dona');
  assert.equal((await call('PUT', `/api/direct/${id}/members/${dona.id}`, { cookie: leo.cookie })).status, 200);
  assert.equal(await say(dona, group.channel_id), 201);
  assert.equal((await call('PATCH', `/api/direct/${id}`, { cookie: bia.cookie, body: { name: 'Praia' } })).status, 200);

  assert.equal((await call('POST', `/api/direct/${id}/leave`, { cookie: ana.cookie })).status, 200);
  assert.equal(await say(ana, group.channel_id), 404);
  assert.equal(await say(bia, group.channel_id), 201);
  for (const who of [leo, bia, dona]) await call('POST', `/api/direct/${id}/leave`, { cookie: who.cookie });
  assert.equal(db.prepare('SELECT 1 FROM spaces WHERE id = ?').get(id), undefined);
});

test('presença chega a amigos sem servidor em comum, mas não com o pedido pendente', async (t) => {
  const { call, ana, bia, ask, live } = await setup(t);
  const b = await live(bia.cookie);
  const a = await live(ana.cookie);
  await ask(ana, 'bia');
  await b.until((e) => e.type === 'people.changed');
  assert.ok(!b.events.some((e) => e.type === 'presence' && e.userId === ana.id));
  await call('PUT', `/api/friends/${ana.id}`, { cookie: bia.cookie });
  await Promise.all([
    b.until((e) => e.type === 'presence' && e.userId === ana.id && e.mode),
    a.until((e) => e.type === 'presence' && e.userId === bia.id && e.mode),
  ]);
});
