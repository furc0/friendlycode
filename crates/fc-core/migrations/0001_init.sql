-- FriendlyCode local index schema, migration 0001.
-- SQLite stores a REBUILDABLE derived index (docs/architecture/overview.md §4).
-- Raw source code is never stored here.
-- NOTE: foreign_keys is enforced per-connection in storage::open_db; the
-- PRAGMA below is a safeguard for manual sqlite3 sessions.

PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    applied_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS workspaces (
    id              TEXT PRIMARY KEY,          -- UUID (deterministic)
    key             TEXT NOT NULL UNIQUE,      -- canonical root key
    root_path       TEXT NOT NULL,
    name            TEXT NOT NULL,
    indexed_commit  TEXT,
    schema_version  INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS files (
    id              TEXT PRIMARY KEY,
    workspace_id    TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    canonical_key   TEXT NOT NULL,             -- repo-relative normalized path
    rel_path        TEXT NOT NULL,
    size_bytes      INTEGER NOT NULL DEFAULT 0,
    content_hash    TEXT,
    language        TEXT,
    lifecycle_state TEXT NOT NULL DEFAULT 'current', -- current|stale|unresolved|removed
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE (workspace_id, canonical_key)
);
CREATE INDEX IF NOT EXISTS idx_files_path ON files(workspace_id, canonical_key);

CREATE TABLE IF NOT EXISTS nodes (
    id                TEXT PRIMARY KEY,
    workspace_id      TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL,
    canonical_key     TEXT NOT NULL,
    name              TEXT NOT NULL,
    qualified_name    TEXT NOT NULL DEFAULT '',
    file_id           TEXT REFERENCES files(id) ON DELETE SET NULL,
    parent_id         TEXT REFERENCES nodes(id) ON DELETE SET NULL,
    language          TEXT,
    signature         TEXT,
    content_hash      TEXT,
    extractor_version TEXT,
    lifecycle_state   TEXT NOT NULL DEFAULT 'current', -- current|stale|unresolved|removed
    created_at        TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at        TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE (workspace_id, canonical_key)
);
CREATE INDEX IF NOT EXISTS idx_nodes_kind ON nodes(workspace_id, kind);
CREATE INDEX IF NOT EXISTS idx_nodes_name ON nodes(workspace_id, name);
CREATE INDEX IF NOT EXISTS idx_nodes_qualified ON nodes(workspace_id, qualified_name);
CREATE INDEX IF NOT EXISTS idx_nodes_file ON nodes(file_id);

CREATE TABLE IF NOT EXISTS node_locations (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id      TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    file_id      TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    start_byte   INTEGER NOT NULL,
    end_byte     INTEGER NOT NULL,
    start_line   INTEGER NOT NULL,
    start_col    INTEGER NOT NULL,
    end_line     INTEGER NOT NULL,
    end_col      INTEGER NOT NULL,
    is_primary   INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_locations_node ON node_locations(node_id);

CREATE TABLE IF NOT EXISTS edges (
    id                TEXT PRIMARY KEY,
    workspace_id      TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    source_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    target_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    edge_type         TEXT NOT NULL,
    origin            TEXT NOT NULL,           -- parser|compiler|language_server|runtime_trace|metadata|human|ai_proposal
    fact_state        TEXT NOT NULL DEFAULT 'current',   -- current|stale|unresolved|removed
    verification      TEXT,                    -- proposed|confirmed|rejected|superseded (semantic only)
    extractor_version TEXT,
    created_at        TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at        TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source_id, edge_type);
CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target_id, edge_type);
CREATE INDEX IF NOT EXISTS idx_edges_type ON edges(workspace_id, edge_type);

CREATE TABLE IF NOT EXISTS edge_evidence (
    id           TEXT PRIMARY KEY,
    edge_id      TEXT NOT NULL REFERENCES edges(id) ON DELETE CASCADE,
    origin       TEXT NOT NULL,
    file_id      TEXT REFERENCES files(id) ON DELETE SET NULL,
    start_line   INTEGER,
    start_col    INTEGER,
    end_line     INTEGER,
    end_col      INTEGER,
    detail       TEXT,
    source_hash  TEXT,
    observed_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_evidence_edge ON edge_evidence(edge_id);
CREATE INDEX IF NOT EXISTS idx_evidence_loc ON edge_evidence(file_id, start_line);

-- Human/authored semantic records (workflows, constraints, confirmed links).
-- Durable copies live in versioned project metadata; DB mirrors them.
CREATE TABLE IF NOT EXISTS semantic_records (
    id           TEXT PRIMARY KEY,             -- explicit UUID from metadata
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,                -- workflow|workflow_step|constraint|assertion
    title        TEXT NOT NULL,
    body_json    TEXT NOT NULL DEFAULT '{}',
    verification TEXT NOT NULL DEFAULT 'proposed', -- proposed|confirmed|rejected|superseded
    author       TEXT,
    provenance   TEXT,
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_semantic_ws ON semantic_records(workspace_id, verification);

CREATE TABLE IF NOT EXISTS summaries (
    node_id       TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
    text          TEXT NOT NULL,
    origin        TEXT NOT NULL,
    source_hash   TEXT NOT NULL,               -- hash of source when summary was made
    stale         INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS index_runs (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    mode          TEXT NOT NULL,               -- full|incremental|audit
    status        TEXT NOT NULL DEFAULT 'running', -- running|finished|failed|cancelled
    files_total   INTEGER NOT NULL DEFAULT 0,
    files_done    INTEGER NOT NULL DEFAULT 0,
    files_failed  INTEGER NOT NULL DEFAULT 0,
    started_at    TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at   TEXT
);

CREATE TABLE IF NOT EXISTS file_index_state (
    file_id                 TEXT PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    content_hash            TEXT NOT NULL,
    parser_version          TEXT NOT NULL,
    extractor_version       TEXT NOT NULL,
    semantic_resolver_version TEXT,
    last_index_run_id       TEXT REFERENCES index_runs(id),
    status                  TEXT NOT NULL DEFAULT 'pending', -- pending|indexed|failed|skipped
    last_error              TEXT,
    updated_at              TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS sync_outbox (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    operation_id  TEXT NOT NULL UNIQUE,        -- idempotency key for retries
    record_kind   TEXT NOT NULL,               -- semantic_record|edge_annotation|...
    record_id     TEXT NOT NULL,
    payload_json  TEXT NOT NULL,
    base_revision INTEGER,
    status        TEXT NOT NULL DEFAULT 'pending', -- pending|sent|acked|conflict|failed
    attempts      INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_outbox_status ON sync_outbox(workspace_id, status);
