-- Agent requests: polite negotiation before touching a file/task, migration
-- 0008 (contract v7). An agent that wants to edit a file owned (claimed or
-- just busy) by another agent ASKS first; the owner answers with a verdict:
--   allow             — go ahead
--   deny              — do not touch (claim is blocked server-side)
--   allow_with_limits — go ahead, but respect `limits` text
--   wait_until        — go ahead after `wait_until` timestamp
--   wait_until_done   — go ahead after the owner marks the request fulfilled
-- A pending/waiting request on a path BLOCKS fc_agent_claim for its author:
-- the verdict is binding, not advisory. Every request is mirrored into an
-- Agent Talk thread (`thread_id`) so the human sees the whole negotiation.
-- Like presence, this is coordination data — the indexer never touches it.

CREATE TABLE IF NOT EXISTS agent_requests (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    from_agent   TEXT NOT NULL,
    -- Intended recipient; NULL means "anyone may answer" (e.g. a human).
    to_agent     TEXT,
    -- What the asker wants to do ("refactor collision handling").
    subject      TEXT NOT NULL,
    -- Normalized workspace-relative path the request is about (optional:
    -- a request can be about a task with no single file).
    path         TEXT,
    -- pending | answered | fulfilled | withdrawn
    state        TEXT NOT NULL DEFAULT 'pending',
    -- Verdict set by the answerer (see header). NULL while pending.
    verdict      TEXT,
    -- Free-text restrictions for allow_with_limits.
    limits       TEXT,
    -- Gate timestamp for wait_until.
    wait_until   TEXT,
    -- Task description for wait_until_done ("after I finish #42").
    wait_task    TEXT,
    answered_by  TEXT,
    answered_at  TEXT,
    -- Linked Agent Talk thread carrying the human-visible dialog.
    thread_id    TEXT,
    created_at   TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_agent_requests_ws
    ON agent_requests(workspace_id, state);
CREATE INDEX IF NOT EXISTS idx_agent_requests_path
    ON agent_requests(workspace_id, path);
