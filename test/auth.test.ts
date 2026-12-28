import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ORIGIN, PASSWORD, start } from './helpers.ts';

test('responde saúde, rota desconhecida, JSON inválido e corpo grande', async (t) => {
  const { call } = await start(t);
  const health = await call('GET', '/api/health');
  assert.deepEqual([health.status, health.body], [200, { ok: true }]);
  assert.equal((await call('GET', '/api/nada')).status, 404);
  assert.equal((await call('POST', '/api/login', { body: '{ruim' })).status, 400);
  assert.equal((await call('POST', '/api/login', { body: '[]' })).status, 400);
  assert.equal((await call('POST', '/api/login', { body: { username: 'x'.repeat(1024 * 1024) } })).status, 413);
});

test('recusa escrita vinda de outro endereço', async (t) => {
  const { call } = await start(t);
  const body = { username: 'dona', password: PASSWORD };
  assert.equal((await call('POST', '/api/register', { body, origin: 'http://outro.test' })).status, 403);
  assert.equal((await call('POST', '/api/register', { body, origin: ORIGIN })).status, 201);
});

test('a primeira conta é administradora e as demais precisam de convite válido', async (t) => {
  const { db, call, owner } = await start(t);
  const dona = await owner();
  assert.equal((await call('GET', '/api/me', { cookie: dona.cookie })).body.user.admin, 1);

  const join = (username: string, invite?: string) =>
    call('POST', '/api/register', { body: { username, password: PASSWORD, invite } });
  assert.equal((await join('ana')).status, 403);

  const expired = await dona.invite({ expiresIn: 60 });
  db.prepare('UPDATE invites SET expires_at = 1 WHERE code = ?').run(expired);
  assert.equal((await join('ana', expired)).status, 403);

  const single = await dona.invite({ maxUses: 1 });
  const ana = await join('ana', single);
  assert.deepEqual([ana.status, ana.body.user.admin], [201, 0]);
  assert.equal((await join('leo', single)).status, 403);
  assert.equal((await call('GET', '/api/spaces', { cookie: ana.cookie })).body.spaces[0].id, dona.spaceId);
});

test('dois cadastros simultâneos não dividem o último uso do convite', async (t) => {
  const { call, owner } = await start(t);
  const invite = await (await owner()).invite({ maxUses: 1 });
  const results = await Promise.all(
    ['ana', 'leo'].map((username) => call('POST', '/api/register', { body: { username, password: PASSWORD, invite } })),
  );
  assert.deepEqual(results.map((r) => r.status).sort(), [201, 403]);
});

test('usuário repetido não gasta o convite', async (t) => {
  const { call, owner } = await start(t);
  const invite = await (await owner()).invite({ maxUses: 1 });
  const join = (username: string) => call('POST', '/api/register', { body: { username, password: PASSWORD, invite } });
  assert.equal((await join('DONA')).status, 409);
  assert.equal((await join('ana')).status, 201);
});

test('valida usuário e senha no cadastro', async (t) => {
  const { call } = await start(t);
  const status = async (username: string, password = PASSWORD) =>
    (await call('POST', '/api/register', { body: { username, password } })).status;
  for (const bad of ['ab', 'a'.repeat(25), 'joão', 'a b c', '']) assert.equal(await status(bad), 400, bad);
  assert.equal(await status('dona', '1234567'), 400);
  assert.equal(await status('Dona_1.x', '12345678'), 201);
});

test('login não revela se o usuário existe e bloqueia a 11ª tentativa', async (t) => {
  const { call, owner } = await start(t);
  await owner();
  const login = (username: string, password: string) =>
    call('POST', '/api/login', { body: { username, password } });
  const wrong = await login('dona', 'errada');
  const missing = await login('ninguem', 'errada');
  assert.deepEqual([wrong.status, wrong.body], [missing.status, missing.body]);
  assert.equal(wrong.status, 401);

  const rest = await Promise.all(Array.from({ length: 9 }, () => login('dona', 'errada')));
  assert.ok(rest.every((r) => r.status === 401));
  assert.equal((await login('dona', PASSWORD)).status, 429);
});

test('sair invalida o cookie e o banco guarda só o hash', async (t) => {
  const { db, call, owner } = await start(t);
  const { cookie } = await owner();
  const login = await call('POST', '/api/login', { body: { username: 'dona', password: PASSWORD } });
  assert.match(login.setCookie ?? '', /HttpOnly; SameSite=Strict/);
  const stored = db.prepare('SELECT token_hash FROM sessions').all() as { token_hash: string }[];
  assert.ok(stored.every((row) => !cookie.includes(row.token_hash)));

  assert.equal((await call('POST', '/api/logout', { cookie })).status, 200);
  assert.equal((await call('GET', '/api/me', { cookie })).status, 401);
  assert.equal((await call('GET', '/api/me', { cookie: login.cookie })).status, 200);
});
