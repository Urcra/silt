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
