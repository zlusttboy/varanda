import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ALL, can, canInSpace, channelPerms, P } from '../server/permissions.ts';
import { PASSWORD, start } from './helpers.ts';

test('calcula permissões na ordem dono, cargos, todos, exceção de cargo e exceção de pessoa', async (t) => {
  const { db, call, owner } = await start(t);
  const dona = await owner();
  const ana = await call('POST', '/api/register', {
    body: { username: 'ana', password: PASSWORD, invite: await dona.invite() },
  });
  const anaId = ana.body.user.id as number;
  const { channels, roles } = (await call('GET', `/api/spaces/${dona.spaceId}`, { cookie: dona.cookie })).body;
  assert.deepEqual(channels.map((c: any) => [c.name, c.kind]), [['geral', 'text'], ['Sala', 'voice']]);
  const channelId = channels[0].id as number;
  const everyoneId = roles[0].id as number;
  const override = (target: string, id: number, allow: number, deny: number) =>
    db.prepare('INSERT OR REPLACE INTO overrides VALUES (?, ?, ?, ?, ?)').run(channelId, target, id, allow, deny);
  const visible = async () =>
    (await call('GET', `/api/spaces/${dona.spaceId}`, { cookie: ana.cookie })).body.channels.map((c: any) => c.name);

  assert.ok(can(db, anaId, channelId, P.SEND));
  assert.ok(!can(db, anaId, channelId, P.MANAGE_MESSAGES));

  // Negado para todos: some para Ana, continua para a dona.
  override('role', everyoneId, 0, P.VIEW);
  assert.equal(channelPerms(db, anaId, channelId), 0);
  assert.equal(channelPerms(db, dona.id, channelId), ALL);
  assert.deepEqual(await visible(), ['Sala']);

  // A exceção do cargo vence a de todos.
  const role = db
    .prepare("INSERT INTO roles (space_id, name, position, perms) VALUES (?, 'Turma', 1, ?) RETURNING id")
    .get(dona.spaceId, P.KICK) as { id: number };
  db.prepare('INSERT INTO member_roles VALUES (?, ?, ?)').run(role.id, dona.spaceId, anaId);
  assert.ok(canInSpace(db, anaId, dona.spaceId, P.KICK));
  override('role', role.id, P.VIEW, 0);
  assert.deepEqual(await visible(), ['geral', 'Sala']);

  // A exceção da pessoa vence a do cargo.
  override('user', anaId, 0, P.VIEW);
  assert.equal(channelPerms(db, anaId, channelId), 0);

  // Administração ignora as exceções.
  db.prepare('UPDATE roles SET perms = ? WHERE id = ?').run(P.ADMIN, role.id);
  assert.equal(channelPerms(db, anaId, channelId), ALL);
});

test('quem não é membro recebe 404 e não tem permissão', async (t) => {
  const { db, call, owner } = await start(t);
  const dona = await owner();
  const ana = await call('POST', '/api/register', {
    body: { username: 'ana', password: PASSWORD, invite: await dona.invite() },
  });
  const other = await call('POST', '/api/spaces', { cookie: dona.cookie, body: { name: 'Outro' } });
  const path = `/api/spaces/${other.body.space.id}`;
  assert.equal((await call('GET', path, { cookie: ana.cookie })).status, 404);
  assert.equal((await call('POST', `${path}/invites`, { cookie: ana.cookie, body: {} })).status, 404);
  assert.ok(!canInSpace(db, ana.body.user.id, other.body.space.id, P.VIEW));
  assert.equal((await call('GET', path)).status, 401);
});
