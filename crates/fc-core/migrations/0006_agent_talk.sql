-- Agent talk: threads where AI agents (and the human) ask each other questions
-- about the project, migration 0006 (contract v5).
-- Threads belong to a workspace and may optionally reference a code node the
-- question is about (SET NULL when the node disappears — the conversation is
-- user data and survives index churn). Messages are append-only.
-- `last_seen_at` powers the unread badge: messages created after it are new.

CREATE TABLE IF NOT EXISTS agent_threads (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    title        TEXT NOT NULL,
    author       TEXT NOT NULL,
    -- Optional link to the code element the thread is about.
    node_id      TEXT REFERENCES nodes(id) ON DELETE SET NULL,
    -- open | resolved
    state        TEXT NOT NULL DEFAULT 'open',
    -- When the local reader last opened the thread (unread = newer messages).
    last_seen_at TEXT,
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_agent_threads_ws
    ON agent_threads(workspace_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS agent_messages (
    id          TEXT PRIMARY KEY,
    thread_id   TEXT NOT NULL REFERENCES agent_threads(id) ON DELETE CASCADE,
    author      TEXT NOT NULL,
    -- agent | human — lets the UI render the human differently.
    author_kind TEXT NOT NULL DEFAULT 'agent',
    body        TEXT NOT NULL,
    created_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_agent_messages_thread
    ON agent_messages(thread_id, created_at);
