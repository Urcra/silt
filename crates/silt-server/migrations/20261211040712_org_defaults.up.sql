-- What the org's admins preselect for new threads in its workspace on
-- members' machines (ADR 0172), as a workspace's defaults in JSON.
ALTER TABLE org ADD COLUMN defaults TEXT NOT NULL DEFAULT '{}';
