ALTER TABLE spaces ADD COLUMN direct INTEGER NOT NULL DEFAULT 0;
ALTER TABLE spaces ADD COLUMN pair_key TEXT;
CREATE UNIQUE INDEX spaces_by_pair ON spaces(pair_key) WHERE pair_key IS NOT NULL;
CREATE TABLE friendships (
  low_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  high_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  requested_by INTEGER NOT NULL,
  accepted INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (low_id, high_id),
  CHECK (low_id < high_id)
);
CREATE INDEX friendships_by_high ON friendships(high_id);
CREATE TABLE blocks (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  blocked_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  PRIMARY KEY (user_id, blocked_id)
);
