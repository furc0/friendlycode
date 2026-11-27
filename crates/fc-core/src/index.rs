//! Index coordination: scan -> language adapter -> resolve -> SQLite.
//!
//! Guarantees (indexing.md):
//! - Deterministic: same sources => same node/edge ids (UUIDv5 keys).
//! - Incremental: unchanged files (content hash + parser version + file
//!   still present) are skipped.
//! - Re-index replaces only parser facts of that file; human/semantic edges
//!   survive. Removed symbols are tombstoned, never deleted.
//! - Parser errors never erase last-known-good data: the file is marked
//!   failed and its previous graph stays `current`.
//! - Ambiguous/unresolved references are persisted as diagnostics and
//!   retried on later runs (a callee added later resolves without re-parsing
//!   the caller). Never an invented edge.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use rusqlite::Connection;

use crate::contract::{EdgeType, FactState, IndexEvent, NodeDto, NodeKind, Origin};
use crate::error::CoreError;
use crate::hash::content_hash;
use crate::identity;
use crate::ignore::IgnoreRules;
use crate::lang::{ParsedFile, Registry};
use crate::storage;
use crate::workspace::{scan_files, WorkspaceRoot};

/// Version of the whole extraction+resolution pipeline. Bump on any rule
/// change; stored per file so old results are re-indexed automatically.
pub const EXTRACTOR_VERSION: &str = "fc-2";

/// parser_version recorded for files indexed while AST indexing is OFF.
/// It never matches a real adapter, so turning AST back on forces a reparse
/// of every such file (and only those) on the next scan.
pub const AST_OFF_PARSER_VERSION: &str = "ast-off";

/// Outcome of one indexing run.
#[derive(Debug, Default, serde::Serialize)]
pub struct IndexReport {
    pub run_id: String,
    pub indexed: u64,
    pub skipped: u64,
    pub failed: u64,
    pub edges: u64,
    /// Unresolved reference diagnostics: (file, from, callee, reason).
    pub unresolved: Vec<(String, String, String, String)>,
    pub duration_ms: u64,
}

fn now_iso() -> String {
    // SQLite owns the timestamps; DTO placeholders are filled by the DB.
    String::new()
}

fn file_node(workspace_key: &str, workspace_id: &str, rel_path: &str) -> NodeDto {
    let canon = identity::file_canonical_key(rel_path);
    let key = format!("file:{canon}");
    NodeDto {
        id: identity::node_id(workspace_key, &key),
        kind: NodeKind::File,
        canonical_key: key,
        name: canon.rsplit('/').next().unwrap_or(&canon).to_string(),
        qualified_name: canon,
        workspace_id: workspace_id.to_string(),
        file_id: None,
        parent_id: None,
        language: None,
        source_range: None,
        signature: None,
        content_hash: None,
        extractor_version: Some(EXTRACTOR_VERSION.into()),
        lifecycle_state: FactState::Current,
        created_at: now_iso(),
        updated_at: now_iso(),
    }
}

/// A reference waiting for global resolution. `from_node_id` is bound to the
/// *file-local* symbol at parse time, so duplicate qualified names in
/// different files never steal each other's edges.
struct PendingRef {
    file_id: String,
    file_rel: String,
    from_node_id: String,
    /// Qualified name of the enclosing symbol (diagnostics only).
    from_qual: String,
    callee: String,
    range: crate::contract::SourceRange,
    is_test_scope: bool,
}

/// Index a workspace fully (incremental: unchanged files are skipped).
/// `emit` receives progress events (UI feed / Tauri events).
/// `ast_enabled=false`: only file nodes are created/updated (no parsing);
/// all existing non-file nodes and parser edges are tombstoned so the map
/// shows files only. Turning it back on reparses everything (the stored
/// parser_version `ast-off` never matches an adapter).
pub fn index_workspace(
    conn: &Connection,
    root: &WorkspaceRoot,
    rules: &IgnoreRules,
    registry: &Registry,
    ast_enabled: bool,
    mut emit: impl FnMut(IndexEvent),
) -> Result<IndexReport, CoreError> {
    let t0 = Instant::now();
    let workspace_key = root.key.clone();
    let workspace_id = root.workspace_id();

    storage::upsert_workspace(
        conn,
        &storage::NewWorkspace {
            id: workspace_id.clone(),
            key: workspace_key.clone(),
            root_path: root.root.display().to_string(),
            name: root.name.clone(),
        },
    )?;

    let files = scan_files(root, rules);
    let run_id = uuid::Uuid::new_v4().to_string();
    storage::create_index_run(conn, &run_id, &workspace_id, "full", files.len() as u64)?;
    emit(IndexEvent::ScanStarted {
        workspace_id: workspace_id.clone(),
        total_files: files.len() as u64,
    });

    let mut report = IndexReport {
        run_id: run_id.clone(),
        ..Default::default()
    };
    let mut pending: Vec<PendingRef> = Vec::new();
    let mut reparsed_files: HashSet<String> = HashSet::new();

    for (i, sf) in files.iter().enumerate() {
        let rel = sf.rel_path.clone();
        let adapter = registry.adapter_for(&rel);
        let language = adapter.language();
        let parser_version = adapter.parser_version();

        let fnode = file_node(&workspace_key, &workspace_id, &rel);
        let bytes = match root.resolve_checked(&rel).and_then(|p| std::fs::read(&p).map_err(|_| CoreError::PermissionDenied { path: rel.clone() })) {
            Ok(b) => b,
            Err(e) => {
                report.failed += 1;
                emit(IndexEvent::FileFailed {
                    workspace_id: workspace_id.clone(),
                    path: rel.clone(),
                    error: e.to_string(),
                });
                continue;
            }
        };
        let source_hash = content_hash(&bytes);
        // Was this file tombstoned before we (re)activate its row? A file
        // restored with identical content must still re-index to revive its
        // nodes, even though the hash matches.
        let was_removed: bool = conn
            .query_row(
                "SELECT lifecycle_state = 'removed' FROM files WHERE id = ?1",
                [&fnode.id],
                |r| r.get::<_, i64>(0).map(|v| v != 0),
            )
            .unwrap_or(true);
        storage::upsert_file(
            conn,
            &fnode.id,
            &workspace_id,
            &fnode.qualified_name,
            &rel,
            bytes.len() as u64,
            &source_hash,
            sf.mtime_ms,
        )?;

        // Incremental skip: same content + same parser + file not restored.
        // With AST off the effective parser version is `ast-off`, so files
        // indexed while AST was on are reprocessed (and vice versa).
        let effective_parser = if ast_enabled { parser_version } else { AST_OFF_PARSER_VERSION };
        if let Some((old_hash, old_parser, status)) = storage::file_index_state(conn, &fnode.id)? {
            if status == "indexed" && !was_removed && old_hash == source_hash
                && old_parser == effective_parser
            {
                report.skipped += 1;
                // Content is identical but mtime may have moved (touch,
                // checkout): record it so the staleness probe stays cheap.
                if sf.mtime_ms > 0 {
                    storage::set_file_mtime(conn, &fnode.id, sf.mtime_ms)?;
                }
                emit(IndexEvent::FileIndexed {
                    workspace_id: workspace_id.clone(),
                    path: rel.clone(),
                    done: (i + 1) as u64,
                    total: files.len() as u64,
                });
                continue;
            }
        }

        // AST indexing disabled: maintain the file node only, tombstone this
        // file's symbols and drop its parser edges/refs. No parsing happens.
        if !ast_enabled {
            storage::remove_parser_edges_from_file(conn, &workspace_id, &fnode.id)?;
            storage::mark_file_nodes_removed(conn, &fnode.id)?;
            conn.execute(
                "DELETE FROM unresolved_refs WHERE file_id = ?1",
                [&fnode.id],
            )?;
            storage::upsert_node(conn, &fnode)?;
            storage::set_file_index_state(
                conn,
                &fnode.id,
                &source_hash,
                AST_OFF_PARSER_VERSION,
                EXTRACTOR_VERSION,
                Some(&run_id),
                "indexed",
                None,
            )?;
            report.skipped += 1;
            emit(IndexEvent::FileIndexed {
                workspace_id: workspace_id.clone(),
                path: rel.clone(),
                done: (i + 1) as u64,
                total: files.len() as u64,
            });
            continue;
        }

        // Source (best-effort UTF-8; binary-ish files are skipped as failed).
        let source = match String::from_utf8(bytes.clone()) {
            Ok(s) => s,
            Err(_) => {
                storage::set_file_index_state(
                    conn,
                    &fnode.id,
                    &source_hash,
                    parser_version,
                    EXTRACTOR_VERSION,
                    Some(&run_id),
                    "skipped",
                    Some("not valid UTF-8"),
                )?;
                report.skipped += 1;
                continue;
            }
        };

        let parsed = match adapter.parse_path(&rel, &source) {
            Ok(p) => p,
            Err(e) => {
                // Keep last-known-good graph; record failure (indexing.md §6).
                storage::set_file_index_state(
                    conn,
                    &fnode.id,
                    &source_hash,
                    parser_version,
                    EXTRACTOR_VERSION,
                    Some(&run_id),
                    "failed",
                    Some(&e.to_string()),
                )?;
                report.failed += 1;
                emit(IndexEvent::FileFailed {
                    workspace_id: workspace_id.clone(),
                    path: rel.clone(),
                    error: e.to_string(),
                });
                continue;
            }
        };

        if parsed.has_errors {
            // Syntax errors: do NOT replace existing facts for this file.
            storage::set_file_index_state(
                conn,
                &fnode.id,
                &source_hash,
                parser_version,
                EXTRACTOR_VERSION,
                Some(&run_id),
                "failed",
                Some(&format!("{} syntax error node(s)", parsed.error_count)),
            )?;
            report.failed += 1;
            emit(IndexEvent::FileFailed {
                workspace_id: workspace_id.clone(),
                path: rel.clone(),
                error: format!("syntax errors: {}", parsed.error_count),
            });
            continue;
        }

        // --- Replace parser facts for this file --------------------------
        storage::remove_parser_edges_from_file(conn, &workspace_id, &fnode.id)?;
        storage::mark_file_nodes_removed(conn, &fnode.id)?;
        // Its old unresolved refs are superseded by the fresh parse.
        conn.execute(
            "DELETE FROM unresolved_refs WHERE file_id = ?1",
            [&fnode.id],
        )?;

        storage::upsert_node(conn, &fnode)?;

        // Qualified name -> node id, LOCAL to this file (correct attribution
        // even when another file declares the same qualified name).
        let mut by_qual: HashMap<String, String> = HashMap::new();
        let mut test_quals: Vec<String> = Vec::new();

        for sym in &parsed.symbols {
            let kind_s = storage::kind_str(sym.kind);
            let canon = identity::symbol_canonical_key(
                language,
                kind_s,
                &sym.qualified_name,
                &sym.signature,
                &fnode.qualified_name,
            );
            let id = identity::node_id(&workspace_key, &canon);
            let parent_id = sym
                .parent_qualified
                .as_ref()
                .and_then(|p| by_qual.get(p).cloned())
                .or_else(|| Some(fnode.id.clone()));
            let dto = NodeDto {
                id: id.clone(),
                kind: sym.kind,
                canonical_key: canon,
                name: sym.name.clone(),
                qualified_name: sym.qualified_name.clone(),
                workspace_id: workspace_id.clone(),
                file_id: Some(fnode.id.clone()),
                parent_id,
                language: Some(language.to_string()),
                source_range: Some(sym.range.clone()),
                signature: Some(sym.signature.clone()),
                content_hash: Some(source_hash.clone()),
                extractor_version: Some(EXTRACTOR_VERSION.into()),
                lifecycle_state: FactState::Current,
                created_at: now_iso(),
                updated_at: now_iso(),
            };
            storage::upsert_node(conn, &dto)?;
            by_qual.insert(sym.qualified_name.clone(), id);
            if sym.is_test {
                test_quals.push(sym.qualified_name.clone());
            }
        }

        for r in &parsed.references {
            let from_node_id = by_qual
                .get(&r.from_qualified)
                .cloned()
                .unwrap_or_else(|| fnode.id.clone());
            pending.push(PendingRef {
                file_id: fnode.id.clone(),
                file_rel: rel.clone(),
                from_node_id,
                from_qual: r.from_qualified.clone(),
                callee: r.callee.clone(),
                range: r.range.clone(),
                is_test_scope: test_quals
                    .iter()
                    .any(|t| r.from_qualified.starts_with(t.as_str())),
            });
        }

        storage::set_file_index_state(
            conn,
            &fnode.id,
            &source_hash,
            parser_version,
            EXTRACTOR_VERSION,
            Some(&run_id),
            "indexed",
            None,
        )?;
        reparsed_files.insert(fnode.id.clone());
        report.indexed += 1;
        emit(IndexEvent::FileIndexed {
            workspace_id: workspace_id.clone(),
            path: rel.clone(),
            done: (i + 1) as u64,
            total: files.len() as u64,
        });
    }

    // Files that vanished from disk: tombstone their nodes (full-scan
    // reconciliation, indexing.md §5).
    let present: Vec<String> = files.iter().map(|f| f.rel_path.clone()).collect();
    reconcile_removed_files(conn, &workspace_id, &present)?;
    // Parser edges must never point at tombstoned nodes. Before dropping
    // them, recreate pending refs from their evidence so the call resolves
    // again if the target comes back (or appears under the same key later).
    conn.execute(
        "INSERT INTO unresolved_refs (workspace_id, file_id, from_node_id, callee,
                                      start_line, start_col, end_line, end_col, is_test, reason)
         SELECT e.workspace_id, ee.file_id, e.source_id,
                COALESCE(ee.detail, t.qualified_name),
                ee.start_line, ee.start_col, ee.end_line, ee.end_col,
                CASE WHEN e.edge_type = 'TESTS' THEN 1 ELSE 0 END,
                'target removed'
         FROM edges e
         JOIN nodes t ON t.id = e.target_id
         LEFT JOIN edge_evidence ee
             ON ee.id = (SELECT id FROM edge_evidence WHERE edge_id = e.id LIMIT 1)
         WHERE e.origin = 'parser' AND t.lifecycle_state = 'removed'
           AND e.source_id NOT IN (SELECT id FROM nodes WHERE lifecycle_state = 'removed')
           AND ee.file_id IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM unresolved_refs u
               WHERE u.from_node_id = e.source_id AND u.callee = COALESCE(ee.detail, t.qualified_name)
           )",
        [],
    )?;
    conn.execute(
        "DELETE FROM edges WHERE origin = 'parser' AND (
            source_id IN (SELECT id FROM nodes WHERE lifecycle_state = 'removed')
            OR target_id IN (SELECT id FROM nodes WHERE lifecycle_state = 'removed'))",
        [],
    )?;
    // Unresolved refs whose file was tombstoned are gone too.
    conn.execute(
        "DELETE FROM unresolved_refs WHERE file_id IN
            (SELECT id FROM files WHERE lifecycle_state = 'removed')",
        [],
    )?;

    // --- Global reference resolution -------------------------------------
    let (by_qualified, by_name) = symbol_maps(conn, &workspace_id)?;

    // 1) Fresh references from files parsed this run.
    for pr in &pending {
        match resolve_and_link(
            conn,
            &workspace_id,
            &by_qualified,
            &by_name,
            &pr.from_node_id,
            &pr.callee,
            pr.is_test_scope,
            Some((&pr.file_id, &pr.range)),
        )? {
            Resolution::Linked => report.edges += 1,
            Resolution::Diagnostic(reason) => {
                report.unresolved.push((
                    pr.file_rel.clone(),
                    pr.from_qual.clone(),
                    pr.callee.clone(),
                    reason.clone(),
                ));
                insert_unresolved(conn, &workspace_id, pr, &reason)?;
            }
            Resolution::SelfCall => {}
        }
    }

    // 2) Retry previously unresolved refs (from files NOT re-parsed): a
    //    callee added later now resolves without re-parsing the caller.
    retry_unresolved(conn, &workspace_id, &by_qualified, &by_name, &reparsed_files, &mut report)?;

    report.duration_ms = t0.elapsed().as_millis() as u64;
    storage::finish_index_run(
        conn,
        &run_id,
        report.indexed + report.skipped,
        report.failed,
        "finished",
    )?;
    emit(IndexEvent::IndexFinished {
        workspace_id: workspace_id.clone(),
        run_id: run_id.clone(),
        indexed: report.indexed,
        failed: report.failed,
        duration_ms: report.duration_ms,
    });
    Ok(report)
}

enum Resolution {
    Linked,
    SelfCall,
    Diagnostic(String),
}

fn resolve_and_link(
    conn: &Connection,
    workspace_id: &str,
    by_qualified: &HashMap<String, Vec<String>>,
    by_name: &HashMap<String, Vec<String>>,
    from_node_id: &str,
    callee: &str,
    is_test_scope: bool,
    evidence: Option<(&str, &crate::contract::SourceRange)>,
) -> Result<Resolution, CoreError> {
    let candidates = resolve_callee(callee, by_qualified, by_name);
    let target = match candidates.len() {
        1 => candidates[0].clone(),
        0 => {
            return Ok(Resolution::Diagnostic("unresolved".into()));
        }
        n => {
            return Ok(Resolution::Diagnostic(format!(
                "ambiguous: {n} candidates"
            )));
        }
    };
    if target == from_node_id {
        return Ok(Resolution::SelfCall); // recursion is not a dependency edge
    }
    let edge_type = if is_test_scope {
        EdgeType::Tests
    } else {
        EdgeType::Calls
    };
    // Evidence only for freshly created edges: within one run several refs
    // may resolve to the same edge (each location is a separate evidence
    // row only when the edge is new; re-indexed files recreate their edges).
    let existed = storage::parser_edge_exists(conn, from_node_id, &target, edge_type)?;
    let edge_id = storage::upsert_parser_edge(
        conn,
        workspace_id,
        from_node_id,
        &target,
        edge_type,
        EXTRACTOR_VERSION,
    )?;
    if !existed {
        if let Some((file_id, range)) = evidence {
            storage::insert_evidence(
                conn,
                &edge_id,
                Origin::Parser,
                Some(file_id),
                Some(range),
                Some(callee),
                None,
            )?;
        }
    }
    Ok(Resolution::Linked)
}

fn insert_unresolved(
    conn: &Connection,
    workspace_id: &str,
    pr: &PendingRef,
    reason: &str,
) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO unresolved_refs (workspace_id, file_id, from_node_id, callee,
                                      start_line, start_col, end_line, end_col, is_test, reason)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        rusqlite::params![
            workspace_id,
            pr.file_id,
            pr.from_node_id,
            pr.callee,
            pr.range.start_line as i64,
            pr.range.start_col as i64,
            pr.range.end_line as i64,
            pr.range.end_col as i64,
            pr.is_test_scope as i64,
            reason
        ],
    )?;
    Ok(())
}

fn retry_unresolved(
    conn: &Connection,
    workspace_id: &str,
    by_qualified: &HashMap<String, Vec<String>>,
    by_name: &HashMap<String, Vec<String>>,
    reparsed: &HashSet<String>,
    report: &mut IndexReport,
) -> Result<(), CoreError> {
    struct Row {
        id: i64,
        file_id: String,
        from_node_id: String,
        callee: String,
        is_test: bool,
    }
    let mut rows = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT ur.id, ur.file_id, ur.from_node_id, ur.callee, ur.is_test
         FROM unresolved_refs ur
         JOIN files f ON f.id = ur.file_id
         WHERE ur.workspace_id = ?1 AND f.lifecycle_state != 'removed'",
    )?;
    let mut q = stmt.query_map([workspace_id], |r| {
        Ok(Row {
            id: r.get(0)?,
            file_id: r.get(1)?,
            from_node_id: r.get(2)?,
            callee: r.get(3)?,
            is_test: r.get::<_, i64>(4)? != 0,
        })
    })?;
    while let Some(row) = q.next() {
        rows.push(row?);
    }
    for row in rows {
        if reparsed.contains(&row.file_id) {
            continue; // fresh refs from this file were already processed
        }
        match resolve_and_link(
            conn,
            workspace_id,
            by_qualified,
            by_name,
            &row.from_node_id,
            &row.callee,
            row.is_test,
            None,
        )? {
            Resolution::Linked => {
                conn.execute(
                    "DELETE FROM unresolved_refs WHERE id = ?1",
                    [row.id],
                )?;
                report.edges += 1;
            }
            Resolution::SelfCall => {
                conn.execute(
                    "DELETE FROM unresolved_refs WHERE id = ?1",
                    [row.id],
                )?;
            }
            Resolution::Diagnostic(_) => {} // stays pending for future runs
        }
    }
    Ok(())
}

/// qualified_name -> node ids and simple name -> node ids (CURRENT symbols
/// only; tombstones excluded).
fn symbol_maps(
    conn: &Connection,
    workspace_id: &str,
) -> Result<
    (
        HashMap<String, Vec<String>>,
        HashMap<String, Vec<String>>,
    ),
    CoreError,
> {
    let mut stmt = conn.prepare(
        "SELECT id, qualified_name, name FROM nodes
         WHERE workspace_id = ?1 AND lifecycle_state = 'current'
           AND kind NOT IN ('file','directory')",
    )?;
    let mut by_qualified: HashMap<String, Vec<String>> = HashMap::new();
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    let mut rows = stmt.query_map([workspace_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    while let Some(row) = rows.next() {
        let (id, qual, name) = row?;
        by_qualified.entry(qual).or_default().push(id.clone());
        by_name.entry(name).or_default().push(id);
    }
    Ok((by_qualified, by_name))
}

/// Resolve a callee text to candidate node ids. Only unambiguous results may
/// become edges; multiple matches are returned as-is and the caller records
/// an ambiguity diagnostic (never picks one arbitrarily).
fn resolve_callee(
    callee: &str,
    by_qualified: &HashMap<String, Vec<String>>,
    by_name: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    // Exact qualified match (Type::method, path::fn as written).
    if let Some(ids) = by_qualified.get(callee) {
        return ids.clone();
    }
    if callee.contains("::") {
        // Path suffix with a segment boundary only: `combat::Foo::bar` may
        // match qualified `Foo::bar`, but `foo::bar` must NOT match
        // `afoo::bar` (no invented edges from substring collisions).
        let suffix = format!("::{callee}");
        let matches: Vec<String> = by_qualified
            .iter()
            .filter(|(q, _)| q.ends_with(suffix.as_str()))
            .flat_map(|(_, ids)| ids.clone())
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }
    // Bare name or `.method`: match by simple name (ambiguity checked by
    // the caller via candidate count).
    let bare = callee.trim_start_matches('.');
    if let Some(ids) = by_name.get(bare) {
        return ids.clone();
    }
    Vec::new()
}

/// Mark files that vanished from disk: tombstone their nodes and parser
/// edges (indexing.md §5). Called after a full scan.
pub fn reconcile_removed_files(
    conn: &Connection,
    workspace_id: &str,
    present_rel_paths: &[String],
) -> Result<u64, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, rel_path FROM files WHERE workspace_id = ?1 AND lifecycle_state != 'removed'",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map([workspace_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut removed = 0u64;
    for (id, rel) in rows {
        if !present_rel_paths.iter().any(|p| p == &rel) {
            storage::remove_parser_edges_from_file(conn, workspace_id, &id)?;
            storage::mark_file_nodes_removed(conn, &id)?;
            storage::mark_file_removed(conn, &id)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Convenience: parse one source string with the registry's adapter for a
/// path (used by tests and future single-file refresh).
pub fn parse_single(
    registry: &Registry,
    rel_path: &str,
    source: &str,
) -> Result<ParsedFile, CoreError> {
    registry.adapter_for(rel_path).parse_path(rel_path, source)
}

/// How out-of-date the index is compared with the files on disk.
/// Cheap probe: files whose recorded mtime+size still match disk are
/// assumed unchanged (no hashing); only files whose mtime moved get a
/// content-hash check. When a hash matches despite a moved mtime (touch,
/// git checkout), the recorded mtime is refreshed so the next probe stays
/// cheap. Never mutates graph facts — this is a read-mostly diagnostic.
pub fn check_staleness(
    conn: &Connection,
    root: &WorkspaceRoot,
    rules: &IgnoreRules,
) -> Result<crate::contract::StalenessReport, CoreError> {
    use std::collections::HashMap;
    let t0 = Instant::now();

    let disk = scan_files(root, rules);
    let mut disk_by_rel: HashMap<String, &crate::workspace::ScannedFile> = HashMap::new();
    for f in &disk {
        disk_by_rel.insert(f.rel_path.to_lowercase(), f);
    }

    struct Row {
        id: String,
        rel_path: String,
        content_hash: String,
        mtime_ms: i64,
        size_bytes: i64,
    }
    let mut stmt = conn.prepare(
        "SELECT id, rel_path, COALESCE(content_hash,''), mtime_ms, size_bytes
         FROM files WHERE workspace_id = ?1 AND lifecycle_state != 'removed'",
    )?;
    let rows: Vec<Row> = stmt
        .query_map([root.workspace_id()], |r| {
            Ok(Row {
                id: r.get(0)?,
                rel_path: r.get(1)?,
                content_hash: r.get(2)?,
                mtime_ms: r.get(3)?,
                size_bytes: r.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;

    let mut report = crate::contract::StalenessReport {
        indexed_total: rows.len() as u32,
        ..Default::default()
    };

    for row in &rows {
        let key = row.rel_path.to_lowercase();
        let Some(sf) = disk_by_rel.get(&key) else {
            report.removed += 1;
            continue;
        };
        // Fast path: mtime and size unchanged since the last scan.
        if sf.mtime_ms != 0 && sf.mtime_ms == row.mtime_ms
            && sf.size_bytes as i64 == row.size_bytes
        {
            continue;
        }
        // mtime/size moved: verify with a content hash (the honest check).
        match root.resolve_checked(&sf.rel_path).and_then(|p| {
            std::fs::read(&p).map_err(|_| CoreError::PermissionDenied { path: sf.rel_path.clone() })
        }) {
            Ok(bytes) => {
                let hash = content_hash(&bytes);
                if !row.content_hash.is_empty() && hash == row.content_hash {
                    report.touched += 1;
                    // Refresh the recorded mtime: next probe is fast again.
                    if sf.mtime_ms > 0 {
                        storage::set_file_mtime(conn, &row.id, sf.mtime_ms)?;
                    }
                } else {
                    report.changed += 1;
                }
            }
            Err(_) => report.changed += 1, // unreadable now: treat as changed
        }
    }

    // New files: on disk but absent from the index.
    let indexed_rels: std::collections::HashSet<&str> =
        rows.iter().map(|r| r.rel_path.as_str()).collect();
    report.new_files = disk
        .iter()
        .filter(|f| !indexed_rels.contains(f.rel_path.to_lowercase().as_str()))
        .count() as u32;

    report.duration_ms = t0.elapsed().as_millis() as u64;
    Ok(report)
}
