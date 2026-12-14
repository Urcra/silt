-- The thread's history version each entry was added or rewound at, so a
-- page asked for since a version starts where the history changed, as the
-- daemon's do (ADR 0183). The digests' version is new too, so the next
-- start indexes every family again.
ALTER TABLE history_entries ADD COLUMN changed INTEGER NOT NULL DEFAULT 0;
