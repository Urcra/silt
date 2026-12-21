-- Usage read from an agent's own log for turns Silt recorded without what
-- they took (ADR 0235). Not derived from deltas, so it outlives rebuilds of
-- usage_rows, where these rows take the place of the turns' own.
CREATE TABLE usage_imported (
    thread_id BLOB NOT NULL,
    message_key TEXT NOT NULL,
    family_id BLOB NOT NULL,
    side TEXT NOT NULL,
    time_ms INTEGER NOT NULL,
    agent TEXT NOT NULL,
    model TEXT,
    input_tokens INTEGER NOT NULL,
    cache_read_tokens INTEGER NOT NULL,
    cache_write_tokens INTEGER NOT NULL,
    cache_write_1h_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    reasoning_tokens INTEGER NOT NULL,
    PRIMARY KEY (thread_id, message_key)
) WITHOUT ROWID;

CREATE INDEX usage_imported_family ON usage_imported (family_id);
