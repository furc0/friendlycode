-- Peer sync (contract v8, migration 0010): notes/threads/messages/activity and
-- project files replicated between two FriendlyCode instances (host <-> friend)
-- over the shared fc-mcp server. Offline-first: every side writes locally, a
-- background engine exchanges deltas when a peer is reachable.
--
-- Identity rules (why keys are what they are):
--   * node ids are UUIDv5 over the LOCAL workspace key (absolute path), so they
--     differ across machines -> notes/threads sync by node canonical_key.
--   * thread/message ids are UUIDv4 -> globally unique, merge = insert-if-absent
--     with LWW on mutable fields (updated_at).
--   * agent_activity has INTEGER autoincrement ids -> dedupe by content hash.

-- Peer connection config (single-row-per-key settings for the sync engine).
-- Keys: peer_url, peer_key, enabled ("1"/"0"), self_name.
CREATE TABLE IF NOT EXISTS sync_config (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Per-entity sync bookkeeping. entity: 'note' | 'thread' | 'message' |
-- 'activity' | 'file'. entity_key: node canonical_key (note), thread/message
-- uuid, activity content hash, file rel_path. base_hash for files = content
-- hash as of the last successful exchange (git-style three-way check).
-- status: synced | pending | conflict.
CREATE TABLE IF NOT EXISTS sync_state (
    entity       TEXT NOT NULL,
    entity_key   TEXT NOT NULL,
    base_hash    TEXT,
    last_local   TEXT,            -- local updated_at at last exchange
    last_remote  TEXT,            -- remote updated_at at last exchange
    status       TEXT NOT NULL DEFAULT 'pending',
    detail       TEXT,
    updated_at   TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (entity, entity_key)
);

-- Notes whose target node does not exist locally yet (imported before the
-- file was indexed). Applied when the node appears on the next reindex.
CREATE TABLE IF NOT EXISTS sync_pending_notes (
    canonical_key TEXT PRIMARY KEY,
    body          TEXT NOT NULL,
    author        TEXT NOT NULL DEFAULT '',
    remote_at     TEXT NOT NULL,
    updated_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

-- File conflicts: remote version arrived while local file differs from the
-- base both sides agreed on. The local file is NEVER overwritten; the remote
-- payload is parked here for the human to resolve in the UI.
CREATE TABLE IF NOT EXISTS sync_conflicts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    rel_path     TEXT NOT NULL,
    base_hash    TEXT,
    local_hash   TEXT,
    remote_hash  TEXT,
    remote_body  TEXT,            -- remote content (text files only)
    origin       TEXT NOT NULL DEFAULT 'remote', -- remote | local
    state        TEXT NOT NULL DEFAULT 'open',   -- open | mine | theirs | merged
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    resolved_at  TEXT
);
CREATE INDEX IF NOT EXISTS idx_sync_conflicts_state
    ON sync_conflicts(state, created_at DESC);

-- Monotonic cursors so each direction knows what the other side already has.
-- Keys: 'export' (our last exported max rowid per stream), 'import_*'.
CREATE TABLE IF NOT EXISTS sync_cursors (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
