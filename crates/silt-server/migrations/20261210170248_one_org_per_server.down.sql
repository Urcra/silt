-- Back to orgs: the server's org becomes `default`, with every user in it
-- and admins as its owners.
ALTER TABLE invites ADD COLUMN org TEXT;

CREATE TABLE orgs (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    default_visibility TEXT NOT NULL DEFAULT 'org'
        CHECK (default_visibility = 'private' OR default_visibility = 'org' OR default_visibility LIKE 'team:%'),
    created_ms INTEGER NOT NULL DEFAULT 0,
    links INTEGER NOT NULL DEFAULT 1,
    links_off_ms INTEGER NOT NULL DEFAULT 0,
    policy TEXT NOT NULL DEFAULT '{}'
);
INSERT INTO orgs (id, name, default_visibility, links, links_off_ms, policy)
SELECT 1, 'default', default_visibility, links, links_off_ms, policy FROM org;
INSERT OR IGNORE INTO orgs (id, name) VALUES (1, 'default');

CREATE TABLE org_members (
    org_id INTEGER NOT NULL REFERENCES orgs (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
    PRIMARY KEY (org_id, user_id)
);
INSERT INTO org_members (org_id, user_id, role) SELECT 1, id, CASE WHEN admin = 1 THEN 'owner' ELSE 'member' END FROM users;

CREATE TABLE teams (
    id INTEGER PRIMARY KEY,
    org_id INTEGER NOT NULL REFERENCES orgs (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    UNIQUE (org_id, name)
);

CREATE TABLE team_members (
    team_id INTEGER NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (team_id, user_id)
);

CREATE TABLE projects_orgs (
    repo TEXT PRIMARY KEY NOT NULL,
    org_id INTEGER REFERENCES orgs (id),
    visibility TEXT CHECK (visibility IS NULL OR visibility = 'private' OR visibility = 'org' OR visibility LIKE 'team:%'),
    name TEXT,
    origin_url TEXT,
    default_agent TEXT,
    default_preset TEXT,
    git_notes TEXT NOT NULL DEFAULT 'off',
    forge_comments INTEGER NOT NULL DEFAULT 0
);
INSERT INTO projects_orgs (repo, org_id, visibility, name, origin_url, default_agent, default_preset, git_notes, forge_comments)
SELECT repo, 1, visibility, name, origin_url, default_agent, default_preset, git_notes, forge_comments FROM projects;
DROP TABLE projects;
ALTER TABLE projects_orgs RENAME TO projects;

CREATE TRIGGER visibility_projects_insert AFTER INSERT ON projects BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_projects_update AFTER UPDATE ON projects BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_projects_delete AFTER DELETE ON projects BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_orgs_insert AFTER INSERT ON orgs BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_orgs_update AFTER UPDATE ON orgs BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_orgs_delete AFTER DELETE ON orgs BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_org_members_insert AFTER INSERT ON org_members BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_org_members_update AFTER UPDATE ON org_members BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_org_members_delete AFTER DELETE ON org_members BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_teams_insert AFTER INSERT ON teams BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_teams_update AFTER UPDATE ON teams BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_teams_delete AFTER DELETE ON teams BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_team_members_insert AFTER INSERT ON team_members BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_team_members_update AFTER UPDATE ON team_members BEGIN UPDATE visibility_epoch SET value = value + 1; END;
CREATE TRIGGER visibility_team_members_delete AFTER DELETE ON team_members BEGIN UPDATE visibility_epoch SET value = value + 1; END;

DROP TABLE org;
