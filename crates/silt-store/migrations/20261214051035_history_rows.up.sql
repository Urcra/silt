-- Each thread's history as rows, one per entry, so a page reads the rows it
-- shows rather than every line of the thread (ADR 0214). A cache made from
-- the stored deltas: how far each family's are taken in is kept with it.
CREATE TABLE history_families (
    family_id BLOB PRIMARY KEY NOT NULL,
    format INTEGER NOT NULL,
    -- The last stored `seq` taken in, -1 for none.
    through INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE history_threads (
    thread_id BLOB PRIMARY KEY NOT NULL,
    family_id BLOB NOT NULL,
    -- Its rows are its whole history: no fork nor merge reaches past them.
    paged INTEGER NOT NULL,
    entries INTEGER NOT NULL,
    turns INTEGER NOT NULL,
    -- What reading on needs, as the daemon writes it.
    state BLOB
) WITHOUT ROWID;

CREATE INDEX history_threads_family ON history_threads (family_id);

CREATE TABLE history_entries (
    thread_id BLOB NOT NULL,
    idx INTEGER NOT NULL,
    -- The stored `seq` of the delta it came from, and that delta's span.
    pos INTEGER NOT NULL,
    actor BLOB NOT NULL,
    lamport INTEGER NOT NULL,
    len INTEGER NOT NULL,
    -- It opens a turn of the thread's own side, where a tail page starts.
    opens INTEGER NOT NULL,
    -- It has news of a task, which a page carries for entries before it.
    task INTEGER NOT NULL,
    rewound INTEGER NOT NULL,
    -- The family's log length it was added or rewound at.
    changed INTEGER NOT NULL,
    entry BLOB NOT NULL,
    PRIMARY KEY (thread_id, idx)
) WITHOUT ROWID;

CREATE INDEX history_entries_changed ON history_entries (thread_id, changed);
CREATE INDEX history_entries_tasks ON history_entries (thread_id, idx) WHERE task = 1;
CREATE INDEX history_entries_opens ON history_entries (thread_id, idx) WHERE opens = 1;

CREATE TABLE history_turns (
    thread_id BLOB NOT NULL,
    number INTEGER NOT NULL,
    entry INTEGER,
    prompt TEXT NOT NULL,
    PRIMARY KEY (thread_id, number)
) WITHOUT ROWID;
