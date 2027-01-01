CREATE TABLE saved (
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  remind_at INTEGER,
  PRIMARY KEY (user_id, message_id)
);
CREATE INDEX saved_by_message ON saved(message_id);
CREATE INDEX saved_by_time ON saved(remind_at) WHERE remind_at IS NOT NULL;
CREATE TABLE scheduled (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  author_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  body TEXT NOT NULL,
  send_at INTEGER NOT NULL,
  refused INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX scheduled_by_time ON scheduled(send_at);
CREATE INDEX scheduled_by_author ON scheduled(author_id);
