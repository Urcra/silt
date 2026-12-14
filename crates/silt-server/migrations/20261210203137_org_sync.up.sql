-- What reaches the server beyond the org's policy (ADR 0172). A server made
-- by `silt server init` takes only the policy; the defaults here keep what
-- servers took before.
ALTER TABLE org ADD COLUMN sync_threads INTEGER NOT NULL DEFAULT 1 CHECK (sync_threads IN (0, 1));
ALTER TABLE org ADD COLUMN sync_unclaimed INTEGER NOT NULL DEFAULT 1 CHECK (sync_unclaimed IN (0, 1));
ALTER TABLE org ADD COLUMN sync_agent_status INTEGER NOT NULL DEFAULT 1 CHECK (sync_agent_status IN (0, 1));
ALTER TABLE org ADD COLUMN show_last_seen INTEGER NOT NULL DEFAULT 0 CHECK (show_last_seen IN (0, 1));
-- Threads lowering the sync level moved to the trash, which raising it again
-- brings back.
ALTER TABLE threads ADD COLUMN sync_trashed INTEGER NOT NULL DEFAULT 0 CHECK (sync_trashed IN (0, 1));
