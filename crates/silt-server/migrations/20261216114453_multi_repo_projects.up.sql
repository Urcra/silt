-- The members of multi-repo projects (ADR 0225), in the order they're listed.
-- `source` is a repository project's key, or a folder's normalized path.
CREATE TABLE project_members (
    project TEXT NOT NULL REFERENCES projects (repo) ON DELETE CASCADE,
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('repository', 'folder', 'subfolder')),
    source TEXT NOT NULL,
    subfolder TEXT CHECK ((kind = 'subfolder') = (subfolder IS NOT NULL)),
    position INTEGER NOT NULL,
    added_ms INTEGER NOT NULL,
    PRIMARY KEY (project, path)
);
