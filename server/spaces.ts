import { randomBytes } from 'node:crypto';
import type { DatabaseSync } from 'node:sqlite';
import type { Level } from './alerts.ts';
import { PERSON, VALID_INVITE } from './auth.ts';
import { tx } from './db.ts';
import { HttpError, optionalCount, text } from './errors.ts';
import { unreadChannels, unseenMentions } from './messages.ts';
import { canInSpace, channelPerms, DEFAULT_PERMS, P, spacePerms } from './permissions.ts';

export type Space = { id: number; name: string; owner_id: number; icon: string | null };
export type SpaceSummary = Space & { unread: boolean; mentions: number };
export type Emoji = { id: number; name: string; image: string };
export type Channel = {
  id: number;
  space_id: number;
  category_id: number | null;
  kind: 'text' | 'news' | 'voice';
  name: string;
  position: number;
};

export function createSpace(db: DatabaseSync, ownerId: number, body: Record<string, unknown>): Space {
  const name = text(body.name, 'nome do servidor', 60);
  return tx(db, () => {
    const now = Date.now();
    const space = db
      .prepare('INSERT INTO spaces (name, owner_id, created_at) VALUES (?, ?, ?) RETURNING id, name, owner_id, icon')
      .get(name, ownerId, now) as Space;
    db.prepare('INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)').run(space.id, ownerId, now);
    db.prepare('INSERT INTO roles (space_id, name, position, perms, everyone) VALUES (?, ?, 0, ?, 1)').run(
      space.id,
      'Todos',
      DEFAULT_PERMS,
    );
    const channel = db.prepare('INSERT INTO channels (space_id, kind, name, position) VALUES (?, ?, ?, ?)');
    channel.run(space.id, 'text', 'geral', 0);
    channel.run(space.id, 'voice', 'Sala', 1);
    return space;
  });
}

export function listSpaces(db: DatabaseSync, userId: number): SpaceSummary[] {
  const spaces = db
    .prepare(
      `SELECT s.id, s.name, s.owner_id, s.icon FROM spaces s JOIN members m ON m.space_id = s.id
       WHERE m.user_id = ? AND s.direct = 0 ORDER BY m.joined_at, s.id`,
    )
    .all(userId) as Space[];
  return spaces.map((space) => {
    const visible = (id: number) => Boolean(channelPerms(db, userId, id) & P.VIEW);
    const mentions = [...unseenMentions(db, userId, space.id)].filter(([id]) => visible(id));
    return {
      ...space,
      unread: [...unreadChannels(db, userId, space.id)].some(visible),
      mentions: mentions.reduce((sum, [, count]) => sum + count, 0),
    };
  });
}

/** Quem não é membro recebe 404, para não revelar que o servidor existe. */
export function requireMember(db: DatabaseSync, userId: number, spaceId: number): void {
  if (!db.prepare('SELECT 1 FROM members WHERE space_id = ? AND user_id = ?').get(spaceId, userId)) {
    throw new HttpError(404, 'Servidor não encontrado.');
  }
}

export function getSpace(db: DatabaseSync, userId: number, spaceId: number) {
  requireMember(db, userId, spaceId);
  const channels = db
    .prepare('SELECT * FROM channels WHERE space_id = ? ORDER BY position, id')
    .all(spaceId) as Channel[];
  const unread = unreadChannels(db, userId, spaceId);
  const mentions = unseenMentions(db, userId, spaceId);
  const levels = db.prepare('SELECT target, target_id, level FROM alerts WHERE user_id = ?').all(userId) as { target: string; target_id: number; level: Level }[];
  const level = (target: string, id: number) => levels.find((row) => row.target === target && row.target_id === id)?.level ?? null;
  return {
    alert: level('space', spaceId),
    space: db.prepare('SELECT id, name, owner_id, icon FROM spaces WHERE id = ?').get(spaceId) as Space,
    perms: spacePerms(db, userId, spaceId),
    categories: db.prepare('SELECT * FROM categories WHERE space_id = ? ORDER BY position, id').all(spaceId),
    channels: channels
      .map((channel) => ({ ...channel, unread: unread.has(channel.id), mentions: mentions.get(channel.id) ?? 0, alert: level('channel', channel.id), perms: channelPerms(db, userId, channel.id) }))
      .filter((channel) => channel.perms & P.VIEW),
    roles: db.prepare('SELECT * FROM roles WHERE space_id = ? ORDER BY position DESC, id').all(spaceId),
    members: db
      .prepare(
        `SELECT ${PERSON}, m.muted_until FROM members m JOIN users u ON u.id = m.user_id
         WHERE m.space_id = ? ORDER BY u.display_name COLLATE NOCASE`,
      )
      .all(spaceId),
    emojis: db.prepare('SELECT id, name, image FROM emojis WHERE space_id = ? ORDER BY name').all(spaceId) as Emoji[],
    memberRoles: db.prepare('SELECT role_id, user_id FROM member_roles WHERE space_id = ?').all(spaceId),
  };
}

export function createInvite(db: DatabaseSync, userId: number, spaceId: number, body: Record<string, unknown>) {
  requireMember(db, userId, spaceId);
  if (!canInSpace(db, userId, spaceId, P.INVITE)) {
    throw new HttpError(403, 'Você não tem permissão para convidar pessoas.');
  }
  const maxUses = optionalCount(body.maxUses, 'limite de usos');
  const seconds = optionalCount(body.expiresIn, 'validade');
  const code = randomBytes(9).toString('base64url');
  db.prepare('INSERT INTO invites (code, space_id, created_by, max_uses, expires_at) VALUES (?, ?, ?, ?, ?)').run(
    code,
    spaceId,
    userId,
    maxUses,
    seconds === null ? null : Date.now() + seconds * 1000,
  );
  return { code };
}

export function acceptInvite(db: DatabaseSync, userId: number, body: Record<string, unknown>): number {
  const code = typeof body.code === 'string' ? body.code : '';
  return tx(db, () => {
    const now = Date.now();
    const invite = db.prepare(`SELECT space_id FROM invites WHERE code = ? AND ${VALID_INVITE}`).get(code, now) as
      | { space_id: number }
      | undefined;
    if (invite && db.prepare('SELECT 1 FROM bans WHERE space_id = ? AND user_id = ?').get(invite.space_id, userId)) {
      throw new HttpError(403, 'Você não pode entrar neste servidor.');
    }
    if (!invite) throw new HttpError(404, 'Este convite não vale mais. Peça outro a quem convidou você.');
    const joined = db
      .prepare('INSERT OR IGNORE INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)')
      .run(invite.space_id, userId, now);
    // Quem já é membro não gasta o convite.
    if (joined.changes) db.prepare('UPDATE invites SET uses = uses + 1 WHERE code = ?').run(code);
    return invite.space_id;
  });
}
