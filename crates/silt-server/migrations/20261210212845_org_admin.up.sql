-- The org's admin screens (ADR 0172).
-- When the policy last changed, and the version each machine last fetched,
-- so admins see which machines run the current one.
ALTER TABLE org ADD COLUMN policy_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE devices ADD COLUMN policy_ms INTEGER;
-- An invite can make an admin; its last characters tell links apart, as
-- only its hash is kept.
ALTER TABLE invites ADD COLUMN admin INTEGER NOT NULL DEFAULT 0 CHECK (admin IN (0, 1));
ALTER TABLE invites ADD COLUMN hint TEXT NOT NULL DEFAULT '';
ALTER TABLE invites ADD COLUMN created_ms INTEGER NOT NULL DEFAULT 0;
-- A member an admin removed: their account stays, disabled, for what they
-- made, and shows among former members.
ALTER TABLE users ADD COLUMN removed_ms INTEGER;
ALTER TABLE users ADD COLUMN removed_by INTEGER REFERENCES users (id) ON DELETE SET NULL;
