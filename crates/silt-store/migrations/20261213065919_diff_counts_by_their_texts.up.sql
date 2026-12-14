-- What a diff counted for each pair of texts, by a hash of the pair (ADR 0206).
CREATE TABLE diff_counts (
    sides BLOB PRIMARY KEY NOT NULL,
    added INTEGER NOT NULL,
    removed INTEGER NOT NULL,
    -- The length of their diff past its file lines; NULL when the texts are the same.
    hunks INTEGER,
    written_ms INTEGER NOT NULL
) WITHOUT ROWID;

CREATE INDEX diff_counts_written ON diff_counts (written_ms);
