-- Each thread's own history as the hosted app pages through it, written as
-- its deltas are indexed, so a page reads its rows rather than the
-- family's room (ADR 0183). An empty table makes the next start index
-- every family again, as the digests' version is new too.
CREATE TABLE history_entries (
    thread_id BLOB NOT NULL,
    idx INTEGER NOT NULL,
    delta TEXT NOT NULL,
    -- It opens a turn of the thread's own side, where a tail page starts.
    opens INTEGER NOT NULL,
    -- It has news of a task, which a page carries for entries before it.
    task INTEGER NOT NULL,
    rewound INTEGER NOT NULL,
    entry BLOB NOT NULL,
    PRIMARY KEY (thread_id, idx)
) WITHOUT ROWID;
