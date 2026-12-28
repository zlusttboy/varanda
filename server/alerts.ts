import type { DatabaseSync } from 'node:sqlite';
import { generateVAPIDKeys, sendNotification } from 'web-push';
import { HttpError, text } from './errors.ts';
import { requireChannel } from './manage.ts';
import type { Message } from './messages.ts';
import { can, P } from './permissions.ts';
import { requireMember } from './spaces.ts';

type Body = Record<string, unknown>;
export type Level = 'all' | 'mentions' | 'none';
// Só os serviços de aviso dos navegadores: sem isso, uma conta poderia mandar este servidor chamar qualquer endereço.
const SERVICES = /^(fcm\.googleapis\.com|([\w-]+\.)*(push\.services\.mozilla\.com|push\.apple\.com|notify\.windows\.com))$/;
const MAX_DEVICES = 10;

/** `level` null volta ao padrão: o canal segue o servidor, e o servidor avisa tudo. */
export function setAlert(db: DatabaseSync, userId: number, body: Body) {
  const { target, level } = body;
  const id = Number.isSafeInteger(body.targetId) ? (body.targetId as number) : 0;
  if (target === 'space') requireMember(db, userId, id);
  else if (target === 'channel') requireChannel(db, userId, id);
  else throw new HttpError(400, 'Escolha um canal ou servidor.');
  if (level === null) db.prepare('DELETE FROM alerts WHERE user_id = ? AND target = ? AND target_id = ?').run(userId, target, id);
  else if (level === 'all' || level === 'mentions' || level === 'none') db.prepare('INSERT OR REPLACE INTO alerts VALUES (?, ?, ?, ?)').run(userId, target, id, level);
  else throw new HttpError(400, 'Escolha quais avisos quer receber.');
}

/** Quem deve ser avisado de uma mensagem nova. Em tópico, só quem foi chamado. */
export function alertedBy(db: DatabaseSync, message: Message): number[] {
  const members = db
    .prepare(
      `SELECT m.user_id AS id, COALESCE(c.level, s.level, 'all') AS level FROM members m JOIN users u ON u.id = m.user_id
       LEFT JOIN alerts c ON c.user_id = m.user_id AND c.target = 'channel' AND c.target_id = ?
       LEFT JOIN alerts s ON s.user_id = m.user_id AND s.target = 'space' AND s.target_id = m.space_id
       WHERE m.space_id = ? AND m.user_id <> ? AND u.mode <> 'dnd'`,
    )
    .all(message.channel_id, message.space_id, message.author_id) as { id: number; level: Level }[];
  return members
    .filter(({ id, level }) => (level === 'all' && message.thread_id === null) || (level !== 'none' && message.mentions.includes(id)))
    .map(({ id }) => id)
    .filter((id) => can(db, id, message.channel_id, P.VIEW));
}

/** Presa à sessão: sair da conta ou trocar a senha também encerra os avisos daquele aparelho. */
export function subscribe(db: DatabaseSync, userId: number, session: string, body: Body) {
  const keys = (body.keys ?? {}) as Body;
  const endpoint = text(body.endpoint, 'endereço de aviso', 1000);
  const url = URL.canParse(endpoint) ? new URL(endpoint) : null;
  if (url?.protocol !== 'https:' || url.port || !SERVICES.test(url.hostname)) throw new HttpError(400, 'Este navegador usa um serviço de avisos que o Varanda não conhece.');
  db.prepare('INSERT OR REPLACE INTO push (endpoint, user_id, session, p256dh, auth) VALUES (?, ?, ?, ?, ?)').run(endpoint, userId, session, text(keys.p256dh, 'chave', 200), text(keys.auth, 'chave', 100));
  db.prepare('DELETE FROM push WHERE user_id = ?1 AND rowid NOT IN (SELECT rowid FROM push WHERE user_id = ?1 ORDER BY rowid DESC LIMIT ?2)').run(userId, MAX_DEVICES);
}
export const unsubscribe = (db: DatabaseSync, userId: number, body: Body) =>
  void db.prepare('DELETE FROM push WHERE user_id = ? AND endpoint = ?').run(userId, String(body.endpoint ?? ''));

/** Chaves que identificam este Varanda para os serviços de aviso. Criadas uma vez e guardadas no banco. */
function vapid(db: DatabaseSync): { publicKey: string; privateKey: string } {
  const saved = db.prepare("SELECT value FROM settings WHERE key = 'vapid'").get() as { value: string } | undefined;
  if (saved) return JSON.parse(saved.value);
  const keys = generateVAPIDKeys();
  db.prepare("INSERT INTO settings VALUES ('vapid', ?)").run(JSON.stringify(keys));
  return keys;
}
export const pushKey = (db: DatabaseSync) => vapid(db).publicKey;

export async function pushMessage(db: DatabaseSync, origin: string, message: Message) {
  const people = alertedBy(db, message);
  const devices = db.prepare('SELECT p.endpoint, p.p256dh, p.auth FROM push p JOIN sessions s ON s.token_hash = p.session WHERE s.expires_at > ? AND p.user_id IN (SELECT value FROM json_each(?))').all(Date.now(), JSON.stringify(people)) as { endpoint: string; p256dh: string; auth: string }[];
  if (devices.length === 0) return;
  const place = db.prepare('SELECT s.name AS space, s.direct, c.name AS channel FROM channels c JOIN spaces s ON s.id = c.space_id WHERE c.id = ?').get(message.channel_id) as { space: string; direct: number; channel: string };
  const payload = JSON.stringify({
    title: place.direct ? message.author_name + (place.space && ` em ${place.space}`) : `${message.author_name} em ${place.channel}, ${place.space}`,
    body: (message.body || 'Enviou um arquivo').slice(0, 300),
    channel: message.channel_id,
    path: `/abrir/${message.space_id}/${message.channel_id}/${message.id}`,
  });
  const { publicKey, privateKey } = vapid(db);
  const options = { vapidDetails: { subject: origin.startsWith('https:') ? origin : 'https://localhost', publicKey, privateKey }, TTL: 24 * 60 * 60, timeout: 10_000 };
  await Promise.all(devices.map(({ endpoint, p256dh, auth }) =>
    sendNotification({ endpoint, keys: { p256dh, auth } }, payload, options).catch((error: { statusCode?: number; message: string }) => {
      // O aparelho cancelou os avisos.
      if ((error.statusCode === 404 || error.statusCode === 410) && db.isOpen) db.prepare('DELETE FROM push WHERE endpoint = ?').run(endpoint);
      else console.error(`Aviso não entregue: ${error.statusCode ?? error.message}`);
    })));
}
