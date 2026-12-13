-- A snapshot's parts (its tree, its files' index and the rest), each a file
-- under `snapshots/`, by its BLAKE3 `hash` and `len`, so a page reading a
-- thread's history reads only the rest, and reads it in order whatever the
-- page cache holds (#815, #825). `part` is its place in the snapshot's
-- encoding, which the parts make up in order. A snapshot stored in parts has
-- empty `data` in `family_snapshots`.
CREATE TABLE family_snapshot_parts (
    family_id BLOB NOT NULL REFERENCES families (id) ON DELETE CASCADE,
    part INTEGER NOT NULL,
    hash BLOB NOT NULL,
    len INTEGER NOT NULL,
    PRIMARY KEY (family_id, part)
);
