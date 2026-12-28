import type { DatabaseSync } from 'node:sqlite';
import { audit } from './audit.ts';
import { tx } from './db.ts';
import { HttpError, text } from './errors.ts';
import { ALL, can, canInSpace, channelPerms, P, spacePerms } from './permissions.ts';
import { requireMember, type Channel, type Space } from './spaces.ts';

type Body = Record<string, unknown>;
type Role = { id: number; space_id: number; name: string; color: string | null; position: number; perms: number; everyone: number };
type Category = { id: number; space_id: number; name: string; position: number };

const CHANNEL_PERMS = P.VIEW | P.SEND | P.MANAGE_MESSAGES | P.CONNECT | P.SPEAK;

export function requirePerm(db: DatabaseSync, userId: number, spaceId: number, perm: number) {
  requireMember(db, userId, spaceId);
  if (!canInSpace(db, userId, spaceId, perm)) throw new HttpError(403, 'Você não tem permissão para fazer isso.');
}

function mask(value: unknown, allowed: number, field: string): number {
  if (!Number.isSafeInteger(value) || (value as number) < 0 || (value as number) & ~allowed || (value as number) > ALL) {
    throw new HttpError(400, `O campo ${field} tem uma permissão inválida.`);
  }
  return value as number;
}

function index(value: unknown): number {
  if (!Number.isSafeInteger(value) || (value as number) < 0) throw new HttpError(400, 'A posição informada é inválida.');
  return value as number;
}

/** Move um item e renumera a lista a partir de `first`. */
function reorder(db: DatabaseSync, table: 'channels' | 'categories' | 'roles', ids: number[], id: number, to: number, first = 0) {
  const order = ids.filter((other) => other !== id);
  order.splice(to, 0, id);
  const update = db.prepare(`UPDATE ${table} SET position = ? WHERE id = ?`);
  order.forEach((item, position) => update.run(position + first, item));
}

const idsOf = (rows: unknown[]) => (rows as { id: number }[]).map((row) => row.id);

// Servidor

/** Conversas diretas têm rotas próprias e não aceitam as de servidor. */
export function requireServer(db: DatabaseSync, userId: number, spaceId: number) {
  requireMember(db, userId, spaceId);
  if (!db.prepare('SELECT 1 FROM spaces WHERE id = ? AND direct = 0').get(spaceId)) throw new HttpError(404, 'Servidor não encontrado.');
}

function requireOwner(db: DatabaseSync, userId: number, spaceId: number) {
  requireServer(db, userId, spaceId);
  const space = db.prepare('SELECT owner_id FROM spaces WHERE id = ?').get(spaceId) as Space;
  if (space.owner_id !== userId) throw new HttpError(403, 'Só o dono do servidor pode fazer isso.');
}

export function renameSpace(db: DatabaseSync, userId: number, spaceId: number, body: Body) {
  requirePerm(db, userId, spaceId, P.ADMIN);
  const name = text(body.name, 'nome do servidor', 60);
  db.prepare('UPDATE spaces SET name = ? WHERE id = ?').run(name, spaceId);
  audit(db, spaceId, userId, `mudou o nome do servidor para ${name}`);
}

export function deleteSpace(db: DatabaseSync, userId: number, spaceId: number) {
  requireOwner(db, userId, spaceId);
  db.prepare('DELETE FROM spaces WHERE id = ?').run(spaceId);
}

export function transferSpace(db: DatabaseSync, userId: number, spaceId: number, body: Body) {
  requireOwner(db, userId, spaceId);
  const target = Number.isSafeInteger(body.userId) ? (body.userId as number) : 0;
  requireMemberTarget(db, target, spaceId);
  db.prepare('UPDATE spaces SET owner_id = ? WHERE id = ?').run(target, spaceId);
  audit(db, spaceId, userId, 'transferiu o servidor');
}

export function leaveSpace(db: DatabaseSync, userId: number, spaceId: number) {
  requireServer(db, userId, spaceId);
  const space = db.prepare('SELECT owner_id FROM spaces WHERE id = ?').get(spaceId) as Space;
  if (space.owner_id === userId) {
    throw new HttpError(400, 'Transfira o servidor para outra pessoa ou apague-o antes de sair.');
  }
  db.prepare('DELETE FROM members WHERE space_id = ? AND user_id = ?').run(spaceId, userId);
}

export function requireMemberTarget(db: DatabaseSync, userId: number, spaceId: number) {
  if (!db.prepare('SELECT 1 FROM members WHERE space_id = ? AND user_id = ?').get(spaceId, userId)) {
    throw new HttpError(404, 'Essa pessoa não está no servidor.');
  }
}

// Categorias e canais

function categoryOf(db: DatabaseSync, spaceId: number, value: unknown): number | null {
  if (value === null || value === undefined) return null;
  const found =
    Number.isSafeInteger(value) &&
    db.prepare('SELECT 1 FROM categories WHERE id = ? AND space_id = ?').get(value as number, spaceId);
  if (!found) throw new HttpError(400, 'Essa categoria não existe neste servidor.');
  return value as number;
}

export function createCategory(db: DatabaseSync, userId: number, spaceId: number, body: Body): Category {
  requirePerm(db, userId, spaceId, P.MANAGE_CHANNELS);
  return db
    .prepare(
      `INSERT INTO categories (space_id, name, position)
       VALUES (?, ?, (SELECT COUNT(*) FROM categories WHERE space_id = ?)) RETURNING *`,
    )
    .get(spaceId, text(body.name, 'nome da categoria', 60), spaceId) as Category;
}

function requireCategory(db: DatabaseSync, userId: number, id: number): Category {
  const category = db.prepare('SELECT * FROM categories WHERE id = ?').get(id) as Category | undefined;
  if (!category) throw new HttpError(404, 'Categoria não encontrada.');
  requirePerm(db, userId, category.space_id, P.MANAGE_CHANNELS);
  return category;
}

export function updateCategory(db: DatabaseSync, userId: number, id: number, body: Body): number {
  const category = requireCategory(db, userId, id);
  const name = body.name === undefined ? category.name : text(body.name, 'nome da categoria', 60);
  const position = body.position === undefined ? null : index(body.position);
  tx(db, () => {
    db.prepare('UPDATE categories SET name = ? WHERE id = ?').run(name, id);
    if (position !== null) {
      const rows = db.prepare('SELECT id FROM categories WHERE space_id = ? ORDER BY position, id').all(category.space_id);
      reorder(db, 'categories', idsOf(rows), id, position);
    }
  });
  return category.space_id;
}

export function deleteCategory(db: DatabaseSync, userId: number, id: number): number {
  const category = requireCategory(db, userId, id);
  db.prepare('DELETE FROM categories WHERE id = ?').run(id);
  return category.space_id;
}

export function createChannel(db: DatabaseSync, userId: number, spaceId: number, body: Body): Channel {
  requirePerm(db, userId, spaceId, P.MANAGE_CHANNELS);
  if (body.kind !== 'text' && body.kind !== 'news' && body.kind !== 'voice') {
    throw new HttpError(400, 'Escolha o tipo do canal: texto, avisos ou voz.');
  }
  const channel = db
    .prepare(
      `INSERT INTO channels (space_id, category_id, kind, name, position)
       VALUES (?, ?, ?, ?, (SELECT COUNT(*) FROM channels WHERE space_id = ?)) RETURNING *`,
    )
    .get(spaceId, categoryOf(db, spaceId, body.categoryId), body.kind, text(body.name, 'nome do canal', 60), spaceId) as Channel;
  audit(db, spaceId, userId, `criou o canal ${channel.name}`);
  return channel;
}

/** Canal que a pessoa pode ver. Sem acesso, a resposta é igual à de canal inexistente. */
export function requireChannel(db: DatabaseSync, userId: number, id: number): Channel {
  if (!can(db, userId, id, P.VIEW)) throw new HttpError(404, 'Canal não encontrado.');
  return db.prepare('SELECT * FROM channels WHERE id = ?').get(id) as Channel;
}

export function updateChannel(db: DatabaseSync, userId: number, id: number, body: Body): number {
  const channel = requireChannel(db, userId, id);
  requirePerm(db, userId, channel.space_id, P.MANAGE_CHANNELS);
  const name = body.name === undefined ? channel.name : text(body.name, 'nome do canal', 60);
  const categoryId = body.categoryId === undefined ? channel.category_id : categoryOf(db, channel.space_id, body.categoryId);
  const position = body.position === undefined ? null : index(body.position);
  tx(db, () => {
    db.prepare('UPDATE channels SET name = ?, category_id = ? WHERE id = ?').run(name, categoryId, id);
    if (position !== null) {
      const ids = idsOf(db.prepare('SELECT id FROM channels WHERE space_id = ? ORDER BY position, id').all(channel.space_id));
      // A pessoa conta só os canais que vê; os escondidos dela ficam onde estão.
      const visible = ids.filter((other) => can(db, userId, other, P.VIEW));
      reorder(db, 'channels', ids, id, ids.indexOf(visible[Math.min(position, visible.length - 1)]));
    }
    audit(db, channel.space_id, userId, `mudou o canal ${name}`);
  });
  return channel.space_id;
}

export function deleteChannel(db: DatabaseSync, userId: number, id: number): number {
  const channel = requireChannel(db, userId, id);
  requirePerm(db, userId, channel.space_id, P.MANAGE_CHANNELS);
  db.prepare('DELETE FROM channels WHERE id = ?').run(id);
  audit(db, channel.space_id, userId, `apagou o canal ${channel.name}`);
  return channel.space_id;
}

// Cargos

/** Posição do cargo mais alto da pessoa. Ninguém mexe em cargo igual ou acima do seu. */
export function rank(db: DatabaseSync, userId: number, spaceId: number): number {
  const row = db
    .prepare(
      `SELECT s.owner_id, (SELECT MAX(r.position) FROM roles r JOIN member_roles mr ON mr.role_id = r.id
         WHERE r.space_id = s.id AND mr.user_id = ?) AS top FROM spaces s WHERE s.id = ?`,
    )
    .get(userId, spaceId) as { owner_id: number; top: number | null };
  return row.owner_id === userId ? Infinity : (row.top ?? 0);
}

/** Só se concede ou retira uma permissão que se tem. */
function requireOwnBits(own: number, changed: number) {
  if (changed & ~own) throw new HttpError(403, 'Você só pode mudar permissões que você também tem.');
}

const roleName = (value: unknown) => text(value, 'nome do cargo', 40);
function roleColor(value: unknown): string | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== 'string' || !/^#[0-9a-f]{6}$/i.test(value)) throw new HttpError(400, 'A cor do cargo é inválida.');
  return value.toLowerCase();
}

export function createRole(db: DatabaseSync, userId: number, spaceId: number, body: Body): Role {
  requirePerm(db, userId, spaceId, P.MANAGE_ROLES);
  if (rank(db, userId, spaceId) < 1) throw new HttpError(403, 'Você precisa ter um cargo para criar outros.');
  const perms = mask(body.perms ?? 0, ALL, 'permissões');
  requireOwnBits(spacePerms(db, userId, spaceId), perms);
  const name = roleName(body.name);
  const color = roleColor(body.color);
  return tx(db, () => {
    audit(db, spaceId, userId, `criou o cargo ${name}`);
    db.prepare('UPDATE roles SET position = position + 1 WHERE space_id = ? AND everyone = 0').run(spaceId);
    return db
      .prepare('INSERT INTO roles (space_id, name, color, position, perms) VALUES (?, ?, ?, 1, ?) RETURNING *')
      .get(spaceId, name, color, perms) as Role;
  });
}

function requireRole(db: DatabaseSync, userId: number, id: number): { role: Role; top: number } {
  const role = db.prepare('SELECT * FROM roles WHERE id = ?').get(id) as Role | undefined;
  if (!role) throw new HttpError(404, 'Cargo não encontrado.');
  requirePerm(db, userId, role.space_id, P.MANAGE_ROLES);
  const top = rank(db, userId, role.space_id);
  if (role.position >= top) throw new HttpError(403, 'Esse cargo está no mesmo nível ou acima do seu.');
  return { role, top };
}

export function updateRole(db: DatabaseSync, userId: number, id: number, body: Body): number {
  const { role, top } = requireRole(db, userId, id);
  const perms = body.perms === undefined ? role.perms : mask(body.perms, ALL, 'permissões');
  requireOwnBits(spacePerms(db, userId, role.space_id), perms ^ role.perms);
  const name = body.name === undefined ? role.name : roleName(body.name);
  const color = body.color === undefined ? role.color : roleColor(body.color);
  const position = body.position === undefined ? null : index(body.position);
  if (position !== null && (role.everyone || position < 1 || position >= top)) {
    throw new HttpError(403, 'Você não pode mover o cargo para essa posição.');
  }
  tx(db, () => {
    db.prepare('UPDATE roles SET name = ?, color = ?, perms = ? WHERE id = ?').run(name, color, perms, id);
    if (position !== null) {
      const rows = db.prepare('SELECT id FROM roles WHERE space_id = ? AND everyone = 0 ORDER BY position, id').all(role.space_id);
      reorder(db, 'roles', idsOf(rows), id, position - 1, 1);
    }
    audit(db, role.space_id, userId, `mudou o cargo ${name}`);
  });
  return role.space_id;
}

export function deleteRole(db: DatabaseSync, userId: number, id: number): number {
  const { role } = requireRole(db, userId, id);
  if (role.everyone) throw new HttpError(400, 'O cargo Todos não pode ser apagado.');
  tx(db, () => {
    db.prepare("DELETE FROM overrides WHERE target = 'role' AND target_id = ?").run(id);
    db.prepare('DELETE FROM roles WHERE id = ?').run(id);
    audit(db, role.space_id, userId, `apagou o cargo ${role.name}`);
  });
  return role.space_id;
}

export function setMemberRole(db: DatabaseSync, userId: number, roleId: number, targetId: number, has: boolean): number {
  const { role } = requireRole(db, userId, roleId);
  if (role.everyone) throw new HttpError(400, 'O cargo Todos já vale para o servidor inteiro.');
  requireMemberTarget(db, targetId, role.space_id);
  requireOwnBits(spacePerms(db, userId, role.space_id), role.perms);
  if (has) db.prepare('INSERT OR IGNORE INTO member_roles VALUES (?, ?, ?)').run(roleId, role.space_id, targetId);
  else db.prepare('DELETE FROM member_roles WHERE role_id = ? AND user_id = ?').run(roleId, targetId);
  const { display_name: name } = db.prepare('SELECT display_name FROM users WHERE id = ?').get(targetId) as { display_name: string };
  audit(db, role.space_id, userId, has ? `deu o cargo ${role.name} a ${name}` : `tirou o cargo ${role.name} de ${name}`);
  return role.space_id;
}

// Exceções por canal

export function listOverrides(db: DatabaseSync, userId: number, channelId: number) {
  const channel = requireChannel(db, userId, channelId);
  requirePerm(db, userId, channel.space_id, P.MANAGE_ROLES);
  return db.prepare('SELECT target, target_id, allow, deny FROM overrides WHERE channel_id = ?').all(channelId);
}

export function setOverride(db: DatabaseSync, userId: number, channelId: number, body: Body): number {
  const channel = requireChannel(db, userId, channelId);
  requirePerm(db, userId, channel.space_id, P.MANAGE_ROLES);
  const { target } = body;
  const targetId = Number.isSafeInteger(body.targetId) ? (body.targetId as number) : 0;
  if (target === 'role') {
    if (requireRole(db, userId, targetId).role.space_id !== channel.space_id) {
      throw new HttpError(404, 'Cargo não encontrado.');
    }
  } else if (target === 'user') {
    requireMemberTarget(db, targetId, channel.space_id);
    if (rank(db, targetId, channel.space_id) >= rank(db, userId, channel.space_id)) {
      throw new HttpError(403, 'Essa pessoa está no mesmo nível ou acima de você.');
    }
  } else {
    throw new HttpError(400, 'A exceção precisa ser de um cargo ou de uma pessoa.');
  }

  const allow = mask(body.allow ?? 0, CHANNEL_PERMS, 'permitir');
  const deny = mask(body.deny ?? 0, CHANNEL_PERMS, 'negar');
  if (allow & deny) throw new HttpError(400, 'A mesma permissão não pode ser permitida e negada.');
  const before = (db
    .prepare('SELECT allow, deny FROM overrides WHERE channel_id = ? AND target = ? AND target_id = ?')
    .get(channelId, target, targetId) ?? { allow: 0, deny: 0 }) as { allow: number; deny: number };
  requireOwnBits(channelPerms(db, userId, channelId), (before.allow ^ allow) | (before.deny ^ deny));

  if (allow || deny) {
    db.prepare('INSERT OR REPLACE INTO overrides VALUES (?, ?, ?, ?, ?)').run(channelId, target, targetId, allow, deny);
  } else {
    db.prepare('DELETE FROM overrides WHERE channel_id = ? AND target = ? AND target_id = ?').run(channelId, target, targetId);
  }
  audit(db, channel.space_id, userId, `mudou o acesso ao canal ${channel.name}`);
  return channel.space_id;
}
