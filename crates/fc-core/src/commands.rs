//! Command boundary (Tauri-ready): the exact functions the desktop shell
//! will expose as `#[tauri::command]` later — kept free of Tauri types so
//! core stays testable and reusable (overview.md §4).

use rusqlite::Connection;

use crate::contract::{
    AgentActivity, AgentMessage, AgentPresence, AgentRequest, AgentThread, AppSettings, ClaimOutcome, EditorTarget, IndexEvent,
    Neighborhood, NodeDetail, NodeNote, SearchHit, SourceSnippet, WorkspaceInfo,
};
use crate::error::CoreError;
use crate::ignore::IgnoreRules;
use crate::index::{index_workspace, IndexReport};
use crate::lang::Registry;
use crate::storage;
use crate::workspace::WorkspaceRoot;

/// Open (or re-open) a workspace safely and return its info.
pub fn open_workspace(conn: &Connection, path: &str) -> Result<WorkspaceInfo, CoreError> {
    let root = WorkspaceRoot::open(path)?;
    let info = WorkspaceInfo {
        workspace_id: root.workspace_id(),
        root: root.root.display().to_string(),
        name: root.name.clone(),
        indexed_commit: None,
        schema_version: storage::schema_version(conn)?,
    };
    storage::upsert_workspace(
        conn,
        &storage::NewWorkspace {
            id: info.workspace_id.clone(),
            key: root.key.clone(),
            root_path: info.root.clone(),
            name: info.name.clone(),
        },
    )?;
    Ok(info)
}

/// Read persisted app settings (defaults when nothing stored yet).
pub fn get_settings(conn: &Connection) -> Result<AppSettings, CoreError> {
    storage::get_settings(conn)
}

/// Persist app settings and return the applied values (with the current
/// contract version stamped).
pub fn set_settings(conn: &Connection, settings: AppSettings) -> Result<AppSettings, CoreError> {
    storage::set_settings(conn, &settings)?;
    // Return what was actually applied (re-read: canonical source of truth).
    storage::get_settings(conn)
}

/// Full/incremental index run with progress events. The AST-indexing toggle
/// is read from the persisted settings: with `ast_index=false` only file
/// nodes are maintained and existing symbol facts are tombstoned.
pub fn scan_workspace(
    conn: &Connection,
    path: &str,
    ignore_extra: &str,
    emit: impl FnMut(IndexEvent),
) -> Result<IndexReport, CoreError> {
    let root = WorkspaceRoot::open(path)?;
    let rules = IgnoreRules::with_defaults(ignore_extra);
    let registry = Registry::default();
    let ast_enabled = storage::get_settings(conn)?.ast_index;
    index_workspace(conn, &root, &rules, &registry, ast_enabled, emit)
}

/// How out-of-date the index is vs the files on disk (mtime+size probe,
/// content hash only for moved mtimes). The UI shows a "re-index" hint
/// when `changed + removed + new_files > 0`.
pub fn check_staleness(
    conn: &Connection,
    path: &str,
) -> Result<crate::contract::StalenessReport, CoreError> {
    let root = WorkspaceRoot::open(path)?;
    let rules = IgnoreRules::with_defaults("");
    crate::index::check_staleness(conn, &root, &rules)
}

pub fn search(
    conn: &Connection,
    workspace_id: &str,
    text: &str,
    kinds: &[crate::contract::NodeKind],
    limit: u32,
) -> Result<Vec<SearchHit>, CoreError> {
    storage::search_nodes(conn, workspace_id, text, kinds, limit)
}

/// Bounded BFS caller/callee neighborhood up to `depth` hops (Phase 3).
/// Edges carry evidence; `limit` caps total edges; removed nodes are skipped.
pub fn neighborhood(
    conn: &Connection,
    node_id: &str,
    depth: u32,
    limit: u32,
) -> Result<Neighborhood, CoreError> {
    use std::collections::{HashMap, HashSet, VecDeque};
    let root = storage::get_node(conn, node_id)?
        .ok_or_else(|| CoreError::NotFound(node_id.to_string()))?;
    let mut nodes: HashMap<String, crate::contract::NodeDto> = HashMap::new();
    nodes.insert(root.id.clone(), root.clone());
    let mut edges: HashMap<String, crate::contract::EdgeDto> = HashMap::new();
    let mut truncated = false;
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(node_id.to_string());
    let mut frontier: VecDeque<String> = VecDeque::new();
    frontier.push_back(node_id.to_string());
    let max_depth = depth.max(1);
    for _ in 0..max_depth {
        if frontier.is_empty() {
            break;
        }
        let mut next: VecDeque<String> = VecDeque::new();
        while let Some(id) = frontier.pop_front() {
            for dir in [storage::EdgeDirection::Incoming, storage::EdgeDirection::Outgoing] {
                let (mut dir_edges, dir_trunc) =
                    storage::edges_of(conn, &id, dir, limit.saturating_add(1))?;
                if dir_trunc {
                    truncated = true;
                    if dir_edges.len() > limit as usize {
                        dir_edges.truncate(limit as usize);
                    }
                }
                for edge in dir_edges {
                    if edges.contains_key(&edge.id) {
                        continue;
                    }
                    if edges.len() as u32 >= limit {
                        truncated = true;
                        break;
                    }
                    for endpoint in [edge.source_id.clone(), edge.target_id.clone()] {
                        if visited.insert(endpoint.clone()) {
                            if let Some(n) = storage::get_node(conn, &endpoint)? {
                                if n.lifecycle_state != crate::contract::FactState::Removed {
                                    nodes.insert(n.id.clone(), n);
                                    next.push_back(endpoint.clone());
                                }
                            }
                        }
                    }
                    edges.insert(edge.id.clone(), edge);
                }
            }
        }
        frontier = next;
    }
    let mut node_list: Vec<_> = nodes.into_values().collect();
    node_list.sort_by(|a, b| a.id.cmp(&b.id));
    let mut edge_list: Vec<_> = edges.into_values().collect();
    edge_list.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Neighborhood {
        root_id: root.id,
        nodes: node_list,
        edges: edge_list,
        truncated,
    })
}

/// Initial map view: top connected nodes + edges between them.
pub fn graph_overview(
    conn: &Connection,
    workspace_id: &str,
    limit: u32,
) -> Result<(Vec<crate::contract::NodeDto>, Vec<crate::contract::EdgeDto>, bool), CoreError> {
    storage::graph_overview(conn, workspace_id, limit)
}

/// File-centered graph: the file's symbols, all edges touching them
/// (incoming/outgoing) and the external endpoints of those edges.
pub fn file_graph(
    conn: &Connection,
    query: &crate::contract::FileGraphQuery,
) -> Result<crate::contract::FileGraphResult, CoreError> {
    let (nodes, edges, truncated) = storage::file_subgraph(conn, &query.file_id, query.limit)?;
    Ok(crate::contract::FileGraphResult {
        nodes,
        edges,
        truncated,
    })
}

// ---------------------------------------------------------------------------
// Phase 3 navigation commands
// ---------------------------------------------------------------------------

/// File rows for the hierarchy panel (tombstones included, sorted by path).
pub fn list_files(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Vec<crate::contract::FileEntry>, CoreError> {
    storage::list_files(conn, workspace_id)
}

/// Direct children of a node (file -> symbols, module -> items).
pub fn list_children(
    conn: &Connection,
    parent_id: &str,
    limit: u32,
) -> Result<(Vec<crate::contract::NodeDto>, bool), CoreError> {
    storage::list_children(conn, parent_id, limit)
}

/// Full detail payload for the inspection panel: node, its file, bounded
/// incoming/outgoing edges with evidence, and a safe editor location.
/// `path` is the workspace root on disk (used to build/validate EditorTarget).
pub fn get_node_detail(
    conn: &Connection,
    path: &str,
    node_id: &str,
    limit: u32,
) -> Result<NodeDetail, CoreError> {
    let node = storage::get_node(conn, node_id)?.ok_or_else(|| CoreError::NotFound(node_id.to_string()))?;

    let file = match node.file_id.as_deref() {
        Some(fid) => storage::get_file(conn, fid)?,
        None => None,
    };

    let (incoming, t_in) = storage::edges_of(conn, node_id, storage::EdgeDirection::Incoming, limit)?;
    let (outgoing, t_out) = storage::edges_of(conn, node_id, storage::EdgeDirection::Outgoing, limit)?;

    // Editor location: only when the file exists on disk and its canonical
    // path provably stays inside the workspace root (defense in depth against
    // a tampered rel_path in the DB).
    let mut location = None;
    if let (Some(f), Some(range)) = (file.as_ref(), node.source_range.as_ref()) {
        if let Ok(root) = WorkspaceRoot::open(path) {
            if let Ok(abs) = root.resolve_checked(&f.rel_path) {
                if abs.is_file() {
                    let canon = crate::workspace::canonical_inside(&root, &abs);
                    if let Some(c) = canon {
                        location = Some(EditorTarget {
                            path: c.display().to_string(),
                            line: range.start_line,
                        });
                    }
                }
            }
        }
    }

    let note = storage::get_note(conn, node_id)?;

    Ok(NodeDetail {
        node,
        file,
        note,
        incoming,
        outgoing,
        truncated: t_in || t_out,
        location,
    })
}

// ---------------------------------------------------------------------------
// Node notes (contract v4): user annotations attached to graph nodes.
// Notes are user data — the indexer never touches them (migration 0004).
// ---------------------------------------------------------------------------

/// Read the note of one node (None when absent).
pub fn get_node_note(conn: &Connection, node_id: &str) -> Result<Option<NodeNote>, CoreError> {
    storage::get_note(conn, node_id)
}

/// Create/update the note of a node. A blank body deletes the note
/// (one note per node; blank note == no note). Errors when the node
/// does not exist. Returns the resulting note (None when it was removed).
pub fn set_node_note(conn: &Connection, node_id: &str, body: &str) -> Result<Option<NodeNote>, CoreError> {
    storage::set_note(conn, node_id, body)
}

/// Delete the note of a node (no error when absent). True when a note existed.
pub fn delete_node_note(conn: &Connection, node_id: &str) -> Result<bool, CoreError> {
    storage::delete_note(conn, node_id)
}

// ---------------------------------------------------------------------------
// Agent talk (contract v5): threads where project agents and the human ask
// each other questions about the codebase (migration 0006). Conversations are
// user data — the indexer never touches them.
// ---------------------------------------------------------------------------

fn clean_author(author: &str) -> Result<String, CoreError> {
    let a = author.trim();
    if a.is_empty() {
        return Err(CoreError::Parse("author must not be empty".into()));
    }
    if a.chars().count() > 64 {
        return Err(CoreError::Parse("author too long (max 64 chars)".into()));
    }
    Ok(a.to_string())
}

fn clean_body(body: &str) -> Result<String, CoreError> {
    let b = body.trim();
    if b.is_empty() {
        return Err(CoreError::Parse("message body must not be empty".into()));
    }
    if b.chars().count() > 20_000 {
        return Err(CoreError::Parse("message body too long (max 20000 chars)".into()));
    }
    Ok(b.to_string())
}

fn norm_kind(kind: Option<&str>) -> Result<String, CoreError> {
    match kind.unwrap_or("agent").trim() {
        "" | "agent" => Ok("agent".into()),
        "human" => Ok("human".into()),
        other => Err(CoreError::Parse(format!("unknown author_kind: {other}"))),
    }
}

/// List the threads of a workspace (most recently active first).
pub fn list_agent_threads(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Vec<AgentThread>, CoreError> {
    storage::list_threads(conn, workspace_id)
}

/// Open a thread: full transcript + mark it seen (unread badge resets).
pub fn get_agent_thread(
    conn: &Connection,
    thread_id: &str,
) -> Result<Option<(AgentThread, Vec<AgentMessage>)>, CoreError> {
    let result = storage::get_thread(conn, thread_id)?;
    if result.is_some() {
        storage::mark_thread_seen(conn, thread_id)?;
    }
    Ok(result)
}

/// Create a thread with its opening message. `node_id` optionally anchors the
/// question to a code element (must exist). Blank title/body are rejected.
#[allow(clippy::too_many_arguments)]
pub fn create_agent_thread(
    conn: &Connection,
    workspace_id: &str,
    title: &str,
    author: &str,
    author_kind: Option<&str>,
    node_id: Option<&str>,
    body: &str,
) -> Result<AgentThread, CoreError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(CoreError::Parse("thread title must not be empty".into()));
    }
    if title.chars().count() > 200 {
        return Err(CoreError::Parse("thread title too long (max 200 chars)".into()));
    }
    let author = clean_author(author)?;
    let kind = norm_kind(author_kind)?;
    let body = clean_body(body)?;
    storage::create_thread(conn, workspace_id, title, &author, &kind, node_id, &body)
}

/// Append a reply to a thread. Blank body is rejected.
pub fn post_agent_message(
    conn: &Connection,
    thread_id: &str,
    author: &str,
    author_kind: Option<&str>,
    body: &str,
) -> Result<AgentMessage, CoreError> {
    let author = clean_author(author)?;
    let kind = norm_kind(author_kind)?;
    let body = clean_body(body)?;
    storage::post_message(conn, thread_id, &author, &kind, &body)
}

/// Mark a thread seen without opening it (e.g. after reading via sync).
pub fn mark_agent_thread_seen(conn: &Connection, thread_id: &str) -> Result<bool, CoreError> {
    storage::mark_thread_seen(conn, thread_id)
}

/// Resolve or reopen a thread (`open` | `resolved`).
pub fn set_agent_thread_state(
    conn: &Connection,
    thread_id: &str,
    state: &str,
) -> Result<AgentThread, CoreError> {
    storage::set_thread_state(conn, thread_id, state)
}

/// Delete a thread with its transcript. True when it existed.
pub fn delete_agent_thread(conn: &Connection, thread_id: &str) -> Result<bool, CoreError> {
    storage::delete_thread(conn, thread_id)
}

// ---------------------------------------------------------------------------
// Agent presence (contract v6): heartbeat + file claims
// ---------------------------------------------------------------------------

/// Heartbeat / announce an agent (fc_agent_hello). Presence is independent
/// of the map view: an agent that only opened a file is still visible.
/// `file`/`line`/`symbol` report where the agent works right now (None keeps
/// the previous location).
pub fn agent_hello(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    role: Option<&str>,
    status: Option<&str>,
    file: Option<&str>,
    line: Option<i64>,
    symbol: Option<&str>,
) -> Result<AgentPresence, CoreError> {
    let agent = clean_author(agent)?;
    storage::heartbeat(conn, workspace_id, &agent, role, status, file, line, symbol)
}

/// Claim a file before editing it (fc_agent_claim). On conflict the current
/// holder is returned — the agent should ask about it in Agent Talk.
pub fn agent_claim(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    rel_path: &str,
    note: Option<&str>,
    ttl_secs: Option<i64>,
) -> Result<ClaimOutcome, CoreError> {
    let agent = clean_author(agent)?;
    let outcome = storage::claim_file(conn, workspace_id, &agent, rel_path, note, ttl_secs)?;
    if outcome.granted {
        let _ = storage::log_activity(
            conn,
            workspace_id,
            &agent,
            "claim",
            Some(rel_path),
            None,
            note,
        );
    }
    Ok(outcome)
}

/// Release a previously claimed file (fc_agent_release).
pub fn agent_release(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    rel_path: &str,
) -> Result<bool, CoreError> {
    let agent = clean_author(agent)?;
    let released = storage::release_claim(conn, workspace_id, &agent, rel_path)?;
    if released {
        let _ = storage::log_activity(conn, workspace_id, &agent, "release", Some(rel_path), None, None);
    }
    Ok(released)
}

/// Append an entry to the agent's activity journal (fc_agent_activity).
pub fn agent_activity(
    conn: &Connection,
    workspace_id: &str,
    agent: &str,
    action: &str,
    path: Option<&str>,
    line: Option<i64>,
    note: Option<&str>,
) -> Result<AgentActivity, CoreError> {
    let agent = clean_author(agent)?;
    storage::log_activity(conn, workspace_id, &agent, action, path, line, note)
}

/// Activity journal for the UI / agents (fc_activity_list), newest first.
pub fn activity_list(
    conn: &Connection,
    workspace_id: &str,
    agent: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<AgentActivity>, CoreError> {
    storage::activity_list(conn, workspace_id, agent, limit.unwrap_or(50))
}

/// Who is online and what they are editing (fc_presence_list).
pub fn presence_list(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Vec<AgentPresence>, CoreError> {
    storage::presence_snapshot(conn, workspace_id)
}

// ---------------------------------------------------------------------------
// Agent requests (contract v7): ask before you touch
// ---------------------------------------------------------------------------

/// Ask permission to work on a file/task (fc_agent_ask). Mirrors into an
/// Agent Talk thread so the human sees the negotiation.
pub fn agent_ask(
    conn: &Connection,
    workspace_id: &str,
    from_agent: &str,
    to_agent: Option<&str>,
    subject: &str,
    rel_path: Option<&str>,
    note: Option<&str>,
) -> Result<AgentRequest, CoreError> {
    let from = clean_author(from_agent)?;
    let to = to_agent.map(clean_author).transpose()?;
    storage::create_request(conn, workspace_id, &from, to.as_deref(), subject, rel_path, note)
}

/// Answer a pending request with a binding verdict (fc_agent_answer).
#[allow(clippy::too_many_arguments)]
pub fn agent_answer(
    conn: &Connection,
    request_id: &str,
    by_agent: &str,
    verdict: &str,
    limits: Option<&str>,
    wait_until: Option<&str>,
    wait_task: Option<&str>,
) -> Result<AgentRequest, CoreError> {
    let by = clean_author(by_agent)?;
    storage::answer_request(conn, request_id, &by, verdict, limits, wait_until, wait_task)
}

/// Mark a wait_until_done request fulfilled (fc_request_fulfill).
pub fn request_fulfill(
    conn: &Connection,
    request_id: &str,
    by_agent: &str,
) -> Result<AgentRequest, CoreError> {
    let by = clean_author(by_agent)?;
    storage::fulfill_request(conn, request_id, &by)
}

/// Withdraw one's own request (fc_request_withdraw).
pub fn request_withdraw(
    conn: &Connection,
    request_id: &str,
    by_agent: &str,
) -> Result<AgentRequest, CoreError> {
    let by = clean_author(by_agent)?;
    storage::withdraw_request(conn, request_id, &by)
}

/// Live requests (pending/answered), optionally filtered by agent.
pub fn request_list(
    conn: &Connection,
    workspace_id: &str,
    agent: Option<&str>,
    include_closed: bool,
) -> Result<Vec<AgentRequest>, CoreError> {
    storage::list_requests(conn, workspace_id, agent, include_closed)
}

/// Max lines returned by get_source_snippet (UI panel bound).
pub const MAX_SNIPPET_LINES: usize = 200;
/// Marker appended when a snippet was cut at MAX_SNIPPET_LINES.
pub const SNIPPET_TRUNCATION_MARKER: &str = "… [truncated]";

/// Read a node's source lines from disk (read-only). Raw code is never
/// stored in the DB (data-model.md invariant); `modified_since_index` warns
/// when the on-disk hash no longer matches the indexed one.
pub fn get_source_snippet(
    conn: &Connection,
    path: &str,
    node_id: &str,
) -> Result<SourceSnippet, CoreError> {
    let node = storage::get_node(conn, node_id)?.ok_or_else(|| CoreError::NotFound(node_id.to_string()))?;
    let file_id = node
        .file_id
        .as_deref()
        .ok_or_else(|| CoreError::NotFound(format!("{node_id} has no file")))?;
    let file = storage::get_file(conn, file_id)?.ok_or_else(|| CoreError::NotFound(file_id.to_string()))?;
    let range = node
        .source_range
        .as_ref()
        .ok_or_else(|| CoreError::NotFound(format!("{node_id} has no indexed location")))?;

    let root = WorkspaceRoot::open(path)?;
    // resolve_checked rejects ../, absolute paths and symlink escapes.
    let abs = root.resolve_checked(&file.rel_path)?;
    if crate::workspace::canonical_inside(&root, &abs).is_none() {
        return Err(CoreError::PathOutsideWorkspace { path: file.rel_path.clone() });
    }
    let bytes = std::fs::read(&abs)
        .map_err(|_| CoreError::PermissionDenied { path: file.rel_path.clone() })?;

    let indexed_hash = file.content_hash.clone();
    let disk_hash = crate::hash::content_hash(&bytes);
    let modified_since_index = !indexed_hash.is_empty() && disk_hash != indexed_hash;

    let source = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = source.split('\n').collect();
    let start = range.start_line.max(1) as usize;
    let want_end = (range.end_line.max(range.start_line)).max(1) as usize;
    // The file may have shrunk on disk since indexing (stale view): never
    // slice out of bounds — return an empty, flagged-as-modified snippet.
    if start > lines.len() {
        return Ok(SourceSnippet {
            node_id: node.id,
            rel_path: file.rel_path,
            start_line: start as u32,
            end_line: start as u32,
            text: String::new(),
            modified_since_index,
        });
    }
    let end = want_end.min(lines.len()).max(start);
    let cut = end - start + 1 > MAX_SNIPPET_LINES;
    let shown_end = if cut { start + MAX_SNIPPET_LINES - 1 } else { end };
    let mut text = lines[start - 1..shown_end].join("\n");
    if cut {
        text.push('\n');
        text.push_str(SNIPPET_TRUNCATION_MARKER);
    }

    Ok(SourceSnippet {
        node_id: node.id,
        rel_path: file.rel_path,
        start_line: start as u32,
        end_line: shown_end as u32,
        text,
        modified_since_index,
    })
}
