import type { DatabaseSync } from 'node:sqlite';
import { audit } from './audit.ts';
import { tx } from './db.ts';
import { HttpError, text } from './errors.ts';
import { attachFiles, type FileView } from './files.ts';
import { requireChannel } from './manage.ts';
import { EVERYONE, mentionPattern, withoutCode } from './mentions.ts';
import { can, channelPerms, mutedUntil, P } from './permissions.ts';
import { requireMember } from './spaces.ts';

export type Message = MessageRow & {
  reply: { id: number; author_name: string; body: string } | null;
  reactions: { emoji: string; users: number[] }[];
  files: FileView[];
  poll: Poll | null;
  mentions: number[];
  thread: { count: number; last_at: number } | null;
};
export type Poll = { multiple: boolean; options: { id: number; label: string; users: number[] }[] };
type MessageRow = {
  id: number;
  channel_id: number;
  space_id: number;
  author_id: number;
  author_name: string;
  author_avatar: string | null;
  author_bot: number;
  body: string;
  nonce: string | null;
  created_at: number;
  edited_at: number | null;
  reply_to: number | null;
  thread_id: number | null;
  pinned: number;
};

const PAGE = 50;
const MAX_FILES = 10;
const MAX_EMOJI = 20;
const SELECT = `SELECT m.id, m.channel_id, c.space_id, m.author_id, u.display_name AS author_name, u.avatar AS author_avatar, u.bot AS author_bot, m.body, m.nonce, m.created_at, m.edited_at, m.reply_to, m.thread_id, m.pinned
  FROM messages m JOIN users u ON u.id = m.author_id JOIN channels c ON c.id = m.channel_id`;

/** Completa as linhas com consultas para a página inteira, em vez de uma por mensagem. */
function hydrate(db: DatabaseSync, rows: MessageRow[]): Message[] {
  const list = (ids: unknown[]) => JSON.stringify(ids);
  const ids = list(rows.map((row) => row.id));
  const replies = new Map(
    (db.prepare(`${SELECT} WHERE m.id IN (SELECT value FROM json_each(?))`).all(list(rows.flatMap((r) => r.reply_to ?? []))) as MessageRow[])
      .map((r) => [r.id, { id: r.id, author_name: r.author_name, body: r.body }]),
  );
  const reactions = db
    .prepare('SELECT message_id, emoji, user_id FROM reactions WHERE message_id IN (SELECT value FROM json_each(?)) ORDER BY created_at, rowid')
    .all(ids) as { message_id: number; emoji: string; user_id: number }[];
  const files = db
    .prepare('SELECT message_id, id, name, type, size FROM files WHERE message_id IN (SELECT value FROM json_each(?)) ORDER BY rowid')
    .all(ids) as (FileView & { message_id: number })[];
  const mentions = db.prepare('SELECT message_id, user_id FROM mentions WHERE message_id IN (SELECT value FROM json_each(?))')
    .all(ids) as { message_id: number; user_id: number }[];
  const threads = db
    .prepare(
      `SELECT thread_id, COUNT(*) AS count, MAX(created_at) AS last_at FROM messages
       WHERE thread_id IN (SELECT value FROM json_each(?)) GROUP BY thread_id`,
    )
    .all(ids) as { thread_id: number; count: number; last_at: number }[];
  const options = db
    .prepare(
      `SELECT p.message_id, p.multiple, o.id, o.label,
         (SELECT json_group_array(v.user_id) FROM poll_votes v WHERE v.option_id = o.id) AS users
       FROM polls p JOIN poll_options o ON o.message_id = p.message_id
       WHERE p.message_id IN (SELECT value FROM json_each(?)) ORDER BY o.id`,
    )
    .all(ids) as { message_id: number; multiple: number; id: number; label: string; users: string }[];
  return rows.map((row) => {
    const thread = threads.find((t) => t.thread_id === row.id);
    const choices = options.filter((o) => o.message_id === row.id);
    const grouped = new Map<string, number[]>();
    for (const r of reactions) {
      if (r.message_id === row.id) grouped.set(r.emoji, [...(grouped.get(r.emoji) ?? []), r.user_id]);
    }
    return {
      ...row,
      reply: (row.reply_to && replies.get(row.reply_to)) || null,
      reactions: [...grouped].map(([emoji, users]) => ({ emoji, users })),
      files: files.filter((f) => f.message_id === row.id).map(({ message_id: _, ...file }) => file),
      mentions: mentions.filter((m) => m.message_id === row.id).map((m) => m.user_id),
      thread: thread ? { count: thread.count, last_at: thread.last_at } : null,
      poll: choices.length
        ? { multiple: choices[0].multiple === 1, options: choices.map((o) => ({ id: o.id, label: o.label, users: JSON.parse(o.users) })) }
        : null,
    };
  });
}

function byId(db: DatabaseSync, id: number): Message | undefined {
  const row = db.prepare(`${SELECT} WHERE m.id = ?`).get(id) as MessageRow | undefined;
  return row && hydrate(db, [row])[0];
}
const messageText = (value: unknown) => text(value, 'mensagem', 4000);

function cursor(value: string | null): number | null {
  if (value === null) return null;
  if (!/^\d{1,15}$/.test(value)) throw new HttpError(400, 'A posição no histórico é inválida.');
  return Number(value);
}

/** Sempre em ordem crescente. `more` diz se há outra página na direção pedida. Com `thread`, traz o tópico e a mensagem que o abriu. */
export function listMessages(db: DatabaseSync, userId: number, channelId: number, query: URLSearchParams) {
  requireChannel(db, userId, channelId);
  const before = cursor(query.get('before'));
  const after = cursor(query.get('after'));
  const thread = cursor(query.get('thread'));
  const where = `m.channel_id = ? AND ${thread === null ? 'm.thread_id IS NULL AND ? IS NULL' : '? IN (m.thread_id, m.id)'}`;
  const limit = Math.min(Math.max(cursor(query.get('limit')) ?? PAGE, 1), PAGE);
  const rows = (
    after !== null
      ? db.prepare(`${SELECT} WHERE ${where} AND m.id > ? ORDER BY m.id LIMIT ?`).all(channelId, thread, after, limit + 1)
      : db
          .prepare(`${SELECT} WHERE ${where} AND m.id < ? ORDER BY m.id DESC LIMIT ?`)
          .all(channelId, thread, before ?? Number.MAX_SAFE_INTEGER, limit + 1)
  ) as MessageRow[];
  const more = rows.length > limit;
  const messages = rows.slice(0, limit);
  return { messages: hydrate(db, after !== null ? messages : messages.reverse()), more };
}

function requireVoice(db: DatabaseSync, userId: number, spaceId: number) {
  const until = mutedUntil(db, userId, spaceId);
  if (until) throw new HttpError(403, `Você está em silêncio neste servidor por mais ${Math.ceil((until - Date.now()) / 60_000)} min.`);
}

/** Reagir e votar valem também em canal de avisos, mas não em silêncio nem em conversa bloqueada. */
function requireInteract(db: DatabaseSync, userId: number, id: number): Message {
  const message = requireMessage(db, userId, id);
  requireVoice(db, userId, message.space_id);
  const { direct } = db.prepare('SELECT direct FROM spaces WHERE id = ?').get(message.space_id) as { direct: number };
  if (direct && !(channelPerms(db, userId, message.channel_id) & P.SEND)) throw new HttpError(403, 'Esta conversa não recebe novas mensagens.');
  return message;
}

export function requireSend(db: DatabaseSync, userId: number, channelId: number) {
  const channel = requireChannel(db, userId, channelId);
  if (channel.kind === 'voice') throw new HttpError(400, 'Canais de voz não recebem mensagens de texto.');
  requireVoice(db, userId, channel.space_id);
  const needed = channel.kind === 'news' ? P.MANAGE_MESSAGES : P.SEND;
  if (!can(db, userId, channelId, needed)) throw new HttpError(403, 'Você não pode escrever neste canal.');
}

/** Quem uma mensagem chama: pessoas, cargos, todos (só para quem modera) e quem está sendo respondido. */
function mentioned(db: DatabaseSync, authorId: number, channelId: number, body: string, replyTo: number | null): Set<number> {
  const { space_id: spaceId } = db.prepare('SELECT space_id FROM channels WHERE id = ?').get(channelId) as { space_id: number };
  const members = db.prepare('SELECT u.id, u.username FROM members m JOIN users u ON u.id = m.user_id WHERE m.space_id = ?').all(spaceId) as { id: number; username: string }[];
  const roles = db.prepare('SELECT id, name FROM roles WHERE space_id = ? AND everyone = 0').all(spaceId) as { id: number; name: string }[];
  const names = new Set([...withoutCode(body).matchAll(mentionPattern([...members.map((m) => m.username), ...roles.map((r) => r.name)]))].map((match) => match[1].toLowerCase()));
  const found = members.filter((m) => names.has(m.username)).map((m) => m.id);
  for (const role of roles.filter((r) => names.has(r.name.toLowerCase()))) {
    found.push(...(db.prepare('SELECT user_id FROM member_roles WHERE role_id = ?').all(role.id) as { user_id: number }[]).map((row) => row.user_id));
  }
  if (names.has(EVERYONE) && can(db, authorId, channelId, P.MANAGE_MESSAGES)) found.push(...members.map((m) => m.id));
  if (replyTo !== null) found.push((db.prepare('SELECT author_id FROM messages WHERE id = ?').get(replyTo) as { author_id: number }).author_id);
  return new Set(found.filter((id) => id !== authorId && can(db, id, channelId, P.VIEW)));
}

/** `seen`: numa edição o destaque muda, mas ninguém é avisado de novo. */
function setMentions(db: DatabaseSync, messageId: number, people: Set<number>, seen: 0 | 1) {
  db.prepare('DELETE FROM mentions WHERE message_id = ? AND user_id NOT IN (SELECT value FROM json_each(?))').run(messageId, JSON.stringify([...people]));
  const add = db.prepare('INSERT OR IGNORE INTO mentions VALUES (?, ?, ?)');
  for (const id of people) add.run(id, messageId, seen);
}

/** Menções ainda não vistas por canal, contando tópicos. */
export function unseenMentions(db: DatabaseSync, userId: number, spaceId: number): Map<number, number> {
  const rows = db
    .prepare(
      `SELECT m.channel_id AS id, COUNT(*) AS n FROM mentions x JOIN messages m ON m.id = x.message_id JOIN channels c ON c.id = m.channel_id
       WHERE x.user_id = ? AND x.seen = 0 AND c.space_id = ? GROUP BY m.channel_id`,
    )
    .all(userId, spaceId) as { id: number; n: number }[];
  return new Map(rows.map((row) => [row.id, row.n]));
}

function pollFrom(value: unknown): { options: string[]; multiple: boolean } | null {
  if (value === undefined) return null;
  const { options, multiple } = (value ?? {}) as { options?: unknown; multiple?: unknown };
  if (!Array.isArray(options) || options.length < 2 || options.length > 10) {
    throw new HttpError(400, 'Uma enquete precisa ter de 2 a 10 opções.');
  }
  const labels = options.map((option) => text(option, 'opção', 100));
  if (new Set(labels).size !== labels.length) throw new HttpError(400, 'A enquete tem opções repetidas.');
  return { options: labels, multiple: multiple === true };
}

export function sendMessage(db: DatabaseSync, userId: number, channelId: number, body: Record<string, unknown>) {
  requireSend(db, userId, channelId);
  return insertMessage(db, userId, channelId, body);
}

/** Sem conferir permissão: quem chama já conferiu, ou é um webhook preso ao canal. */
export function insertMessage(db: DatabaseSync, userId: number, channelId: number, body: Record<string, unknown>) {
  const files = body.files === undefined ? [] : body.files;
  if (!Array.isArray(files) || files.length > MAX_FILES || files.some((id) => typeof id !== 'string')) {
    throw new HttpError(400, `Uma mensagem aceita até ${MAX_FILES} arquivos.`);
  }
  // Com arquivo, o texto é opcional.
  const content = files.length > 0 && (body.body === undefined || body.body === '') ? '' : messageText(body.body);
  const nonce = body.nonce === undefined ? null : text(body.nonce, 'nonce', 64);
  const poll = pollFrom(body.poll);
  if (poll && !content) throw new HttpError(400, 'Escreva a pergunta da enquete.');
  const threadId = body.thread === undefined ? null : (body.thread as number);
  if (threadId !== null) {
    const root = Number.isSafeInteger(threadId) && byId(db, threadId);
    if (!root || root.channel_id !== channelId || root.thread_id !== null) throw new HttpError(400, 'Esse tópico não existe mais.');
  }
  const replyTo = body.replyTo === undefined ? null : body.replyTo;
  if (replyTo !== null) {
    const target = Number.isSafeInteger(replyTo) && byId(db, replyTo as number);
    if (!target || target.channel_id !== channelId || (target.thread_id !== threadId && target.id !== threadId)) throw new HttpError(400, 'A mensagem respondida não existe mais.');
  }
  const inserted = tx(db, () => {
    const row = db
      .prepare(
        `INSERT INTO messages (channel_id, author_id, body, nonce, reply_to, thread_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT DO NOTHING RETURNING id`,
      )
      .get(channelId, userId, content, nonce, replyTo as number | null, threadId, Date.now()) as { id: number } | undefined;
    if (row) attachFiles(db, userId, channelId, row.id, files as string[]);
    if (row) setMentions(db, row.id, mentioned(db, userId, channelId, content, replyTo as number | null), 0);
    if (row && poll) {
      db.prepare('INSERT INTO polls VALUES (?, ?)').run(row.id, poll.multiple ? 1 : 0);
      const add = db.prepare('INSERT INTO poll_options (message_id, label) VALUES (?, ?)');
      for (const label of poll.options) add.run(row.id, label);
    }
    return row;
  });
  const id =
    inserted?.id ??
    (db
      .prepare('SELECT id FROM messages WHERE channel_id = ? AND author_id = ? AND nonce = ?')
      .get(channelId, userId, nonce) as { id: number }).id;
  return { message: byId(db, id)!, created: Boolean(inserted) };
}

export function requireMessage(db: DatabaseSync, userId: number, id: number): Message {
  const message = byId(db, id);
  if (!message || !can(db, userId, message.channel_id, P.VIEW)) throw new HttpError(404, 'Mensagem não encontrada.');
  return message;
}

export function editMessage(db: DatabaseSync, userId: number, id: number, body: Record<string, unknown>): Message {
  const message = requireMessage(db, userId, id);
  if (message.author_id !== userId) throw new HttpError(403, 'Só quem escreveu pode editar a mensagem.');
  if (message.poll) throw new HttpError(400, 'Enquetes não podem ser editadas, porque os votos já valem para a pergunta original.');
  requireSend(db, userId, message.channel_id);
  const content = message.files.length > 0 && body.body === '' ? '' : messageText(body.body);
  tx(db, () => {
    db.prepare('UPDATE messages SET body = ?, edited_at = ? WHERE id = ?').run(content, Date.now(), id);
    setMentions(db, id, mentioned(db, userId, message.channel_id, content, message.reply_to), 1);
  });
  return byId(db, id)!;
}

export function deleteMessage(db: DatabaseSync, userId: number, id: number): Message {
  const message = requireMessage(db, userId, id);
  if (message.author_id !== userId && !can(db, userId, message.channel_id, P.MANAGE_MESSAGES)) {
    throw new HttpError(403, 'Você não pode apagar esta mensagem.');
  }
  db.prepare('DELETE FROM messages WHERE id = ?').run(id);
  if (message.author_id !== userId) audit(db, message.space_id, userId, `apagou uma mensagem de ${message.author_name}`);
  return message;
}

/** Devolve quantas menções do canal ainda faltam ver. Com `thread`, só as do tópico contam como vistas. */
export function markRead(db: DatabaseSync, userId: number, channelId: number, body: Record<string, unknown>): { mentions: number } {
  requireChannel(db, userId, channelId);
  if (!Number.isSafeInteger(body.messageId)) throw new HttpError(400, 'Informe a última mensagem lida.');
  const thread = body.thread === undefined ? null : body.thread;
  if (thread !== null && !Number.isSafeInteger(thread)) throw new HttpError(400, 'Esse tópico não existe mais.');
  db.prepare(
    `UPDATE mentions SET seen = 1 WHERE user_id = ? AND seen = 0 AND message_id IN
       (SELECT id FROM messages WHERE channel_id = ? AND id <= ? AND thread_id IS ?)`,
  ).run(userId, channelId, body.messageId as number, thread as number | null);
  // Nunca passa da última mensagem do canal nem volta atrás.
  if (thread === null) db.prepare(
    `INSERT INTO reads (user_id, channel_id, message_id)
     VALUES (?1, ?2, MIN(?3, (SELECT COALESCE(MAX(id), 0) FROM messages WHERE channel_id = ?2)))
     ON CONFLICT DO UPDATE SET message_id = MAX(message_id, excluded.message_id)`,
  ).run(userId, channelId, body.messageId as number);
  const { n } = db.prepare('SELECT COUNT(*) AS n FROM mentions x JOIN messages m ON m.id = x.message_id WHERE x.user_id = ? AND x.seen = 0 AND m.channel_id = ?')
    .get(userId, channelId) as { n: number };
  return { mentions: n };
}

/** Canais com mensagem de outra pessoa ainda não lida, contando só a partir da entrada no servidor. */
export function unreadChannels(db: DatabaseSync, userId: number, spaceId: number): Set<number> {
  const rows = db
    .prepare(
      `SELECT c.id FROM channels c JOIN members mb ON mb.space_id = c.space_id AND mb.user_id = ?1
       LEFT JOIN reads r ON r.channel_id = c.id AND r.user_id = ?1
       WHERE c.space_id = ?2 AND EXISTS (SELECT 1 FROM messages m WHERE m.channel_id = c.id
         AND m.thread_id IS NULL AND m.id > COALESCE(r.message_id, 0) AND m.author_id <> ?1 AND m.created_at >= mb.joined_at)
         AND COALESCE((SELECT level FROM alerts WHERE user_id = ?1 AND target = 'channel' AND target_id = c.id),
           (SELECT level FROM alerts WHERE user_id = ?1 AND target = 'space' AND target_id = ?2), 'all') <> 'none'`,
    )
    .all(userId, spaceId) as { id: number }[];
  return new Set(rows.map((row) => row.id));
}

export function setReaction(db: DatabaseSync, userId: number, id: number, body: Record<string, unknown>, on: boolean): Message {
  const message = requireInteract(db, userId, id);
  const { emoji } = body;
  const own = typeof emoji === 'string' && /^:(\w{2,32}):$/.exec(emoji)?.[1];
  const exists = own && db.prepare('SELECT 1 FROM emojis e JOIN channels c ON c.space_id = e.space_id WHERE c.id = ? AND e.name = ?').get(message.channel_id, own);
  // Reação com emoji próprio já apagado ainda pode ser retirada.
  if (typeof emoji !== 'string' || (on && !exists && !/^\p{RGI_Emoji}$/v.test(emoji))) throw new HttpError(400, 'Escolha um emoji válido.');
  if (on) {
    if (message.reactions.length >= MAX_EMOJI && !message.reactions.some((r) => r.emoji === emoji)) {
      throw new HttpError(400, `Uma mensagem aceita até ${MAX_EMOJI} emojis diferentes.`);
    }
    db.prepare('INSERT OR IGNORE INTO reactions VALUES (?, ?, ?, ?)').run(id, emoji, userId, Date.now());
  } else db.prepare('DELETE FROM reactions WHERE message_id = ? AND emoji = ? AND user_id = ?').run(id, emoji, userId);
  return byId(db, id)!;
}

export function setPinned(db: DatabaseSync, userId: number, id: number, pinned: boolean): Message {
  const message = requireMessage(db, userId, id);
  if (!can(db, userId, message.channel_id, P.MANAGE_MESSAGES)) throw new HttpError(403, 'Você não pode fixar mensagens neste canal.');
  db.prepare('UPDATE messages SET pinned = ? WHERE id = ?').run(pinned ? 1 : 0, id);
  return byId(db, id)!;
}

export function listPinned(db: DatabaseSync, userId: number, channelId: number): Message[] {
  requireChannel(db, userId, channelId);
  return hydrate(db, db.prepare(`${SELECT} WHERE m.channel_id = ? AND m.pinned = 1 ORDER BY m.id DESC`).all(channelId) as MessageRow[]);
}

/** Busca por começo de palavra, sem diferenciar acentos nem maiúsculas. Filtros: from, channel, has=file, mentions=me. */
export function searchMessages(db: DatabaseSync, userId: number, spaceId: number, query: URLSearchParams) {
  requireMember(db, userId, spaceId);
  const words = (query.get('q') ?? '').slice(0, 200).match(/[\p{L}\p{N}]+/gu) ?? [];
  const from = cursor(query.get('from'));
  const channel = cursor(query.get('channel'));
  const before = cursor(query.get('before')) ?? Number.MAX_SAFE_INTEGER;
  const onlyFiles = query.get('has') === 'file';
  const onlyMentions = query.get('mentions') === 'me';
  if (words.length === 0 && from === null && !onlyFiles && !onlyMentions) throw new HttpError(400, 'Escreva o que você quer buscar.');
  const visible = (db.prepare('SELECT id FROM channels WHERE space_id = ?').all(spaceId) as { id: number }[])
    .map((row) => row.id)
    .filter((id) => (channel === null || id === channel) && can(db, userId, id, P.VIEW));
  const rows = db
    .prepare(
      `${SELECT} WHERE m.id < ? AND m.channel_id IN (SELECT value FROM json_each(?))
       ${words.length ? 'AND m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?)' : ''}
       ${from === null ? '' : 'AND m.author_id = ?'}
       ${onlyFiles ? 'AND EXISTS (SELECT 1 FROM files f WHERE f.message_id = m.id)' : ''}
       ${onlyMentions ? 'AND EXISTS (SELECT 1 FROM mentions x WHERE x.message_id = m.id AND x.user_id = ?)' : ''}
       ORDER BY m.id DESC LIMIT ${PAGE + 1}`,
    )
    .all(
      before,
      JSON.stringify(visible),
      ...(words.length ? [words.map((word) => `"${word}"*`).join(' ')] : []),
      ...(from === null ? [] : [from]),
      ...(onlyMentions ? [userId] : []),
    ) as MessageRow[];
  return { messages: hydrate(db, rows.slice(0, PAGE)), more: rows.length > PAGE };
}

/** Troca o voto inteiro da pessoa; lista vazia retira o voto. */
export function vote(db: DatabaseSync, userId: number, id: number, body: Record<string, unknown>): Message {
  const { poll } = requireInteract(db, userId, id);
  if (!poll) throw new HttpError(404, 'Enquete não encontrada.');
  const chosen = Array.isArray(body.options) ? [...new Set(body.options)] : null;
  if (!chosen || chosen.some((option) => !poll.options.some((o) => o.id === option)) || (!poll.multiple && chosen.length > 1)) {
    throw new HttpError(400, 'Escolha uma opção válida da enquete.');
  }
  tx(db, () => {
    db.prepare('DELETE FROM poll_votes WHERE user_id = ? AND option_id IN (SELECT id FROM poll_options WHERE message_id = ?)').run(userId, id);
    const add = db.prepare('INSERT INTO poll_votes VALUES (?, ?)');
    for (const option of chosen) add.run(option as number, userId);
  });
  return byId(db, id)!;
}

/** Mensagem que abriu o tópico, para avisar a conversa principal de que a contagem mudou. */
export const threadRoot = (db: DatabaseSync, message: Message) => (message.thread_id === null ? undefined : byId(db, message.thread_id));
