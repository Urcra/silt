DROP TRIGGER family_positions_after_append;
CREATE TRIGGER family_positions_after_append AFTER INSERT ON deltas
BEGIN
    INSERT INTO family_positions (family_id, seq) VALUES (NEW.family_id, NEW.seq)
    ON CONFLICT (family_id) DO UPDATE SET seq = MAX(seq, excluded.seq);
END;

DROP INDEX family_positions_by_written;
ALTER TABLE family_positions DROP COLUMN written;
DROP TABLE store_appends;
