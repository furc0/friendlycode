//! Background peer-sync engine (contract v9).
//!
//! A single daemon thread exchanges deltas + files with a friend's
//! FriendlyCode (their fc-mcp HTTP endpoint) using the pure functions in
//! `fc_core::sync`. The peer speaks MCP over Streamable HTTP:
//!
//!   POST <peer_url>/mcp
//!   Authorization: Bearer <peer_key>
//!   body: {jsonrpc:"2.0",id:1,method:"tools/call",
//!          params:{name:"<tool>",arguments:{...}}}
//!   reply: SSE — lines "event: message\ndata: <json>"; the tool payload is
//!          JSON inside result.content[0].text.
//!
//! Peer tools used: fc_delta_export, fc_delta_import, fc_file_get,
//! fc_file_put. Every cycle:
//!   a) pull user data  — peer fc_delta_export -> import_delta -> apply_pending_notes
//!   b) push user data  — local export_delta -> peer fc_delta_import -> note_activity_exported
//!   c) pull files      — report.files_to_fetch -> peer fc_file_get -> local file_put
//!   d) push files      — scan_changes -> mark_pending -> fc_file_put ->
//!                        applied ? note_pushed : note_push_conflict
//!
//! Design rules:
//! - **Never panic.** Every step is logged (`eprintln!`) and recorded in
//!   `SyncStatus.last_error`; the loop keeps running.
//! - **Own DB connection.** WAL lets the engine coexist with the UI's
//!   shared connection; a 5 s busy_timeout absorbs short write locks.
//! - **Config lives in sync_config** (peer_url/peer_key/enabled/self_name),
//!   so the peer's own fc-mcp `fc_sync_config` can flip us on too.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use fc_core::sync::{self, ConflictRow, Delta, FilePutOutcome, FileSnapshot, ImportReport};
use fc_core::workspace::WorkspaceRoot;

use crate::{AppState, Current};

/// How often the daemon wakes when nobody pokes it via `sync_now`.
const POLL_INTERVAL: Duration = Duration::from_secs(45);
/// HTTP connect/read timeouts for the peer (ngrok links are flaky/slow).
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// SQLite busy timeout for our side while the UI holds a write lock.
const DB_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Status (tauri state, read by the UI via `sync_status`)
// ---------------------------------------------------------------------------

/// What the last cycle moved in one direction.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncCounts {
    pub threads: usize,
    pub messages: usize,
    pub notes: usize,
    pub files: usize,
}

/// Push-side counters (the delta only carries notes; files go one-by-one).
#[derive(Debug, Clone, Default, Serialize)]
pub struct PushCounts {
    pub files: usize,
    pub notes: usize,
}

/// Snapshot of the engine for the UI. `last_run_at` is unix millis.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncStatus {
    pub enabled: bool,
    pub peer_url: String,
    pub last_run_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_pull: SyncCounts,
    pub last_push: PushCounts,
    pub conflicts_open: i64,
}

/// Shared engine core: status + one-shot wake flag for `sync_now`.
#[derive(Default)]
pub(crate) struct EngineInner {
    status: Arc<Mutex<SyncStatus>>,
    wake: Mutex<bool>,
    cvar: Condvar,
}

/// Tauri-managed handle. Cheap to clone; the daemon thread holds one Arc.
#[derive(Clone, Default)]
pub struct SyncEngine {
    inner: Arc<EngineInner>,
}

impl SyncEngine {
    /// Handle for the daemon thread (Arc-shared with the tauri state).
    pub(crate) fn handle(&self) -> Arc<EngineInner> {
        self.inner.clone()
    }

    fn status(&self) -> SyncStatus {
        self.inner
            .status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn set_status<F: FnOnce(&mut SyncStatus)>(&self, f: F) {
        let mut st = self.inner.status.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut st);
    }

    /// Ask the daemon to run a cycle right now (non-blocking).
    fn wake(&self) {
        let mut w = self.inner.wake.lock().unwrap_or_else(|p| p.into_inner());
        *w = true;
        let _ = self.inner.cvar.notify_one();
    }
}

// ---------------------------------------------------------------------------
// SSE / JSON-RPC parsing
// ---------------------------------------------------------------------------

/// Extract the tool payload from an MCP Streamable-HTTP reply.
/// Accepts an SSE body ("event: message\ndata: {json}") or a bare JSON-RPC
/// object; returns the JSON parsed from `result.content[0].text`.
/// Tool-level failures (`isError: true`) and JSON-RPC errors become Err.
fn parse_sse_tool_result(body: &str) -> Result<Value, String> {
    // Collect candidate JSON-RPC envelopes: every "data:" line, plus the
    // whole body (a plain-JSON server is tolerated).
    let mut candidates: Vec<&str> = Vec::new();
    for line in body.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            let rest = rest.trim_start();
            if !rest.is_empty() {
                candidates.push(rest);
            }
        }
    }
    if candidates.is_empty() && !body.trim().is_empty() {
        candidates.push(body.trim());
    }

    let mut last_err = "no SSE data frame in peer reply".to_string();
    for cand in candidates {
        let envelope: Value = match serde_json::from_str(cand) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(err) = envelope.get("error") {
            last_err = format!(
                "peer JSON-RPC error: {}",
                err.get("message").and_then(|m| m.as_str()).unwrap_or("unknown")
            );
            continue;
        }
        let result = match envelope.get("result") {
            Some(r) => r,
            None => continue,
        };
        let text = result
            .get("content")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("text"))
            .and_then(|t| t.as_str());
        let Some(text) = text else { continue };
        if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
            last_err = format!("peer tool error: {text}");
            continue;
        }
        // The payload is JSON; tolerate a plain-text payload too.
        return Ok(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.into())));
    }
    Err(last_err)
}

// ---------------------------------------------------------------------------
// Peer HTTP client
// ---------------------------------------------------------------------------

/// Full MCP endpoint for a configured peer url: `<peer_url>/mcp` unless the
/// user already spelled the route out.
fn mcp_endpoint(peer_url: &str) -> String {
    let trimmed = peer_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/mcp") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/mcp")
    }
}

/// One `tools/call` round-trip to the peer. Errors are strings for logs.
fn peer_call(
    agent: &ureq::Agent,
    peer_url: &str,
    peer_key: &str,
    tool: &str,
    args: Value,
) -> Result<Value, String> {
    let url = mcp_endpoint(peer_url);
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": args },
    });
    let req = agent
        .post(&url)
        .set("Authorization", &format!("Bearer {peer_key}"))
        .set("Content-Type", "application/json");
    match req.send_json(&body) {
        Ok(resp) => {
            let text = resp
                .into_string()
                .map_err(|e| format!("{tool}: unreadable reply: {e}"))?;
            parse_sse_tool_result(&text)
        }
        Err(ureq::Error::Status(status, resp)) => {
            // 401 etc.: surface the server's message when it fits.
            let detail = resp.into_string().unwrap_or_default();
            let detail: String = detail.chars().take(200).collect();
            let hint = if status == 401 {
                "неверный ключ пира (401)"
            } else {
                "peer HTTP error"
            };
            Err(format!("{tool}: {hint} [{status}] {detail}"))
        }
        Err(e) => Err(format!("{tool}: connection failed: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Local helpers
// ---------------------------------------------------------------------------

/// Agreed base hash of a file from `sync_state` (None = never exchanged).
fn base_hash(conn: &Connection, rel: &str) -> Option<String> {
    conn.query_row(
        "SELECT base_hash FROM sync_state WHERE entity = 'file' AND entity_key = ?1",
        [rel],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

fn conflicts_open_count(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM sync_conflicts WHERE state = 'open'",
        [],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Open our own WAL connection to fc.db — the engine never blocks the UI's
/// shared connection on 10-second HTTP waits.
fn open_conn(db_path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(db_path).map_err(|e| format!("open db: {e}"))?;
    let _ = conn.busy_timeout(DB_BUSY_TIMEOUT);
    Ok(conn)
}

fn cfg(conn: &Connection, key: &str) -> String {
    sync::config_get(conn, key)
        .ok()
        .flatten()
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// The cycle
// ---------------------------------------------------------------------------

/// Run one cycle step: failures are logged and the first one is kept.
fn step<F: FnOnce() -> Result<(), String>>(
    name: &str,
    f: F,
    first_err: &mut Option<String>,
) {
    if let Err(e) = f() {
        eprintln!("sync_engine: {name} failed: {e}");
        if first_err.is_none() {
            *first_err = Some(format!("{name}: {e}"));
        }
    }
}

/// One full exchange. Returns Err with the first step failure (already
/// logged); partial progress from earlier steps is kept.
fn run_cycle(app: &AppHandle, db_path: &Path, engine: &Arc<EngineInner>) -> Result<(), String> {
    let conn = open_conn(db_path)?;

    // Reflect config (the peer can flip it via fc_sync_config too).
    let enabled = cfg(&conn, "enabled") == "1";
    let peer_url = cfg(&conn, "peer_url");
    let peer_key = cfg(&conn, "peer_key");
    engine_set(engine, |st| {
        st.enabled = enabled;
        st.peer_url = peer_url.clone();
    });
    if !enabled || peer_url.trim().is_empty() {
        return Ok(()); // idle by config — not an error
    }

    // Current workspace (same source the UI commands use).
    let state: State<'_, AppState> = app.state();
    let cur: Option<Current> = state
        .current
        .read()
        .map(|g| g.clone())
        .unwrap_or(None);
    let Some(cur) = cur else {
        return Ok(()); // nothing open yet — idle
    };
    // File ops need the filesystem root; user-data steps work without it.
    let root: Option<WorkspaceRoot> = WorkspaceRoot::open(&cur.root_path).ok();

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(HTTP_CONNECT_TIMEOUT)
        .timeout(HTTP_TIMEOUT)
        .build();

    let mut pull = SyncCounts::default();
    let mut push = PushCounts::default();
    let mut first_err: Option<String> = None;

    // a) Pull user data: peer delta -> local merge.
    let mut report = ImportReport::default();
    step("pull user data", || {
        let v = peer_call(&agent, &peer_url, &peer_key, "fc_delta_export", json!({}))?;
        let delta: Delta =
            serde_json::from_value(v).map_err(|e| format!("bad delta payload: {e}"))?;
        report = sync::import_delta(&conn, &cur.workspace_id, &delta)
            .map_err(|e| e.to_string())?;
        let _ = sync::apply_pending_notes(&conn, &cur.workspace_id);
        pull.threads = report.threads_new + report.threads_updated;
        pull.messages = report.messages_new;
        pull.notes = report.notes_applied;
        Ok(())
    }, &mut first_err);

    // b) Push user data: local delta -> peer merge.
    step("push user data", || {
        let delta = sync::export_delta(&conn, &cur.workspace_id, root.as_ref())
            .map_err(|e| e.to_string())?;
        push.notes = delta.notes.len();
        let args = serde_json::to_value(&delta).map_err(|e| e.to_string())?;
        let _rep: Value =
            peer_call(&agent, &peer_url, &peer_key, "fc_delta_import", args)?;
        // Our activity is only "sent" once the peer accepted the delta.
        sync::note_activity_exported(&conn, delta.activity_cursor).map_err(|e| e.to_string())
    }, &mut first_err);

    // c) Pull files the peer says changed (bodies fetched one-by-one).
    if let Some(root) = &root {
        step("pull files", || {
            let mut applied = 0usize;
            for f in &report.files_to_fetch {
                let v = peer_call(
                    &agent,
                    &peer_url,
                    &peer_key,
                    "fc_file_get",
                    json!({ "rel_path": f.rel_path }),
                )?;
                let snap: FileSnapshot =
                    serde_json::from_value(v).map_err(|e| format!("bad snapshot: {e}"))?;
                let base = base_hash(&conn, &f.rel_path);
                let out: FilePutOutcome = sync::file_put(
                    &conn,
                    root,
                    &snap.rel_path,
                    base.as_deref(),
                    &snap.body,
                )
                .map_err(|e| e.to_string())?;
                if out.applied {
                    applied += 1;
                }
                // applied=false: fc-core recorded the conflict locally — the
                // UI shows it via sync_conflicts; the local file is intact.
            }
            pull.files = applied;
            Ok(())
        }, &mut first_err);

        // d) Push changed files: scan -> pending -> put each with base_hash.
        step("push files", || {
            let changed = sync::scan_changes(&conn, root).map_err(|e| e.to_string())?;
            if changed.is_empty() {
                return Ok(());
            }
            sync::mark_pending(&conn, &changed).map_err(|e| e.to_string())?;
            let mut pushed = 0usize;
            for meta in &changed {
                let snap = match sync::file_snapshot(root, &meta.rel_path) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("sync_engine: snapshot {} skipped: {e}", meta.rel_path);
                        continue;
                    }
                };
                let base = base_hash(&conn, &meta.rel_path);
                let args = json!({
                    "rel_path": snap.rel_path,
                    "base_hash": base,
                    "body": snap.body,
                });
                let v = match peer_call(&agent, &peer_url, &peer_key, "fc_file_put", args) {
                    Ok(v) => v,
                    Err(e) => {
                        // Link died mid-batch: keep files pending, retry next cycle.
                        return Err(e);
                    }
                };
                let out: FilePutOutcome =
                    serde_json::from_value(v).map_err(|e| format!("bad put outcome: {e}"))?;
                if out.applied {
                    sync::note_pushed(&conn, &meta.rel_path, &snap.hash)
                        .map_err(|e| e.to_string())?;
                    pushed += 1;
                } else {
                    // Peer kept its file: mirror the conflict on our side,
                    // with the peer's current body for the "theirs" choice.
                    let remote_body = peer_call(
                        &agent,
                        &peer_url,
                        &peer_key,
                        "fc_file_get",
                        json!({ "rel_path": meta.rel_path }),
                    )
                    .ok()
                    .and_then(|v| serde_json::from_value::<FileSnapshot>(v).ok())
                    .map(|s| s.body)
                    .unwrap_or_default();
                    sync::note_push_conflict(
                        &conn,
                        &meta.rel_path,
                        &snap.hash,
                        &out.local_hash,
                        &remote_body,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            push.files = pushed;
            Ok(())
        }, &mut first_err);
    }

    // Publish cycle results.
    let conflicts = conflicts_open_count(&conn);
    let err = first_err.clone();
    engine_set(engine, |st| {
        st.last_run_at = Some(now_millis());
        st.last_error = err.clone();
        st.last_pull = pull;
        st.last_push = push;
        st.conflicts_open = conflicts;
    });
    first_err.map_or(Ok(()), Err)
}

fn engine_set(engine: &Arc<EngineInner>, f: impl FnOnce(&mut SyncStatus)) {
    let mut st = engine.status.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut st);
}

/// Daemon entry: sleep 45 s (or until `sync_now`), run, repeat. A panicking
/// cycle is caught so the thread itself never dies.
fn daemon_loop(app: AppHandle, db_path: PathBuf, engine: Arc<EngineInner>) {
    loop {
        // Wait for the tick or a wake-up request; a wake that arrived while
        // the previous cycle was still running is honored immediately.
        let mut w = engine.wake.lock().unwrap_or_else(|p| p.into_inner());
        if !*w {
            let (guard, _timeout) = engine
                .cvar
                .wait_timeout(w, POLL_INTERVAL)
                .unwrap_or_else(|p| p.into_inner());
            w = guard;
        }
        *w = false;
        drop(w);

        let app = app.clone();
        let db = db_path.clone();
        let eng = engine.clone();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            run_cycle(&app, &db, &eng)
        }));
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("sync_engine: cycle finished with errors: {e}"),
            Err(_) => {
                eprintln!("sync_engine: cycle panicked (recovered)");
                engine_set(&engine, |st| {
                    st.last_run_at = Some(now_millis());
                    st.last_error = Some("cycle panicked (recovered)".into());
                });
            }
        }
    }
}

/// Start the daemon (called once from tauri setup).
pub(crate) fn spawn(app: AppHandle, db_path: PathBuf, engine: Arc<EngineInner>) {
    let res = std::thread::Builder::new()
        .name("fc-sync-engine".into())
        .spawn(move || daemon_loop(app, db_path, engine));
    if let Err(e) = res {
        eprintln!("sync_engine: failed to start daemon thread: {e}");
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Current engine state for the UI (never fails).
#[tauri::command]
pub(crate) fn sync_status(engine: State<'_, SyncEngine>) -> SyncStatus {
    engine.status()
}

/// Persist peer settings into sync_config and wake the daemon.
#[tauri::command(rename_all = "snake_case")]
pub(crate) fn sync_set_config(
    peer_url: String,
    peer_key: String,
    enabled: bool,
    self_name: String,
    state: State<'_, AppState>,
    engine: State<'_, SyncEngine>,
) -> Result<SyncStatus, String> {
    let guard = state
        .db
        .lock()
        .map_err(|_| "database mutex poisoned".to_string())?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    sync::config_set(conn, "peer_url", peer_url.trim()).map_err(|e| e.to_string())?;
    sync::config_set(conn, "peer_key", &peer_key).map_err(|e| e.to_string())?;
    sync::config_set(conn, "enabled", if enabled { "1" } else { "0" })
        .map_err(|e| e.to_string())?;
    sync::config_set(conn, "self_name", &self_name).map_err(|e| e.to_string())?;
    drop(guard);

    engine.set_status(|st| {
        st.enabled = enabled;
        st.peer_url = peer_url.trim().to_string();
    });
    if enabled {
        engine.wake();
    }
    Ok(engine.status())
}

/// Run a cycle immediately instead of waiting for the next 45 s tick.
#[tauri::command]
pub(crate) fn sync_now(engine: State<'_, SyncEngine>) {
    engine.wake();
}

/// Open file conflicts (both origins) for the UI list.
#[tauri::command]
pub(crate) fn sync_conflicts(state: State<'_, AppState>) -> Result<Vec<ConflictRow>, String> {
    let guard = state
        .db
        .lock()
        .map_err(|_| "database mutex poisoned".to_string())?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    sync::conflicts_list(conn, Some("open")).map_err(|e| e.to_string())
}

/// Resolve one conflict: choice "mine" | "theirs".
#[tauri::command(rename_all = "snake_case")]
pub(crate) fn sync_resolve(
    id: i64,
    choice: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let root_path = state
        .current
        .read()
        .map(|g| g.as_ref().map(|c| c.root_path.clone()))
        .map_err(|_| "workspace state lock poisoned".to_string())?
        .ok_or("no workspace is open yet")?;
    let root = WorkspaceRoot::open(&root_path).map_err(|e| e.to_string())?;
    let guard = state
        .db
        .lock()
        .map_err(|_| "database mutex poisoned".to_string())?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    sync::conflict_resolve(conn, &root, id, &choice).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sse_frame(result: Value) -> String {
        let envelope = json!({"jsonrpc":"2.0","id":1,"result":result});
        format!("event: message\ndata: {envelope}\n\n")
    }

    #[test]
    fn parses_sse_tool_payload() {
        let frame = sse_frame(json!({
            "isError": false,
            "content": [{"type":"text","text":"{\"notes_applied\":2,\"files_to_fetch\":[]}"}]
        }));
        let v = parse_sse_tool_result(&frame).unwrap();
        assert_eq!(v["notes_applied"], 2);
        assert!(v["files_to_fetch"].is_array());
    }

    #[test]
    fn parses_plain_jsonrpc_fallback() {
        let body = json!({"jsonrpc":"2.0","id":1,"result":{
            "isError": false,
            "content":[{"type":"text","text":"{\"ok\":true}"}]
        }})
        .to_string();
        let v = parse_sse_tool_result(&body).unwrap();
        assert_eq!(v["ok"], true);
    }

    #[test]
    fn tool_level_error_becomes_err() {
        let frame = sse_frame(json!({
            "isError": true,
            "content": [{"type":"text","text":"file not found: x.rs"}]
        }));
        let e = parse_sse_tool_result(&frame).unwrap_err();
        assert!(e.contains("file not found: x.rs"), "{e}");
    }

    #[test]
    fn jsonrpc_error_becomes_err() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32601,\"message\":\"unknown tool\"}}\n\n";
        let e = parse_sse_tool_result(body).unwrap_err();
        assert!(e.contains("unknown tool"), "{e}");
    }

    #[test]
    fn empty_body_is_error() {
        assert!(parse_sse_tool_result("").is_err());
    }

    #[test]
    fn endpoint_appends_mcp_route() {
        assert_eq!(mcp_endpoint("https://x.ngrok.io"), "https://x.ngrok.io/mcp");
        assert_eq!(mcp_endpoint("https://x.ngrok.io/"), "https://x.ngrok.io/mcp");
        assert_eq!(mcp_endpoint("http://127.0.0.1:8899/mcp"), "http://127.0.0.1:8899/mcp");
    }
}
