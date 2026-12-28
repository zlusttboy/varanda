import { readFile } from 'node:fs/promises';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { extname, join, resolve, sep } from 'node:path';

const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.png': 'image/png',
  '.webmanifest': 'application/manifest+json',
};

export async function serveStatic(req: IncomingMessage, res: ServerResponse, dist: string, connect: string[] = []) {
  const fail = (status: number, message: string) => {
    res.writeHead(status, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end(message);
  };
  if (req.method !== 'GET' && req.method !== 'HEAD') return fail(405, 'Método não aceito.');
  let path: string;
  try {
    path = decodeURIComponent((req.url ?? '/').split('?')[0]);
  } catch {
    return fail(400, 'Endereço inválido.');
  }
  const root = resolve(dist);
  // Endereço sem extensão é uma tela do app, como /convite/abc.
  const file = extname(path) ? resolve(join(root, path)) : join(root, 'index.html');
  const type = TYPES[extname(file)];
  if (!file.startsWith(root + sep) || !type || path.includes('\0')) return fail(404, 'Não encontrado.');
  let content: Buffer;
  try {
    content = await readFile(file);
  } catch {
    return fail(404, extname(path) ? 'Não encontrado.' : 'A interface ainda não foi gerada. Rode npm run build.');
  }
  res.writeHead(200, {
    'Content-Type': type,
    'Content-Length': content.length,
    'Cache-Control': path.startsWith('/assets/') ? 'public, max-age=31536000, immutable' : 'no-cache',
    'X-Content-Type-Options': 'nosniff',
    'Referrer-Policy': 'no-referrer',
    'Content-Security-Policy':
      `default-src 'self'; connect-src ${["'self'", ...connect].join(' ')}; media-src 'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'`,
  });
  res.end(req.method === 'HEAD' ? undefined : content);
}
