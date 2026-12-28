import type { DatabaseSync } from 'node:sqlite';
import { PERSON, type Person } from './auth.ts';
import { tx } from './db.ts';
import { HttpError, text } from './errors.ts';
import { unreadChannels } from './messages.ts';
import { channelPerms } from './permissions.ts';

type Body = Record<string, unknown>;
export type Direct = { id: number; name: string | null; group: boolean; channel_id: number; perms: number; unread: boolean; last_at: number; members: Person[] };

const MAX_GROUP = 10;
const pair = (a: number, b: number): [number, number] => (a < b ? [a, b] : [b, a]);

const isBlocked = (db: DatabaseSync, a: number, b: number) =>
  Boolean(db.prepare('SELECT 1 FROM blocks WHERE (user_id = ?1 AND blocked_id = ?2) OR (user_id = ?2 AND blocked_id = ?1)').get(a, b));
const friendship = (db: DatabaseSync, a: number, b: number) =>
  db.prepare('SELECT requested_by, accepted FROM friendships WHERE low_id = ? AND high_id = ?').get(...pair(a, b)) as
    | { requested_by: number; accepted: number }
    | undefined;

export function listPeople(db: DatabaseSync, userId: number) {
  const rows = db
    .prepare(
      `SELECT ${PERSON}, f.accepted, f.requested_by FROM friendships f
       JOIN users u ON u.id = CASE WHEN f.low_id = ?1 THEN f.high_id ELSE f.low_id END
       WHERE ?1 IN (f.low_id, f.high_id) ORDER BY u.display_name COLLATE NOCASE`,
    )
    .all(userId) as (Person & { accepted: number; requested_by: number })[];
  const pick = (test: (row: (typeof rows)[number]) => boolean): Person[] =>
    rows.filter(test).map(({ accepted: _, requested_by: __, ...person }) => person);
  return {
    friends: pick((row) => row.accepted === 1),
    incoming: pick((row) => row.accepted === 0 && row.requested_by !== userId),
    outgoing: pick((row) => row.accepted === 0 && row.requested_by === userId),
    blocked: db
      .prepare(`SELECT ${PERSON} FROM blocks b JOIN users u ON u.id = b.blocked_id WHERE b.user_id = ? ORDER BY u.display_name COLLATE NOCASE`)
      .all(userId) as Person[],
  };
}

/** Envia o pedido; se a outra pessoa já tinha pedido, aceita. Devolve o id dela. */
export function requestFriend(db: DatabaseSync, userId: number, body: Body): number {
  const username = text(body.username, 'usuário', 24).toLowerCase();
  const other = db.prepare('SELECT id FROM users WHERE username = ? AND bot = 0').get(username) as { id: number } | undefined;
  // Mesma resposta para quem não existe e para bloqueio, para não revelar o bloqueio.
  if (!other || isBlocked(db, userId, other.id)) throw new HttpError(404, 'Não encontramos essa pessoa. Confira o usuário.');
  if (other.id === userId) throw new HttpError(400, 'Esse usuário é o seu.');
  const current = friendship(db, userId, other.id);
  if (current?.accepted) throw new HttpError(409, 'Vocês já são amigos.');
  if (current) return current.requested_by === userId ? other.id : acceptFriend(db, userId, other.id);
  db.prepare('INSERT INTO friendships (low_id, high_id, requested_by) VALUES (?, ?, ?)').run(...pair(userId, other.id), userId);
  return other.id;
}

export function acceptFriend(db: DatabaseSync, userId: number, otherId: number): number {
  const done = db
    .prepare('UPDATE friendships SET accepted = 1 WHERE low_id = ? AND high_id = ? AND accepted = 0 AND requested_by = ?')
    .run(...pair(userId, otherId), otherId);
  if (!done.changes) throw new HttpError(404, 'Esse pedido não existe mais.');
  return otherId;
}

/** Desfaz a amizade, recusa ou cancela o pedido. */
export function removeFriend(db: DatabaseSync, userId: number, otherId: number) {
  db.prepare('DELETE FROM friendships WHERE low_id = ? AND high_id = ?').run(...pair(userId, otherId));
}

export function setBlocked(db: DatabaseSync, userId: number, otherId: number, blocked: boolean) {
  if (otherId === userId || !db.prepare('SELECT 1 FROM users WHERE id = ?').get(otherId)) throw new HttpError(404, 'Pessoa não encontrada.');
  tx(db, () => {
    if (!blocked) return void db.prepare('DELETE FROM blocks WHERE user_id = ? AND blocked_id = ?').run(userId, otherId);
    db.prepare('INSERT OR IGNORE INTO blocks VALUES (?, ?)').run(userId, otherId);
    removeFriend(db, userId, otherId);
  });
}

function mayTalk(db: DatabaseSync, userId: number, otherId: number): boolean {
  if (isBlocked(db, userId, otherId)) return false;
  if (friendship(db, userId, otherId)?.accepted) return true;
  return Boolean(
    db.prepare(
      `SELECT 1 FROM members a JOIN members b ON b.space_id = a.space_id JOIN spaces s ON s.id = a.space_id
       WHERE a.user_id = ? AND b.user_id = ? AND s.direct = 0 AND NOT EXISTS (SELECT 1 FROM bots WHERE user_id = b.user_id)`,
    ).get(userId, otherId),
  );
}

/** Uma pessoa abre (ou reabre) a conversa a dois; duas ou mais criam um grupo, só com amigos. */
export function openDirect(db: DatabaseSync, userId: number, body: Body): number {
  const ids = Array.isArray(body.userIds) ? [...new Set(body.userIds)] : [];
  if (ids.length === 0 || ids.some((id) => !Number.isSafeInteger(id) || id === userId)) throw new HttpError(400, 'Escolha com quem conversar.');
  if (ids.length >= MAX_GROUP) throw new HttpError(400, `Um grupo tem até ${MAX_GROUP} pessoas.`);
  const others = ids as number[];
  const group = others.length > 1;
  const key = group ? null : pair(userId, others[0]).join(':');
  const existing = key && (db.prepare('SELECT id FROM spaces WHERE pair_key = ?').get(key) as { id: number } | undefined);
  if (existing) return existing.id;
  for (const id of others) {
    if (group ? !friendship(db, userId, id)?.accepted : !mayTalk(db, userId, id)) {
      throw new HttpError(403, group ? 'Só amigos podem entrar no grupo.' : 'Você só pode chamar amigos ou pessoas dos seus servidores.');
    }
  }
  const name = group && body.name ? text(body.name, 'nome do grupo', 60) : '';
  return tx(db, () => {
    const now = Date.now();
    const { id } = db
      .prepare('INSERT INTO spaces (name, owner_id, created_at, direct, pair_key) VALUES (?, ?, ?, 1, ?) RETURNING id')
      .get(name, userId, now, key) as { id: number };
    const join = db.prepare('INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)');
    for (const member of [userId, ...others]) join.run(id, member, now);
    db.prepare("INSERT INTO channels (space_id, kind, name, position) VALUES (?, 'text', 'conversa', 0)").run(id);
    return id;
  });
}

export function listDirect(db: DatabaseSync, userId: number): Direct[] {
  const rows = db
    .prepare(
      `SELECT s.id, s.name, s.pair_key, c.id AS channel_id,
         COALESCE((SELECT MAX(m.created_at) FROM messages m WHERE m.channel_id = c.id), s.created_at) AS last_at
       FROM spaces s JOIN members mb ON mb.space_id = s.id AND mb.user_id = ? JOIN channels c ON c.space_id = s.id
       WHERE s.direct = 1 ORDER BY last_at DESC`,
    )
    .all(userId) as { id: number; name: string; pair_key: string | null; channel_id: number; last_at: number }[];
  const members = db.prepare(`SELECT ${PERSON} FROM members m JOIN users u ON u.id = m.user_id WHERE m.space_id = ? ORDER BY u.display_name COLLATE NOCASE`);
  return rows.map((row) => ({
    id: row.id,
    name: row.name || null,
    group: row.pair_key === null,
    channel_id: row.channel_id,
    perms: channelPerms(db, userId, row.channel_id),
    unread: unreadChannels(db, userId, row.id).has(row.channel_id),
    last_at: row.last_at,
    members: members.all(row.id) as Person[],
  }));
}

function requireGroup(db: DatabaseSync, userId: number, spaceId: number) {
  const group = db
    .prepare(
      `SELECT s.owner_id FROM spaces s JOIN members m ON m.space_id = s.id
       WHERE s.id = ? AND m.user_id = ? AND s.direct = 1 AND s.pair_key IS NULL`,
    )
    .get(spaceId, userId) as { owner_id: number } | undefined;
  if (!group) throw new HttpError(404, 'Grupo não encontrado.');
  return group;
}

export function renameGroup(db: DatabaseSync, userId: number, spaceId: number, body: Body) {
  requireGroup(db, userId, spaceId);
  db.prepare('UPDATE spaces SET name = ? WHERE id = ?').run(text(body.name, 'nome do grupo', 60), spaceId);
}

export function addToGroup(db: DatabaseSync, userId: number, spaceId: number, otherId: number) {
  requireGroup(db, userId, spaceId);
  if (!friendship(db, userId, otherId)?.accepted) throw new HttpError(403, 'Só amigos podem entrar no grupo.');
  const { n } = db.prepare('SELECT COUNT(*) AS n FROM members WHERE space_id = ?').get(spaceId) as { n: number };
  if (n >= MAX_GROUP) throw new HttpError(400, `Um grupo tem até ${MAX_GROUP} pessoas.`);
  db.prepare('INSERT OR IGNORE INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)').run(spaceId, otherId, Date.now());
}

/** O grupo passa para quem está há mais tempo; vazio, é apagado. */
export function leaveGroup(db: DatabaseSync, userId: number, spaceId: number) {
  const { owner_id: owner } = requireGroup(db, userId, spaceId);
  tx(db, () => {
    db.prepare('DELETE FROM members WHERE space_id = ? AND user_id = ?').run(spaceId, userId);
    const next = db.prepare('SELECT user_id FROM members WHERE space_id = ? ORDER BY joined_at, rowid LIMIT 1').get(spaceId) as { user_id: number } | undefined;
    if (!next) db.prepare('DELETE FROM spaces WHERE id = ?').run(spaceId);
    else if (owner === userId) db.prepare('UPDATE spaces SET owner_id = ? WHERE id = ?').run(next.user_id, spaceId);
  });
}
