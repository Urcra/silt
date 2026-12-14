ALTER TABLE users DROP COLUMN removed_by;
ALTER TABLE users DROP COLUMN removed_ms;
ALTER TABLE invites DROP COLUMN created_ms;
ALTER TABLE invites DROP COLUMN hint;
ALTER TABLE invites DROP COLUMN admin;
ALTER TABLE devices DROP COLUMN policy_ms;
ALTER TABLE org DROP COLUMN policy_ms;
