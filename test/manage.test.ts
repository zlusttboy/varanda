import assert from 'node:assert/strict';
import { test } from 'node:test';
import { P } from '../server/permissions.ts';
import { start } from './helpers.ts';

test('gerente de cargos não concede poder que não tem nem mexe em cargo igual ou acima', async (t) => {
  const { call, owner, join } = await start(t);
  const dona = await owner();
  const ana = await join('ana', await dona.invite());
  const roles = `/api/spaces/${dona.spaceId}/roles`;
  const create = async (name: string, perms: number, cookie = dona.cookie) =>
    call('POST', roles, { cookie, body: { name, perms } });

  assert.equal((await create('X', 0, ana.cookie)).status, 403);
  const gerente = (await create('Gerente', P.MANAGE_ROLES)).body.role;
  const chefe = (await create('Chefe', P.BAN)).body.role;
  assert.equal((await call('PATCH', `/api/roles/${chefe.id}`, { cookie: dona.cookie, body: { position: 2 } })).status, 200);
  assert.equal((await call('PUT', `/api/roles/${gerente.id}/members/${ana.id}`, { cookie: dona.cookie })).status, 200);

  assert.equal((await create('Golpe', P.BAN, ana.cookie)).status, 403);
  assert.equal((await create('Golpe', P.ADMIN, ana.cookie)).status, 403);
  assert.equal((await call('PATCH', `/api/roles/${gerente.id}`, { cookie: ana.cookie, body: { name: 'Eu' } })).status, 403);
  assert.equal((await call('PUT', `/api/roles/${chefe.id}/members/${ana.id}`, { cookie: ana.cookie })).status, 403);

  const turma = await create('Turma', P.SEND, ana.cookie);
  assert.equal(turma.status, 201);
  assert.equal((await call('PATCH', `/api/roles/${turma.body.role.id}`, { cookie: ana.cookie, body: { position: 3 } })).status, 403);
});

test('exceção de canal só usa permissões de quem cria e recusa alvo de outro servidor', async (t) => {
  const { call, owner, join } = await start(t);
  const dona = await owner();
  const ana = await join('ana', await dona.invite());
  const detail = (await call('GET', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie })).body;
  const path = `/api/channels/${detail.channels[0].id}/overrides`;
  const put = (cookie: string, body: object) => call('PUT', path, { cookie, body });
  const everyone = { target: 'role', targetId: detail.roles[0].id };

  assert.equal((await put(ana.cookie, { ...everyone, deny: P.VIEW })).status, 403);
  assert.equal((await put(dona.cookie, { ...everyone, allow: P.ADMIN })).status, 400);
  assert.equal((await put(dona.cookie, { ...everyone, allow: P.VIEW, deny: P.VIEW })).status, 400);
  const other = (await call('POST', '/api/spaces', { cookie: dona.cookie, body: { name: 'Outro' } })).body.space;
  const foreign = (await call('GET', `/api/spaces/${other.id}`, { cookie: dona.cookie })).body.roles[0].id;
  assert.equal((await put(dona.cookie, { target: 'role', targetId: foreign, deny: P.VIEW })).status, 404);

  const gerente = (await call('POST', `/api/spaces/${dona.spaceId}/roles`, {
    cookie: dona.cookie, body: { name: 'Gerente', perms: P.MANAGE_ROLES },
  })).body.role;
  await call('PUT', `/api/roles/${gerente.id}/members/${ana.id}`, { cookie: dona.cookie });
  assert.equal((await put(ana.cookie, { ...everyone, allow: P.MANAGE_MESSAGES })).status, 403);
  assert.equal((await put(ana.cookie, { target: 'user', targetId: ana.id, allow: P.SEND })).status, 403);
  assert.equal((await put(ana.cookie, { ...everyone, deny: P.SEND })).status, 200);
  assert.equal((await call('GET', path, { cookie: dona.cookie })).body.overrides.length, 1);
});

test('dono só sai depois de transferir, e canais podem ser criados, movidos e apagados', async (t) => {
  const { call, owner, join } = await start(t);
  const dona = await owner();
  const ana = await join('ana', await dona.invite());
  const space = `/api/spaces/${dona.spaceId}`;
  const names = async () =>
    (await call('GET', space, { cookie: dona.cookie })).body.channels.map((c: any) => c.name);

  assert.equal((await call('POST', `${space}/channels`, { cookie: ana.cookie, body: { name: 'x', kind: 'text' } })).status, 403);
  const category = (await call('POST', `${space}/categories`, { cookie: dona.cookie, body: { name: 'Jogos' } })).body.category;
  const channel = (await call('POST', `${space}/channels`, {
    cookie: dona.cookie, body: { name: 'cartas', kind: 'text', categoryId: category.id },
  })).body.channel;
  assert.equal((await call('PATCH', `/api/channels/${channel.id}`, { cookie: dona.cookie, body: { position: 0 } })).status, 200);
  assert.deepEqual(await names(), ['cartas', 'geral', 'Sala']);
  assert.equal((await call('DELETE', `/api/categories/${category.id}`, { cookie: dona.cookie })).status, 200);
  assert.deepEqual(await names(), ['cartas', 'geral', 'Sala']);
  assert.equal((await call('DELETE', `/api/channels/${channel.id}`, { cookie: dona.cookie })).status, 200);

  assert.equal((await call('POST', `${space}/leave`, { cookie: dona.cookie })).status, 400);
  assert.equal((await call('POST', `${space}/transfer`, { cookie: ana.cookie, body: { userId: ana.id } })).status, 403);
  assert.equal((await call('POST', `${space}/transfer`, { cookie: dona.cookie, body: { userId: ana.id } })).status, 200);
  assert.equal((await call('POST', `${space}/leave`, { cookie: dona.cookie })).status, 200);
  assert.equal((await call('GET', space, { cookie: dona.cookie })).status, 404);
  assert.equal((await call('DELETE', space, { cookie: ana.cookie })).status, 200);
});

test('aceitar convite de novo não gasta uso', async (t) => {
  const { db, call, owner, join } = await start(t);
  const dona = await owner();
  const ana = await join('ana', await dona.invite());
  const code = await dona.invite({ maxUses: 1 });
  assert.equal((await call('POST', '/api/invites/accept', { cookie: ana.cookie, body: { code } })).status, 200);
  assert.equal((db.prepare('SELECT uses FROM invites WHERE code = ?').get(code) as any).uses, 0);
  assert.equal((await call('POST', '/api/invites/accept', { cookie: ana.cookie, body: { code: 'nada' } })).status, 404);
});
