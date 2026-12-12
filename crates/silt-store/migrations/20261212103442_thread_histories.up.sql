-- Threads' histories as last read whole, cut as a page carries them, by the
-- length of the family's log they were read at (#650).
CREATE TABLE thread_histories (
    thread_id BLOB PRIMARY KEY NOT NULL,
    family_id BLOB NOT NULL,
    version INTEGER NOT NULL,
    format INTEGER NOT NULL,
    data BLOB NOT NULL
);

CREATE INDEX thread_histories_family ON thread_histories (family_id);
