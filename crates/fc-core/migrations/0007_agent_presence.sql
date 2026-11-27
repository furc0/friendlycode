-- Agent presence: who is online and who is editing what, migration 0007
-- (contract v6). Agents announce themselves (heartbeat) and CLAIM the files
-- they are about to edit, so two agents never silently edit the same file.
-- Claims carry a TTL: a crashed agent's claim expires and can be taken over.
-- Presence is ephemeral coordination data, not code facts — the indexer
-- never touches it (same rule as notes and agent talk).

CREATE TABLE IF NOT EXISTS agent_presence (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    agent        TEXT NOT NULL,
    -- Free-form role shown in the UI, e.g. "indexer", "tester".
    role         TEXT,
    -- idle | editing | asking (advisory, agents update it themselves).
    status       TEXT NOT NULL DEFAULT 'idle',
    -- Heartbeat: online = last_seen_at within the presence TTL.
    last_seen_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (workspace_id, agent)
);

CREATE TABLE IF NOT EXISTS agent_claims (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    -- Normalized workspace-relative path (forward slashes), the claim unit.
    path         TEXT NOT NULL,
    agent        TEXT NOT NULL,
    -- Optional "why" the agent gives (e.g. "fixing collision bug").
    note         TEXT,
    claimed_at   TEXT NOT NULL DEFAULT (datetime('now')),
    -- Claim is held until expires_at; renew by claiming again (same agent).
    expires_at   TEXT NOT NULL,
    PRIMARY KEY (workspace_id, path)
);

CREATE INDEX IF NOT EXISTS idx_agent_claims_agent
    ON agent_claims(workspace_id, agent);
