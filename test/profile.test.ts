import assert from 'node:assert/strict';
import { test } from 'node:test';
import { PASSWORD, start } from './helpers.ts';

const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');

async function setup(t: Parameters<typeof start>[0]) {
  const app = await start(t);
  const dona = await app.owner();
  const ana = await app.join('ana', await dona.invite());
  const space = async (cookie: string) => (await app.call('GET', `/api/spaces/${dona.spaceId}`, { cookie })).body;
  const { channels, roles } = await space(dona.cookie);
  const channelId = channels[0].id as number;
  const send = (cookie: string, body: object) => app.call('POST', `/api/channels/${channelId}/messages`, { cookie, body });
  const raw = async (method: string, path: string, cookie: string, body: Uint8Array | string) =>
    (await fetch(app.base + path, { method, headers: { cookie }, body: body as BodyInit })).status;
  const images = () => (app.db.prepare('SELECT COUNT(*) AS n FROM images').get() as any).n;
  return { ...app, dona, ana, roles, channelId, send, raw, space, images };
}

test('menções chamam pessoa, cargo e quem é respondido; todos só por quem modera', async (t) => {
  const { call, dona, ana, channelId, send, space } = await setup(t);
  const leo = await call('POST', '/api/register', { body: { username: 'leo', password: PASSWORD, invite: await dona.invite() } });
  const leoId = leo.body.user.id;
  const mentions = async (cookie: string, body: string, extra = {}) => (await send(cookie, { body, ...extra })).body.message.mentions;

  assert.deepEqual(await mentions(dona.cookie, 'oi @ANA, tudo bem?'), [ana.id]);
  assert.deepEqual(await mentions(dona.cookie, 'e@ana.com @anabela `@ana` ```\n@ana``` @dona'), []);
  assert.deepEqual(await mentions(ana.cookie, 'oi @todos'), []);
  assert.deepEqual((await mentions(dona.cookie, 'oi @todos')).sort(), [ana.id, leoId].sort());

  const { role } = (await call('POST', `/api/spaces/${dona.spaceId}/roles`, { cookie: dona.cookie, body: { name: 'Time (A)' } })).body;
  await call('PUT', `/api/roles/${role.id}/members/${leoId}`, { cookie: dona.cookie });
  assert.deepEqual(await mentions(ana.cookie, 'bora @time (a)!'), [leoId]);

  const original = (await send(ana.cookie, { body: 'pergunta' })).body.message;
  assert.deepEqual(await mentions(dona.cookie, 'resposta', { replyTo: original.id }), [ana.id]);

  // Editar para incluir alguém destaca, mas não soma aviso.
  const count = async () => (await space(leo.cookie)).channels[0].mentions;
  const before = await count();
  await call('PATCH', `/api/messages/${original.id}`, { cookie: ana.cookie, body: { body: 'pergunta @leo' } });
  assert.equal(await count(), before);
  assert.equal(before, 2);
  assert.equal((await call('GET', '/api/spaces', { cookie: leo.cookie })).body.spaces[0].mentions, 2);

  await send(dona.cookie, { body: 'no tópico @leo', thread: original.id });
  const read = async (messageId: number, thread?: number) =>
    (await call('POST', `/api/channels/${channelId}/read`, { cookie: leo.cookie, body: { messageId, thread } })).body.mentions;
  assert.equal(await read(9999), 1);
  assert.equal(await read(9999, original.id), 0);
  const found = await call('GET', `/api/spaces/${dona.spaceId}/search?mentions=me`, { cookie: leo.cookie });
  assert.equal(found.body.messages.length, 4);
});

test('menção não avisa quem não pode ver o canal', async (t) => {
  const { call, dona, roles, channelId, send, db } = await setup(t);
  await call('PUT', `/api/channels/${channelId}/overrides`, { cookie: dona.cookie, body: { target: 'role', targetId: roles.at(-1).id, deny: 1 } });
  assert.deepEqual((await send(dona.cookie, { body: '@ana @todos' })).body.message.mentions, []);
  assert.equal((db.prepare('SELECT COUNT(*) AS n FROM mentions').get() as any).n, 0);
});

test('emoji próprio: só quem cuida do servidor cria, a imagem é conferida e some junto', async (t) => {
  const { base, call, dona, ana, raw, send, space, images } = await setup(t);
  const add = (cookie: string, name: string, body: Uint8Array | string = PNG) => raw('POST', `/api/spaces/${dona.spaceId}/emojis?name=${encodeURIComponent(name)}`, cookie, body);
  assert.equal(await add(ana.cookie, 'gato'), 403);
  assert.equal(await add(dona.cookie, 'gato', '<svg onload="alert(1)"/>'), 400);
  assert.equal(await add(dona.cookie, 'gato', Buffer.alloc(600 * 1024)), 413);
  assert.equal(await add(dona.cookie, 'ga to'), 400);
  assert.equal(await add(dona.cookie, 'Gato'), 200);
  assert.equal(await add(dona.cookie, 'gato'), 409);
  const [emoji] = (await space(ana.cookie)).emojis;
  assert.equal(emoji.name, 'gato');

  const { message } = (await send(dona.cookie, { body: 'oi' })).body;
  const react = (method: string, value: string) => call(method, `/api/messages/${message.id}/reactions`, { cookie: ana.cookie, body: { emoji: value } });
  assert.equal((await react('PUT', ':cachorro:')).status, 400);
  assert.deepEqual((await react('PUT', ':gato:')).body.message.reactions, [{ emoji: ':gato:', users: [ana.id] }]);

  const res = await fetch(`${base}/api/images/${emoji.image}`, { headers: { cookie: ana.cookie } });
  assert.deepEqual([res.status, res.headers.get('content-type')], [200, 'image/png']);
  assert.deepEqual(Buffer.from(await res.arrayBuffer()), PNG);
  await call('DELETE', `/api/emojis/${emoji.id}`, { cookie: dona.cookie });
  assert.equal(images(), 0);
  assert.equal((await react('DELETE', ':gato:')).status, 200);

  // Apagar o servidor leva junto as imagens dele.
  await add(dona.cookie, 'gato');
  assert.equal(await raw('PUT', `/api/spaces/${dona.spaceId}/icon`, ana.cookie, PNG), 403);
  assert.equal(await raw('PUT', `/api/spaces/${dona.spaceId}/icon`, dona.cookie, PNG), 200);
  assert.equal(images(), 2);
  await call('DELETE', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie });
  assert.equal(images(), 0);
});

test('perfil: nome, bio, status e foto aparecem para os outros; foto trocada é apagada', async (t) => {
  const { call, dona, ana, raw, space, images, live } = await setup(t);
  const watcher = await live(dona.cookie);
  const bad = await call('PATCH', '/api/me', { cookie: ana.cookie, body: { mode: 'dormindo' } });
  assert.equal(bad.status, 400);
  await call('PATCH', '/api/me', { cookie: ana.cookie, body: { displayName: 'Ana Paula', bio: 'oi', statusText: 'viajando' } });
  await watcher.until((e) => e.type === 'profile.changed' && e.userId === ana.id);
  await raw('PUT', '/api/me/avatar', ana.cookie, PNG);
  await raw('PUT', '/api/me/avatar', ana.cookie, PNG);
  assert.equal(images(), 1);
  const member = (await space(dona.cookie)).members.find((m: any) => m.id === ana.id);
  assert.deepEqual([member.display_name, member.bio, member.status_text, typeof member.avatar], ['Ana Paula', 'oi', 'viajando', 'string']);
  assert.ok(!('mode' in member) && !('password' in member));
  assert.equal((await call('PATCH', '/api/me', { cookie: ana.cookie, body: { bio: '' } })).body.user.bio, '');
});

test('quem está invisível aparece como fora, sem revelar o modo', async (t) => {
  const { call, dona, ana, live } = await setup(t);
  const d = await live(dona.cookie);
  await live(ana.cookie);
  await d.until((e) => e.type === 'presence' && e.userId === ana.id && e.mode === 'online');
  await call('PATCH', '/api/me', { cookie: ana.cookie, body: { mode: 'invisible' } });
  await d.until((e) => e.type === 'presence' && e.userId === ana.id && e.mode === null);
  assert.ok(!JSON.stringify(d.events).includes('invisible'));
  const again = await live(dona.cookie);
  assert.deepEqual(again.events[0].presence, { [dona.id]: 'online' });
});

test('trocar a senha exige a atual e derruba as outras sessões', async (t) => {
  const { call, ana, live } = await setup(t);
  const other = (await call('POST', '/api/login', { body: { username: 'ana', password: PASSWORD } })).cookie;
  const socket = await live(other);
  const change = (current: string, password: string) => call('POST', '/api/me/password', { cookie: ana.cookie, body: { current, password } });
  assert.equal((await change('errada', 'outra-senha')).status, 403);
  assert.equal((await change(PASSWORD, 'curta')).status, 400);
  assert.equal((await change(PASSWORD, 'outra-senha')).status, 200);
  assert.equal(await socket.closed, 4001);
  assert.equal((await call('GET', '/api/me', { cookie: other })).status, 401);
  assert.equal((await call('GET', '/api/me', { cookie: ana.cookie })).status, 200);
});

test('link de troca de senha: só a administradora cria, e vale uma vez', async (t) => {
  const { db, call, dona, ana } = await setup(t);
  assert.equal((await call('POST', `/api/users/${dona.id}/reset`, { cookie: ana.cookie })).status, 403);
  const create = async () => (await call('POST', `/api/users/${ana.id}/reset`, { cookie: dona.cookie })).body.code;
  const old = await create();
  const code = await create();
  const reset = (value: unknown) => call('POST', '/api/reset', { body: { code: value, password: 'nova-senha' } });
  assert.equal((await reset(old)).status, 404);
  assert.equal((await reset(undefined)).status, 404);
  const done = await reset(code);
  assert.equal((await call('GET', '/api/me', { cookie: done.cookie })).body.user.id, ana.id);
  assert.equal((await call('GET', '/api/me', { cookie: ana.cookie })).status, 401);
  assert.equal((await reset(code)).status, 404);
  const late = await create();
  db.exec('UPDATE resets SET expires_at = 1');
  assert.equal((await reset(late)).status, 404);
});
