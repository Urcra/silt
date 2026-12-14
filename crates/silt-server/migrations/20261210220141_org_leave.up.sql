-- The devices of members who left the org or were removed from it, so
-- their machines hear that, rather than only that they're signed out, and
-- free the org's workspace (ADR 0172).
CREATE TABLE departed_devices (
    token_hash BLOB PRIMARY KEY NOT NULL,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    departed_ms INTEGER NOT NULL
);
