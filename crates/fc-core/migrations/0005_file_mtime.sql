-- Migration 0005: file modification time for staleness detection.
-- Stale-graph problem: edits made while the app was closed (or with
-- auto-refresh off) leave the index silently outdated. check_staleness
-- compares on-disk mtime (cheap) and content hash (only when mtime moved)
-- against the state recorded at index time.
--
-- mtime_ms: file modified time in milliseconds since UNIX epoch at the
-- moment of the last scan (0 = unknown, e.g. pre-migration rows).

ALTER TABLE files ADD COLUMN mtime_ms INTEGER NOT NULL DEFAULT 0;
