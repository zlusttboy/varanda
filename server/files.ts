import { randomBytes } from 'node:crypto';
import { createReadStream, createWriteStream } from 'node:fs';
import { readdir, rm, stat } from 'node:fs/promises';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { join } from 'node:path';
import type { DatabaseSync } from 'node:sqlite';
import { pipeline } from 'node:stream/promises';
import { HttpError, text } from './errors.ts';
import { requireSend } from './messages.ts';
import { can, P } from './permissions.ts';

export type FileView = { id: string; name: string; type: string; size: number };
type FileRow = FileView & { message_id: number | null; channel_id: number; uploader_id: number };

export const MAX_FILE = 25 * 1024 * 1024;
const DAY = 24 * 60 * 60 * 1000;
// Só estes abrem dentro do app. SVG e HTML ficam de fora porque podem conter código.
const INLINE = /^(image\/(png|jpeg|gif|webp|avif)|video\/(mp4|webm)|audio\/(mpeg|ogg|wav|mp4|webm))$/;

export async function saveFile(
  db: DatabaseSync, dir: string, userId: number, channelId: number, req: IncomingMessage, query: URLSearchParams,
): Promise<FileView> {
  requireSend(db, userId, channelId);
  // Caracteres de controle e de direção de texto poderiam disfarçar a extensão.
  const name = text((query.get('name') ?? '').replace(/[\p{Cc}\p{Cf}\\/]/gu, ''), 'nome do arquivo', 200);
  const declared = (req.headers['content-type'] ?? '').split(';')[0].trim().toLowerCase();
  const type = INLINE.test(declared) ? declared : 'application/octet-stream';
  const id = randomBytes(18).toString('base64url');
  const path = join(dir, id);
  let size = 0;
  try {
    await pipeline(
      req,
      async function* (source) {
        // Depois do limite, lê sem gravar: assim a resposta 413 chega a quem enviou.
        for await (const chunk of source) {
          size += chunk.length;
          if (size <= MAX_FILE) yield chunk;
        }
      },
      createWriteStream(path, { flags: 'wx' }),
    );
    if (size > MAX_FILE) throw new HttpError(413, 'O arquivo passa do limite de 25 MB.');
    if (size === 0) throw new HttpError(400, 'O arquivo está vazio.');
    db.prepare(
      'INSERT INTO files (id, channel_id, uploader_id, name, type, size, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)',
    ).run(id, channelId, userId, name, type, size, Date.now());
  } catch (error) {
    await rm(path, { force: true });
    throw error;
  }
  return { id, name, type, size };
}

export async function sendFile(
  db: DatabaseSync, dir: string, userId: number, id: string, req: IncomingMessage, res: ServerResponse,
) {
  const file = db.prepare('SELECT * FROM files WHERE id = ?').get(id) as FileRow | undefined;
  // Antes de a mensagem ser enviada, só quem subiu o arquivo pode abrir.
  const allowed = file && can(db, userId, file.channel_id, P.VIEW) && (file.message_id !== null || file.uploader_id === userId);
  if (!allowed) throw new HttpError(404, 'Arquivo não encontrado.');

  const range = /^bytes=(\d*)-(\d*)$/.exec(req.headers.range ?? '');
  let start = 0;
  let end = file.size - 1;
  if (range && (range[1] || range[2])) {
    if (range[1]) {
      start = Number(range[1]);
      if (range[2]) end = Math.min(end, Number(range[2]));
    } else start = Math.max(0, file.size - Number(range[2]));
    if (start > end) throw new HttpError(416, 'Trecho do arquivo inválido.');
  }
  const partial = start > 0 || end < file.size - 1;
  const path = join(dir, id);
  await stat(path).catch(() => {
    throw new HttpError(404, 'Arquivo não encontrado.');
  });
  res.writeHead(partial ? 206 : 200, {
    'Content-Type': file.type,
    'Content-Length': end - start + 1,
    'Accept-Ranges': 'bytes',
    ...(partial && { 'Content-Range': `bytes ${start}-${end}/${file.size}` }),
    'Content-Disposition': `${INLINE.test(file.type) ? 'inline' : 'attachment'}; filename*=UTF-8''${encodeURIComponent(file.name).replace(/['()*]/g, (c) => `%${c.charCodeAt(0).toString(16)}`)}`,
    'Cache-Control': 'private, no-cache',
    'X-Content-Type-Options': 'nosniff',
    'Content-Security-Policy': "default-src 'none'; sandbox",
  });
  await pipeline(createReadStream(path, { start, end }), res).catch(() => res.destroy());
}

/** Prende à mensagem arquivos que a própria pessoa subiu neste canal e ainda não usou. */
export function attachFiles(db: DatabaseSync, userId: number, channelId: number, messageId: number, ids: string[]) {
  const attach = db.prepare(
    'UPDATE files SET message_id = ? WHERE id = ? AND uploader_id = ? AND channel_id = ? AND message_id IS NULL',
  );
  for (const id of ids) {
    if (attach.run(messageId, id, userId, channelId).changes !== 1) {
      throw new HttpError(400, 'Um dos arquivos não está mais disponível. Envie de novo.');
    }
  }
}

/** Apaga do disco o que não está mais no banco, e envios abandonados há mais de um dia. */
export async function sweepFiles(db: DatabaseSync, dir: string) {
  db.prepare('DELETE FROM files WHERE message_id IS NULL AND created_at < ?').run(Date.now() - DAY);
  const known = db.prepare('SELECT 1 FROM files WHERE id = ?');
  for (const name of await readdir(dir)) {
    if (known.get(name)) continue;
    const info = await stat(join(dir, name)).catch(() => null);
    // Arquivo recente e sem registro pode ser um envio em andamento.
    if (info?.isFile() && info.mtimeMs < Date.now() - 60 * 60 * 1000) await rm(join(dir, name), { force: true });
  }
}
