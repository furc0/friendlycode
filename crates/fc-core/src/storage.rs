//! SQLite repository + migration runner.
//!
//! The database is a *derived* store: it can be deleted and rebuilt from
//! source + project metadata. Never store raw source code here.

use std::path::Path;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::contract::{
    AgentClaim, AgentMessage, AgentPresence, AgentRequest, AgentThread, AppSettings, ClaimOutcome, EdgeDto,
    EdgeType, EvidenceDto, FactState, FileEntry,
    NodeDto, NodeKind, NodeNote,
    Origin, SearchHit,
    SourceRange, VerificationState,
};
use crate::error::CoreError;

const MIGRATION_0001: &str = include_str!("../migrations/0001_init.sql");
const MIGRATION_0002: &str = include_str!("../migrations/0002_unresolved_refs.sql");
const MIGRATION_0003: &str = include_str!("../migrations/0003_settings.sql");
const MIGRATION_0004: &str = include_str!("../migrations/0004_notes.sql");
const MIGRATION_0005: &str = include_str!("../migrations/0005_file_mtime.sql");
const MIGRATION_0006: &str = include_str!("../migrations/0006_agent_talk.sql");
const MIGRATION_0007: &str = include_str!("../migrations/0007_agent_presence.sql");
const MIGRATION_0008: &str = include_str!("../migrations/0008_agent_requests.sql");
const MIGRATION_0009: &str = include_str!("../migrations/0009_agent_activity.sql");
const MIGRATION_0010: &str = include_str!("../migrations/0010_sync.sql");

/// Latest schema version shipped with this build.
pub const SCHEMA_VERSION: u32 = 10;

/// Open (or create) the index database and apply pending migrations.
pub fn open_db(path: impl AsRef<Path>) -> Result<Connection, CoreError> {
    let conn = Connection::open(path).map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    migrate(&conn)?;
    Ok(conn)
}

/// In-memory database for tests.
pub fn open_db_memory() -> Result<Connection, CoreError> {
    let conn = Connection::open_in_memory().map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    migrate(&conn)?;
    Ok(conn)
}

/// Apply embedded migrations inside transactions; record them in
/// `schema_migrations`. Idempotent and monotonic: refuses down-migration.
pub fn migrate(conn: &Connection) -> Result<u32, CoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version     INTEGER PRIMARY KEY,
            name        TEXT NOT NULL,
            applied_at  TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )
    .map_err(|e| CoreError::Migration(e.to_string()))?;

    let current: u32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .map_err(|e| CoreError::Migration(e.to_string()))?;

    if current > SCHEMA_VERSION {
        return Err(CoreError::Migration(format!(
            "database schema {current} is newer than application schema {SCHEMA_VERSION}"
        )));
    }

    let migrations: &[(u32, &str, &str)] = &[
        (1, "init", MIGRATION_0001),
        (2, "unresolved_refs", MIGRATION_0002),
        (3, "settings", MIGRATION_0003),
        (4, "notes", MIGRATION_0004),
        (5, "file_mtime", MIGRATION_0005),
        (6, "agent_talk", MIGRATION_0006),
        (7, "agent_presence", MIGRATION_0007),
        (8, "agent_requests", MIGRATION_0008),
        (9, "agent_activity", MIGRATION_0009),
        (10, "sync", MIGRATION_0010),
    ];
    for (version, name, sql) in migrations {
        if *version <= current {
            continue;
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| CoreError::Migration(e.to_string()))?;
        tx.execute_batch(sql)
            .map_err(|e| CoreError::Migration(format!("{name}: {e}")))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
            params![version, name],
        )
        .map_err(|e| CoreError::Migration(e.to_string()))?;
        tx.commit().map_err(|e| CoreError::Migration(e.to_string()))?;
    }
    Ok(SCHEMA_VERSION)
}

// ---------------------------------------------------------------------------
// App settings (contract v3, migration 0003)
// ---------------------------------------------------------------------------

const SETTING_AST_INDEX: &str = "ast_index";
const SETTING_AUTO_REFRESH: &str = "auto_refresh";

fn setting_bool(conn: &Connection, key: &str, default: bool) -> Result<bool, CoreError> {
    let v: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .ok();
    Ok(match v.as_deref() {
        Some("true") => true,
        Some("false") => false,
        // Missing row or garbage value: fall back to the documented default.
        _ => default,
    })
}

fn put_setting_bool(conn: &Connection, key: &str, value: bool) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO app_settings (key, value, updated_at)
         VALUES (?1, ?2, datetime('now'))
         ON CONFLICT(key) DO UPDATE SET
            value = excluded.value,
            updated_at = datetime('now')",
        params![key, if value { "true" } else { "false" }],
    )?;
    Ok(())
}

/// Read app settings; missing rows decode to [`crate::contract::AppSettings::default`].
pub fn get_settings(conn: &Connection) -> Result<AppSettings, CoreError> {
    let defaults = AppSettings::default();
    Ok(AppSettings {
        contract_version: crate::CONTRACT_VERSION,
        ast_index: setting_bool(conn, SETTING_AST_INDEX, defaults.ast_index)?,
        auto_refresh: setting_bool(conn, SETTING_AUTO_REFRESH, defaults.auto_refresh)?,
    })
}

/// Persist app settings (upserts both keys).
pub fn set_settings(conn: &Connection, s: &AppSettings) -> Result<(), CoreError> {
    put_setting_bool(conn, SETTING_AST_INDEX, s.ast_index)?;
    put_setting_bool(conn, SETTING_AUTO_REFRESH, s.auto_refresh)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Node notes (contract v4, migration 0004)
// ---------------------------------------------------------------------------

/// Read the user note attached to a node (None when no note exists yet).
pub fn get_note(conn: &Connection, node_id: &str) -> Result<Option<NodeNote>, CoreError> {
    let mut stmt = conn
        .prepare("SELECT node_id, body, created_at, updated_at FROM node_notes WHERE node_id = ?1")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let row = stmt
        .query_map(params![node_id], |r| {
            Ok(NodeNote {
                node_id: r.get(0)?,
                body: r.get(1)?,
                created_at: r.get(2)?,
                updated_at: r.get(3)?,
            })
        })
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .next()
        .transpose()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(row)
}

/// Create or update the note of a node. An empty body removes the note
/// (one note per node; blank note == no note). Returns the resulting note
/// or None when the body was blank.
pub fn set_note(conn: &Connection, node_id: &str, body: &str) -> Result<Option<NodeNote>, CoreError> {
    // The node must exist (any lifecycle state) — guards against notes
    // orphaned onto ids the UI invented.
    let exists: i64 = conn
        .query_row("SELECT COUNT(*) FROM nodes WHERE id = ?1", [node_id], |r| r.get(0))
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    if exists == 0 {
        return Err(CoreError::NotFound(node_id.to_string()));
    }
    if body.trim().is_empty() {
        delete_note(conn, node_id)?;
        return Ok(None);
    }
    conn.execute(
        "INSERT INTO node_notes (node_id, body, created_at, updated_at)
         VALUES (?1, ?2, datetime('now'), datetime('now'))
         ON CONFLICT(node_id) DO UPDATE SET
            body = excluded.body,
            updated_at = datetime('now')",
        params![node_id, body],
    )?;
    get_note(conn, node_id)
}

/// Delete the note of a node (no error when absent). Returns true if removed.
pub fn delete_note(conn: &Connection, node_id: &str) -> Result<bool, CoreError> {
    let n = conn.execute("DELETE FROM node_notes WHERE node_id = ?1", [node_id])?;
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Agent talk (contract v5, migration 0006)
// ---------------------------------------------------------------------------

fn map_thread(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentThread> {
    Ok(AgentThread {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        title: r.get(2)?,
        author: r.get(3)?,
        node_id: r.get(4)?,
        state: r.get(5)?,
        unread: r.get(6)?,
        last_seen_at: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

/// Columns of a thread SELECT; `?U` is the unread watermark (a bound param or
/// the column `t.last_seen_at`). Unread = messages newer than the watermark.
const THREAD_COLS: &str = "t.id, t.workspace_id, t.title, t.author, t.node_id, t.state, \
     (SELECT COUNT(*) FROM agent_messages m WHERE m.thread_id = t.id \
       AND (?U IS NULL OR m.created_at > ?U)), \
     t.last_seen_at, t.created_at, t.updated_at";

/// List threads of a workspace, most recently active first, each with the
/// number of messages newer than the reader's `last_seen_at`.
pub fn list_threads(conn: &Connection, workspace_id: &str) -> Result<Vec<AgentThread>, CoreError> {
    let sql = format!(
        "SELECT {} FROM agent_threads t WHERE t.workspace_id = ?1 \
         ORDER BY t.updated_at DESC",
        THREAD_COLS.replace("?U", "t.last_seen_at")
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![workspace_id], map_thread)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))
}

fn thread_row(conn: &Connection, thread_id: &str) -> Result<Option<AgentThread>, CoreError> {
    // Unread is computed against the thread's CURRENT last_seen (before any
    // mark-seen refresh), so opening a thread can report what was new.
    let sql = format!(
        "SELECT {} FROM agent_threads t WHERE t.id = ?1",
        THREAD_COLS.replace("?U", "t.last_seen_at")
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let row = stmt
        .query_map(params![thread_id], map_thread)
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .next()
        .transpose()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(row)
}

/// Messages of a thread, oldest first.
pub fn thread_messages(
    conn: &Connection,
    thread_id: &str,
) -> Result<Vec<AgentMessage>, CoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, thread_id, author, author_kind, body, created_at
             FROM agent_messages WHERE thread_id = ?1
             ORDER BY created_at ASC, rowid ASC",
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![thread_id], |r| {
            Ok(AgentMessage {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                author: r.get(2)?,
                author_kind: r.get(3)?,
                body: r.get(4)?,
                created_at: r.get(5)?,
            })
        })
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))
}

fn map_message_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentMessage> {
    Ok(AgentMessage {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        author: r.get(2)?,
        author_kind: r.get(3)?,
        body: r.get(4)?,
        created_at: r.get(5)?,
    })
}

/// Create a thread with its opening message (single transaction).
/// Validates: workspace exists; when `node_id` is given, the node exists.
pub fn create_thread(
    conn: &Connection,
    workspace_id: &str,
    title: &str,
    author: &str,
    author_kind: &str,
    node_id: Option<&str>,
    body: &str,
) -> Result<AgentThread, CoreError> {
    let ws: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM workspaces WHERE id = ?1",
            [workspace_id],
            |r| r.get(0),
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    if ws == 0 {
        return Err(CoreError::NotFound(workspace_id.to_string()));
    }
    if let Some(nid) = node_id {
        let exists: i64 = conn
            .query_row("SELECT COUNT(*) FROM nodes WHERE id = ?1", [nid], |r| r.get(0))
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        if exists == 0 {
            return Err(CoreError::NotFound(nid.to_string()));
        }
    }
    let thread_id = uuid::Uuid::new_v4().to_string();
    let msg_id = uuid::Uuid::new_v4().to_string();
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.execute(
        "INSERT INTO agent_threads (id, workspace_id, title, author, node_id, state)
         VALUES (?1, ?2, ?3, ?4, ?5, 'open')",
        params![thread_id, workspace_id, title, author, node_id],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.execute(
        "INSERT INTO agent_messages (id, thread_id, author, author_kind, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![msg_id, thread_id, author, author_kind, body],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
    thread_row(conn, &thread_id)?
        .ok_or_else(|| CoreError::Internal("thread vanished after insert".into()))
}

/// Append a reply to a thread; bumps `updated_at` so the list re-sorts.
pub fn post_message(
    conn: &Connection,
    thread_id: &str,
    author: &str,
    author_kind: &str,
    body: &str,
) -> Result<AgentMessage, CoreError> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_threads WHERE id = ?1",
            [thread_id],
            |r| r.get(0),
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    if exists == 0 {
        return Err(CoreError::NotFound(thread_id.to_string()));
    }
    let msg_id = uuid::Uuid::new_v4().to_string();
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.execute(
        "INSERT INTO agent_messages (id, thread_id, author, author_kind, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![msg_id, thread_id, author, author_kind, body],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.execute(
        "UPDATE agent_threads SET updated_at = datetime('now') WHERE id = ?1",
        [thread_id],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.query_row(
        "SELECT id, thread_id, author, author_kind, body, created_at
         FROM agent_messages WHERE id = ?1",
        [msg_id.as_str()],
        map_message_row,
    )
    .map_err(|e| CoreError::Storage(e.to_string()))
}

/// Read a thread with its transcript (unread computed against last_seen).
pub fn get_thread(
    conn: &Connection,
    thread_id: &str,
) -> Result<Option<(AgentThread, Vec<AgentMessage>)>, CoreError> {
    let Some(thread) = thread_row(conn, thread_id)? else {
        return Ok(None);
    };
    let messages = thread_messages(conn, thread_id)?;
    Ok(Some((thread, messages)))
}

/// Mark a thread as seen by the local reader (clears the unread badge).
pub fn mark_thread_seen(conn: &Connection, thread_id: &str) -> Result<bool, CoreError> {
    let n = conn
        .execute(
            "UPDATE agent_threads SET last_seen_at = datetime('now') WHERE id = ?1",
            [thread_id],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(n > 0)
}

/// Set the thread state (`open` | `resolved`). Returns the updated thread.
pub fn set_thread_state(
    conn: &Connection,
    thread_id: &str,
    state: &str,
) -> Result<AgentThread, CoreError> {
    if state != "open" && state != "resolved" {
        return Err(CoreError::Parse(format!("unknown thread state: {state}")));
    }
    let n = conn
        .execute(
            "UPDATE agent_threads SET state = ?2, updated_at = datetime('now') WHERE id = ?1",
            params![thread_id, state],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    if n == 0 {
        return Err(CoreError::NotFound(thread_id.to_string()));
    }
    thread_row(conn, thread_id)?
        .ok_or_else(|| CoreError::Internal("thread vanished after update".into()))
}

/// Delete a thread with its messages (cascade). True when it existed.
pub fn delete_thread(conn: &Connection, thread_id: &str) -> Result<bool, CoreError> {
    let n = conn
        .execute("DELETE FROM agent_threads WHERE id = ?1", [thread_id])
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(n > 0)
}


// ---------------------------------------------------------------------------
// Agent presence (contract v6, migration 0007)
// ---------------------------------------------------------------------------

use crate::contract::{
    AgentActivity, DEFAULT_CLAIM_TTL_SECS, MAX_CLAIM_TTL_SECS, PRESENCE_TTL_SECS,
};

/// How many journal rows are kept per agent (append-only, oldest trimmed).
pub const ACTIVITY_KEEP: i64 = 200;

/// Normalize a workspace-relative path for claim keys: forward slashes,
/// no leading "./" or "/", lowercase (Windows paths are case-insensitive,
/// and the claim unit must match regardless of how the agent typed it).
pub fn normalize_claim_path(rel_path: &str) -> String {
    rel_path
        .replace('\\', "/")
        .trim()
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_lowercase()
}

fn norm_status(status: Option<&str>) -> Result<String, CoreError> {
    match status.unwrap_or("idle").trim() {
        "" | "idle" => Ok("idle".into()),
        "editing" => Ok("editing".into()),
        "asking" => Ok("asking".into()),
        other => Err(CoreError::Parse(format!("unknown presence status: {other}"))),
    }
}

fn norm_role(role: Option<&str>) -> Option<String> {
    let r = role?.trim();
    if r.is_empty() {
        None
    } else {
        Some(r.chars().take(64).collect())
    }
}

fn require_workspace(conn: &Connection, workspace_id: &str) -> Result<(), CoreError> {
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM workspaces WHERE id = ?1",
            [workspace_id],
            |r| r.get(0),
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    if n == 0 {
        return Err(CoreError::NotFound(workspace_id.to_string()));
    }
    Ok(())
}

/// Heartbeat: register/refresh an agent's presence row. Presence exists
/// independently of the map view — an agent that only opened a file (or
/// nothing at all) is still visible via heartbeat + claims.
/// `file`/`line`/`symbol` set where the agent works right now; `None`
/// keeps the previously reported location (COALESCE semantics).
pub fn heartbeat(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    role: Option<&str>,
    status: Option<&str>,
    file: Option<&str>,
    line: Option<i64>,
    symbol: Option<&str>,
) -> Result<AgentPresence, CoreError> {
    require_workspace(conn, workspace_id)?;
    let status = norm_status(status)?;
    let role = norm_role(role);
    let file = file.map(|f| f.trim().to_string()).filter(|f| !f.is_empty());
    let symbol = symbol.map(|s| s.trim().chars().take(120).collect::<String>()).filter(|s| !s.is_empty());
    conn.execute(
        "INSERT INTO agent_presence (workspace_id, agent, role, status, last_seen_at, file, line, symbol)
         VALUES (?1, ?2, ?3, ?4, datetime('now'), ?5, ?6, ?7)
         ON CONFLICT(workspace_id, agent) DO UPDATE SET
            role = COALESCE(excluded.role, agent_presence.role),
            status = excluded.status,
            last_seen_at = datetime('now'),
            file = COALESCE(excluded.file, agent_presence.file),
            line = COALESCE(excluded.line, agent_presence.line),
            symbol = COALESCE(excluded.symbol, agent_presence.symbol)",
        params![workspace_id, agent, role, status, file, line, symbol],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    presence_of(conn, workspace_id, agent)?
        .ok_or_else(|| CoreError::Internal("presence vanished after upsert".into()))
}

/// Append one entry to the agent's activity journal and trim the oldest
/// rows beyond ACTIVITY_KEEP for this agent.
pub fn log_activity(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    action: &str,
    path: Option<&str>,
    line: Option<i64>,
    note: Option<&str>,
) -> Result<AgentActivity, CoreError> {
    require_workspace(conn, workspace_id)?;
    let action = action.trim();
    if action.is_empty() {
        return Err(CoreError::Parse("activity action must not be empty".into()));
    }
    let action: String = action.chars().take(40).collect();
    let path = path
        .map(normalize_claim_path)
        .filter(|p| !p.is_empty());
    let note = note.map(|n| n.trim().chars().take(500).collect::<String>()).filter(|n| !n.is_empty());
    conn.execute(
        "INSERT INTO agent_activity (workspace_id, agent, action, path, line, note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![workspace_id, agent, action, path, line, note],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.execute(
        "DELETE FROM agent_activity WHERE workspace_id = ?1 AND agent = ?2
           AND id NOT IN (
             SELECT id FROM agent_activity WHERE workspace_id = ?1 AND agent = ?2
             ORDER BY id DESC LIMIT ?3)",
        params![workspace_id, agent, ACTIVITY_KEEP],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    let id = conn.last_insert_rowid();
    let at: String = conn.query_row("SELECT datetime('now')", [], |r| r.get(0))?;
    Ok(AgentActivity {
        id,
        agent: agent.to_string(),
        action,
        path,
        line,
        note,
        at,
    })
}

/// Journal entries, newest first; optionally only for one agent.
pub fn activity_list(
    conn: &Connection,
    workspace_id: &str,
    agent: Option<&str>,
    limit: i64,
) -> Result<Vec<AgentActivity>, CoreError> {
    let limit = limit.clamp(1, ACTIVITY_KEEP * 5) as i64;
    let sql = match agent {
        Some(_) =>
            "SELECT id, agent, action, path, line, note, at FROM agent_activity
             WHERE workspace_id = ?1 AND agent = ?2 ORDER BY id DESC LIMIT ?3",
        None =>
            "SELECT id, agent, action, path, line, note, at FROM agent_activity
             WHERE workspace_id = ?1 ORDER BY id DESC LIMIT ?2",
    };
    let mut stmt = conn.prepare(sql).map_err(|e| CoreError::Storage(e.to_string()))?;
    let rows = match agent {
        Some(a) => stmt.query_map(params![workspace_id, a, limit], map_activity),
        None => stmt.query_map(params![workspace_id, limit], map_activity),
    }
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))
}

fn map_activity(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentActivity> {
    Ok(AgentActivity {
        id: r.get(0)?,
        agent: r.get(1)?,
        action: r.get(2)?,
        path: r.get(3)?,
        line: r.get(4)?,
        note: r.get(5)?,
        at: r.get(6)?,
    })
}

fn map_claim(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentClaim> {
    Ok(AgentClaim {
        path: r.get(0)?,
        agent: r.get(1)?,
        note: r.get(2)?,
        claimed_at: r.get(3)?,
        expires_at: r.get(4)?,
        active: r.get::<_, i64>(5)? != 0,
    })
}

const CLAIM_COLS: &str = "path, agent, note, claimed_at, expires_at, \
     (expires_at > datetime('now'))";

/// Claim a file for editing. Granted when nobody else holds an unexpired
/// claim; re-claiming one's own file renews the TTL. On conflict the current
/// holder is reported (name + note + expiry) so the caller can ask in talk.
pub fn claim_file(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    rel_path: &str,
    note: Option<&str>,
    ttl_secs: Option<i64>,
) -> Result<ClaimOutcome, CoreError> {
    require_workspace(conn, workspace_id)?;
    let path = normalize_claim_path(rel_path);
    if path.is_empty() {
        return Err(CoreError::Parse("claim path must not be empty".into()));
    }
    let ttl = match ttl_secs {
        None => DEFAULT_CLAIM_TTL_SECS,
        Some(t) => t.clamp(1, MAX_CLAIM_TTL_SECS),
    };
    let note = note.map(|n| n.trim()).filter(|n| !n.is_empty());

    // Existing unexpired claim on this path?
    let holder: Option<AgentClaim> = conn
        .query_row(
            &format!(
                "SELECT {CLAIM_COLS} FROM agent_claims \
                 WHERE workspace_id = ?1 AND path = ?2 AND expires_at > datetime('now')"
            ),
            params![workspace_id, path],
            map_claim,
        )
        .ok();
    if let Some(h) = &holder {
        if h.agent != agent {
            return Ok(ClaimOutcome {
                granted: false,
                claim: h.clone(),
                conflict: Some(h.clone()),
                blocked_by: None,
                reason: Some(format!(
                    "{} is editing this file until {}{} — ask in Agent Talk before touching it",
                    h.agent,
                    h.expires_at,
                    h.note.as_deref().map(|n| format!(" ({n})")).unwrap_or_default()
                )),
            });
        }
    }

    // Binding verdicts: a pending or restrictive request by THIS agent on
    // this path blocks its claim until the answerer allows (or the gate
    // passes). Renewing a claim this agent already holds is always allowed.
    if holder.is_none() {
        if let Some(req) = blocking_request(conn, workspace_id, &path, agent)? {
            let claim = AgentClaim {
                path: path.clone(),
                agent: agent.to_string(),
                note: note.map(|s| s.to_string()),
                claimed_at: String::new(),
                expires_at: String::new(),
                active: false,
            };
            return Ok(ClaimOutcome {
                granted: false,
                claim,
                conflict: None,
                blocked_by: Some(req.clone()),
                reason: Some(request_block_reason(&req)),
            });
        }
    }

    let tx = conn
        .unchecked_transaction()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    // A well-behaved agent works on one file at a time: drop its stale
    // claims before taking a NEW one (re-claim of own file just renews).
    if holder.is_none() {
        tx.execute(
            "DELETE FROM agent_claims WHERE workspace_id = ?1 AND agent = ?2",
            params![workspace_id, agent],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    }
    tx.execute(
        "INSERT INTO agent_claims (workspace_id, path, agent, note, claimed_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, datetime('now'), datetime('now', '+' || ?5 || ' seconds'))
         ON CONFLICT(workspace_id, path) DO UPDATE SET
            agent = excluded.agent,
            note = COALESCE(excluded.note, agent_claims.note),
            claimed_at = datetime('now'),
            expires_at = excluded.expires_at",
        params![workspace_id, path, agent, note, ttl],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    // Claiming implies editing: heartbeat the presence row so the agent is
    // online on the map even if it never sent fc_agent_hello. The claimed
    // file becomes the agent's current location (migration 0009).
    tx.execute(
        "INSERT INTO agent_presence (workspace_id, agent, role, status, last_seen_at, file)
         VALUES (?1, ?2, NULL, 'editing', datetime('now'), ?3)
         ON CONFLICT(workspace_id, agent) DO UPDATE SET
            status = 'editing',
            last_seen_at = datetime('now'),
            file = COALESCE(excluded.file, agent_presence.file)",
        params![workspace_id, agent, path],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;

    let claim: AgentClaim = conn.query_row(
        &format!("SELECT {CLAIM_COLS} FROM agent_claims WHERE workspace_id = ?1 AND path = ?2"),
        params![workspace_id, path],
        map_claim,
    )?;
    // If access came from an answered request, surface its limits in reason.
    let reason = granting_request(conn, workspace_id, &path, agent)?
        .and_then(|q| match q.verdict.as_deref() {
            Some("allow_with_limits") => Some(format!(
                "Allowed by {} with LIMITS you must respect: {}",
                q.answered_by.as_deref().unwrap_or("?"),
                q.limits.unwrap_or_default()
            )),
            Some("allow") => Some(format!(
                "Allowed by {} — go ahead",
                q.answered_by.as_deref().unwrap_or("?")
            )),
            _ => None,
        });
    Ok(ClaimOutcome {
        granted: true,
        claim,
        conflict: None,
        blocked_by: None,
        reason,
    })
}

/// Release a claim. A claim held by another agent is never removed
/// (returns false). True when this agent's claim existed and is gone.
pub fn release_claim(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    rel_path: &str,
) -> Result<bool, CoreError> {
    let path = normalize_claim_path(rel_path);
    let n = conn
        .execute(
            "DELETE FROM agent_claims WHERE workspace_id = ?1 AND path = ?2 AND agent = ?3",
            params![workspace_id, path, agent],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(n > 0)
}

/// One agent's presence (heartbeat + active claims). None when unknown.
pub fn presence_of(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
) -> Result<Option<AgentPresence>, CoreError> {
    let row = conn
        .query_row(
            "SELECT agent, role, status, last_seen_at,
                    (last_seen_at > datetime('now', ?2)),
                    file, line, symbol
             FROM agent_presence WHERE workspace_id = ?1 AND agent = ?3",
            params![workspace_id, format!("-{PRESENCE_TTL_SECS} seconds"), agent],
            |r| {
                Ok(AgentPresence {
                    agent: r.get(0)?,
                    role: r.get(1)?,
                    status: r.get(2)?,
                    last_seen_at: r.get(3)?,
                    online: r.get::<_, i64>(4)? != 0,
                    claims: Vec::new(),
                    file: r.get(5)?,
                    line: r.get(6)?,
                    symbol: r.get(7)?,
                })
            },
        )
        .ok();
    match row {
        Some(mut p) => {
            p.claims = agent_claims(conn, workspace_id, Some(agent))?;
            Ok(Some(p))
        }
        None => Ok(None),
    }
}

/// Active (unexpired) claims, optionally filtered by agent.
pub fn agent_claims(
    conn: &Connection,
    workspace_id: &str,
    agent: Option<&str>,
) -> Result<Vec<AgentClaim>, CoreError> {
    let sql = match agent {
        Some(_) => format!(
            "SELECT {CLAIM_COLS} FROM agent_claims \
             WHERE workspace_id = ?1 AND agent = ?2 AND expires_at > datetime('now') \
             ORDER BY path"
        ),
        None => format!(
            "SELECT {CLAIM_COLS} FROM agent_claims \
             WHERE workspace_id = ?1 AND expires_at > datetime('now') \
             ORDER BY path"
        ),
    };
    let mut stmt = conn.prepare(&sql).map_err(|e| CoreError::Storage(e.to_string()))?;
    let rows = match agent {
        Some(a) => stmt.query_map(params![workspace_id, a], map_claim),
        None => stmt.query_map(params![workspace_id], map_claim),
    }
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))
}

/// Snapshot for the UI: every agent that heartbeated or claimed something,
/// with online flag and active claims (most recently seen first).
pub fn presence_snapshot(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Vec<AgentPresence>, CoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT agent, role, status, last_seen_at,
                    (last_seen_at > datetime('now', ?2)),
                    file, line, symbol
             FROM agent_presence WHERE workspace_id = ?1
             ORDER BY last_seen_at DESC, agent",
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let mut agents: Vec<AgentPresence> = stmt
        .query_map(
            params![workspace_id, format!("-{PRESENCE_TTL_SECS} seconds")],
            |r| {
                Ok(AgentPresence {
                    agent: r.get(0)?,
                    role: r.get(1)?,
                    status: r.get(2)?,
                    last_seen_at: r.get(3)?,
                    online: r.get::<_, i64>(4)? != 0,
                    claims: Vec::new(),
                    file: r.get(5)?,
                    line: r.get(6)?,
                    symbol: r.get(7)?,
                })
            },
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    for p in &mut agents {
        p.claims = agent_claims(conn, workspace_id, Some(&p.agent))?;
    }
    Ok(agents)
}

/// Forget an agent entirely (presence + claims). True when it existed.
pub fn remove_presence(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
) -> Result<bool, CoreError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.execute(
        "DELETE FROM agent_claims WHERE workspace_id = ?1 AND agent = ?2",
        params![workspace_id, agent],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    let n = tx
        .execute(
            "DELETE FROM agent_presence WHERE workspace_id = ?1 AND agent = ?2",
            params![workspace_id, agent],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7, migration 0008): ask before you touch
// ---------------------------------------------------------------------------

use crate::contract::REQUEST_VERDICTS;

const REQUEST_COLS: &str = "id, from_agent, to_agent, subject, path, state, \
     verdict, limits, wait_until, wait_task, answered_by, answered_at, \
     thread_id, created_at";

fn map_request(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRequest> {
    Ok(AgentRequest {
        id: r.get(0)?,
        from_agent: r.get(1)?,
        to_agent: r.get(2)?,
        subject: r.get(3)?,
        path: r.get(4)?,
        state: r.get(5)?,
        verdict: r.get(6)?,
        limits: r.get(7)?,
        wait_until: r.get(8)?,
        wait_task: r.get(9)?,
        answered_by: r.get(10)?,
        answered_at: r.get(11)?,
        thread_id: r.get(12)?,
        created_at: r.get(13)?,
    })
}

fn now_sqlite(conn: &Connection) -> Result<String, CoreError> {
    conn.query_row("SELECT datetime('now')", [], |r| r.get(0))
        .map_err(|e| CoreError::Storage(e.to_string()))
}

/// The request that currently forbids `agent` from claiming `path`:
/// a pending request always blocks (no answer yet); otherwise the most
/// recently ANSWERED request decides (its verdict may still block).
pub fn blocking_request(
    conn: &Connection,
    workspace_id: &str,
    path: &str,
    agent: &str,
) -> Result<Option<AgentRequest>, CoreError> {
    let now = now_sqlite(conn)?;
    let pending = conn
        .query_row(
            &format!(
                "SELECT {REQUEST_COLS} FROM agent_requests \
                 WHERE workspace_id = ?1 AND path = ?2 AND from_agent = ?3 \
                   AND state = 'pending' \
                 ORDER BY created_at DESC LIMIT 1"
            ),
            params![workspace_id, path, agent],
            map_request,
        )
        .ok();
    if pending.is_some() {
        return Ok(pending);
    }
    let answered = conn
        .query_row(
            &format!(
                "SELECT {REQUEST_COLS} FROM agent_requests \
                 WHERE workspace_id = ?1 AND path = ?2 AND from_agent = ?3 \
                   AND state = 'answered' \
                 ORDER BY answered_at DESC, rowid DESC LIMIT 1"
            ),
            params![workspace_id, path, agent],
            map_request,
        )
        .ok();
    Ok(answered.filter(|q| q.blocks(&now)))
}

/// The newest answered request granting access (for surfacing limits).
fn granting_request(
    conn: &Connection,
    workspace_id: &str,
    path: &str,
    agent: &str,
) -> Result<Option<AgentRequest>, CoreError> {
    let now = now_sqlite(conn)?;
    let req = conn
        .query_row(
            &format!(
                "SELECT {REQUEST_COLS} FROM agent_requests \
                 WHERE workspace_id = ?1 AND path = ?2 AND from_agent = ?3 \
                   AND state = 'answered' \
                 ORDER BY answered_at DESC, rowid DESC LIMIT 1"
            ),
            params![workspace_id, path, agent],
            map_request,
        )
        .ok();
    Ok(req.filter(|q| !q.blocks(&now)))
}

/// Create a request ("may I work on X?") and mirror it into an Agent Talk
/// thread so the human sees the negotiation as a normal dialog.
#[allow(clippy::too_many_arguments)]
pub fn create_request(
    conn: &Connection,
    workspace_id: &str,
    from_agent: &str,
    to_agent: Option<&str>,
    subject: &str,
    rel_path: Option<&str>,
    note: Option<&str>,
) -> Result<AgentRequest, CoreError> {
    let subject = subject.trim();
    if subject.is_empty() {
        return Err(CoreError::Parse("request subject must not be empty".into()));
    }
    let path = rel_path
        .map(|p| normalize_claim_path(p))
        .filter(|p| !p.is_empty());
    let to = to_agent.map(|a| a.trim()).filter(|a| !a.is_empty());
    let note = note.map(|n| n.trim()).filter(|n| !n.is_empty());

    let mut body = format!("Запрос: {subject}");
    if let Some(p) = &path {
        body.push_str(&format!("\nФайл: {p}"));
    }
    if let Some(n) = note {
        body.push_str(&format!("\nДетали: {n}"));
    }
    body.push_str("\n— ответьте fc_agent_answer: разрешить / отклонить / с ограничениями / подождать");
    let thread = create_thread(
        conn,
        workspace_id,
        &format!("Запрос от {from_agent}: {subject}"),
        from_agent,
        "agent",
        None,
        &body,
    )?;

    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO agent_requests (id, workspace_id, from_agent, to_agent, subject, path, thread_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, workspace_id, from_agent, to, subject, path, thread.id],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    // Asking is presence-worthy: heartbeat as 'asking'.
    heartbeat(conn, workspace_id, from_agent, None, Some("asking"), None, None, None)?;
    request_row(conn, &id)?
        .ok_or_else(|| CoreError::Internal("request vanished after insert".into()))
}

fn request_row(conn: &Connection, id: &str) -> Result<Option<AgentRequest>, CoreError> {
    Ok(conn.query_row(
        &format!("SELECT {REQUEST_COLS} FROM agent_requests WHERE id = ?1"),
        [id],
        map_request,
    )
    .ok())
}

/// Answer a pending request with a binding verdict; mirrors into the thread.
pub fn answer_request(
    conn: &Connection,
    request_id: &str,
    by_agent: &str,
    verdict: &str,
    limits: Option<&str>,
    wait_until: Option<&str>,
    wait_task: Option<&str>,
) -> Result<AgentRequest, CoreError> {
    if !REQUEST_VERDICTS.contains(&verdict) {
        return Err(CoreError::Parse(format!(
            "verdict must be one of {}",
            REQUEST_VERDICTS.join(" | ")
        )));
    }
    let req = request_row(conn, request_id)?
        .ok_or_else(|| CoreError::NotFound(request_id.to_string()))?;
    if req.state != "pending" {
        return Err(CoreError::Parse(format!(
            "request is already {} — only pending requests can be answered",
            req.state
        )));
    }
    let limits = limits.map(|s| s.trim()).filter(|s| !s.is_empty());
    let wait_until = wait_until.map(|s| s.trim()).filter(|s| !s.is_empty());
    let wait_task = wait_task.map(|s| s.trim()).filter(|s| !s.is_empty());
    match verdict {
        "allow_with_limits" if limits.is_none() => {
            return Err(CoreError::Parse(
                "allow_with_limits requires limits text".into(),
            ))
        }
        "wait_until" if wait_until.is_none() => {
            return Err(CoreError::Parse(
                "wait_until requires an ISO timestamp (YYYY-MM-DD HH:MM:SS)".into(),
            ))
        }
        "wait_until_done" if wait_task.is_none() => {
            return Err(CoreError::Parse(
                "wait_until_done requires wait_task describing the task".into(),
            ))
        }
        _ => {}
    }
    conn.execute(
        "UPDATE agent_requests SET state='answered', verdict=?2, limits=?3,
             wait_until=?4, wait_task=?5, answered_by=?6, answered_at=datetime('now')
         WHERE id=?1",
        params![request_id, verdict, limits, wait_until, wait_task, by_agent],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    if let Some(tid) = &req.thread_id {
        let human = match verdict {
            "allow" => "Разрешаю".to_string(),
            "deny" => "Отклоняю — не трогай это".to_string(),
            "allow_with_limits" => format!("Можно, но с ограничениями: {}", limits.unwrap_or("")),
            "wait_until" => format!("Можно, но подожди до {}", wait_until.unwrap_or("?")),
            "wait_until_done" => format!(
                "Можно, но когда закончу задачу: {}",
                wait_task.unwrap_or("")
            ),
            _ => verdict.to_string(),
        };
        post_message(conn, tid, by_agent, "agent", &human)?;
    }
    request_row(conn, request_id)?
        .ok_or_else(|| CoreError::Internal("request vanished after answer".into()))
}

/// Owner marks wait_until_done fulfilled → the asker may proceed now.
pub fn fulfill_request(
    conn: &Connection,
    request_id: &str,
    by_agent: &str,
) -> Result<AgentRequest, CoreError> {
    let req = request_row(conn, request_id)?
        .ok_or_else(|| CoreError::NotFound(request_id.to_string()))?;
    if req.answered_by.as_deref() != Some(by_agent) {
        return Err(CoreError::Parse(format!(
            "only {} can fulfill this request",
            req.answered_by.unwrap_or_else(|| "?".into())
        )));
    }
    conn.execute(
        "UPDATE agent_requests SET state='fulfilled' WHERE id=?1",
        [request_id],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    if let Some(tid) = &req.thread_id {
        post_message(conn, tid, by_agent, "agent", "Задача завершена — можешь приступать")?;
    }
    request_row(conn, request_id)?
        .ok_or_else(|| CoreError::Internal("request vanished after fulfill".into()))
}

/// The asker withdraws their request (no longer needed).
pub fn withdraw_request(
    conn: &Connection,
    request_id: &str,
    by_agent: &str,
) -> Result<AgentRequest, CoreError> {
    let req = request_row(conn, request_id)?
        .ok_or_else(|| CoreError::NotFound(request_id.to_string()))?;
    if req.from_agent != by_agent {
        return Err(CoreError::Parse(format!(
            "only {} can withdraw this request",
            req.from_agent
        )));
    }
    conn.execute(
        "UPDATE agent_requests SET state='withdrawn' WHERE id=?1",
        [request_id],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    request_row(conn, request_id)?
        .ok_or_else(|| CoreError::Internal("request vanished after withdraw".into()))
}

/// Requests for the UI/agents: live ones (pending/answered) by default.
pub fn list_requests(
    conn: &Connection,
    workspace_id: &str,
    agent: Option<&str>,
    include_closed: bool,
) -> Result<Vec<AgentRequest>, CoreError> {
    let mut sql = format!(
        "SELECT {REQUEST_COLS} FROM agent_requests WHERE workspace_id = ?1"
    );
    if !include_closed {
        sql.push_str(" AND state IN ('pending','answered')");
    }
    let mut args: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    args.push(Box::new(workspace_id.to_string()));
    if let Some(a) = agent {
        sql.push_str(" AND (from_agent = ?2 OR to_agent = ?2 OR answered_by = ?2)");
        args.push(Box::new(a.to_string()));
    }
    sql.push_str(" ORDER BY CASE state WHEN 'pending' THEN 0 WHEN 'answered' THEN 1 ELSE 2 END, created_at DESC");
    let mut stmt = conn.prepare(&sql).map_err(|e| CoreError::Storage(e.to_string()))?;
    let refs: Vec<&dyn rusqlite::types::ToSql> = args.iter().map(|a| a.as_ref()).collect();
    let rows = stmt
        .query_map(refs.as_slice(), map_request)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))
}

/// Human-readable explanation of why a claim was blocked by a verdict.
pub fn request_block_reason(req: &AgentRequest) -> String {
    match req.state.as_str() {
        "pending" => format!(
            "Your request '{}' is still pending — wait for {} to answer (fc_agent_answer) before claiming",
            req.subject,
            req.to_agent.as_deref().unwrap_or("the owner")
        ),
        "answered" => match req.verdict.as_deref() {
            Some("deny") => format!(
                "{} DENIED your request '{}' — do not touch this",
                req.answered_by.as_deref().unwrap_or("?"),
                req.subject
            ),
            Some("wait_until") => format!(
                "{} said: wait until {} for '{}'",
                req.answered_by.as_deref().unwrap_or("?"),
                req.wait_until.as_deref().unwrap_or("?"),
                req.subject
            ),
            Some("wait_until_done") => format!(
                "{} said: finish their task first ({}) — then fc_request_fulfill unlocks it",
                req.answered_by.as_deref().unwrap_or("?"),
                req.wait_task.as_deref().unwrap_or("?")
            ),
            _ => "blocked by a pending request".into(),
        },
        _ => "blocked".into(),
    }
}

pub fn schema_version(conn: &Connection) -> Result<u32, CoreError> {
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )
    .map_err(|e| CoreError::Storage(e.to_string()))
}

// ---------------------------------------------------------------------------
// Repository operations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewWorkspace {
    pub id: String,
    pub key: String,
    pub root_path: String,
    pub name: String,
}

pub fn upsert_workspace(conn: &Connection, w: &NewWorkspace) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO workspaces (id, key, root_path, name, schema_version)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
            root_path = excluded.root_path,
            name = excluded.name,
            schema_version = excluded.schema_version,
            updated_at = datetime('now')",
        params![w.id, w.key, w.root_path, w.name, SCHEMA_VERSION as i64],
    )?;
    Ok(())
}

pub fn upsert_file(
    conn: &Connection,
    id: &str,
    workspace_id: &str,
    canonical_key: &str,
    rel_path: &str,
    size_bytes: u64,
    content_hash: &str,
    mtime_ms: i64,
) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO files (id, workspace_id, canonical_key, rel_path, size_bytes, content_hash, mtime_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET
            size_bytes = excluded.size_bytes,
            content_hash = excluded.content_hash,
            mtime_ms = excluded.mtime_ms,
            lifecycle_state = 'current',
            updated_at = datetime('now')",
        params![id, workspace_id, canonical_key, rel_path, size_bytes as i64, content_hash, mtime_ms],
    )?;
    Ok(())
}

/// Refresh the recorded mtime of a file without touching its content hash
/// (used when a hash-match skip proves the file is unchanged despite a
/// moved mtime — the next staleness check then stays cheap).
pub fn set_file_mtime(conn: &Connection, file_id: &str, mtime_ms: i64) -> Result<(), CoreError> {
    conn.execute(
        "UPDATE files SET mtime_ms = ?2 WHERE id = ?1",
        params![file_id, mtime_ms],
    )?;
    Ok(())
}

pub fn upsert_node(conn: &Connection, n: &NodeDto) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO nodes (id, workspace_id, kind, canonical_key, name, qualified_name,
                            file_id, parent_id, language, signature, content_hash,
                            extractor_version, lifecycle_state)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            qualified_name = excluded.qualified_name,
            file_id = excluded.file_id,
            parent_id = excluded.parent_id,
            signature = excluded.signature,
            content_hash = excluded.content_hash,
            extractor_version = excluded.extractor_version,
            lifecycle_state = excluded.lifecycle_state,
            updated_at = datetime('now')",
        params![
            n.id,
            n.workspace_id,
            kind_str(n.kind),
            n.canonical_key,
            n.name,
            n.qualified_name,
            n.file_id,
            n.parent_id,
            n.language,
            n.signature,
            n.content_hash,
            n.extractor_version,
            fact_state_str(n.lifecycle_state),
        ],
    )?;
    // Persist the primary source location when known (Phase 3 navigation:
    // "open in editor" and source snippets need line ranges; index.rs passes
    // them through NodeDto.source_range). Replaced wholesale on re-index.
    if let (Some(file_id), Some(range)) = (n.file_id.as_deref(), n.source_range.as_ref()) {
        conn.execute("DELETE FROM node_locations WHERE node_id = ?1", [&n.id])?;
        conn.execute(
            "INSERT INTO node_locations (node_id, file_id, start_byte, end_byte,
                                         start_line, start_col, end_line, end_col, is_primary)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,1)",
            params![
                n.id,
                file_id,
                range.start_byte as i64,
                range.end_byte as i64,
                range.start_line as i64,
                range.start_col as i64,
                range.end_line as i64,
                range.end_col as i64,
            ],
        )?;
    }
    Ok(())
}

/// Primary source location of a node, if indexed.
pub fn node_location(conn: &Connection, node_id: &str) -> Result<Option<SourceRange>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT start_byte, end_byte, start_line, start_col, end_line, end_col
         FROM node_locations WHERE node_id = ?1 AND is_primary = 1 LIMIT 1",
    )?;
    let mut rows = stmt.query_map([node_id], |r| {
        Ok(SourceRange {
            start_byte: r.get::<_, i64>(0)? as u64,
            end_byte: r.get::<_, i64>(1)? as u64,
            start_line: r.get::<_, i64>(2)? as u32,
            start_col: r.get::<_, i64>(3)? as u32,
            end_line: r.get::<_, i64>(4)? as u32,
            end_col: r.get::<_, i64>(5)? as u32,
        })
    })?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

pub fn kind_str(k: NodeKind) -> &'static str {
    match k {
        NodeKind::Workspace => "workspace",
        NodeKind::Directory => "directory",
        NodeKind::File => "file",
        NodeKind::Module => "module",
        NodeKind::Function => "function",
        NodeKind::Method => "method",
        NodeKind::Class => "class",
        NodeKind::Interface => "interface",
        NodeKind::Trait => "trait",
        NodeKind::Enum => "enum",
        NodeKind::TypeAlias => "type_alias",
        NodeKind::Constant => "constant",
        NodeKind::Variable => "variable",
        NodeKind::Field => "field",
        NodeKind::Parameter => "parameter",
        NodeKind::Macro => "macro",
        NodeKind::UiComponent => "ui_component",
        NodeKind::Event => "event",
        NodeKind::State => "state",
        NodeKind::ApiEndpoint => "api_endpoint",
        NodeKind::Asset => "asset",
        NodeKind::Configuration => "configuration",
        NodeKind::Test => "test",
        NodeKind::Feature => "feature",
        NodeKind::Workflow => "workflow",
        NodeKind::WorkflowStep => "workflow_step",
        NodeKind::Constraint => "constraint",
        NodeKind::ExternalDependency => "external_dependency",
    }
}

fn fact_state_str(s: FactState) -> &'static str {
    match s {
        FactState::Current => "current",
        FactState::Stale => "stale",
        FactState::Unresolved => "unresolved",
        FactState::Removed => "removed",
    }
}

fn fact_state_from(s: &str) -> FactState {
    match s {
        "stale" => FactState::Stale,
        "unresolved" => FactState::Unresolved,
        "removed" => FactState::Removed,
        _ => FactState::Current,
    }
}

fn kind_from(s: &str) -> NodeKind {
    match s {
        "workspace" => NodeKind::Workspace,
        "directory" => NodeKind::Directory,
        "file" => NodeKind::File,
        "module" => NodeKind::Module,
        "function" => NodeKind::Function,
        "method" => NodeKind::Method,
        "class" => NodeKind::Class,
        "interface" => NodeKind::Interface,
        "trait" => NodeKind::Trait,
        "enum" => NodeKind::Enum,
        "type_alias" => NodeKind::TypeAlias,
        "constant" => NodeKind::Constant,
        "variable" => NodeKind::Variable,
        "field" => NodeKind::Field,
        "parameter" => NodeKind::Parameter,
        "macro" => NodeKind::Macro,
        "ui_component" => NodeKind::UiComponent,
        "event" => NodeKind::Event,
        "state" => NodeKind::State,
        "api_endpoint" => NodeKind::ApiEndpoint,
        "asset" => NodeKind::Asset,
        "configuration" => NodeKind::Configuration,
        "test" => NodeKind::Test,
        "feature" => NodeKind::Feature,
        "workflow" => NodeKind::Workflow,
        "workflow_step" => NodeKind::WorkflowStep,
        "constraint" => NodeKind::Constraint,
        "external_dependency" => NodeKind::ExternalDependency,
        _ => NodeKind::Module,
    }
}

pub fn kind_str_pub(k: NodeKind) -> &'static str {
    kind_str(k)
}

pub fn kind_from_pub(s: &str) -> NodeKind {
    kind_from(s)
}

pub fn edge_type_str_pub(e: EdgeType) -> &'static str {
    edge_type_str(e)
}

pub fn edge_type_from_pub(s: &str) -> EdgeType {
    edge_type_from(s)
}

pub fn origin_from_pub(s: &str) -> Origin {
    origin_from(s)
}

pub fn get_node(conn: &Connection, id: &str) -> Result<Option<NodeDto>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, canonical_key, name, qualified_name, workspace_id, file_id,
                parent_id, language, signature, content_hash, extractor_version,
                lifecycle_state, created_at, updated_at
         FROM nodes WHERE id = ?1",
    )?;
    let mut rows = stmt.query_map([id], map_node)?;
    match rows.next() {
        Some(r) => {
            let mut node = r?;
            node.source_range = node_location(conn, &node.id)?;
            Ok(Some(node))
        }
        None => Ok(None),
    }
}

fn map_node(r: &rusqlite::Row) -> rusqlite::Result<NodeDto> {
    let kind_s: String = r.get(1)?;
    let state_s: String = r.get(12)?;
    Ok(NodeDto {
        id: r.get(0)?,
        kind: kind_from(&kind_s),
        canonical_key: r.get(2)?,
        name: r.get(3)?,
        qualified_name: r.get(4)?,
        workspace_id: r.get(5)?,
        file_id: r.get(6)?,
        parent_id: r.get(7)?,
        language: r.get(8)?,
        signature: r.get(9)?,
        content_hash: r.get(10)?,
        extractor_version: r.get(11)?,
        lifecycle_state: fact_state_from(&state_s),
        source_range: None,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

/// Search by name/qualified name/path with a simple deterministic score
/// (exact name > prefix > substring). Never returns removed nodes.
pub fn search_nodes(
    conn: &Connection,
    workspace_id: &str,
    text: &str,
    kinds: &[NodeKind],
    limit: u32,
) -> Result<Vec<SearchHit>, CoreError> {
    let like = format!("%{}%", text.replace('%', "\\%").to_lowercase());
    // Purely positional placeholders (?N) — every occurrence gets its own
    // slot, so binding order is unambiguous. The optional kind filter is
    // built from bound placeholders only, never interpolated values.
    let mut sql = String::from(
        "SELECT id, kind, canonical_key, name, qualified_name, workspace_id, file_id,
                 parent_id, language, signature, content_hash, extractor_version,
                 lifecycle_state, created_at, updated_at,
                 CASE
                   WHEN lower(name) = ?2 THEN 1000
                   WHEN lower(name) LIKE ?2 || '%' THEN 500
                   WHEN lower(qualified_name) LIKE ?2 || '%' THEN 300
                   ELSE 100
                 END AS score
         FROM nodes
         WHERE workspace_id = ?1
           AND lifecycle_state != 'removed'
           AND (lower(name) LIKE ?3 ESCAPE '\\'
                OR lower(qualified_name) LIKE ?3 ESCAPE '\\'
                OR lower(canonical_key) LIKE ?3 ESCAPE '\\')",
    );
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = vec![
        Box::new(workspace_id.to_string()),
        Box::new(text.to_lowercase()),
        Box::new(like),
    ];
    if !kinds.is_empty() {
        sql.push_str(" AND kind IN (");
        for (i, k) in kinds.iter().enumerate() {
            if i > 0 {
                sql.push(',');
            }
            sql.push_str(&format!("?{}", params.len() + 1));
            params.push(Box::new(kind_str_pub(*k).to_string()));
        }
        sql.push(')');
    }
    sql.push_str(" ORDER BY score DESC, name ASC LIMIT ?");
    sql.push_str(&(params.len() + 1).to_string());
    params.push(Box::new(limit as i64));
    let refs: Vec<&dyn rusqlite::types::ToSql> =
        params.iter().map(|v| v.as_ref()).collect();
    let mut stmt = conn.prepare(&sql)?;
    let hits = stmt
        .query_map(rusqlite::params_from_iter(refs.iter().copied()), |r| {
            let node = map_node(r)?;
            let score: i64 = r.get(15)?;
            Ok(SearchHit { node, score })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(hits)
}

// ---------------------------------------------------------------------------
// Edges & evidence
// ---------------------------------------------------------------------------

/// Rank non-file nodes of a workspace by edge degree (most connected first).
/// `exclude_structural` drops DEFINES/CONTAINS from the count so the overview
/// highlights semantic relations (CALLS/TESTS/...). Returns at most
/// `limit + 1` ids — the caller uses the extra row as the `truncated` flag.
fn top_node_ids(
    conn: &Connection,
    workspace_id: &str,
    limit: u32,
    exclude_structural: bool,
) -> Result<Vec<String>, CoreError> {
    let structural = if exclude_structural {
        "AND e.edge_type NOT IN ('DEFINES','CONTAINS')"
    } else {
        ""
    };
    let sql = format!(
        "SELECT n.id
         FROM nodes n
         JOIN edges e ON (e.source_id = n.id OR e.target_id = n.id)
         JOIN nodes s ON s.id = e.source_id AND s.lifecycle_state != 'removed'
         JOIN nodes t ON t.id = e.target_id AND t.lifecycle_state != 'removed'
         WHERE n.workspace_id = ?1
           AND n.lifecycle_state != 'removed'
           AND n.kind != 'file'
           AND e.fact_state != 'removed'
           {structural}
         GROUP BY n.id
         ORDER BY COUNT(e.id) DESC, n.name, n.id
         LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params![workspace_id, (limit as u64) + 1], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Workspace graph overview for the map's initial view: the top `limit`
/// most-connected non-file nodes and the (non-structural) edges between
/// them. `truncated` = more candidates existed beyond `limit`.
pub fn graph_overview(
    conn: &Connection,
    workspace_id: &str,
    limit: u32,
) -> Result<(Vec<NodeDto>, Vec<EdgeDto>, bool), CoreError> {
    let limit = if limit == 0 { 60 } else { limit.min(500) };
    let mut ids = top_node_ids(conn, workspace_id, limit, true)?;
    let mut truncated = ids.len() as u32 > limit;
    if ids.len() as u32 > limit {
        ids.truncate(limit as usize);
    }
    // No semantic edges at all: fall back to any edges so the map still
    // shows something meaningful (e.g. a freshly indexed file-only graph).
    if ids.is_empty() {
        ids = top_node_ids(conn, workspace_id, limit, false)?;
        truncated = ids.len() as u32 > limit;
        if ids.len() as u32 > limit {
            ids.truncate(limit as usize);
        }
    }
    if ids.is_empty() {
        // AST index off (or nothing parsed yet): never show a blank map —
        // fall back to the file-level graph (files, no semantic edges).
        let mut stmt = conn.prepare(
            "SELECT id FROM nodes
             WHERE workspace_id = ?1 AND kind = 'file' AND lifecycle_state != 'removed'
             ORDER BY name LIMIT ?2",
        )?;
        ids = stmt
            .query_map(params![workspace_id, (limit as u64) + 1], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        truncated = ids.len() as u64 > limit as u64;
        if truncated {
            ids.truncate(limit as usize);
        }
    }
    if ids.is_empty() {
        return Ok((Vec::new(), Vec::new(), false));
    }

    let mut nodes = Vec::with_capacity(ids.len());
    for id in &ids {
        if let Some(n) = get_node(conn, id)? {
            nodes.push(n);
        }
    }

    // Edges whose BOTH endpoints are in the selection. Placeholders are
    // purely positional (?N = Nth bound value); the same id list is reused
    // for both IN clauses, so no extra params are appended.
    let ph: Vec<String> = (1..=ids.len()).map(|i| format!("?{i}")).collect();
    let ph = ph.join(",");
    let sql = format!(
        "SELECT id, source_id, target_id, edge_type, origin, fact_state, verification,
                extractor_version, created_at, updated_at
         FROM edges
         WHERE fact_state != 'removed'
           AND edge_type NOT IN ('DEFINES','CONTAINS')
           AND source_id IN ({ph}) AND target_id IN ({ph})
         ORDER BY edge_type, source_id, id"
    );
    let vals: Vec<rusqlite::types::Value> =
        ids.iter().map(|id| rusqlite::types::Value::Text(id.clone())).collect();
    let mut stmt = conn.prepare(&sql)?;
    let edges = stmt
        .query_map(rusqlite::params_from_iter(vals.iter()), |r| {
            let et: String = r.get(3)?;
            let org: String = r.get(4)?;
            let fs: String = r.get(5)?;
            let ver: Option<String> = r.get(6)?;
            Ok(EdgeDto {
                id: r.get(0)?,
                source_id: r.get(1)?,
                target_id: r.get(2)?,
                edge_type: edge_type_from(&et),
                origin: origin_from(&org),
                fact_state: fact_state_from(&fs),
                verification: ver.as_deref().map(|v| match v {
                    "confirmed" => VerificationState::Confirmed,
                    "rejected" => VerificationState::Rejected,
                    "superseded" => VerificationState::Superseded,
                    _ => VerificationState::Proposed,
                }),
                extractor_version: r.get(7)?,
                evidence: Vec::new(),
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok((nodes, edges, truncated))
}

/// File-centered subgraph for the "file graph" view: the file node, its
/// live symbols, EVERY edge touching those symbols (incoming and outgoing,
/// plus file-level edges anchored on the file node itself), and the
/// external endpoints of those edges.
///
/// Rules:
/// - Membership set = file node + non-tombstone symbol nodes whose
///   `file_id` points at the file (the reliable link in the schema:
///   index.rs writes `nodes.file_id = files.id`, and `files.id` equals the
///   file node's id).
/// - Edges: `fact_state != 'removed'` AND both endpoint nodes are alive
///   (no dangling edges to tombstones).
/// - `limit` caps the EDGE count (0 -> 100, capped at 500); `truncated`
///   is true when more edges existed.
/// - Unknown file id -> `NotFound`. Tombstoned file -> empty graph
///   (the UI greys such files out; an empty view beats an error toast).
pub fn file_subgraph(
    conn: &Connection,
    file_id: &str,
    limit: u32,
) -> Result<(Vec<NodeDto>, Vec<EdgeDto>, bool), CoreError> {
    let limit = if limit == 0 { 100 } else { limit.min(500) };
    let file = get_file(conn, file_id)?.ok_or_else(|| CoreError::NotFound(file_id.to_string()))?;
    if file.lifecycle_state == FactState::Removed {
        return Ok((Vec::new(), Vec::new(), false));
    }

    // --- Membership: file node + its live symbols --------------------------
    let mut nodes: Vec<NodeDto> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(fnode) = get_node(conn, file_id)? {
        if fnode.lifecycle_state != FactState::Removed {
            seen.insert(fnode.id.clone());
            nodes.push(fnode);
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT id, kind, canonical_key, name, qualified_name, workspace_id, file_id,
                    parent_id, language, signature, content_hash, extractor_version,
                    lifecycle_state, created_at, updated_at
             FROM nodes
             WHERE file_id = ?1 AND kind != 'file' AND lifecycle_state != 'removed'
             ORDER BY kind, name, id",
        )?;
        let mut rows = stmt.query_map([file_id], map_node)?;
        while let Some(row) = rows.next() {
            let mut node = row?;
            node.source_range = node_location(conn, &node.id)?;
            seen.insert(node.id.clone());
            nodes.push(node);
        }
    }

    // --- Edges touching the membership set ---------------------------------
    // ?1 is reused for the file id everywhere (file node equality + the
    // symbol-membership subquery); ?2 is the limit+1 probe row.
    let sql = "
        SELECT e.id, e.source_id, e.target_id, e.edge_type, e.origin, e.fact_state,
               e.verification, e.extractor_version, e.created_at, e.updated_at
        FROM edges e
        JOIN nodes sn ON sn.id = e.source_id
        JOIN nodes tn ON tn.id = e.target_id
        WHERE e.fact_state != 'removed'
          AND sn.lifecycle_state != 'removed'
          AND tn.lifecycle_state != 'removed'
          AND (
                e.source_id = ?1
             OR e.target_id = ?1
             OR e.source_id IN (SELECT id FROM nodes
                                WHERE file_id = ?1 AND lifecycle_state != 'removed')
             OR e.target_id IN (SELECT id FROM nodes
                                WHERE file_id = ?1 AND lifecycle_state != 'removed')
          )
        ORDER BY e.edge_type, e.source_id, e.id
        LIMIT ?2";
    let lim = (limit as u64).saturating_add(1) as i64;
    let mut stmt = conn.prepare(sql)?;
    let mut edges: Vec<EdgeDto> = Vec::new();
    let mut rows = stmt.query_map(params![file_id, lim], |r| {
        let et: String = r.get(3)?;
        let org: String = r.get(4)?;
        let fs: String = r.get(5)?;
        let ver: Option<String> = r.get(6)?;
        Ok(EdgeDto {
            id: r.get(0)?,
            source_id: r.get(1)?,
            target_id: r.get(2)?,
            edge_type: edge_type_from(&et),
            origin: origin_from(&org),
            fact_state: fact_state_from(&fs),
            verification: ver.as_deref().map(|v| match v {
                "confirmed" => VerificationState::Confirmed,
                "rejected" => VerificationState::Rejected,
                "superseded" => VerificationState::Superseded,
                _ => VerificationState::Proposed,
            }),
            extractor_version: r.get(7)?,
            evidence: Vec::new(),
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
        })
    })?;
    let mut truncated = false;
    while let Some(row) = rows.next() {
        let edge = row?;
        if edges.len() as u64 >= limit as u64 {
            truncated = true;
            break;
        }
        edges.push(edge);
    }
    for edge in edges.iter_mut() {
        edge.evidence = evidence_for_edge(conn, &edge.id)?;
    }

    // --- External endpoints of the included edges (dedup by id) ------------
    let mut externals: Vec<NodeDto> = Vec::new();
    for edge in &edges {
        for endpoint in [&edge.source_id, &edge.target_id] {
            if seen.insert(endpoint.clone()) {
                if let Some(n) = get_node(conn, endpoint)? {
                    if n.lifecycle_state != FactState::Removed {
                        externals.push(n);
                    }
                }
            }
        }
    }
    externals.sort_by(|a, b| a.id.cmp(&b.id));
    externals.dedup_by(|a, b| a.id == b.id);
    nodes.extend(externals);

    Ok((nodes, edges, truncated))
}

#[cfg(test)]
mod search_kind_tests {
    use super::*;

    fn fixture(name: &str, kind: NodeKind) -> NodeDto {
        NodeDto {
            id: format!("n-{name}"),
            kind,
            canonical_key: format!("function:{name}"),
            name: name.into(),
            qualified_name: name.into(),
            workspace_id: "w1".into(),
            file_id: None,
            parent_id: None,
            language: Some("rust".into()),
            source_range: None,
            signature: None,
            content_hash: None,
            extractor_version: None,
            lifecycle_state: FactState::Current,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn search_filters_by_kinds_when_given() {
        let conn = open_db_memory().unwrap();
        upsert_workspace(
            &conn,
            &NewWorkspace {
                id: "w1".into(),
                key: "k1".into(),
                root_path: "C:/g".into(),
                name: "g".into(),
            },
        )
        .unwrap();
        upsert_node(&conn, &fixture("alpha", NodeKind::Function)).unwrap();
        upsert_node(&conn, &fixture("beta", NodeKind::Test)).unwrap();
        let all = search_nodes(&conn, "w1", "a", &[], 10).unwrap();
        assert_eq!(all.len(), 2);
        let only_tests = search_nodes(&conn, "w1", "a", &[NodeKind::Test], 10).unwrap();
        assert_eq!(only_tests.len(), 1);
        assert_eq!(only_tests[0].node.kind, NodeKind::Test);
        let two = search_nodes(&conn, "w1", "a", &[NodeKind::Test, NodeKind::Function], 10).unwrap();
        assert_eq!(two.len(), 2, "two-kind filter must return both kinds");
        let none = search_nodes(&conn, "w1", "zzz", &[NodeKind::Test], 10).unwrap();
        assert!(none.is_empty());
    }
}

fn origin_str(o: Origin) -> &'static str {
    match o {
        Origin::Parser => "parser",
        Origin::Compiler => "compiler",
        Origin::LanguageServer => "language_server",
        Origin::RuntimeTrace => "runtime_trace",
        Origin::Metadata => "metadata",
        Origin::Human => "human",
        Origin::AiProposal => "ai_proposal",
    }
}

fn origin_from(s: &str) -> Origin {
    match s {
        "compiler" => Origin::Compiler,
        "language_server" => Origin::LanguageServer,
        "runtime_trace" => Origin::RuntimeTrace,
        "metadata" => Origin::Metadata,
        "human" => Origin::Human,
        "ai_proposal" => Origin::AiProposal,
        _ => Origin::Parser,
    }
}

fn edge_type_str(e: EdgeType) -> &'static str {
    match e {
        EdgeType::Contains => "CONTAINS",
        EdgeType::Defines => "DEFINES",
        EdgeType::MemberOf => "MEMBER_OF",
        EdgeType::Imports => "IMPORTS",
        EdgeType::Extends => "EXTENDS",
        EdgeType::Implements => "IMPLEMENTS",
        EdgeType::DependsOnPackage => "DEPENDS_ON_PACKAGE",
        EdgeType::Calls => "CALLS",
        EdgeType::References => "REFERENCES",
        EdgeType::Reads => "READS",
        EdgeType::Writes => "WRITES",
        EdgeType::UsesType => "USES_TYPE",
        EdgeType::Emits => "EMITS",
        EdgeType::SubscribesTo => "SUBSCRIBES_TO",
        EdgeType::Renders => "RENDERS",
        EdgeType::Tests => "TESTS",
        EdgeType::Overrides => "OVERRIDES",
        EdgeType::PassesAsCallback => "PASSES_AS_CALLBACK",
        EdgeType::Registers => "REGISTERS",
        EdgeType::Configures => "CONFIGURES",
        EdgeType::PartOf => "PART_OF",
        EdgeType::Requires => "REQUIRES",
        EdgeType::MustBeCompatibleWith => "MUST_BE_COMPATIBLE_WITH",
        EdgeType::Protects => "PROTECTS",
        EdgeType::AlternativeTo => "ALTERNATIVE_TO",
        EdgeType::ImplementsFeature => "IMPLEMENTS_FEATURE",
        EdgeType::ConstrainedBy => "CONSTRAINED_BY",
        EdgeType::HasStep => "HAS_STEP",
        EdgeType::NextStep => "NEXT_STEP",
        EdgeType::Triggers => "TRIGGERS",
        EdgeType::BranchesTo => "BRANCHES_TO",
        EdgeType::Starts => "STARTS",
        EdgeType::Finishes => "FINISHES",
    }
}

fn edge_type_from(s: &str) -> EdgeType {
    match s {
        "CONTAINS" => EdgeType::Contains,
        "DEFINES" => EdgeType::Defines,
        "MEMBER_OF" => EdgeType::MemberOf,
        "IMPORTS" => EdgeType::Imports,
        "EXTENDS" => EdgeType::Extends,
        "IMPLEMENTS" => EdgeType::Implements,
        "CALLS" => EdgeType::Calls,
        "REFERENCES" => EdgeType::References,
        "USES_TYPE" => EdgeType::UsesType,
        "TESTS" => EdgeType::Tests,
        "OVERRIDES" => EdgeType::Overrides,
        _ => EdgeType::DependsOnPackage,
    }
}

#[allow(dead_code)] // used when semantic edges get written (Phase 4)
pub(crate) fn verification_str(v: VerificationState) -> &'static str {
    match v {
        VerificationState::Proposed => "proposed",
        VerificationState::Confirmed => "confirmed",
        VerificationState::Rejected => "rejected",
        VerificationState::Superseded => "superseded",
    }
}

/// Insert or refresh a parser-produced edge. Identity is deterministic from
/// (source, target, type): re-indexing refreshes the same row (stable id,
/// no churn). Human/semantic edges are never touched by this path.
pub fn upsert_parser_edge(
    conn: &Connection,
    workspace_id: &str,
    source_id: &str,
    target_id: &str,
    edge_type: EdgeType,
    extractor_version: &str,
) -> Result<String, CoreError> {
    let id = crate::identity::edge_id(source_id, target_id, edge_type_str(edge_type));
    conn.execute(
        "INSERT INTO edges (id, workspace_id, source_id, target_id, edge_type,
                            origin, fact_state, extractor_version)
         VALUES (?1,?2,?3,?4,?5,'parser','current',?6)
         ON CONFLICT(id) DO UPDATE SET
            fact_state = 'current',
            extractor_version = excluded.extractor_version,
            updated_at = datetime('now')
         WHERE edges.origin = 'parser'",
        params![
            id,
            workspace_id,
            source_id,
            target_id,
            edge_type_str(edge_type),
            extractor_version
        ],
    )?;
    Ok(id)
}

/// True if a (current) parser edge already exists — used to avoid inserting
/// duplicate evidence when several refs resolve to the same edge in one run.
pub fn parser_edge_exists(
    conn: &Connection,
    source_id: &str,
    target_id: &str,
    edge_type: EdgeType,
) -> Result<bool, CoreError> {
    let id = crate::identity::edge_id(source_id, target_id, edge_type_str(edge_type));
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM edges WHERE id=?1 AND fact_state='current'",
        [&id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub fn insert_evidence(
    conn: &Connection,
    edge_id: &str,
    origin: Origin,
    file_id: Option<&str>,
    range: Option<&SourceRange>,
    detail: Option<&str>,
    source_hash: Option<&str>,
) -> Result<(), CoreError> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO edge_evidence (id, edge_id, origin, file_id, start_line, start_col,
                                    end_line, end_col, detail, source_hash)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            id,
            edge_id,
            origin_str(origin),
            file_id,
            range.map(|r| r.start_line as i64),
            range.map(|r| r.start_col as i64),
            range.map(|r| r.end_line as i64),
            range.map(|r| r.end_col as i64),
            detail,
            source_hash
        ],
    )?;
    Ok(())
}

/// Remove parser edges *leaving* the given file's nodes when the file is
/// re-indexed (indexing.md §5). Only origin=parser: human/semantic edges are
/// durable knowledge and survive re-indexes.
pub fn remove_parser_edges_from_file(
    conn: &Connection,
    workspace_id: &str,
    file_id: &str,
) -> Result<usize, CoreError> {
    let n = conn.execute(
        "DELETE FROM edges
         WHERE workspace_id = ?1 AND origin = 'parser'
           AND source_id IN (SELECT id FROM nodes WHERE file_id = ?2)",
        params![workspace_id, file_id],
    )?;
    Ok(n)
}

pub fn get_edge(conn: &Connection, id: &str) -> Result<Option<EdgeDto>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, source_id, target_id, edge_type, origin, fact_state, verification,
                extractor_version, created_at, updated_at FROM edges WHERE id = ?1",
    )?;
    let mut rows = stmt.query_map([id], |r| {
        let et: String = r.get(3)?;
        let org: String = r.get(4)?;
        let fs: String = r.get(5)?;
        let ver: Option<String> = r.get(6)?;
        Ok(EdgeDto {
            id: r.get(0)?,
            source_id: r.get(1)?,
            target_id: r.get(2)?,
            edge_type: edge_type_from(&et),
            origin: origin_from(&org),
            fact_state: fact_state_from(&fs),
            verification: ver.map(|v| match v.as_str() {
                "confirmed" => VerificationState::Confirmed,
                "rejected" => VerificationState::Rejected,
                "superseded" => VerificationState::Superseded,
                _ => VerificationState::Proposed,
            }),
            extractor_version: r.get(7)?,
            evidence: Vec::new(),
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
        })
    })?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// File index state (incremental support, indexing.md §4)
// ---------------------------------------------------------------------------

/// Current stored (content_hash, parser_version, status) for a file, if any.
pub fn file_index_state(
    conn: &Connection,
    file_id: &str,
) -> Result<Option<(String, String, String)>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT content_hash, parser_version, status FROM file_index_state WHERE file_id = ?1",
    )?;
    let mut rows = stmt.query_map([file_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

pub fn set_file_index_state(
    conn: &Connection,
    file_id: &str,
    content_hash: &str,
    parser_version: &str,
    extractor_version: &str,
    run_id: Option<&str>,
    status: &str,
    last_error: Option<&str>,
) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO file_index_state (file_id, content_hash, parser_version,
                                       extractor_version, last_index_run_id, status, last_error)
         VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(file_id) DO UPDATE SET
            content_hash = excluded.content_hash,
            parser_version = excluded.parser_version,
            extractor_version = excluded.extractor_version,
            last_index_run_id = COALESCE(excluded.last_index_run_id, file_index_state.last_index_run_id),
            status = excluded.status,
            last_error = excluded.last_error,
            updated_at = datetime('now')",
        params![file_id, content_hash, parser_version, extractor_version, run_id, status, last_error],
    )?;
    Ok(())
}

pub fn mark_file_removed(conn: &Connection, file_id: &str) -> Result<(), CoreError> {
    conn.execute(
        "UPDATE files SET lifecycle_state='removed', updated_at=datetime('now') WHERE id=?1",
        [file_id],
    )?;
    Ok(())
}

pub fn create_index_run(
    conn: &Connection,
    id: &str,
    workspace_id: &str,
    mode: &str,
    files_total: u64,
) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO index_runs (id, workspace_id, mode, files_total) VALUES (?1,?2,?3,?4)",
        params![id, workspace_id, mode, files_total as i64],
    )?;
    Ok(())
}

pub fn finish_index_run(
    conn: &Connection,
    id: &str,
    done: u64,
    failed: u64,
    status: &str,
) -> Result<(), CoreError> {
    conn.execute(
        "UPDATE index_runs SET files_done=?2, files_failed=?3, status=?4,
         finished_at=datetime('now') WHERE id=?1",
        params![id, done as i64, failed as i64, status],
    )?;
    Ok(())
}

/// Tombstone nodes of a file that disappeared from a newer scan of that file
/// (indexing.md §5: mark removed, do not erase).
pub fn mark_file_nodes_removed(conn: &Connection, file_id: &str) -> Result<usize, CoreError> {
    let n = conn.execute(
        "UPDATE nodes SET lifecycle_state = 'removed', updated_at = datetime('now')
         WHERE file_id = ?1 AND lifecycle_state != 'removed'",
        [file_id],
    )?;
    Ok(n)
}

// ---------------------------------------------------------------------------
// Phase 3 navigation: files, children, edges with evidence
// ---------------------------------------------------------------------------

/// Columns shared by FileEntry mappers: id, workspace_id, rel_path,
/// content_hash, lifecycle_state, symbol_count, updated_at, language.
const FILE_ENTRY_SQL: &str = "
SELECT f.id, f.workspace_id, f.rel_path,
       COALESCE(f.content_hash, ''), f.lifecycle_state,
       COALESCE(s.cnt, 0), f.updated_at,
       COALESCE(f.language, (
           SELECT n.language FROM nodes n
           WHERE n.file_id = f.id AND n.language IS NOT NULL
           LIMIT 1
       ))
FROM files f
LEFT JOIN (
    SELECT file_id, COUNT(*) AS cnt FROM nodes
    WHERE lifecycle_state != 'removed' AND kind != 'file' AND file_id IS NOT NULL
    GROUP BY file_id
) s ON s.file_id = f.id";

fn map_file_entry(r: &rusqlite::Row) -> rusqlite::Result<FileEntry> {
    let rel_path: String = r.get(2)?;
    let state_s: String = r.get(4)?;
    Ok(FileEntry {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        name: rel_path.rsplit('/').next().unwrap_or(&rel_path).to_string(),
        rel_path,
        content_hash: r.get(3)?,
        lifecycle_state: fact_state_from(&state_s),
        symbol_count: r.get::<_, i64>(5)? as u64,
        updated_at: r.get(6)?,
        language: r.get(7)?,
    })
}

/// All files of a workspace ordered by rel_path, including tombstones
/// (lifecycle_state='removed') so the UI can grey them out.
pub fn list_files(conn: &Connection, workspace_id: &str) -> Result<Vec<FileEntry>, CoreError> {
    let sql = format!("{FILE_ENTRY_SQL} WHERE f.workspace_id = ?1 ORDER BY f.rel_path");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([workspace_id], map_file_entry)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// One file row by id (None if absent).
pub fn get_file(conn: &Connection, file_id: &str) -> Result<Option<FileEntry>, CoreError> {
    let sql = format!("{FILE_ENTRY_SQL} WHERE f.id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query_map([file_id], map_file_entry)?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

/// Direct children of a node (file -> symbols, module -> items), ordered by
/// kind then name. `truncated` = there is at least one more row beyond limit.
pub fn list_children(
    conn: &Connection,
    parent_id: &str,
    limit: u32,
) -> Result<(Vec<NodeDto>, bool), CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, canonical_key, name, qualified_name, workspace_id, file_id,
                parent_id, language, signature, content_hash, extractor_version,
                lifecycle_state, created_at, updated_at
         FROM nodes
         WHERE parent_id = ?1 AND lifecycle_state != 'removed'
         ORDER BY kind, name, id
         LIMIT ?2",
    )?;
    let lim = (limit as u64).saturating_add(1) as i64;
    let mut out: Vec<NodeDto> = Vec::new();
    let mut rows = stmt.query_map(params![parent_id, lim], map_node)?;
    let mut truncated = false;
    while let Some(row) = rows.next() {
        let mut node = row?;
        if out.len() as u64 >= limit as u64 {
            truncated = true;
            break;
        }
        node.source_range = node_location(conn, &node.id)?;
        out.push(node);
    }
    Ok((out, truncated))
}

/// Which side of an edge the queried node is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeDirection {
    Incoming,
    Outgoing,
}

/// Edges touching `node_id` in one direction, each with its evidence rows.
/// `truncated` = at least one more edge exists beyond limit.
pub fn edges_of(
    conn: &Connection,
    node_id: &str,
    direction: EdgeDirection,
    limit: u32,
) -> Result<(Vec<EdgeDto>, bool), CoreError> {
    let sql = match direction {
        EdgeDirection::Incoming =>
            "SELECT id, source_id, target_id, edge_type, origin, fact_state, verification,
                    extractor_version, created_at, updated_at
             FROM edges WHERE target_id = ?1 AND fact_state != 'removed'
             ORDER BY edge_type, source_id, id
             LIMIT ?2",
        EdgeDirection::Outgoing =>
            "SELECT id, source_id, target_id, edge_type, origin, fact_state, verification,
                    extractor_version, created_at, updated_at
             FROM edges WHERE source_id = ?1 AND fact_state != 'removed'
             ORDER BY edge_type, target_id, id
             LIMIT ?2",
    };
    let mut stmt = conn.prepare(sql)?;
    let lim = (limit as u64).saturating_add(1) as i64;
    let mut edges: Vec<EdgeDto> = Vec::new();
    let mut rows = stmt.query_map(params![node_id, lim], |r| {
        let et: String = r.get(3)?;
        let org: String = r.get(4)?;
        let fs: String = r.get(5)?;
        let ver: Option<String> = r.get(6)?;
        Ok(EdgeDto {
            id: r.get(0)?,
            source_id: r.get(1)?,
            target_id: r.get(2)?,
            edge_type: edge_type_from(&et),
            origin: origin_from(&org),
            fact_state: fact_state_from(&fs),
            verification: ver.as_deref().map(|v| match v {
                "confirmed" => VerificationState::Confirmed,
                "rejected" => VerificationState::Rejected,
                "superseded" => VerificationState::Superseded,
                _ => VerificationState::Proposed,
            }),
            extractor_version: r.get(7)?,
            evidence: Vec::new(),
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
        })
    })?;
    let mut truncated = false;
    while let Some(row) = rows.next() {
        let edge = row?;
        if edges.len() as u64 >= limit as u64 {
            truncated = true;
            break;
        }
        edges.push(edge);
    }
    for edge in edges.iter_mut() {
        edge.evidence = evidence_for_edge(conn, &edge.id)?;
    }
    Ok((edges, truncated))
}

/// Evidence rows of one edge, ordered deterministically.
pub fn evidence_for_edge(conn: &Connection, edge_id: &str) -> Result<Vec<EvidenceDto>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, edge_id, origin, file_id, start_line, start_col, end_line, end_col,
                detail, source_hash, observed_at
         FROM edge_evidence WHERE edge_id = ?1 ORDER BY start_line, start_col, id",
    )?;
    let rows = stmt
        .query_map([edge_id], |r| {
            let org: String = r.get(2)?;
            let start_line: Option<i64> = r.get(4)?;
            let start_col: Option<i64> = r.get(5)?;
            let end_line: Option<i64> = r.get(6)?;
            let end_col: Option<i64> = r.get(7)?;
            // edge_evidence stores line/col only; byte offsets are unknown
            // here and stay 0 (the range is still editor-usable).
            let range = match (start_line, end_line) {
                (Some(sl), Some(el)) => Some(SourceRange {
                    start_byte: 0,
                    end_byte: 0,
                    start_line: sl as u32,
                    start_col: start_col.unwrap_or(1) as u32,
                    end_line: el as u32,
                    end_col: end_col.unwrap_or(1) as u32,
                }),
                _ => None,
            };
            Ok(EvidenceDto {
                id: r.get(0)?,
                edge_id: r.get(1)?,
                origin: origin_from(&org),
                file_id: r.get(3)?,
                range,
                detail: r.get(8)?,
                source_hash: r.get(9)?,
                observed_at: r.get(10)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::FactState;
    use crate::identity;

    fn node(ws: &str, name: &str, qual: &str) -> NodeDto {
        let key = identity::symbol_canonical_key("rust", "function", qual, "()", "");
        NodeDto {
            id: identity::node_id(ws, &key),
            kind: NodeKind::Function,
            canonical_key: key,
            name: name.into(),
            qualified_name: qual.into(),
            workspace_id: ws.into(),
            file_id: None,
            parent_id: None,
            language: Some("rust".into()),
            source_range: None,
            signature: Some("()".into()),
            content_hash: None,
            extractor_version: Some("test-1".into()),
            lifecycle_state: FactState::Current,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn migrations_apply_once_and_are_idempotent() {
        let conn = open_db_memory().unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
        // Re-running migrate must not fail (IF NOT EXISTS + version guard).
        assert_eq!(migrate(&conn).unwrap(), SCHEMA_VERSION);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, SCHEMA_VERSION as i64);
    }

    #[test]
    fn all_expected_tables_exist() {
        let conn = open_db_memory().unwrap();
        let names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for t in [
            "workspaces",
            "files",
            "unresolved_refs",
            "nodes",
            "node_locations",
            "edges",
            "edge_evidence",
            "semantic_records",
            "summaries",
            "index_runs",
            "file_index_state",
            "schema_migrations",
            "sync_outbox",
        ] {
            assert!(names.iter().any(|n| n == t), "missing table {t}: {names:?}");
        }
    }

    #[test]
    fn upsert_and_search_roundtrip() {
        let conn = open_db_memory().unwrap();
        let ws = "ws-test";
        upsert_workspace(
            &conn,
            &NewWorkspace {
                id: ws.into(),
                key: "/game".into(),
                root_path: "C:/game".into(),
                name: "game".into(),
            },
        )
        .unwrap();
        upsert_node(&conn, &node(ws, "TakeDamage", "Player.TakeDamage")).unwrap();
        upsert_node(&conn, &node(ws, "UpdateHealth", "HealthComponent.UpdateHealth")).unwrap();
        // Idempotent upsert: same ID, no duplicate.
        upsert_node(&conn, &node(ws, "TakeDamage", "Player.TakeDamage")).unwrap();

        let hits = search_nodes(&conn, ws, "take", &[], 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].node.name, "TakeDamage");

        let exact = search_nodes(&conn, ws, "UpdateHealth", &[], 10).unwrap();
        assert_eq!(exact[0].score, 1000);
    }

    #[test]
    fn removed_nodes_are_tombstoned_not_deleted() {
        let conn = open_db_memory().unwrap();
        let ws = "ws-test";
        upsert_workspace(
            &conn,
            &NewWorkspace { id: ws.into(), key: "/g".into(), root_path: "C:/g".into(), name: "g".into() },
        )
        .unwrap();
        upsert_file(&conn, "f1", ws, "src/a.rs", "src/a.rs", 10, "h1", 0).unwrap();
        let mut n = node(ws, "Old", "old");
        n.file_id = Some("f1".into());
        upsert_node(&conn, &n).unwrap();

        let removed = mark_file_nodes_removed(&conn, "f1").unwrap();
        assert_eq!(removed, 1);
        let got = get_node(&conn, &n.id).unwrap().unwrap();
        assert_eq!(got.lifecycle_state, FactState::Removed);
        // Not searchable anymore.
        assert!(search_nodes(&conn, ws, "Old", &[], 10).unwrap().is_empty());
    }

    #[test]
    fn graph_overview_ranks_by_degree_and_caps_limit() {
        let conn = open_db_memory().unwrap();
        let ws = "ws-ov";
        upsert_workspace(
            &conn,
            &NewWorkspace { id: ws.into(), key: "/ov".into(), root_path: "C:/ov".into(), name: "ov".into() },
        )
        .unwrap();
        upsert_file(&conn, "f1", ws, "src/ov.rs", "src/ov.rs", 10, "h1", 0).unwrap();
        // Empty workspace -> empty overview, no error.
        let (n, e, t) = graph_overview(&conn, ws, 60).unwrap();
        assert!(n.is_empty() && e.is_empty() && !t);

        // hub <- a, hub <- b, hub -> c  => hub degree 3, others 1.
        let mk = |name: &str| {
            let mut nd = node(ws, name, name);
            nd.file_id = Some("f1".into());
            upsert_node(&conn, &nd).unwrap();
            nd.id
        };
        let hub = mk("hub");
        let a = mk("a");
        let b = mk("b");
        let c = mk("c");
        upsert_parser_edge(&conn, ws, &a, &hub, EdgeType::Calls, "t").unwrap();
        upsert_parser_edge(&conn, ws, &b, &hub, EdgeType::Calls, "t").unwrap();
        upsert_parser_edge(&conn, ws, &hub, &c, EdgeType::Calls, "t").unwrap();

        let (nodes, edges, truncated) = graph_overview(&conn, ws, 60).unwrap();
        assert_eq!(nodes[0].name, "hub", "most connected first");
        assert_eq!(nodes.len(), 4);
        assert_eq!(edges.len(), 3, "all semantic edges between selected nodes");
        assert!(!truncated);

        // limit=2 -> top-2 by degree, truncated flag set, only the edges
        // between the two selected endpoints are returned.
        let (nodes2, edges2, truncated2) = graph_overview(&conn, ws, 2).unwrap();
        assert_eq!(nodes2.len(), 2);
        assert_eq!(nodes2[0].name, "hub");
        assert!(truncated2);
        assert!(edges2.iter().all(|ed| {
            nodes2.iter().any(|n| n.id == ed.source_id)
                && nodes2.iter().any(|n| n.id == ed.target_id)
        }));

        // A removed endpoint must not contribute to ranking.
        let mut cn = node(ws, "c", "c");
        cn.lifecycle_state = FactState::Removed;
        upsert_node(&conn, &cn).unwrap();
        let (nodes3, _, _) = graph_overview(&conn, ws, 60).unwrap();
        assert!(!nodes3.iter().any(|n| n.name == "c"));
    }

    #[test]
    fn graph_overview_falls_back_to_files_when_ast_off() {
        // AST index off: only file nodes exist, no semantic edges at all.
        // The map must show files instead of being blank.
        let conn = open_db_memory().unwrap();
        let ws = "ws-ovf";
        upsert_workspace(
            &conn,
            &NewWorkspace { id: ws.into(), key: "/ovf".into(), root_path: "C:/ovf".into(), name: "ovf".into() },
        )
        .unwrap();
        let mut f1 = node(ws, "a.rs", "file:a.rs");
        f1.kind = NodeKind::File;
        let mut f2 = node(ws, "b.rs", "file:b.rs");
        f2.kind = NodeKind::File;
        upsert_node(&conn, &f1).unwrap();
        upsert_node(&conn, &f2).unwrap();

        let (nodes, edges, truncated) = graph_overview(&conn, ws, 60).unwrap();
        assert_eq!(nodes.len(), 2, "file-only graph must still render files");
        assert!(nodes.iter().all(|n| n.kind == NodeKind::File));
        assert!(edges.is_empty());
        assert!(!truncated);
    }
}
