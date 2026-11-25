-- Migration 0002: durable unresolved references (Phase 2 review fix).
-- References that could not be resolved stay in the DB and are retried on
-- every run, so a call from an unchanged file resolves as soon as the
-- callee appears elsewhere (cross-file resolution without full re-parse).

CREATE TABLE IF NOT EXISTS unresolved_refs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    file_id      TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    from_node_id TEXT NOT NULL,
    callee       TEXT NOT NULL,
    start_line   INTEGER,
    start_col    INTEGER,
    end_line     INTEGER,
    end_col      INTEGER,
    is_test      INTEGER NOT NULL DEFAULT 0,
    reason       TEXT,
    created_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_unresolved_ws ON unresolved_refs(workspace_id);
CREATE INDEX IF NOT EXISTS idx_unresolved_file ON unresolved_refs(file_id);
