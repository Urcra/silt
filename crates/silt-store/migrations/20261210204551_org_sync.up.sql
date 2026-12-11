-- What each server's org takes beyond its policy, and the projects it
-- claims, as JSON, so neither side of the daemon sends a server what it
-- would refuse (ADR 0172). NULL until fetched.
ALTER TABLE org_policies ADD COLUMN sync TEXT;
