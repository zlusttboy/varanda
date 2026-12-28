import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createApp } from './app.ts';
import { openDb } from './db.ts';
import { voiceConfig } from './voice.ts';

const port = Number(process.env.PORT ?? 4310);
const host = process.env.HOST ?? '127.0.0.1';
const origin = process.env.ORIGIN ?? `http://localhost:${port}`;
// Só o servidor hospedado define DATA_DIR. Sem ele nada fica no computador: banco na memória, arquivos em pasta temporária.
const dataDir = process.env.DATA_DIR;

const filesDir = dataDir ? join(dataDir, 'arquivos') : mkdtempSync(join(tmpdir(), 'varanda-'));
mkdirSync(filesDir, { recursive: true });
if (!dataDir) process.on('exit', () => rmSync(filesDir, { recursive: true, force: true }));
const db = openDb(dataDir ? join(dataDir, 'varanda.db') : ':memory:');
const server = createApp({ db, origin, filesDir, voice: voiceConfig(process.env) });
server.listen(port, host, () => console.log(`Varanda aberto em ${origin}${dataDir ? '' : '\nSó para experimentar: contas e mensagens somem quando ele fecha.'}`));

function stop() {
  server.shutdown();
  server.close(() => {
    db.close();
    process.exit(0);
  });
  server.closeIdleConnections();
}
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
process.on('SIGHUP', stop);
