-- The history graph's turns, commits, forks, merge requests and merges of
-- each family, written as its deltas are indexed, so the hosted app's graph
-- reads them rather than every family's room (ADR 0183).
CREATE TABLE graph_events (
    family_id BLOB NOT NULL,
    delta TEXT NOT NULL,
    thread_id BLOB NOT NULL,
    time_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    turn INTEGER,
    text TEXT NOT NULL,
    other TEXT,
    mr TEXT,
    PRIMARY KEY (family_id, delta)
) WITHOUT ROWID;
CREATE INDEX graph_events_time ON graph_events (time_ms DESC, delta DESC);
