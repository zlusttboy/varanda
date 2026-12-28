import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

test('sem DATA_DIR, abrir no computador não grava banco nenhum', async (t) => {
  const cwd = mkdtempSync(join(tmpdir(), 'varanda-cwd-'));
  const temp = mkdtempSync(join(tmpdir(), 'varanda-tmp-'));
  const { DATA_DIR: _, ...env } = process.env;
  const app = spawn(process.execPath, [resolve('server/index.ts')], { cwd, env: { ...env, PORT: '4399', TEMP: temp, TMP: temp, TMPDIR: temp } });
  t.after(async () => {
    app.kill();
    if (app.exitCode === null && app.signalCode === null) await once(app, 'exit');
    for (const dir of [cwd, temp]) rmSync(dir, { recursive: true, force: true });
  });
  await once(app.stdout, 'data');
  const res = await fetch('http://127.0.0.1:4399/api/register', { method: 'POST', body: JSON.stringify({ username: 'dona', password: 'senha-de-teste' }) });
  assert.equal(res.status, 201);
  assert.deepEqual(readdirSync(cwd), []);
  assert.equal(readdirSync(temp, { recursive: true }).some((name) => String(name).endsWith('.db')), false);
});
