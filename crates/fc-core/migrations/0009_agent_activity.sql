-- Agent activity (contract v6 extension, migration 0009): where each agent
-- works RIGHT NOW (file/line/symbol) and a rolling journal of what it did.
-- The presence row gains a location; agent_activity is an append-only log
-- capped per agent so the UI can show "history of what the agent is doing".
-- Same rule as presence: ephemeral coordination data, never indexed.

ALTER TABLE agent_presence ADD COLUMN file   TEXT;         -- current file (rel path)
ALTER TABLE agent_presence ADD COLUMN line   INTEGER;      -- current line (optional)
ALTER TABLE agent_presence ADD COLUMN symbol TEXT;          -- current symbol (optional)

CREATE TABLE IF NOT EXISTS agent_activity (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    agent        TEXT NOT NULL,
    -- Short action label: "claim", "release", "edit", "read", "note", "ask"…
    action       TEXT NOT NULL,
    -- Workspace-relative path the action touched (optional).
    path         TEXT,
    line         INTEGER,
    -- Free-form detail the agent gives ("fixing collision bug").
    note         TEXT,
    at           TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_agent_activity_agent
    ON agent_activity(workspace_id, agent, id DESC);
