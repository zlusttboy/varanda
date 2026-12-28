import type { DatabaseSync } from 'node:sqlite';

/** Registro do que a moderação fez. O nome é guardado como estava, para o registro não mudar depois. */
export function audit(db: DatabaseSync, spaceId: number, actorId: number, action: string) {
  db.prepare('INSERT INTO audit (space_id, actor_name, action, created_at) SELECT ?, display_name, ?, ? FROM users WHERE id = ?').run(spaceId, action, Date.now(), actorId);
}
export const listAudit = (db: DatabaseSync, spaceId: number, before: number) =>
  db.prepare('SELECT id, actor_name, action, created_at FROM audit WHERE space_id = ? AND id < ? ORDER BY id DESC LIMIT 50').all(spaceId, before);
