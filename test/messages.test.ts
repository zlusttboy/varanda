import assert from 'node:assert/strict';
import { test } from 'node:test';
import { P } from '../server/permissions.ts';
import { start } from './helpers.ts';

async function setup(t: Parameters<typeof start>[0]) {
  const app = await start(t);
  const dona = await app.owner();
  const ana = await app.join('ana', await dona.invite());
  const detail = async (cookie: string) => (await app.call('GET', `/api/spaces/${dona.spaceId}`, { cookie })).body;
  const { channels, roles } = await detail(dona.cookie);
  const path = `/api/channels/${channels[0].id}/messages`;
  const send = (cookie: string, body: unknown, nonce?: string) => app.call('POST', path, { cookie, body: { body, nonce } });
  return { ...app, dona, ana, detail, path, send, channelId: channels[0].id as number, voiceId: channels[1].id, everyoneId: roles[0].id };
}

test('aceita de 1 a 4.000 caracteres e recusa canal de voz', async (t) => {
  const { call, send, ana, voiceId } = await setup(t);
  assert.equal((await send(ana.cookie, '  oi  ')).body.message.body, 'oi');
  assert.equal((await send(ana.cookie, 'x'.repeat(4000))).status, 201);
  for (const bad of ['', '   \n', 'x'.repeat(4001), 5, null]) assert.equal((await send(ana.cookie, bad)).status, 400);
  assert.equal((await call('POST', `/api/channels/${voiceId}/messages`, { cookie: ana.cookie, body: { body: 'oi' } })).status, 400);
});

test('pagina o histórico nas duas direções sem repetir nem pular', async (t) => {
  const { db, call, path, ana, channelId } = await setup(t);
  const insert = db.prepare('INSERT INTO messages (channel_id, author_id, body, created_at) VALUES (?, ?, ?, 1)');
  for (let i = 1; i <= 120; i++) insert.run(channelId, ana.id, String(i));
  const get = async (query: string) => (await call('GET', path + query, { cookie: ana.cookie })).body;

  const all = Array.from({ length: 120 }, (_, i) => String(i + 1));
  let page = await get('');
  let back = page.messages;
  while (page.more) {
    page = await get(`?before=${back[0].id}`);
    back = [...page.messages, ...back];
  }
  assert.deepEqual(back.map((m: any) => m.body), all);

  let forward: any[] = [];
  do {
    page = await get(`?after=${forward.at(-1)?.id ?? 0}`);
    forward = [...forward, ...page.messages];
  } while (page.more);
  assert.deepEqual(forward.map((m: any) => m.body), all);
  assert.equal((await call('GET', `${path}?before=x`, { cookie: ana.cookie })).status, 400);
});

test('só o autor edita; autor ou moderação apaga; envio repetido não duplica', async (t) => {
  const { call, send, dona, ana } = await setup(t);
  const first = await send(ana.cookie, 'oi', 'n1');
  const again = await send(ana.cookie, 'oi', 'n1');
  assert.deepEqual([first.status, again.status], [201, 200]);
  assert.equal(first.body.message.id, again.body.message.id);

  const mine = `/api/messages/${first.body.message.id}`;
  assert.equal((await call('PATCH', mine, { cookie: dona.cookie, body: { body: 'x' } })).status, 403);
  const edited = await call('PATCH', mine, { cookie: ana.cookie, body: { body: 'olá' } });
  assert.equal(edited.body.message.body, 'olá');
  assert.ok(edited.body.message.edited_at);

  const other = (await send(dona.cookie, 'da dona')).body.message.id;
  assert.equal((await call('DELETE', `/api/messages/${other}`, { cookie: ana.cookie })).status, 403);
  assert.equal((await call('DELETE', mine, { cookie: dona.cookie })).status, 200);
  assert.equal((await call('DELETE', mine, { cookie: ana.cookie })).status, 404);
});

test('canal de avisos e canal privado respeitam as permissões', async (t) => {
  const { db, call, path, send, dona, ana, channelId, everyoneId } = await setup(t);
  db.prepare("UPDATE channels SET kind = 'news' WHERE id = ?").run(channelId);
  assert.equal((await send(ana.cookie, 'oi')).status, 403);
  const sent = await send(dona.cookie, 'aviso');
  assert.equal(sent.status, 201);

  await call('PUT', `/api/channels/${channelId}/overrides`, {
    cookie: dona.cookie, body: { target: 'role', targetId: everyoneId, deny: P.VIEW },
  });
  assert.equal((await call('GET', path, { cookie: ana.cookie })).status, 404);
  assert.equal((await send(ana.cookie, 'oi')).status, 404);
  assert.equal((await call('DELETE', `/api/messages/${sent.body.message.id}`, { cookie: ana.cookie })).status, 404);
});

test('marca como não lida só a mensagem de outra pessoa, até ser lida', async (t) => {
  const { call, send, detail, dona, ana, channelId } = await setup(t);
  const unread = async (cookie: string) => (await detail(cookie)).channels[0].unread;
  const { id } = (await send(dona.cookie, 'oi')).body.message;
  assert.deepEqual([await unread(dona.cookie), await unread(ana.cookie)], [false, true]);
  const read = (messageId: number) =>
    call('POST', `/api/channels/${channelId}/read`, { cookie: ana.cookie, body: { messageId } });
  await read(id + 1000);
  assert.equal(await unread(ana.cookie), false);
  await send(dona.cookie, 'de novo');
  await read(1);
  assert.equal(await unread(ana.cookie), true);
});
