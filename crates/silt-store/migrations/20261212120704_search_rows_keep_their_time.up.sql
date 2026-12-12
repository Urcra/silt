-- When each search row's delta was recorded, so a search times its hits
-- without reading their deltas. Rows written before have none, and their
-- hits are timed from their deltas.
ALTER TABLE search_threads ADD COLUMN time_ms INTEGER;
