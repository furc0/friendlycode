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
    ChildrenQuery, IndexEvent, ListFilesQuery, Neighborhood, NeighborhoodQuery, NodeDetail,
    NodeDetailQuery, NodeDto, OpenWorkspace, SearchHit, SearchQuery, SourceSnippet,
    SourceSnippetQuery, WorkspaceInfo,
};
use fc_core::{storage, CONTRACT_VERSION};

/// Current workspace remembered from `open_workspace` — needed because
/// several Phase-3 queries do not carry the workspace root/path.
#[derive(Default)]
struct AppState {
    db: Mutex<Option<Connection>>,
    current: RwLock<Option<Current>>,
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
// App wiring
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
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
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pick_folder,
            get_last_workspace,
            open_workspace,
            scan_workspace,
            search_nodes,
            get_neighborhood,
            get_graph_overview,
            list_files,
            list_children,
            get_node_detail,
            get_source_snippet
        ])
        .run(tauri::generate_context!())
        .expect("error while running FriendlyCode shell");
}
