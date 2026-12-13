-- A thread's history version, and where it changed since one, without
-- reading every entry of the thread: its rows hold their entries inline.
CREATE INDEX history_entries_changed ON history_entries (thread_id, changed);
-- The entries with news of a task before a page, as a tail page asks for.
CREATE INDEX history_entries_tasks ON history_entries (thread_id, idx) WHERE task = 1;
