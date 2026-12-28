import type { DatabaseSync } from 'node:sqlite';

export const P = {
  VIEW: 1,
  SEND: 2,
  MANAGE_MESSAGES: 4,
  MANAGE_CHANNELS: 8,
  MANAGE_ROLES: 16,
  INVITE: 32,
  KICK: 64,
  BAN: 128,
  TIMEOUT: 256,
  CONNECT: 512,
  SPEAK: 1024,
  ADMIN: 2048,
} as const;

export const ALL = Object.values(P).reduce((sum, bit) => sum | bit, 0);
export const DEFAULT_PERMS = P.VIEW | P.SEND | P.INVITE | P.CONNECT | P.SPEAK;

const DIRECT_PERMS = P.VIEW | P.SEND | P.CONNECT | P.SPEAK;

type Role = { id: number; perms: number; everyone: number };
type Override = { target: 'role' | 'user'; target_id: number; allow: number; deny: number };

function memberRoles(db: DatabaseSync, userId: number, spaceId: number): Role[] {
  return db
    .prepare(
      `SELECT r.id, r.perms, r.everyone FROM roles r
       WHERE r.space_id = ? AND (r.everyone = 1 OR EXISTS (
         SELECT 1 FROM member_roles mr WHERE mr.role_id = r.id AND mr.user_id = ?))`,
    )
    .all(spaceId, userId) as Role[];
}

/** Até quando a pessoa está em silêncio no servidor, ou null. Não vale para o dono. */
export function mutedUntil(db: DatabaseSync, userId: number, spaceId: number): number | null {
  const row = db
    .prepare('SELECT m.muted_until FROM members m JOIN spaces s ON s.id = m.space_id WHERE m.space_id = ? AND m.user_id = ? AND s.owner_id <> m.user_id AND m.muted_until > ?')
    .get(spaceId, userId, Date.now()) as { muted_until: number } | undefined;
  return row?.muted_until ?? null;
}

export function spacePerms(db: DatabaseSync, userId: number, spaceId: number): number {
  const space = db
    .prepare(
      `SELECT s.owner_id, s.direct, s.pair_key FROM spaces s JOIN members m ON m.space_id = s.id
       WHERE s.id = ? AND m.user_id = ?`,
    )
    .get(spaceId, userId) as { owner_id: number; direct: number; pair_key: string | null } | undefined;
  if (!space) return 0;
  if (space.direct) {
    // Numa conversa a dois, bloqueio de qualquer lado deixa só o histórico. Em grupo não há dono com poderes.
    const [low, high] = (space.pair_key ?? '0:0').split(':').map(Number);
    const blocked = db
      .prepare('SELECT 1 FROM blocks WHERE (user_id = ?1 AND blocked_id = ?2) OR (user_id = ?2 AND blocked_id = ?1)')
      .get(low, high);
    return blocked ? P.VIEW : DIRECT_PERMS;
  }
  if (space.owner_id === userId) return ALL;
  const perms = memberRoles(db, userId, spaceId).reduce((sum, role) => sum | role.perms, 0);
  if (mutedUntil(db, userId, spaceId)) return perms & P.ADMIN ? P.VIEW : perms & P.VIEW;
  return perms & P.ADMIN ? ALL : perms;
}

const isMember = (db: DatabaseSync, userId: number, spaceId: number) =>
  Boolean(db.prepare('SELECT 1 FROM members WHERE space_id = ? AND user_id = ?').get(spaceId, userId));

export function channelPerms(db: DatabaseSync, userId: number, channelId: number): number {
  const channel = db.prepare('SELECT space_id FROM channels WHERE id = ?').get(channelId) as
    | { space_id: number }
    | undefined;
  if (!channel) return 0;
  let perms = spacePerms(db, userId, channel.space_id);
  // Sem "ver" no servidor, uma exceção do canal ainda pode liberar; quem não é membro para aqui.
  if (perms & P.ADMIN || !isMember(db, userId, channel.space_id)) return perms;

  const roles = memberRoles(db, userId, channel.space_id);
  const everyoneId = roles.find((role) => role.everyone)?.id;
  const roleIds = new Set(roles.map((role) => role.id));
  const overrides = db
    .prepare('SELECT target, target_id, allow, deny FROM overrides WHERE channel_id = ?')
    .all(channelId) as Override[];

  const levels = [
    overrides.filter((o) => o.target === 'role' && o.target_id === everyoneId),
    overrides.filter((o) => o.target === 'role' && o.target_id !== everyoneId && roleIds.has(o.target_id)),
    overrides.filter((o) => o.target === 'user' && o.target_id === userId),
  ];
  for (const level of levels) {
    const deny = level.reduce((sum, o) => sum | o.deny, 0);
    const allow = level.reduce((sum, o) => sum | o.allow, 0);
    perms = (perms & ~deny) | allow;
  }
  if (mutedUntil(db, userId, channel.space_id)) perms &= P.VIEW;
  return perms & P.VIEW ? perms : 0;
}

export function canInSpace(db: DatabaseSync, userId: number, spaceId: number, perm: number): boolean {
  return (spacePerms(db, userId, spaceId) & perm) === perm;
}

export function can(db: DatabaseSync, userId: number, channelId: number, perm: number): boolean {
  return (channelPerms(db, userId, channelId) & perm) === perm;
}
