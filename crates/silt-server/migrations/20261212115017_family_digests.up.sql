-- What is answered of each family without its room, and through which
-- stored seq its deltas are indexed (ADR 0183). A start reads these
-- rather than every delta; an empty table makes it index every family.
CREATE TABLE family_digests (
    family_id BLOB PRIMARY KEY NOT NULL,
    version INTEGER NOT NULL,
    indexed_seq INTEGER NOT NULL,
    digest BLOB NOT NULL
);

-- The deltas that reference each blob: whoever may read one may fetch it.
CREATE TABLE blob_refs (
    blob BLOB NOT NULL,
    family_id BLOB NOT NULL,
    delta TEXT NOT NULL,
    PRIMARY KEY (blob, family_id, delta)
);
CREATE INDEX blob_refs_family ON blob_refs (family_id);

-- A family's deltas through a stored seq, as its room held them, so a load
-- reads one row and those stored since rather than every row.
CREATE TABLE room_snapshots (
    family_id BLOB PRIMARY KEY NOT NULL,
    through INTEGER NOT NULL,
    format INTEGER NOT NULL,
    data BLOB NOT NULL
);
