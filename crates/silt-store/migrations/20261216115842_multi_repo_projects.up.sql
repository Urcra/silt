-- Multi-repo projects this machine knows (ADR 0225): its own folder for
-- each, and the members, as the server lists them or as made here.
CREATE TABLE multi_projects (
    project TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    folder TEXT
);

CREATE TABLE multi_members (
    project TEXT NOT NULL REFERENCES multi_projects (project) ON DELETE CASCADE,
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('repository', 'folder', 'subfolder')),
    source TEXT NOT NULL,
    subfolder TEXT CHECK ((kind = 'subfolder') = (subfolder IS NOT NULL)),
    position INTEGER NOT NULL,
    fixed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (project, path)
);
