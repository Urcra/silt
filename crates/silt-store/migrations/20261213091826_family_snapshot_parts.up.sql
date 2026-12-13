-- A snapshot's parts (its tree, its files' index and the rest) as rows of
-- their own, so a page reading a thread's history reads only the rest, and
-- a load reads the parts at once (#815). `part` is its place in the
-- snapshot's encoding, which the parts make up in order. A snapshot stored
-- in parts has empty `data` in `family_snapshots`.
CREATE TABLE family_snapshot_parts (
    family_id BLOB NOT NULL REFERENCES families (id) ON DELETE CASCADE,
    part INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (family_id, part)
);
