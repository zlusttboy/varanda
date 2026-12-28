import { createHash, randomBytes } from 'node:crypto';
import type { DatabaseSync } from 'node:sqlite';
import { audit } from './audit.ts';
import { tx } from './db.ts';
import { HttpError, text } from './errors.ts';
import { rank, requireMemberTarget, requirePerm, requireServer } from './manage.ts';
import { canInSpace, P } from './permissions.ts';

type Body = Record<string, unknown>;
const MAX_MUTE = 28 * 24 * 60;
const nameOf = (db: DatabaseSync, id: number) => {
  const user = db.prepare('SELECT display_name, username FROM users WHERE id = ?').get(id) as { display_name: string; username: string };
  return `${user.display_name} (${user.username})`;
};

/** Pessoa do servidor, com cargo abaixo do de quem age. */
function requireBelow(db: DatabaseSync, userId: number, spaceId: number, targetId: number, perm: number) {
  requireServer(db, userId, spaceId);
  requirePerm(db, userId, spaceId, perm);
  requireMemberTarget(db, targetId, spaceId);
  if (targetId === userId || rank(db, targetId, spaceId) >= rank(db, userId, spaceId)) {
    throw new HttpError(403, 'Essa pessoa está no mesmo nível ou acima de você.');
  }
}
const removeMember = (db: DatabaseSync, spaceId: number, userId: number) => {
  db.prepare('DELETE FROM members WHERE space_id = ? AND user_id = ?').run(spaceId, userId);
  db.prepare('DELETE FROM bots WHERE space_id = ? AND user_id = ?').run(spaceId, userId);
  // Senão a pessoa voltaria, ou criaria outra conta, por um convite que ela mesma fez.
  db.prepare('DELETE FROM invites WHERE space_id = ? AND created_by = ?').run(spaceId, userId);
};

export function kick(db: DatabaseSync, userId: number, spaceId: number, targetId: number) {
  requireBelow(db, userId, spaceId, targetId, P.KICK);
  tx(db, () => {
    removeMember(db, spaceId, targetId);
    audit(db, spaceId, userId, `expulsou ${nameOf(db, targetId)}`);
  });
}

export function ban(db: DatabaseSync, userId: number, spaceId: number, targetId: number, body: Body) {
  requireBelow(db, userId, spaceId, targetId, P.BAN);
  const reason = body.reason ? text(body.reason, 'motivo', 200) : '';
  tx(db, () => {
    removeMember(db, spaceId, targetId);
    db.prepare('INSERT OR REPLACE INTO bans VALUES (?, ?, ?, ?)').run(spaceId, targetId, reason, Date.now());
    audit(db, spaceId, userId, `baniu ${nameOf(db, targetId)}${reason && `. Motivo: ${reason}`}`);
  });
}

export function listBans(db: DatabaseSync, userId: number, spaceId: number) {
  requirePerm(db, userId, spaceId, P.BAN);
  return db
    .prepare('SELECT u.id, u.username, u.display_name, b.reason, b.created_at FROM bans b JOIN users u ON u.id = b.user_id WHERE b.space_id = ? ORDER BY b.created_at DESC')
    .all(spaceId);
}

export function unban(db: DatabaseSync, userId: number, spaceId: number, targetId: number) {
  requirePerm(db, userId, spaceId, P.BAN);
  if (!db.prepare('DELETE FROM bans WHERE space_id = ? AND user_id = ?').run(spaceId, targetId).changes) throw new HttpError(404, 'Essa pessoa não está banida.');
  audit(db, spaceId, userId, `tirou o banimento de ${nameOf(db, targetId)}`);
}

/** `minutes` 0 encerra o silêncio. */
export function mute(db: DatabaseSync, userId: number, spaceId: number, targetId: number, body: Body) {
  requireBelow(db, userId, spaceId, targetId, P.TIMEOUT);
  const { minutes } = body;
  if (!Number.isSafeInteger(minutes) || (minutes as number) < 0 || (minutes as number) > MAX_MUTE) throw new HttpError(400, 'O silêncio pode durar até 28 dias.');
  const until = minutes === 0 ? null : Date.now() + (minutes as number) * 60_000;
  db.prepare('UPDATE members SET muted_until = ? WHERE space_id = ? AND user_id = ?').run(until, spaceId, targetId);
  audit(db, spaceId, userId, until ? `silenciou ${nameOf(db, targetId)} por ${minutes} min` : `encerrou o silêncio de ${nameOf(db, targetId)}`);
}

// Convites

/** Quem administra vê todos; os outros, só os que criaram. */
export function listInvites(db: DatabaseSync, userId: number, spaceId: number) {
  requireServer(db, userId, spaceId);
  const all = canInSpace(db, userId, spaceId, P.ADMIN) ? 1 : 0;
  return db
    .prepare(
      `SELECT i.code, i.uses, i.max_uses, i.expires_at, u.display_name AS author_name FROM invites i JOIN users u ON u.id = i.created_by
       WHERE i.space_id = ? AND (? OR i.created_by = ?) AND (i.max_uses IS NULL OR i.uses < i.max_uses) AND (i.expires_at IS NULL OR i.expires_at > ?) ORDER BY i.rowid DESC`,
    )
    .all(spaceId, all, userId, Date.now());
}

export function deleteInvite(db: DatabaseSync, userId: number, code: string) {
  const invite = db.prepare('SELECT space_id, created_by FROM invites WHERE code = ?').get(code) as { space_id: number; created_by: number } | undefined;
  if (!invite || (invite.created_by !== userId && !canInSpace(db, userId, invite.space_id, P.ADMIN))) throw new HttpError(404, 'Convite não encontrado.');
  db.prepare('DELETE FROM invites WHERE code = ?').run(code);
}

// Robôs e webhooks

export const hashKey = (token: string) => createHash('sha256').update(token).digest('hex');

/** Com `channelId`, é um webhook: só publica naquele canal, pelo endereço secreto. Sem ele, um robô membro do servidor. */
export function createBot(db: DatabaseSync, userId: number, spaceId: number, body: Body): { id: number; token: string } {
  requireServer(db, userId, spaceId);
  requirePerm(db, userId, spaceId, P.ADMIN);
  const name = text(body.name, 'nome', 40);
  const channelId = body.channelId === undefined || body.channelId === null ? null : (body.channelId as number);
  if (channelId !== null) {
    const ok = Number.isSafeInteger(channelId) && db.prepare("SELECT 1 FROM channels WHERE id = ? AND space_id = ? AND kind <> 'voice'").get(channelId, spaceId);
    if (!ok) throw new HttpError(400, 'Escolha um canal de texto deste servidor.');
  }
  const token = randomBytes(32).toString('base64url');
  const slug = name.normalize('NFD').toLowerCase().replace(/[^a-z0-9]+/g, '').slice(0, 14) || 'bot';
  return tx(db, () => {
    const now = Date.now();
    const { id } = db
      .prepare("INSERT INTO users (username, display_name, password, bot, created_at) VALUES (?, ?, '', 1, ?) RETURNING id")
      .get(`${slug}_${randomBytes(3).toString('hex')}`, name, now) as { id: number };
    db.prepare('INSERT INTO bots VALUES (?, ?, ?, ?)').run(id, spaceId, channelId, hashKey(token));
    if (channelId === null) db.prepare('INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)').run(spaceId, id, now);
    audit(db, spaceId, userId, `criou o ${channelId === null ? 'robô' : 'webhook'} ${name}`);
    return { id, token };
  });
}

export function listBots(db: DatabaseSync, userId: number, spaceId: number) {
  requirePerm(db, userId, spaceId, P.ADMIN);
  return db.prepare('SELECT u.id, u.display_name, b.channel_id FROM bots b JOIN users u ON u.id = b.user_id WHERE b.space_id = ? ORDER BY u.id').all(spaceId);
}

/** As mensagens antigas ficam; o acesso acaba na hora. */
export function deleteBot(db: DatabaseSync, userId: number, spaceId: number, botId: number) {
  requirePerm(db, userId, spaceId, P.ADMIN);
  if (!db.prepare('SELECT 1 FROM bots WHERE user_id = ? AND space_id = ?').get(botId, spaceId)) throw new HttpError(404, 'Robô não encontrado.');
  tx(db, () => {
    removeMember(db, spaceId, botId);
    audit(db, spaceId, userId, `apagou o robô ${nameOf(db, botId)}`);
  });
}

export function webhookFor(db: DatabaseSync, token: string): { user_id: number; channel_id: number } {
  const hook = db.prepare('SELECT user_id, channel_id FROM bots WHERE token_hash = ? AND channel_id IS NOT NULL').get(hashKey(token)) as { user_id: number; channel_id: number } | undefined;
  if (!hook) throw new HttpError(404, 'Webhook não encontrado.');
  return hook;
}
