import { createHash, randomBytes, scrypt, timingSafeEqual } from 'node:crypto';
import type { DatabaseSync } from 'node:sqlite';
import { promisify } from 'node:util';
import { tx } from './db.ts';
import { HttpError, text } from './errors.ts';

export type Mode = 'online' | 'away' | 'dnd' | 'invisible';
export type Person = { id: number; username: string; display_name: string; avatar: string | null; bio: string; status_text: string; bot: number };
export type User = Person & { admin: number; mode: Mode };
/** O que qualquer contato pode ver. O modo fica de fora para não revelar quem está invisível. */
export const PERSON = 'u.id, u.username, u.display_name, u.avatar, u.bio, u.status_text, u.bot';
const USER = `${PERSON}, u.admin, u.mode`;
const MODES: unknown[] = ['online', 'away', 'dnd', 'invisible'];
const RESET_MS = 24 * 60 * 60 * 1000;

const userById = (db: DatabaseSync, id: number) => db.prepare(`SELECT ${USER} FROM users u WHERE u.id = ?`).get(id) as User;

const COOKIE = 'varanda_sid';
const SESSION_MS = 30 * 24 * 60 * 60 * 1000;
const WINDOW_MS = 10 * 60 * 1000;
const MAX_ATTEMPTS = 10;

const derive = promisify(scrypt) as (password: string, salt: Buffer, length: number) => Promise<Buffer>;
const hashToken = (token: string) => createHash('sha256').update(token).digest('hex');

async function hashPassword(password: string): Promise<string> {
  const salt = randomBytes(16);
  return `${salt.toString('hex')}:${(await derive(password, salt, 64)).toString('hex')}`;
}

async function checkPassword(password: string, stored: string): Promise<boolean> {
  const [salt, hash] = stored.split(':');
  return timingSafeEqual(await derive(password, Buffer.from(salt, 'hex'), 64), Buffer.from(hash, 'hex'));
}

// Conferido quando o usuário não existe, para o tempo de resposta não revelar isso.
const dummyPassword = hashPassword(randomBytes(16).toString('hex'));

function requireStrong(password: string) {
  if (password.length < 8) throw new HttpError(400, 'A senha precisa ter pelo menos 8 caracteres.');
}

function credentials(body: Record<string, unknown>) {
  const username = text(body.username, 'usuário', 24).toLowerCase();
  const password = typeof body.password === 'string' ? body.password : '';
  if (password.length > 200) throw new HttpError(400, 'A senha aceita até 200 caracteres.');
  return { username, password };
}

export const VALID_INVITE = '(max_uses IS NULL OR uses < max_uses) AND (expires_at IS NULL OR expires_at > ?)';

export async function register(db: DatabaseSync, body: Record<string, unknown>): Promise<User> {
  const { username, password } = credentials(body);
  if (!/^[a-z0-9_.]{3,24}$/.test(username)) {
    throw new HttpError(400, 'O usuário precisa ter de 3 a 24 letras sem acento, números, ponto ou _.');
  }
  requireStrong(password);
  const displayName = body.displayName ? text(body.displayName, 'nome', 40) : username;
  const invite = typeof body.invite === 'string' ? body.invite : '';

  const isFirst = () => !db.prepare('SELECT 1 FROM users LIMIT 1').get();
  const refuse = () => new HttpError(403, 'Este convite não vale mais. Peça outro a quem convidou você.');
  // Confere antes de calcular a senha, que é caro; a decisão final fica na transação.
  if (!isFirst() && !db.prepare(`SELECT 1 FROM invites WHERE code = ? AND ${VALID_INVITE}`).get(invite, Date.now())) {
    throw refuse();
  }
  const hash = await hashPassword(password);

  return tx(db, () => {
    const now = Date.now();
    const first = isFirst();
    const used = db
      .prepare(`UPDATE invites SET uses = uses + 1 WHERE code = ? AND ${VALID_INVITE} RETURNING space_id`)
      .get(invite, now) as { space_id: number } | undefined;
    if (!first && !used) throw refuse();
    if (db.prepare('SELECT 1 FROM users WHERE username = ?').get(username)) {
      throw new HttpError(409, 'Esse usuário já existe. Escolha outro.');
    }
    const { id } = db
      .prepare('INSERT INTO users (username, display_name, password, admin, created_at) VALUES (?, ?, ?, ?, ?) RETURNING id')
      .get(username, displayName, hash, first ? 1 : 0, now) as { id: number };
    const user = userById(db, id);
    if (used) {
      db.prepare('INSERT INTO members (space_id, user_id, joined_at) VALUES (?, ?, ?)').run(used.space_id, user.id, now);
    }
    return user;
  });
}

export function createLogin(db: DatabaseSync) {
  // shortcut: contagem em memória, zera ao reiniciar; levar ao banco se houver mais de um processo.
  const attempts = new Map<string, { count: number; until: number }>();

  return async (body: Record<string, unknown>, ip: string): Promise<User> => {
    const { username, password } = credentials(body);
    const now = Date.now();
    for (const [key, entry] of attempts) if (entry.until <= now) attempts.delete(key);
    const key = `${ip} ${username}`;
    const entry = attempts.get(key) ?? { count: 0, until: now + WINDOW_MS };
    if (entry.count >= MAX_ATTEMPTS) {
      throw new HttpError(429, 'Muitas tentativas. Espere 10 minutos e tente de novo.');
    }
    // Conta antes de conferir a senha, para tentativas simultâneas não passarem do limite.
    entry.count++;
    attempts.set(key, entry);

    const row = db.prepare('SELECT id, password FROM users WHERE username = ? AND bot = 0').get(username) as
      | { id: number; password: string }
      | undefined;
    const ok = await checkPassword(password, row?.password ?? (await dummyPassword));
    if (!row || !ok) throw new HttpError(401, 'Usuário ou senha incorretos.');
    attempts.delete(key);
    return userById(db, row.id);
  };
}

function tokenFrom(header: string | undefined): string | undefined {
  return header
    ?.split(';')
    .map((part) => part.trim())
    .find((part) => part.startsWith(`${COOKIE}=`))
    ?.slice(COOKIE.length + 1);
}

/** Identifica a sessão sem expor o token. */
export function sessionKey(header: string | undefined): string | null {
  const token = tokenFrom(header);
  return token ? hashToken(token) : null;
}

const cookie = (value: string, seconds: number, secure: boolean) =>
  `${COOKIE}=${value}; HttpOnly; SameSite=Strict; Path=/; Max-Age=${seconds}${secure ? '; Secure' : ''}`;

export function startSession(db: DatabaseSync, userId: number, secure: boolean): string {
  const token = randomBytes(32).toString('base64url');
  const now = Date.now();
  db.prepare('DELETE FROM sessions WHERE expires_at <= ?').run(now);
  db.prepare('INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?, ?, ?)').run(
    hashToken(token),
    userId,
    now + SESSION_MS,
  );
  return cookie(token, SESSION_MS / 1000, secure);
}

export function endSession(db: DatabaseSync, header: string | undefined, secure: boolean): string {
  const key = sessionKey(header);
  if (key) db.prepare('DELETE FROM sessions WHERE token_hash = ?').run(key);
  return cookie('', 0, secure);
}

export type Credentials = { cookie?: string; authorization?: string };

/** Pessoa pelo cookie da sessão, ou robô por `Authorization: Bot <token>`. */
export function userFrom(db: DatabaseSync, { cookie: header, authorization }: Credentials): User | null {
  const key = /^Bot ([\w-]{43})$/.exec(authorization ?? '')?.[1];
  const row = key
    ? db.prepare(`SELECT ${USER} FROM bots b JOIN users u ON u.id = b.user_id WHERE b.token_hash = ? AND b.channel_id IS NULL`).get(hashToken(key))
    : db.prepare(`SELECT ${USER} FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ? AND s.expires_at > ?`)
        .get(sessionKey(header), Date.now());
  return (row as User | undefined) ?? null;
}

/** Campos ausentes ficam como estão. */
export function updateProfile(db: DatabaseSync, user: User, body: Record<string, unknown>): User {
  const optional = (value: unknown, field: string, max: number) => (value === '' ? '' : text(value, field, max));
  const next = {
    name: body.displayName === undefined ? user.display_name : text(body.displayName, 'nome', 40),
    bio: body.bio === undefined ? user.bio : optional(body.bio, 'bio', 300),
    status: body.statusText === undefined ? user.status_text : optional(body.statusText, 'status', 80),
    mode: body.mode === undefined ? user.mode : (body.mode as Mode),
  };
  if (!MODES.includes(next.mode)) throw new HttpError(400, 'Escolha um dos modos de presença.');
  db.prepare('UPDATE users SET display_name = ?, bio = ?, status_text = ?, mode = ? WHERE id = ?').run(next.name, next.bio, next.status, next.mode, user.id);
  return userById(db, user.id);
}

/** Troca a senha e encerra todas as sessões, menos `keep`. */
async function setPassword(db: DatabaseSync, userId: number, password: string, keep: string | null) {
  const hash = await hashPassword(password);
  tx(db, () => {
    db.prepare('UPDATE users SET password = ? WHERE id = ?').run(hash, userId);
    db.prepare('DELETE FROM sessions WHERE user_id = ? AND token_hash IS NOT ?').run(userId, keep);
    db.prepare('DELETE FROM resets WHERE user_id = ?').run(userId);
  });
}

export async function changePassword(db: DatabaseSync, user: User, header: string | undefined, body: Record<string, unknown>) {
  const current = credentials({ username: user.username, password: body.current }).password;
  const { password } = credentials({ username: user.username, password: body.password });
  requireStrong(password);
  const row = db.prepare('SELECT password FROM users WHERE id = ?').get(user.id) as { password: string };
  if (!(await checkPassword(current, row.password))) throw new HttpError(403, 'A senha atual está incorreta.');
  await setPassword(db, user.id, password, sessionKey(header));
}

/** Só quem administra a instalação cria o link; ele vale um dia e um uso. */
export function createReset(db: DatabaseSync, user: User, targetId: number): { code: string } {
  if (!user.admin) throw new HttpError(403, 'Só quem administra o Varanda pode fazer isso.');
  if (userById(db, targetId)?.bot !== 0) throw new HttpError(404, 'Pessoa não encontrada.');
  const code = randomBytes(32).toString('base64url');
  db.prepare('DELETE FROM resets WHERE user_id = ? OR expires_at <= ?').run(targetId, Date.now());
  db.prepare('INSERT INTO resets VALUES (?, ?, ?)').run(hashToken(code), targetId, Date.now() + RESET_MS);
  return { code };
}

export async function resetPassword(db: DatabaseSync, body: Record<string, unknown>): Promise<number> {
  const { password } = credentials({ username: 'x', password: body.password });
  requireStrong(password);
  const row = db.prepare('DELETE FROM resets WHERE token_hash = ? AND expires_at > ? RETURNING user_id')
    .get(hashToken(String(body.code ?? '')), Date.now()) as { user_id: number } | undefined;
  if (!row) throw new HttpError(404, 'Este link não vale mais. Peça outro a quem administra o Varanda.');
  await setPassword(db, row.user_id, password, null);
  return row.user_id;
}
