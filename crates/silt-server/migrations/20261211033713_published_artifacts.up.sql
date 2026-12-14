-- One version of an artifact a member published on purpose, kept by the
-- server without the thread it came from (ADR 0172), and the org's switch
-- for taking them.
CREATE TABLE published_artifacts (
    id INTEGER PRIMARY KEY,
    token_hash BLOB NOT NULL UNIQUE,
    owner_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    thread_id BLOB NOT NULL,
    artifact_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    media_type TEXT NOT NULL,
    blob TEXT NOT NULL,
    style TEXT,
    created_ms INTEGER NOT NULL,
    removed_ms INTEGER,
    -- Lowering the org's sync took it down, and raising it again brings it back.
    removed_by_sync INTEGER NOT NULL DEFAULT 0 CHECK (removed_by_sync IN (0, 1))
);
ALTER TABLE org ADD COLUMN sync_artifacts INTEGER NOT NULL DEFAULT 0 CHECK (sync_artifacts IN (0, 1));
