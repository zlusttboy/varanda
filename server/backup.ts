import { cpSync, existsSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';

/** Copia banco e arquivos para uma pasta com a data. Pode rodar com o Varanda aberto. */
export function backup(dataDir: string, target: string): string {
  const source = join(dataDir, 'varanda.db');
  if (!existsSync(source)) throw new Error(`Não há dados do Varanda em ${dataDir}.`);
  const folder = join(target, new Date().toISOString().slice(0, 19).replaceAll(':', '-'));
  mkdirSync(folder, { recursive: true });
  // O banco primeiro: um arquivo que chegue depois sobra na cópia, em vez de faltar.
  const db = new DatabaseSync(source, { readOnly: true });
  try {
    db.prepare('VACUUM INTO ?').run(join(folder, 'varanda.db'));
  } finally {
    db.close();
  }
  if (existsSync(join(dataDir, 'arquivos'))) cpSync(join(dataDir, 'arquivos'), join(folder, 'arquivos'), { recursive: true });
  return folder;
}

if (import.meta.main) {
  const folder = backup(process.env.DATA_DIR ?? 'data', process.env.BACKUP_DIR ?? 'backups');
  console.log(`Cópia salva em ${folder}`);
}
