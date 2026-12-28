import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer, type AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join as joinPath } from 'node:path';
import type { TestContext } from 'node:test';
import { WebSocket } from 'ws';
import { createApp } from '../server/app.ts';
import { openDb } from '../server/db.ts';
import type { VoiceConfig } from '../server/voice.ts';

export const ORIGIN = 'http://varanda.test';
export const PASSWORD = 'senha-de-teste';

/** Roda os mesmos testes contra qualquer servidor: VARANDA_CMD="programa argumento" npm test. */
async function startCommand(t: TestContext, command: string, voice: VoiceConfig | null) {
  const probe = createServer().listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const { port } = probe.address() as AddressInfo;
  await new Promise((done) => probe.close(done));
  const dataDir = mkdtempSync(joinPath(tmpdir(), 'varanda-'));
  const [program, ...args] = command.split(' ');
  const app = spawn(program!, args, {
    stdio: ['ignore', 'ignore', 'inherit'],
    env: {
      ...process.env, PORT: String(port), HOST: '127.0.0.1', ORIGIN, DATA_DIR: dataDir,
      LIVEKIT_URL: voice?.url ?? '', LIVEKIT_API: voice?.api ?? '', LIVEKIT_KEY: voice?.key ?? '', LIVEKIT_SECRET: voice?.secret ?? '',
    },
  });
  const exited = new Promise<void>((done) => { app.once('exit', () => done()); app.once('error', () => done()); });
  let db: ReturnType<typeof openDb> | undefined;
  t.after(async () => {
    db?.close();
    app.kill();
    await exited;
    rmSync(dataDir, { recursive: true, force: true, maxRetries: 10 });
  });
  const base = `http://127.0.0.1:${port}`;
  for (let i = 0; !(await fetch(`${base}/api/me`).then(() => true, () => false)); i++) {
    if (i === 100 || app.exitCode !== null || app.pid === undefined) throw new Error(`O servidor não abriu: ${command}`);
    await new Promise((done) => setTimeout(done, 50));
  }
  db = openDb(joinPath(dataDir, 'varanda.db'));
  return { db, filesDir: joinPath(dataDir, 'arquivos'), base };
}

async function startHere(t: TestContext, voice: VoiceConfig | null) {
  const db = openDb(':memory:');
  const filesDir = mkdtempSync(joinPath(tmpdir(), 'varanda-'));
  const server = createApp({ db, origin: ORIGIN, filesDir, voice });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  t.after(async () => {
    server.shutdown();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
    db.close();
    rmSync(filesDir, { recursive: true });
  });
  return { db, filesDir, base: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

export async function start(t: TestContext, voice: VoiceConfig | null = null) {
  const command = process.env.VARANDA_CMD;
  const { db, filesDir, base } = command ? await startCommand(t, command, voice) : await startHere(t, voice);

  async function call(method: string, path: string, options: { body?: unknown; cookie?: string; origin?: string } = {}) {
    const res = await fetch(base + path, {
      method,
      headers: {
        ...(options.cookie && { cookie: options.cookie }),
        ...(options.origin && { origin: options.origin }),
      },
      body: options.body === undefined || typeof options.body === 'string' ? options.body : JSON.stringify(options.body),
    });
    const setCookie = res.headers.get('set-cookie');
    return { status: res.status, body: (await res.json()) as any, setCookie, cookie: setCookie?.split(';')[0] ?? '' };
  }

  /** Dono com um servidor criado. */
  async function owner() {
    const account = await call('POST', '/api/register', { body: { username: 'dona', password: PASSWORD } });
    const created = await call('POST', '/api/spaces', { cookie: account.cookie, body: { name: 'Quintal' } });
    const spaceId = created.body.space.id as number;
    const invite = async (body: object = {}) =>
      (await call('POST', `/api/spaces/${spaceId}/invites`, { cookie: account.cookie, body })).body.code as string;
    return { cookie: account.cookie, id: account.body.user.id as number, spaceId, invite };
  }

  async function join(username: string, invite: string) {
    const account = await call('POST', '/api/register', { body: { username, password: PASSWORD, invite } });
    return { cookie: account.cookie, id: account.body.user.id as number };
  }

  /** Conexão ao vivo que guarda os eventos. `until` espera um evento que ainda não foi lido. */
  async function live(cookie: string) {
    const ws = new WebSocket(`${base.replace('http', 'ws')}/ws`, { headers: { cookie }, origin: ORIGIN });
    const events: any[] = [];
    let wake = () => {};
    ws.on('message', (data) => {
      events.push(JSON.parse(String(data)));
      wake();
    });
    const closed = new Promise<number>((resolve) => ws.on('close', resolve));
    ws.on('error', () => {});
    async function until(match: (event: any) => boolean) {
      const signal = AbortSignal.timeout(3000);
      while (!events.some(match)) {
        await new Promise<void>((resolve, reject) => {
          wake = resolve;
          signal.onabort = () => reject(new Error(`evento não chegou; recebidos: ${JSON.stringify(events)}`));
        });
      }
      return events.find(match);
    }
    await until((event) => event.type === 'ready');
    return { ws, events, until, closed };
  }

  return { db, filesDir, base, call, owner, join, live };
}
