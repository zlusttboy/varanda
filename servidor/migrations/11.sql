ALTER TABLE users ADD COLUMN banner TEXT;
ALTER TABLE users ADD COLUMN look TEXT NOT NULL DEFAULT '';
CREATE TRIGGER banner_replaced AFTER UPDATE OF banner ON users WHEN old.banner IS NOT new.banner BEGIN DELETE FROM images WHERE id = old.banner; END;
