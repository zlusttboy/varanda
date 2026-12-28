CREATE TABLE file_parts (
  file_id TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  position INTEGER NOT NULL,
  data BLOB NOT NULL,
  PRIMARY KEY (file_id, position)
);
ALTER TABLE files ADD COLUMN preview BLOB;
