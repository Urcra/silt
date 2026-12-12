-- When each family's position last moved, on a count of appends kept for
-- the whole store, so a writer reads only the families appended to since
-- it last looked rather than every family's (ADR 0018). The count is a row
-- of its own: a family's row goes when its log is cleared, and the count
-- must never go back.
CREATE TABLE store_appends (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    count INTEGER NOT NULL
);
INSERT INTO store_appends (id, count) VALUES (0, 0);

ALTER TABLE family_positions ADD COLUMN written INTEGER NOT NULL DEFAULT 0;
CREATE INDEX family_positions_by_written ON family_positions (written);

DROP TRIGGER family_positions_after_append;
CREATE TRIGGER family_positions_after_append AFTER INSERT ON deltas
BEGIN
    UPDATE store_appends SET count = count + 1 WHERE id = 0;
    INSERT INTO family_positions (family_id, seq, written)
    VALUES (NEW.family_id, NEW.seq, (SELECT count FROM store_appends WHERE id = 0))
    ON CONFLICT (family_id) DO UPDATE SET seq = MAX(seq, excluded.seq), written = excluded.written;
END;
