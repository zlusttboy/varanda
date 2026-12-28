import { randomBytes } from 'node:crypto';
import type { IncomingMessage, ServerResponse } from 'node:http';
import type { DatabaseSync } from 'node:sqlite';
import { HttpError, text } from './errors.ts';
import { canInSpace, P } from './permissions.ts';
import { requireMember } from './spaces.ts';

const MAX_IMAGE = 512 * 1024;
const MAX_EMOJIS = 100;

/** Lê até o fim sem guardar o excesso: cortar no meio impediria a resposta 413 de chegar. */
export async function readAll(req: IncomingMessage, max: number, message: string): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size <= max) chunks.push(chunk);
  }
  if (size > max) throw new HttpError(413, message);
  return Buffer.concat(chunks);
}

/** O tipo vem do conteúdo, não do que o navegador declarou. */
function imageType(data: Buffer): string | null {
  const ascii = (from: number, to: number) => data.toString('latin1', from, to);
  if (ascii(0, 8) === '\x89PNG\r\n\x1a\n') return 'image/png';
  if (ascii(0, 3) === '\xff\xd8\xff') return 'image/jpeg';
  if (/^GIF8[79]a/.test(ascii(0, 6))) return 'image/gif';
  if (ascii(0, 4) === 'RIFF' && ascii(8, 12) === 'WEBP') return 'image/webp';
  return null;
}

/** Fotos, ícones e emojis ficam no banco: são pequenos e entram no mesmo backup. Gatilhos apagam a imagem trocada. */
async function saveImage(db: DatabaseSync, req: IncomingMessage): Promise<string> {
  const data = await readAll(req, MAX_IMAGE, 'A imagem passa de 512 KB.');
  const type = imageType(data);
  if (!type) throw new HttpError(400, 'Envie uma imagem PNG, JPEG, GIF ou WebP.');
  const id = randomBytes(18).toString('base64url');
  db.prepare('INSERT INTO images VALUES (?, ?, ?)').run(id, type, data);
  return id;
}

export function sendImage(db: DatabaseSync, id: string, res: ServerResponse) {
  const image = db.prepare('SELECT type, data FROM images WHERE id = ?').get(id) as { type: string; data: Uint8Array } | undefined;
  if (!image) throw new HttpError(404, 'Imagem não encontrada.');
  res.writeHead(200, {
    'Content-Type': image.type,
    'Content-Length': image.data.length,
    // O id muda quando a imagem muda.
    'Cache-Control': 'private, max-age=31536000, immutable',
    'X-Content-Type-Options': 'nosniff',
    'Content-Security-Policy': "default-src 'none'; sandbox",
  });
  res.end(image.data);
}

export async function setAvatar(db: DatabaseSync, userId: number, req: IncomingMessage | null) {
  db.prepare('UPDATE users SET avatar = ? WHERE id = ?').run(req && (await saveImage(db, req)), userId);
}

function requireAdmin(db: DatabaseSync, userId: number, spaceId: number, perm: number) {
  requireMember(db, userId, spaceId);
  if (!canInSpace(db, userId, spaceId, perm)) throw new HttpError(403, 'Você não tem permissão para fazer isso.');
}

export async function setIcon(db: DatabaseSync, userId: number, spaceId: number, req: IncomingMessage | null) {
  requireAdmin(db, userId, spaceId, P.ADMIN);
  db.prepare('UPDATE spaces SET icon = ? WHERE id = ?').run(req && (await saveImage(db, req)), spaceId);
}

export async function addEmoji(db: DatabaseSync, userId: number, spaceId: number, query: URLSearchParams, req: IncomingMessage) {
  requireAdmin(db, userId, spaceId, P.MANAGE_CHANNELS);
  const name = text(query.get('name'), 'nome do emoji', 32).toLowerCase();
  if (!/^[a-z0-9_]{2,32}$/.test(name)) throw new HttpError(400, 'O nome do emoji precisa ter de 2 a 32 letras sem acento, números ou _.');
  const check = () => {
    if (db.prepare('SELECT 1 FROM emojis WHERE space_id = ? AND name = ?').get(spaceId, name)) throw new HttpError(409, 'Já existe um emoji com esse nome.');
    const { n } = db.prepare('SELECT COUNT(*) AS n FROM emojis WHERE space_id = ?').get(spaceId) as { n: number };
    if (n >= MAX_EMOJIS) throw new HttpError(400, `Um servidor tem até ${MAX_EMOJIS} emojis.`);
  };
  check();
  const image = await saveImage(db, req);
  db.prepare('INSERT INTO emojis (space_id, name, image) VALUES (?, ?, ?)').run(spaceId, name, image);
}

export function deleteEmoji(db: DatabaseSync, userId: number, id: number): number {
  const emoji = db.prepare('SELECT space_id FROM emojis WHERE id = ?').get(id) as { space_id: number } | undefined;
  if (!emoji) throw new HttpError(404, 'Emoji não encontrado.');
  requireAdmin(db, userId, emoji.space_id, P.MANAGE_CHANNELS);
  db.prepare('DELETE FROM emojis WHERE id = ?').run(id);
  return emoji.space_id;
}
