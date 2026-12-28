import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, request } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { serveStatic } from '../server/static.ts';

test('serve a interface e nunca um arquivo fora da pasta', async (t) => {
  const outer = mkdtempSync(join(tmpdir(), 'varanda-'));
  const dist = mkdtempSync(join(outer, 'dist-'));
  writeFileSync(join(dist, 'index.html'), 'inicio');
  writeFileSync(join(outer, 'segredo.html'), 'segredo');
  const server = createServer((req, res) => void serveStatic(req, res, dist));
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  t.after(() => {
    server.close();
    rmSync(outer, { recursive: true });
  });
  // `request` envia o caminho como está; `fetch` resolveria os ".." antes.
  const get = (path: string) =>
    new Promise<[number, string]>((resolve, reject) => {
      request({ port: (server.address() as AddressInfo).port, host: '127.0.0.1', path, agent: false }, async (res) => {
        let body = '';
        for await (const chunk of res) body += chunk;
        resolve([res.statusCode!, body]);
      }).on('error', reject).end();
    });
  assert.deepEqual(await get('/'), [200, 'inicio']);
  assert.deepEqual(await get('/convite/abc-1'), [200, 'inicio']);
  for (const path of ['/../segredo.html', '/%2e%2e/segredo.html', '/..%5csegredo.html', '/nada.js', '/%E0%A4%A']) {
    const [status, body] = await get(path);
    assert.ok(status >= 400 && !body.includes('segredo'), path);
  }
});
