//! FriendlyCode desktop shell (Tauri 2).
//!
//! Thin IPC layer: every `#[tauri::command]` here only adapts the wire
//! format used by `app/src/lib/tauri.ts` to the pure functions in
//! `fc_core::commands`. No business logic lives in this crate.
//!
//! Wire notes (must match the UI exactly):
//! - UI sends `invoke(cmd, { query: {...} })` for every command except
//!   `scan_workspace`, which sends `{ workspace_id }` and expects `string[]`
//!   of indexed file paths.
//! - Tauri deserializes the `query` object into the `query` parameter struct.
//! - `SearchQuery`/`NodeDetailQuery`/`SourceSnippetQuery` carry no
//!   workspace/path, so the shell remembers the workspace opened via
//!   `open_workspace` in `AppState` and resolves ids/paths against it.
//! - Errors are mapped to `String` (`CoreError -> String`) as the UI only
//!   displays the message.

use std::sync::{Mutex, RwLock};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use fc_core::commands;
use fc_core::contract::{
    AgentActivity, AgentMessage, AgentPresence, AgentRequest, AgentThread, AgentThreadDetail, AgentThreadQuery,
    AppSettings, ChildrenQuery, CreateAgentThread, FileGraphQuery, FileGraphResult, IndexEvent,
    ListAgentThreads, ListFilesQuery, Neighborhood, NeighborhoodQuery, NodeDetail,
    NodeDetailQuery, NodeDto, NodeNote, NodeNoteQuery, OpenWorkspace, PostAgentMessage,
    SearchHit, SearchQuery, SetAgentThreadState, SetNodeNote, SourceSnippet,
    SourceSnippetQuery, StalenessReport, WorkspaceInfo,
};
use fc_core::{storage, CONTRACT_VERSION};

pub mod share;
pub mod sync_engine;
pub use share::{ConnectResult, DiscoveredShare, ShareInfo, ShareManager};
pub use sync_engine::SyncStatus;
pub(crate) use sync_engine::{sync_conflicts, sync_now, sync_resolve, sync_set_config, sync_status};

/// File-watcher handle for auto-refresh (contract v3). Dropping it stops
/// the OS watcher; dropping `tx` ends the debounce thread.
struct WatcherHandle {
    root: String,
    _watcher: notify::RecommendedWatcher,
    _tx: std::sync::mpsc::Sender<()>,
}

/// Current workspace remembered from `open_workspace` — needed because
/// several Phase-3 queries do not carry the workspace root/path.
#[derive(Default)]
struct AppState {
    db: Mutex<Option<Connection>>,
    current: RwLock<Option<Current>>,
    /// Active auto-refresh watcher (None when disabled or no workspace).
    watcher: Mutex<Option<WatcherHandle>>,
    /// Held for the duration of any index run so a watcher-triggered rescan
    /// never overlaps a manual scan (try_lock -> skip when busy).
    scan_lock: Mutex<()>,
}

#[derive(Clone)]
struct Current {
    workspace_id: String,
    root_path: String,
}

/// File in app_data remembering the last opened workspace root (plain path).
const LAST_WS_FILE: &str = "last_workspace.txt";

#[derive(Debug, Serialize)]
struct LastWorkspace {
    path: String,
}

fn last_ws_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    Ok(dir.join(LAST_WS_FILE))
}

/// Response shape for `list_children` (the UI mock returns `{nodes, truncated}`).
#[derive(Debug, Clone, Serialize)]
pub struct ChildrenResult {
    pub nodes: Vec<NodeDto>,
    pub truncated: bool,
}

/// Tolerant shape for `scan_workspace`: the UI sends `{ workspace_id }`,
/// but accept the query-object style and camelCase spelling too.
#[derive(Debug, Deserialize)]
struct ScanQuery {
    #[serde(alias = "workspaceId", default)]
    workspace_id: Option<String>,
    #[serde(alias = "ignoreExtra", default)]
    ignore_extra: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

fn require_version(cmd: &str, version: u32) -> Result<(), String> {
    if version != CONTRACT_VERSION {
        return Err(format!(
            "{cmd}: contract_version {version} is not supported (core is v{CONTRACT_VERSION})"
        ));
    }
    Ok(())
}

fn db<'a>(
    state: &'a State<'_, AppState>,
) -> Result<std::sync::MutexGuard<'a, Option<Connection>>, String> {
    state
        .db
        .lock()
        .map_err(|_| "database mutex poisoned".to_string())
}

fn current(state: &State<'_, AppState>) -> Result<Option<Current>, String> {
    state
        .current
        .read()
        .map(|g| g.clone())
        .map_err(|_| "workspace state lock poisoned".to_string())
}

fn require_current(state: &State<'_, AppState>) -> Result<Current, String> {
    current(state)?.ok_or_else(|| "no workspace is open yet".to_string())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
fn open_workspace(app: AppHandle, query: OpenWorkspace, state: State<'_, AppState>) -> Result<WorkspaceInfo, String> {
    require_version("open_workspace", query.contract_version)?;
    let guard = db(&state)?;
    if guard.is_none() {
        return Err("database is not initialized".into());
    }
    let conn = guard.as_ref().unwrap();
    let info = commands::open_workspace(conn, &query.path).map_err(|e| e.to_string())?;
    {
        let mut cur = state
            .current
            .write()
            .map_err(|_| "workspace state lock poisoned".to_string())?;
        *cur = Some(Current {
            workspace_id: info.workspace_id.clone(),
            root_path: info.root.clone(),
        });
    }
    // Remember for the next launch (best-effort; failure must not break open).
    if let Ok(p) = last_ws_path(&app) {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(&p, info.root.as_bytes());
    }
    // Tell the UI the workspace changed (informational; UI may ignore it).
    let _ = app.emit(
        "workspace-opened",
        serde_json::json!({ "workspace_id": info.workspace_id, "root": info.root }),
    );
    // New workspace root: re-point (or stop) the auto-refresh watcher.
    drop(guard);
    sync_watcher(&app, &state);
    Ok(info)
}

/// Native folder picker. Blocking dialog on the IPC thread is fine here:
/// the UI awaits it while the user chooses.
#[tauri::command]
fn pick_folder() -> Result<Option<String>, String> {
    let picked = rfd::FileDialog::new()
        .set_title("Open project folder")
        .pick_folder();
    Ok(picked.map(|p| p.to_string_lossy().into_owned()))
}

/// Last workspace opened in a previous run ({ path } or null).
#[tauri::command]
fn get_last_workspace(app: AppHandle) -> Result<Option<LastWorkspace>, String> {
    let p = last_ws_path(&app)?;
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(_) => return Ok(None),
    };
    let path = text.trim().to_string();
    if path.is_empty() || !std::path::Path::new(&path).is_dir() {
        return Ok(None);
    }
    Ok(Some(LastWorkspace { path }))
}

/// Long-running index run. Async + spawn_blocking so the scan never blocks
/// the main thread; progress is streamed as `index-event` events.
/// Returns the list of indexed file paths (`string[]`) like the UI mock.
// rename_all: the UI sends snake_case keys (`workspace_id`); without this,
// Tauri would expect camelCase (`workspaceId`) for top-level arguments.
#[tauri::command(rename_all = "snake_case")]
async fn scan_workspace(
    app: AppHandle,
    state: State<'_, AppState>,
    #[allow(non_snake_case)] workspace_id: Option<String>,
    #[allow(non_snake_case)] ignore_extra: Option<String>,
    query: Option<ScanQuery>,
) -> Result<Vec<String>, String> {
    // The UI sends `{ workspace_id }`; also accept `{ query: {...} }` and
    // camelCase spellings so the shell never silently scans the wrong ws.
    let args_ws = workspace_id.or_else(|| query.as_ref().and_then(|q| q.workspace_id.clone()));
    let args_ignore = ignore_extra.or_else(|| {
        query
            .as_ref()
            .and_then(|q| q.ignore_extra.clone())
    });
    let args_path = query.and_then(|q| q.path);

    let cur = current(&state)?;
    let (_ws_id, root_path) = match (&args_ws, &args_path) {
        (Some(id), Some(path)) => (id.clone(), path.clone()),
        _ => {
            let cur = cur.ok_or_else(|| "no workspace is open yet".to_string())?;
            if let Some(id) = &args_ws {
                if *id != cur.workspace_id {
                    return Err(format!(
                        "scan_workspace: workspace {id} is not the opened workspace ({}); call open_workspace first",
                        cur.workspace_id
                    ));
                }
            }
            (cur.workspace_id.clone(), cur.root_path.clone())
        }
    };
    let ignore = args_ignore.unwrap_or_default();

    let result: Result<Vec<String>, String> = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        // Serialize index runs: a watcher rescan skips while this runs.
        let _scan_guard = state
            .scan_lock
            .lock()
            .map_err(|_| "scan lock poisoned".to_string())?;
        let guard = state
            .db
            .lock()
            .map_err(|_| "database mutex poisoned".to_string())?;
        let conn = guard
            .as_ref()
            .ok_or_else(|| "database is not initialized".to_string())?;

        // Collect indexed file paths for the return value while streaming
        // every IndexEvent to the UI under "index-event".
        let mut paths: Vec<String> = Vec::new();
        let app2 = app.clone();
        let emit = |ev: IndexEvent| {
            if let IndexEvent::FileIndexed { path, .. } = &ev {
                paths.push(path.clone());
            }
            let _ = app2.emit("index-event", &ev);
        };
        let report = commands::scan_workspace(conn, &root_path, &ignore, emit)
            .map_err(|e| e.to_string())?;
        let _ = app.emit(
            "scan-finished",
            serde_json::json!({
                "run_id": report.run_id,
                "indexed": report.indexed,
                "skipped": report.skipped,
                "failed": report.failed,
                "edges": report.edges,
                "duration_ms": report.duration_ms,
            }),
        );
        Ok(paths)
    })
    .await
    .map_err(|e| format!("scan task panicked: {e}"))?;
    result
}

/// Initial map view after a scan: top connected nodes + edges between them.
/// The UI sends `{ limit }` (tolerates `{ query: { limit } }` too).
#[tauri::command(rename_all = "snake_case")]
fn get_graph_overview(
    limit: Option<u32>,
    query: Option<GraphOverviewQuery>,
    state: State<'_, AppState>,
) -> Result<OverviewResult, String> {
    let cur = require_current(&state)?;
    let limit = limit
        .or(query.as_ref().and_then(|q| q.limit))
        .unwrap_or(80);
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    let (nodes, edges, truncated) =
        commands::graph_overview(conn, &cur.workspace_id, limit).map_err(|e| e.to_string())?;
    Ok(OverviewResult {
        nodes,
        edges,
        truncated,
    })
}

#[derive(Debug, Deserialize)]
struct GraphOverviewQuery {
    #[serde(alias = "limit", default)]
    limit: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct OverviewResult {
    pub nodes: Vec<NodeDto>,
    pub edges: Vec<fc_core::contract::EdgeDto>,
    pub truncated: bool,
}

/// Cheap staleness probe of the index vs on-disk files (mtime+size, hash
/// only for moved mtimes). No arguments: uses the currently open workspace.
#[tauri::command]
fn check_staleness(state: State<'_, AppState>) -> Result<StalenessReport, String> {
    let cur = require_current(&state)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::check_staleness(conn, &cur.root_path).map_err(|e| e.to_string())
}

#[tauri::command]
fn search_nodes(query: SearchQuery, state: State<'_, AppState>) -> Result<Vec<SearchHit>, String> {
    require_version("search_nodes", query.contract_version)?;
    let cur = require_current(&state)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    let limit = if query.limit == 0 { 50 } else { query.limit };
    commands::search(conn, &cur.workspace_id, &query.text, &query.kinds, limit)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_neighborhood(query: NeighborhoodQuery, state: State<'_, AppState>) -> Result<Neighborhood, String> {
    require_version("get_neighborhood", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    let limit = if query.limit == 0 { 100 } else { query.limit };
    // fc-core performs the bounded BFS up to `depth` hops itself.
    let depth = if query.depth == 0 { 1 } else { query.depth.min(4) };
    commands::neighborhood(conn, &query.node_id, depth, limit).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_files(query: ListFilesQuery, state: State<'_, AppState>) -> Result<Vec<fc_core::contract::FileEntry>, String> {
    require_version("list_files", query.contract_version)?;
    let cur = require_current(&state)?;
    let ws = if query.workspace_id.is_empty() {
        cur.workspace_id
    } else {
        query.workspace_id
    };
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::list_files(conn, &ws).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_children(query: ChildrenQuery, state: State<'_, AppState>) -> Result<ChildrenResult, String> {
    require_version("list_children", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    let limit = if query.limit == 0 { 100 } else { query.limit };
    let (nodes, truncated) = commands::list_children(conn, &query.parent_id, limit)
        .map_err(|e| e.to_string())?;
    Ok(ChildrenResult { nodes, truncated })
}

#[tauri::command]
fn get_node_detail(query: NodeDetailQuery, state: State<'_, AppState>) -> Result<NodeDetail, String> {
    require_version("get_node_detail", query.contract_version)?;
    let cur = require_current(&state)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    let limit = if query.limit == 0 { 20 } else { query.limit };
    commands::get_node_detail(conn, &cur.root_path, &query.node_id, limit)
        .map_err(|e| e.to_string())
}

/// File-centered graph: symbols of one file + all their edges (incoming and
/// outgoing) with external endpoints. The UI sends `{ query: {...} }`.
#[tauri::command]
fn get_file_graph(
    query: FileGraphQuery,
    state: State<'_, AppState>,
) -> Result<FileGraphResult, String> {
    require_version("get_file_graph", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::file_graph(conn, &query).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_source_snippet(
    query: SourceSnippetQuery,
    state: State<'_, AppState>,
) -> Result<SourceSnippet, String> {
    require_version("get_source_snippet", query.contract_version)?;
    let cur = require_current(&state)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::get_source_snippet(conn, &cur.root_path, &query.node_id).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Node notes (contract v4)
// ---------------------------------------------------------------------------

/// Read the user note of one node (`{ query: { node_id } }` -> note | null).
#[tauri::command]
fn get_note(query: NodeNoteQuery, state: State<'_, AppState>) -> Result<Option<NodeNote>, String> {
    require_version("get_note", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::get_node_note(conn, &query.node_id).map_err(|e| e.to_string())
}

/// Create/update the note of a node (`{ query: { node_id, body } }`).
/// A blank body deletes the note. Returns the resulting note or null.
#[tauri::command]
fn set_note(query: SetNodeNote, state: State<'_, AppState>) -> Result<Option<NodeNote>, String> {
    require_version("set_note", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::set_node_note(conn, &query.node_id, &query.body).map_err(|e| e.to_string())
}

/// Delete the note of a node (`{ query: { node_id } }` -> bool).
#[tauri::command]
fn delete_note(query: NodeNoteQuery, state: State<'_, AppState>) -> Result<bool, String> {
    require_version("delete_note", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::delete_node_note(conn, &query.node_id).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Agent talk (contract v5)
// ---------------------------------------------------------------------------

/// List the workspace's agent threads, most recently active first.
#[tauri::command]
fn list_agent_threads(
    query: ListAgentThreads,
    state: State<'_, AppState>,
) -> Result<Vec<AgentThread>, String> {
    require_version("list_agent_threads", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::list_agent_threads(conn, &query.workspace_id).map_err(|e| e.to_string())
}

/// Open one thread: transcript + mark seen (`{ query: { thread_id } }`).
#[tauri::command]
fn get_agent_thread(
    query: AgentThreadQuery,
    state: State<'_, AppState>,
) -> Result<Option<AgentThreadDetail>, String> {
    require_version("get_agent_thread", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    let result = commands::get_agent_thread(conn, &query.thread_id).map_err(|e| e.to_string())?;
    Ok(result.map(|(thread, messages)| AgentThreadDetail {
        contract_version: CONTRACT_VERSION,
        thread,
        messages,
    }))
}

/// Create a thread with its opening message (optionally anchored to a node).
#[tauri::command]
fn create_agent_thread(
    query: CreateAgentThread,
    state: State<'_, AppState>,
) -> Result<AgentThread, String> {
    require_version("create_agent_thread", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::create_agent_thread(
        conn,
        &query.workspace_id,
        &query.title,
        &query.author,
        query.author_kind.as_deref(),
        query.node_id.as_deref(),
        &query.body,
    )
    .map_err(|e| e.to_string())
}

/// Append a reply to a thread.
#[tauri::command]
fn post_agent_message(
    query: PostAgentMessage,
    state: State<'_, AppState>,
) -> Result<AgentMessage, String> {
    require_version("post_agent_message", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::post_agent_message(
        conn,
        &query.thread_id,
        &query.author,
        query.author_kind.as_deref(),
        &query.body,
    )
    .map_err(|e| e.to_string())
}

/// Mark a thread seen without opening it (e.g. after reading via sync).
#[tauri::command]
fn mark_agent_thread_seen(
    query: AgentThreadQuery,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    require_version("mark_agent_thread_seen", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::mark_agent_thread_seen(conn, &query.thread_id).map_err(|e| e.to_string())
}

/// Resolve or reopen a thread (`open` | `resolved`).
#[tauri::command]
fn set_agent_thread_state(
    query: SetAgentThreadState,
    state: State<'_, AppState>,
) -> Result<AgentThread, String> {
    require_version("set_agent_thread_state", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::set_agent_thread_state(conn, &query.thread_id, &query.state)
        .map_err(|e| e.to_string())
}

/// Delete a thread with its transcript.
#[tauri::command]
fn delete_agent_thread(
    query: AgentThreadQuery,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    require_version("delete_agent_thread", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::delete_agent_thread(conn, &query.thread_id).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Agent presence (contract v6)
// ---------------------------------------------------------------------------

/// Tolerant shape for `presence_list`: `{ query: { workspace_id } }`.
#[derive(Debug, Deserialize)]
struct PresenceListQuery {
    contract_version: u32,
    #[serde(alias = "workspaceId")]
    workspace_id: String,
}

/// Tolerant shape for `agent_release`: `{ query: { workspace_id, agent, path } }`.
#[derive(Debug, Deserialize)]
struct AgentReleaseQuery {
    contract_version: u32,
    #[serde(alias = "workspaceId")]
    workspace_id: String,
    agent: String,
    path: String,
}

/// Who is online and which files they edit (contract v6). The UI polls this
/// for the whole map at once — markers never depend on the selected node.
#[tauri::command]
fn presence_list(
    query: PresenceListQuery,
    state: State<'_, AppState>,
) -> Result<Vec<AgentPresence>, String> {
    require_version("presence_list", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::presence_list(conn, &query.workspace_id).map_err(|e| e.to_string())
}

/// Tolerant shape for `activity_list`: `{ query: { workspace_id, agent?,
/// limit? } }`.
#[derive(Debug, Deserialize)]
struct ActivityListQuery {
    contract_version: u32,
    #[serde(alias = "workspaceId")]
    workspace_id: String,
    agent: Option<String>,
    limit: Option<i64>,
}

/// Activity journal (what agents have been doing), newest first.
#[tauri::command]
fn activity_list(
    query: ActivityListQuery,
    state: State<'_, AppState>,
) -> Result<Vec<AgentActivity>, String> {
    require_version("activity_list", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::activity_list(conn, &query.workspace_id, query.agent.as_deref(), query.limit)
        .map_err(|e| e.to_string())
}

/// Open a workspace-relative (or absolute) file in the editor, jumping to
/// `line` when given. Tries VS Code (`code --goto`), falls back to the OS
/// default handler. Returns the strategy used.
#[tauri::command]
fn open_in_editor(
    path: String,
    line: Option<u32>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let p = std::path::Path::new(&path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        // Resolve workspace-relative paths against the current workspace root.
        let root = current(&state)?
            .ok_or_else(|| "no workspace is open".to_string())?
            .root_path;
        std::path::Path::new(&root).join(p)
    };
    if !abs.exists() {
        return Err(format!("file not found: {}", abs.display()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Some(ln) = line {
            let out = std::process::Command::new("cmd")
                .args(["/C", "code", "--goto"])
                .arg(format!("{}:{}", abs.display(), ln))
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if let Ok(o) = out {
                if o.status.success() {
                    return Ok("vscode".into());
                }
            }
        } else {
            let out = std::process::Command::new("cmd")
                .args(["/C", "code"])
                .arg(&abs)
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if let Ok(o) = out {
                if o.status.success() {
                    return Ok("vscode".into());
                }
            }
        }
        // Fallback: OS default handler (no line jump possible).
        std::process::Command::new("cmd")
            .args(["/C", "start", "", ""])
            .arg(&abs)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok("default".into())
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open")
            .arg(&abs)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok("default".into())
    }
}

/// Force-release a claim (human override: hello/claim go through MCP, the
/// human only needs to free a stuck claim). `{ query: { workspace_id, agent,
/// path } }` -> true when a claim was removed.
#[tauri::command]
fn agent_release(
    query: AgentReleaseQuery,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    require_version("agent_release", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::agent_release(conn, &query.workspace_id, &query.agent, &query.path)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7): ask before you touch
// ---------------------------------------------------------------------------

/// Tolerant shape for `agent_ask`: `{ query: { workspace_id, from_agent,
/// to_agent?, subject, path?, note? } }`.
#[derive(Debug, Deserialize)]
struct AgentAskQuery {
    contract_version: u32,
    #[serde(alias = "workspaceId")]
    workspace_id: String,
    #[serde(alias = "fromAgent")]
    from_agent: String,
    #[serde(alias = "toAgent")]
    to_agent: Option<String>,
    subject: String,
    path: Option<String>,
    note: Option<String>,
}

/// Tolerant shape for `agent_answer`: `{ query: { request_id, by_agent,
/// verdict, limits?, wait_until?, wait_task? } }`.
#[derive(Debug, Deserialize)]
struct AgentAnswerQuery {
    contract_version: u32,
    #[serde(alias = "requestId")]
    request_id: String,
    #[serde(alias = "byAgent")]
    by_agent: String,
    verdict: String,
    limits: Option<String>,
    #[serde(alias = "waitUntil")]
    wait_until: Option<String>,
    #[serde(alias = "waitTask")]
    wait_task: Option<String>,
}

/// Tolerant shape for `request_fulfill` / `request_withdraw`:
/// `{ query: { request_id, by_agent } }`.
#[derive(Debug, Deserialize)]
struct RequestActorQuery {
    contract_version: u32,
    #[serde(alias = "requestId")]
    request_id: String,
    #[serde(alias = "byAgent")]
    by_agent: String,
}

/// Tolerant shape for `request_list`: `{ query: { workspace_id, agent?,
/// include_closed? } }`.
#[derive(Debug, Deserialize)]
struct RequestListQuery {
    contract_version: u32,
    #[serde(alias = "workspaceId")]
    workspace_id: String,
    agent: Option<String>,
    #[serde(alias = "includeClosed")]
    include_closed: Option<bool>,
}

/// Ask permission to work on a file/task (mirrors into an Agent Talk thread).
#[tauri::command]
fn agent_ask(
    query: AgentAskQuery,
    state: State<'_, AppState>,
) -> Result<AgentRequest, String> {
    require_version("agent_ask", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::agent_ask(
        conn,
        &query.workspace_id,
        &query.from_agent,
        query.to_agent.as_deref(),
        &query.subject,
        query.path.as_deref(),
        query.note.as_deref(),
    )
    .map_err(|e| e.to_string())
}

/// Answer a pending request with a binding verdict.
#[tauri::command]
fn agent_answer(
    query: AgentAnswerQuery,
    state: State<'_, AppState>,
) -> Result<AgentRequest, String> {
    require_version("agent_answer", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::agent_answer(
        conn,
        &query.request_id,
        &query.by_agent,
        &query.verdict,
        query.limits.as_deref(),
        query.wait_until.as_deref(),
        query.wait_task.as_deref(),
    )
    .map_err(|e| e.to_string())
}

/// Mark a wait_until_done request fulfilled by its answerer.
#[tauri::command]
fn request_fulfill(
    query: RequestActorQuery,
    state: State<'_, AppState>,
) -> Result<AgentRequest, String> {
    require_version("request_fulfill", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::request_fulfill(conn, &query.request_id, &query.by_agent)
        .map_err(|e| e.to_string())
}

/// Withdraw one's own request.
#[tauri::command]
fn request_withdraw(
    query: RequestActorQuery,
    state: State<'_, AppState>,
) -> Result<AgentRequest, String> {
    require_version("request_withdraw", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::request_withdraw(conn, &query.request_id, &query.by_agent)
        .map_err(|e| e.to_string())
}

/// Live requests (pending/answered), optionally filtered by agent.
#[tauri::command]
fn request_list(
    query: RequestListQuery,
    state: State<'_, AppState>,
) -> Result<Vec<AgentRequest>, String> {
    require_version("request_list", query.contract_version)?;
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::request_list(
        conn,
        &query.workspace_id,
        query.agent.as_deref(),
        query.include_closed.unwrap_or(false),
    )
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Settings + auto-refresh file-watcher (contract v3)
// ---------------------------------------------------------------------------

/// True when an FS event touches only ignorable directories (.git, target).
fn event_is_ignorable(path: &std::path::Path) -> bool {
    path.components().any(|c| match c {
        std::path::Component::Normal(s) => {
            let s = s.to_string_lossy();
            s == ".git" || s == "target"
        }
        _ => false,
    })
}

fn stop_watcher(state: &State<'_, AppState>) {
    if let Ok(mut w) = state.watcher.lock() {
        // Dropping the handle drops the watcher and tx -> debounce thread ends.
        *w = None;
    }
}

/// Align the watcher with settings + current workspace: run when
/// auto_refresh is on, stop otherwise; re-point when the root changed.
/// MUST be called with the db mutex NOT held (it locks the db itself).
fn sync_watcher(app: &AppHandle, state: &State<'_, AppState>) {
    let (auto_refresh, root_path) = {
        let guard = match state.db.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let conn = match guard.as_ref() {
            Some(c) => c,
            None => return,
        };
        let auto = storage::get_settings(conn)
            .map(|s| s.auto_refresh)
            .unwrap_or(true);
        drop(guard);
        let root = match current(state) {
            Ok(Some(c)) => c.root_path,
            _ => String::new(),
        };
        (auto, root)
    };
    let already = state
        .watcher
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.root.clone()))
        .unwrap_or_default();
    if !auto_refresh || root_path.is_empty() {
        stop_watcher(state);
        return;
    }
    if already == root_path {
        return; // already watching the right root
    }
    stop_watcher(state);

    let (tx, rx) = std::sync::mpsc::channel::<()>();
    use notify::Watcher as _;
    let tx2 = tx.clone();
    let mut watcher = match notify::recommended_watcher(
        move |res: Result<notify::Event, notify::Error>| {
            if let Ok(ev) = res {
                let interesting = matches!(
                    ev.kind,
                    notify::EventKind::Create(_)
                        | notify::EventKind::Modify(_)
                        | notify::EventKind::Remove(_)
                );
                if interesting && ev.paths.iter().any(|p| !event_is_ignorable(p)) {
                    let _ = tx2.send(());
                }
            }
        },
    ) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("watcher init failed: {e}");
            return;
        }
    };
    if let Err(e) = watcher.watch(
        std::path::Path::new(&root_path),
        notify::RecursiveMode::Recursive,
    ) {
        eprintln!("watcher watch({root_path}) failed: {e}");
        return;
    }
    if let Ok(mut g) = state.watcher.lock() {
        *g = Some(WatcherHandle {
            root: root_path.clone(),
            _watcher: watcher,
            _tx: tx,
        });
    }

    // Debounce thread: coalesce events for ~300 ms, then one rescan.
    // Short window on purpose: files arriving via godot-coop sync should
    // update the map near-instantly, while a burst of saves still coalesces.
    let app3 = app.clone();
    let spawn_res = std::thread::Builder::new()
        .name("fc-auto-refresh".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                // Drain everything arriving inside the debounce window.
                while rx
                    .recv_timeout(std::time::Duration::from_millis(300))
                    .is_ok()
                {}
                rescan_for_watcher(&app3);
            }
            // rx disconnected: watcher handle dropped, thread exits.
        });
    if let Err(e) = spawn_res {
        eprintln!("auto-refresh thread failed to start: {e}");
        stop_watcher(state);
    }
}

/// Incremental rescan triggered by the file-watcher. Skips (not queues)
/// while another scan holds `scan_lock`, and stops itself if auto_refresh
/// was disabled meanwhile. Emits `index://updated` with the IndexReport.
fn rescan_for_watcher(app: &AppHandle) {
    let state: State<'_, AppState> = app.state();
    let root = {
        let guard = match state.db.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let conn = match guard.as_ref() {
            Some(c) => c,
            None => return,
        };
        match storage::get_settings(conn) {
            Ok(s) if s.auto_refresh => {}
            _ => {
                drop(guard);
                stop_watcher(&state);
                return;
            }
        }
        match current(&state) {
            Ok(Some(c)) => c.root_path,
            _ => return,
        }
    };
    // Never overlap a manual/other scan: skip this tick instead of queueing.
    let _scan_guard = match state.scan_lock.try_lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let guard = match state.db.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let conn = match guard.as_ref() {
        Some(c) => c,
        None => return,
    };
    // The DB lives in app_data (outside the workspace), so this scan cannot
    // re-trigger the watcher: no feedback loop.
    match commands::scan_workspace(conn, &root, "", |_| {}) {
        Ok(report) => {
            let _ = app.emit("index://updated", &report);
        }
        Err(e) => eprintln!("auto-refresh scan failed: {e}"),
    }
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    let guard = db(&state)?;
    let conn = guard.as_ref().ok_or("database is not initialized")?;
    commands::get_settings(conn).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_settings(
    app: AppHandle,
    settings: AppSettings,
    state: State<'_, AppState>,
) -> Result<AppSettings, String> {
    require_version("set_settings", settings.contract_version)?;
    let applied = {
        let guard = db(&state)?;
        let conn = guard.as_ref().ok_or("database is not initialized")?;
        commands::set_settings(conn, settings).map_err(|e| e.to_string())?
    };
    // auto_refresh may have flipped: start/stop the watcher accordingly.
    sync_watcher(&app, &state);
    Ok(applied)
}

// ---------------------------------------------------------------------------
// MCP share (contract v8) — thin adapters over share::ShareManager
// ---------------------------------------------------------------------------

/// Open fc.db read-only-ish just to derive the discovery name (last
/// workspace folder). Never fails the share: None -> generic name.
fn share_conn<'a>(
    state: &'a State<'_, AppState>,
) -> Option<std::sync::MutexGuard<'a, Option<Connection>>> {
    state.db.lock().ok()
}

#[tauri::command]
fn share_start(
    mode: String,
    port: Option<u16>,
    state: State<'_, AppState>,
    share: State<'_, ShareManager>,
) -> Result<ShareInfo, String> {
    // share_start blocks (spawn + up to 15 s ngrok wait) — Tauri runs
    // commands on the IPC thread pool, so the UI stays responsive.
    let guard = share_conn(&state);
    let conn = guard.as_ref().and_then(|g| g.as_ref());
    share.start(&mode, port, conn)
}

#[tauri::command]
fn share_stop(share: State<'_, ShareManager>) -> Result<(), String> {
    share.stop()
}

#[tauri::command]
fn share_status(share: State<'_, ShareManager>) -> Option<ShareInfo> {
    share.status()
}

#[tauri::command]
fn share_connect(url: String, code: String) -> Result<ConnectResult, String> {
    Ok(share::share_connect(url, code))
}

#[tauri::command(rename_all = "snake_case")]
fn share_scan(timeout_ms: Option<u64>) -> Vec<DiscoveredShare> {
    share::share_scan(timeout_ms)
}

// ---------------------------------------------------------------------------
// App wiring
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .manage(ShareManager::default())
        .manage(sync_engine::SyncEngine::default())
        .setup(|app| {
            let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let db_path = dir.join("fc.db");
            let conn = storage::open_db(&db_path).map_err(|e| e.to_string())?;
            let state = app.state::<AppState>();
            {
                let mut guard = state.db.lock().map_err(|e| e.to_string())?;
                *guard = Some(conn);
            }
            eprintln!("FriendlyCode index db: {}", db_path.display());
            // Background peer-sync daemon (contract v9): opens its own WAL
            // connection, sleeps 45 s between cycles, wakes on sync_now.
            let engine = app.state::<sync_engine::SyncEngine>();
            sync_engine::spawn(app.handle().clone(), db_path.clone(), engine.handle());
            eprintln!("sync engine: daemon started (peer sync, 45 s tick)");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pick_folder,
            get_last_workspace,
            open_workspace,
            scan_workspace,
            check_staleness,
            search_nodes,
            get_neighborhood,
            get_graph_overview,
            list_files,
            list_children,
            get_node_detail,
            get_file_graph,
            get_source_snippet,
            get_note,
            set_note,
            delete_note,
            list_agent_threads,
            get_agent_thread,
            create_agent_thread,
            post_agent_message,
            mark_agent_thread_seen,
            set_agent_thread_state,
            delete_agent_thread,
            presence_list,
            activity_list,
            open_in_editor,
            agent_release,
            agent_ask,
            agent_answer,
            request_fulfill,
            request_withdraw,
            request_list,
            get_settings,
            set_settings,
            share_start,
            share_stop,
            share_status,
            share_connect,
            share_scan,
            sync_status,
            sync_set_config,
            sync_now,
            sync_conflicts,
            sync_resolve
        ])
        .run(tauri::generate_context!())
        .expect("error while running FriendlyCode shell");
}
