-- When each search row's delta was recorded, so a search times its hits
-- without reading their deltas, and its kind, which ranks the rows: read
-- from the index's own row, it sits after the row's text, so ranking a
-- word most rows have read all their text. Rows written before have
-- neither; their hits are timed from their deltas and ranked as before.
ALTER TABLE search_threads ADD COLUMN time_ms INTEGER;
ALTER TABLE search_threads ADD COLUMN kind TEXT;
