-- A server is one org (ADR 0172). Its settings move to one row; memberships,
-- teams and the org each project belonged to go. Everyone on the server is a
-- member, and the users' admin flag is the admin role.
CREATE TABLE org (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    name TEXT NOT NULL DEFAULT '',
    default_visibility TEXT NOT NULL DEFAULT 'org' CHECK (default_visibility IN ('private', 'org')),
    links INTEGER NOT NULL DEFAULT 1,
    links_off_ms INTEGER NOT NULL DEFAULT 0,
    policy TEXT NOT NULL DEFAULT '{}'
);
INSERT INTO org (id, default_visibility, links, links_off_ms, policy)
SELECT 1, CASE default_visibility WHEN 'private' THEN 'private' ELSE 'org' END, links, links_off_ms, policy
FROM orgs ORDER BY id LIMIT 1;
INSERT OR IGNORE INTO org (id) VALUES (1);

CREATE TRIGGER visibility_org_insert AFTER INSERT ON org BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_org_update AFTER UPDATE ON org BEGIN UPDATE visibility_epoch SET value = value + 1; END;

-- What a team saw becomes private, so nobody sees more than before.
UPDATE threads SET visibility = 'private' WHERE visibility LIKE 'team:%';

CREATE TABLE projects_one_org (
    repo TEXT PRIMARY KEY NOT NULL,
    visibility TEXT CHECK (visibility IS NULL OR visibility IN ('private', 'org')),
    name TEXT,
    origin_url TEXT,
    default_agent TEXT,
    default_preset TEXT,
    git_notes TEXT NOT NULL DEFAULT 'off',
    forge_comments INTEGER NOT NULL DEFAULT 0
);
INSERT INTO projects_one_org (repo, visibility, name, origin_url, default_agent, default_preset, git_notes, forge_comments)
SELECT repo, CASE WHEN visibility LIKE 'team:%' THEN 'private' ELSE visibility END, name, origin_url, default_agent,
    default_preset, git_notes, forge_comments
FROM projects;
DROP TABLE projects;
ALTER TABLE projects_one_org RENAME TO projects;
CREATE TRIGGER visibility_projects_insert AFTER INSERT ON projects BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_projects_update AFTER UPDATE ON projects BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_projects_delete AFTER DELETE ON projects BEGIN UPDATE visibility_epoch SET value = value + 1; END;

DROP TABLE team_members;
DROP TABLE teams;
DROP TABLE org_members;
DROP TABLE orgs;
ALTER TABLE invites DROP COLUMN org;
