-- The remote patterns the org claims (ADR 0172): its members' clones of a
-- matching project are in the org's workspace. No two overlap.
CREATE TABLE org_claims (
    pattern TEXT PRIMARY KEY NOT NULL
);
