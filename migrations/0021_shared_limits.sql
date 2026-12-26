-- Limits that every running copy of Waveform shares. Additive only: no existing table is touched.
--
-- One row per limit: how often it was used since its window started. A row is safe to delete at any
-- time (the limit then starts again), and old rows are removed in the background.
CREATE TABLE waveform_shared_limits (
    name text PRIMARY KEY CHECK (char_length(name) BETWEEN 1 AND 200),
    window_started timestamptz NOT NULL,
    used integer NOT NULL CHECK (used > 0)
);
