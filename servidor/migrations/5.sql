CREATE TABLE images (id TEXT PRIMARY KEY, type TEXT NOT NULL, data BLOB NOT NULL);
ALTER TABLE users ADD COLUMN avatar TEXT;
ALTER TABLE users ADD COLUMN bio TEXT NOT NULL DEFAULT '';
ALTER TABLE users ADD COLUMN status_text TEXT NOT NULL DEFAULT '';
ALTER TABLE users ADD COLUMN mode TEXT NOT NULL DEFAULT 'online';
ALTER TABLE spaces ADD COLUMN icon TEXT;
CREATE TABLE emojis (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  space_id INTEGER NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  image TEXT NOT NULL,
  UNIQUE (space_id, name)
);
CREATE TRIGGER avatar_replaced AFTER UPDATE OF avatar ON users WHEN old.avatar IS NOT new.avatar BEGIN DELETE FROM images WHERE id = old.avatar; END;
CREATE TRIGGER icon_replaced AFTER UPDATE OF icon ON spaces WHEN old.icon IS NOT new.icon BEGIN DELETE FROM images WHERE id = old.icon; END;
CREATE TRIGGER space_deleted AFTER DELETE ON spaces BEGIN DELETE FROM images WHERE id = old.icon; END;
CREATE TRIGGER emoji_deleted AFTER DELETE ON emojis BEGIN DELETE FROM images WHERE id = old.image; END;
CREATE TABLE mentions (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  seen INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, message_id)
);
CREATE INDEX mentions_by_message ON mentions(message_id);
CREATE TABLE resets (
  token_hash TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  expires_at INTEGER NOT NULL
);
