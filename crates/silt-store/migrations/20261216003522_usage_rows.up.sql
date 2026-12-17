-- Per-message token usage rows derived from each family's stored deltas
-- (ADR 0223). A rebuildable cache kept beside history_rows so Usage queries
-- stay well under the read budget without loading full families.
CREATE TABLE usage_families (
    family_id BLOB PRIMARY KEY NOT NULL,
    format INTEGER NOT NULL,
    -- The last stored `seq` taken in, -1 for none.
    through INTEGER NOT NULL,
    -- Encoded reader and ACP session-agent state for incremental catch-up.
    state BLOB
) WITHOUT ROWID;

CREATE TABLE usage_rows (
    thread_id BLOB NOT NULL,
    message_key TEXT NOT NULL,
    family_id BLOB NOT NULL,
    -- Empty for the thread's own side; subagent identifier otherwise.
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
    cost_micros INTEGER,
    is_local INTEGER NOT NULL,
    PRIMARY KEY (thread_id, message_key)
) WITHOUT ROWID;

CREATE INDEX usage_rows_time ON usage_rows (time_ms);
CREATE INDEX usage_rows_family ON usage_rows (family_id);
