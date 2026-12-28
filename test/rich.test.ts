import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join as joinPath } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { MIGRATIONS, openDb } from '../server/db.ts';
import { MAX_FILE } from '../server/files.ts';
import { P } from '../server/permissions.ts';
import { start } from './helpers.ts';

async function setup(t: Parameters<typeof start>[0]) {
  const app = await start(t);
  const dona = await app.owner();
  const ana = await app.join('ana', await dona.invite());
  const { channels, roles } = (await app.call('GET', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie })).body;
  const channelId = channels[0].id as number;
  const send = (cookie: string, body: object) => app.call('POST', `/api/channels/${channelId}/messages`, { cookie, body });
  const upload = async (cookie: string, content: Uint8Array | string, name = 'foto.png', type = 'image/png') => {
    const res = await fetch(`${app.base}/api/channels/${channelId}/files?name=${encodeURIComponent(name)}`, {
      method: 'POST', headers: { cookie, 'content-type': type }, body: content as BodyInit,
    });
    return { status: res.status, file: ((await res.json()) as any).file };
  };
  const download = (cookie: string, id: string, headers = {}) => fetch(`${app.base}/api/files/${id}`, { headers: { cookie, ...headers } });
  const hide = () => app.call('PUT', `/api/channels/${channelId}/overrides`, {
    cookie: dona.cookie, body: { target: 'role', targetId: roles[0].id, deny: P.VIEW },
  });
  return { ...app, dona, ana, channelId, send, upload, download, hide };
}

test('banco antigo recebe as novas tabelas sem perder mensagens, e a busca acha as antigas', (t) => {
  const dir = mkdtempSync(joinPath(tmpdir(), 'varanda-'));
  t.after(() => rmSync(dir, { recursive: true }));
  const path = joinPath(dir, 'a.db');
  const old = new DatabaseSync(path);
  old.exec(MIGRATIONS[0]);
  old.exec(`INSERT INTO users VALUES (1, 'a', 'A', 'x', 1, 1); INSERT INTO spaces VALUES (1, 'S', 1, 1);
    INSERT INTO channels VALUES (1, 1, NULL, 'text', 'geral', 0);
    INSERT INTO messages (channel_id, author_id, body, created_at) VALUES (1, 1, 'pão de queijo', 1);`);
  old.close();
  for (let i = 0; i < 2; i++) {
    const db = openDb(path);
    assert.equal((db.prepare('SELECT body FROM messages').get() as any).body, 'pão de queijo');
    assert.ok(db.prepare("SELECT 1 FROM messages_fts WHERE messages_fts MATCH 'pao'").get());
    db.close();
  }
});

test('arquivo só abre para quem vê o canal, e só depois de a mensagem ser enviada', async (t) => {
  const { dona, ana, send, upload, download, hide } = await setup(t);
  const { status, file } = await upload(dona.cookie, 'conteudo');
  assert.equal(status, 201);
  assert.equal((await download(dona.cookie, file.id)).status, 200);
  assert.equal((await download(ana.cookie, file.id)).status, 404);
  assert.equal((await send(ana.cookie, { files: [file.id] })).status, 400);

  const sent = await send(dona.cookie, { body: '', files: [file.id] });
  assert.deepEqual([sent.status, sent.body.message.files[0].name], [201, 'foto.png']);
  assert.equal((await send(dona.cookie, { files: [file.id] })).status, 400);
  const res = await download(ana.cookie, file.id);
  assert.equal(await res.text(), 'conteudo');
  assert.match(res.headers.get('content-disposition')!, /^inline/);
  const part = await download(ana.cookie, file.id, { range: 'bytes=2-4' });
  assert.deepEqual([part.status, await part.text(), part.headers.get('content-range')], [206, 'nte', 'bytes 2-4/8']);
  assert.equal((await download(ana.cookie, file.id, { range: 'bytes=99-' })).status, 416);
  await hide();
  assert.equal((await download(ana.cookie, file.id)).status, 404);
});

test('HTML e SVG são baixados, nunca abertos; arquivo vazio ou grande é recusado sem deixar resto', async (t) => {
  const { dona, filesDir, upload, download } = await setup(t);
  for (const type of ['text/html', 'image/svg+xml']) {
    const { file } = await upload(dona.cookie, '<script>1</script>', 'a.html', type);
    const res = await download(dona.cookie, file.id);
    assert.equal(res.headers.get('content-type'), 'application/octet-stream');
    assert.match(res.headers.get('content-disposition')!, /^attachment/);
  }
  const before = readdirSync(filesDir).length;
  assert.equal((await upload(dona.cookie, '')).status, 400);
  assert.equal((await upload(dona.cookie, new Uint8Array(MAX_FILE + 1))).status, 413);
  assert.equal((await upload(dona.cookie, new Uint8Array(MAX_FILE))).status, 201);
  assert.equal(readdirSync(filesDir).length, before + 1);
});

test('responde, reage e fixa mensagens com as permissões certas', async (t) => {
  const { call, dona, ana, channelId, send, hide } = await setup(t);
  const first = (await send(dona.cookie, { body: 'primeira' })).body.message;
  const reply = (await send(ana.cookie, { body: 'resposta', replyTo: first.id })).body.message;
  assert.deepEqual(reply.reply, { id: first.id, author_name: 'dona', body: 'primeira' });
  assert.equal((await send(ana.cookie, { body: 'x', replyTo: 9999 })).status, 400);

  const react = (cookie: string, emoji: unknown, method = 'PUT') =>
    call(method, `/api/messages/${first.id}/reactions`, { cookie, body: { emoji } });
  for (const bad of ['a', '👍👍', '', 5, '1']) assert.equal((await react(ana.cookie, bad)).status, 400);
  await react(ana.cookie, '👍🏽');
  await react(ana.cookie, '👍🏽');
  assert.deepEqual((await react(dona.cookie, '👍🏽')).body.message.reactions, [{ emoji: '👍🏽', users: [ana.id, dona.id] }]);
  assert.deepEqual((await react(ana.cookie, '👍🏽', 'DELETE')).body.message.reactions, [{ emoji: '👍🏽', users: [dona.id] }]);

  assert.equal((await call('PUT', `/api/messages/${first.id}/pin`, { cookie: ana.cookie })).status, 403);
  assert.equal((await call('PUT', `/api/messages/${first.id}/pin`, { cookie: dona.cookie })).status, 200);
  const pins = await call('GET', `/api/channels/${channelId}/pins`, { cookie: ana.cookie });
  assert.deepEqual(pins.body.messages.map((m: any) => m.id), [first.id]);

  await call('DELETE', `/api/messages/${first.id}`, { cookie: dona.cookie });
  const page = (await call('GET', `/api/channels/${channelId}/messages`, { cookie: ana.cookie })).body;
  assert.deepEqual(page.messages.map((m: any) => [m.body, m.reply]), [['resposta', null]]);
  await hide();
  assert.equal((await react(ana.cookie, '👍')).status, 404);
  assert.equal((await call('GET', `/api/channels/${channelId}/pins`, { cookie: ana.cookie })).status, 404);
});

test('busca ignora acentos, aceita filtros e não mostra canal escondido', async (t) => {
  const { call, dona, ana, send, upload, hide } = await setup(t);
  await send(dona.cookie, { body: 'Tem PÃO de queijo' });
  const edited = (await send(ana.cookie, { body: 'pão francês' })).body.message;
  const { file } = await upload(ana.cookie, 'x');
  await send(ana.cookie, { files: [file.id] });
  const search = async (query: string, cookie = ana.cookie) => {
    const res = await call('GET', `/api/spaces/${dona.spaceId}/search?${query}`, { cookie });
    return res.status === 200 ? res.body.messages.map((m: any) => m.body) : res.status;
  };
  assert.deepEqual(await search('q=pao'), ['pão francês', 'Tem PÃO de queijo']);
  assert.deepEqual(await search(`q=pa&from=${dona.id}`), ['Tem PÃO de queijo']);
  assert.deepEqual(await search('has=file'), ['']);
  assert.deepEqual(await search(`q=${encodeURIComponent('" OR * NEAR(')}`), []);
  assert.equal(await search('q='), 400);
  await call('PATCH', `/api/messages/${edited.id}`, { cookie: ana.cookie, body: { body: 'bolo' } });
  assert.deepEqual(await search('q=frances'), []);
  assert.deepEqual(await search('q=bolo'), ['bolo']);
  await hide();
  assert.deepEqual(await search('q=pao'), []);
  assert.deepEqual(await search('q=pao', dona.cookie), ['Tem PÃO de queijo']);
});

test('tópico fica fora da conversa principal, conta mensagens e some com a mensagem que o abriu', async (t) => {
  const { db, call, live, dona, ana, channelId, send } = await setup(t);
  const root = (await send(dona.cookie, { body: 'raiz' })).body.message;
  const other = (await send(dona.cookie, { body: 'outra' })).body.message;
  const watcher = await live(dona.cookie);
  const inside = (await send(ana.cookie, { body: 'dentro', thread: root.id })).body.message;
  await watcher.until((e) => e.type === 'message.updated' && e.message.id === root.id && e.message.thread.count === 1);

  const list = async (query = '') =>
    (await call('GET', `/api/channels/${channelId}/messages${query}`, { cookie: ana.cookie })).body.messages.map((m: any) => m.body);
  assert.deepEqual(await list(), ['raiz', 'outra']);
  assert.deepEqual(await list(`?thread=${root.id}`), ['raiz', 'dentro']);

  assert.equal((await send(ana.cookie, { body: 'x', thread: inside.id })).status, 400);
  assert.equal((await send(ana.cookie, { body: 'x', thread: root.id, replyTo: other.id })).status, 400);
  assert.equal((await send(ana.cookie, { body: 'x', replyTo: inside.id })).status, 400);
  assert.equal((await send(ana.cookie, { body: 'ok', thread: root.id, replyTo: root.id })).status, 201);

  await call('POST', `/api/channels/${channelId}/read`, { cookie: dona.cookie, body: { messageId: other.id } });
  const { channels } = (await call('GET', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie })).body;
  assert.equal(channels[0].unread, false);
  await call('DELETE', `/api/messages/${root.id}`, { cookie: dona.cookie });
  assert.equal((db.prepare('SELECT COUNT(*) AS n FROM messages').get() as any).n, 1);
});

test('enquete valida opções, troca o voto e não pode ser editada', async (t) => {
  const { call, dona, ana, send, hide } = await setup(t);
  const poll = (options: unknown, multiple = false) => send(dona.cookie, { body: 'Que dia?', poll: { options, multiple } });
  for (const bad of [['a'], Array(11).fill('a'), ['a', 'a'], ['a', ' '], 'ab', undefined]) assert.equal((await poll(bad)).status, 400);
  assert.equal((await send(dona.cookie, { body: '', poll: { options: ['a', 'b'] } })).status, 400);

  const single = (await poll(['sábado', 'domingo'])).body.message;
  const [a, b] = single.poll.options.map((o: any) => o.id);
  const vote = async (id: number, options: unknown, cookie = ana.cookie) => {
    const res = await call('PUT', `/api/messages/${id}/vote`, { cookie, body: { options } });
    return res.status === 200 ? res.body.message.poll.options.map((o: any) => o.users) : res.status;
  };
  assert.deepEqual(await vote(single.id, [a]), [[ana.id], []]);
  assert.deepEqual(await vote(single.id, [b]), [[], [ana.id]]);
  assert.equal(await vote(single.id, [a, b]), 400);
  assert.equal(await vote(single.id, [9999]), 400);
  assert.deepEqual(await vote(single.id, []), [[], []]);
  assert.equal((await call('PATCH', `/api/messages/${single.id}`, { cookie: dona.cookie, body: { body: 'x' } })).status, 400);

  const many = (await poll(['x', 'y'], true)).body.message;
  assert.deepEqual(await vote(many.id, many.poll.options.map((o: any) => o.id)), [[ana.id], [ana.id]]);
  await hide();
  assert.equal(await vote(many.id, []), 404);
});
