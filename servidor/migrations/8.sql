ALTER TABLE spaces ADD COLUMN cover TEXT;
CREATE TRIGGER cover_replaced AFTER UPDATE OF cover ON spaces WHEN old.cover IS NOT new.cover BEGIN DELETE FROM images WHERE id = old.cover; END;
CREATE TRIGGER cover_deleted AFTER DELETE ON spaces BEGIN DELETE FROM images WHERE id = old.cover; END;
CREATE INDEX messages_pinned ON messages(channel_id) WHERE pinned = 1;
