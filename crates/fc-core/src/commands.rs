//! Command boundary (Tauri-ready): the exact functions the desktop shell
//! will expose as `#[tauri::command]` later — kept free of Tauri types so
//! core stays testable and reusable (overview.md §4).

use rusqlite::Connection;

use crate::contract::{IndexEvent, Neighborhood, SearchHit, WorkspaceInfo};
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

/// Full/incremental index run with progress events.
pub fn scan_workspace(
    conn: &Connection,
    path: &str,
    ignore_extra: &str,
    emit: impl FnMut(IndexEvent),
) -> Result<IndexReport, CoreError> {
    let root = WorkspaceRoot::open(path)?;
    let rules = IgnoreRules::with_defaults(ignore_extra);
    let registry = Registry::default();
    index_workspace(conn, &root, &rules, &registry, emit)
}

pub fn search(
    conn: &Connection,
    workspace_id: &str,
    text: &str,
    limit: u32,
) -> Result<Vec<SearchHit>, CoreError> {
    storage::search_nodes(conn, workspace_id, text, limit)
}

/// 1-hop caller/callee neighborhood (bounded). Phase 3 deepens traversal.
pub fn neighborhood(
    conn: &Connection,
    node_id: &str,
    limit: u32,
) -> Result<Neighborhood, CoreError> {
    let root = storage::get_node(conn, node_id)?
        .ok_or_else(|| CoreError::NotFound(node_id.to_string()))?;
    let mut nodes = vec![root.clone()];
    let mut edges = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT e.id, e.source_id, e.target_id, e.edge_type, e.origin, e.fact_state,
                e.verification, e.extractor_version, e.created_at, e.updated_at,
                n.id, n.kind, n.canonical_key, n.name, n.qualified_name, n.workspace_id,
                n.file_id, n.parent_id, n.language, n.signature, n.content_hash,
                n.extractor_version, n.lifecycle_state, n.created_at, n.updated_at
         FROM edges e
         JOIN nodes n ON n.id = CASE WHEN e.source_id = ?1 THEN e.target_id ELSE e.source_id END
         WHERE (e.source_id = ?1 OR e.target_id = ?1)
           AND n.lifecycle_state != 'removed'
         LIMIT ?2",
    )?;
    let lim = (limit.saturating_add(1)) as i64;
    let mut rows = stmt.query_map(rusqlite::params![node_id, lim], |r| {
        use crate::contract::{EdgeDto, FactState, VerificationState};
        let et: String = r.get(3)?;
        let org: String = r.get(4)?;
        let fs: String = r.get(5)?;
        let ver: Option<String> = r.get(6)?;
        let edge = EdgeDto {
            id: r.get(0)?,
            source_id: r.get(1)?,
            target_id: r.get(2)?,
            edge_type: storage::edge_type_from_pub(&et),
            origin: storage::origin_from_pub(&org),
            fact_state: match fs.as_str() {
                "stale" => FactState::Stale,
                "unresolved" => FactState::Unresolved,
                "removed" => FactState::Removed,
                _ => FactState::Current,
            },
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
        };
        let kind_s: String = r.get(11)?;
        let state_s: String = r.get(22)?;
        let node = crate::contract::NodeDto {
            id: r.get(10)?,
            kind: storage::kind_from_pub(&kind_s),
            canonical_key: r.get(12)?,
            name: r.get(13)?,
            qualified_name: r.get(14)?,
            workspace_id: r.get(15)?,
            file_id: r.get(16)?,
            parent_id: r.get(17)?,
            language: r.get(18)?,
            signature: r.get(19)?,
            content_hash: r.get(20)?,
            extractor_version: r.get(21)?,
            lifecycle_state: match state_s.as_str() {
                "stale" => FactState::Stale,
                "unresolved" => FactState::Unresolved,
                "removed" => FactState::Removed,
                _ => FactState::Current,
            },
            source_range: None,
            created_at: r.get(23)?,
            updated_at: r.get(24)?,
        };
        Ok((edge, node))
    })?;
    let mut truncated = false;
    let mut count = 0u32;
    while let Some(row) = rows.next() {
        let (edge, node) = row?;
        if count >= limit {
            truncated = true;
            break;
        }
        count += 1;
        if !nodes.iter().any(|n| n.id == node.id) {
            nodes.push(node);
        }
        edges.push(edge);
    }
    Ok(Neighborhood {
        root_id: root.id,
        nodes,
        edges,
        truncated,
    })
}
