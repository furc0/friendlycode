-- User notes attached to graph nodes (classes, functions, files), migration 0004.
-- One note per node (Obsidian-style): the row is the current note; editing
-- updates it in place, deleting removes the row. Notes are user data and are
-- NEVER touched by the indexer (only ON DELETE CASCADE with the node).

CREATE TABLE IF NOT EXISTS node_notes (
    node_id     TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
    body        TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
