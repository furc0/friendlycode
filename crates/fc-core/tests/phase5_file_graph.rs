//! Phase 5: file-centered graph command (`get_file_graph`).
//! Indexes a mini Rust project with cross-file calls and verifies
//! `storage::file_subgraph` / `commands::file_graph`: the file node, its
//! symbols, every edge touching them (incoming AND outgoing), external
//! endpoint nodes, tombstone behavior, and limit/truncated semantics.

use std::path::Path;

use fc_core::commands;
use fc_core::contract::{FactState, FileGraphQuery, NodeKind};
use fc_core::storage;
use rusqlite::Connection;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const PLAYER_RS: &str = r#"
pub struct Player;

impl Player {
    pub fn take_damage(&mut self, amount: u32) {
        heal();
        shield();
    }
}
"#;

const HEALTH_RS: &str = r#"
pub fn heal() {}

pub fn mend() {
    heal();
}
"#;

const SHIELD_RS: &str = r#"
pub fn shield() {}
"#;

fn fixture_ws(dir: &Path) {
    write(dir, "src/player.rs", PLAYER_RS);
    write(dir, "src/health.rs", HEALTH_RS);
    write(dir, "src/shield.rs", SHIELD_RS);
}

fn setup(dir: &Path) -> (Connection, String) {
    let conn = storage::open_db_memory().unwrap();
    // File graph navigates symbols: opt into AST indexing (v3 default is off).
    storage::set_settings(
        &conn,
        &fc_core::contract::AppSettings {
            ast_index: true,
            ..Default::default()
        },
    )
    .unwrap();
    let info = commands::open_workspace(&conn, dir.to_str().unwrap()).unwrap();
    (conn, info.workspace_id)
}

fn scan(conn: &Connection, dir: &Path) {
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
}

fn file_id(conn: &Connection, ws: &str, rel: &str) -> String {
    conn.query_row(
        "SELECT id FROM files WHERE workspace_id=?1 AND rel_path=?2",
        rusqlite::params![ws, rel],
        |r| r.get(0),
    )
    .unwrap()
}

fn node_id_by_qual(conn: &Connection, ws: &str, qual: &str) -> String {
    conn.query_row(
        "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
         AND lifecycle_state='current'",
        rusqlite::params![ws, qual],
        |r| r.get(0),
    )
    .unwrap_or_else(|e| panic!("node {qual} not found: {e}"))
}

// ---------------------------------------------------------------------------

#[test]
fn file_graph_returns_symbols_edges_and_external_endpoints() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let pf = file_id(&conn, &ws, "src/player.rs");
    let res = commands::file_graph(&conn, &FileGraphQuery::new(pf.clone())).unwrap();

    // The file node itself is in the response (UI centers the view on it).
    let file_node = res.nodes.iter().find(|n| n.id == pf).expect("file node present");
    assert_eq!(file_node.kind, NodeKind::File);

    // Its own symbols are present.
    let names: Vec<&str> = res.nodes.iter().map(|n| n.qualified_name.as_str()).collect();
    assert!(names.contains(&"Player"), "{names:?}");
    assert!(names.contains(&"Player::take_damage"), "{names:?}");

    // External endpoints of outgoing edges are included (heal, shield live
    // in OTHER files but are ends of take_damage's CALLS edges).
    let heal = res
        .nodes
        .iter()
        .find(|n| n.qualified_name == "heal")
        .expect("external endpoint heal included");
    assert_eq!(
        heal.file_id.as_deref(),
        Some(file_id(&conn, &ws, "src/health.rs").as_str())
    );
    assert!(
        res.nodes.iter().any(|n| n.qualified_name == "shield"),
        "external endpoint shield included"
    );

    // Foreign symbols of other files (mend) are NOT pulled in unless they
    // touch this file's set.
    assert!(
        !names.contains(&"mend"),
        "unrelated symbol of another file must stay out: {names:?}"
    );

    // Outgoing CALLS edges from the file's symbol to external targets.
    let td = node_id_by_qual(&conn, &ws, "Player::take_damage");
    let heal_id = node_id_by_qual(&conn, &ws, "heal");
    let shield_id = node_id_by_qual(&conn, &ws, "shield");
    let calls: Vec<(String, String)> = res
        .edges
        .iter()
        .map(|e| (e.source_id.clone(), e.target_id.clone()))
        .collect();
    assert!(calls.contains(&(td.clone(), heal_id.clone())), "{calls:?}");
    assert!(calls.contains(&(td, shield_id)), "{calls:?}");
    assert!(!res.truncated, "small graph fits the default limit");

    // Edges carry evidence (parser origin with a file + line).
    let edge = res
        .edges
        .iter()
        .find(|e| e.target_id == heal_id)
        .unwrap();
    assert!(
        !edge.evidence.is_empty(),
        "CALLS edge must carry evidence"
    );
}

#[test]
fn file_graph_includes_incoming_edges_from_other_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    // mend() in health.rs calls heal() — from the HEALTH file's perspective
    // that edge is internal; from the SHIELD file's perspective take_damage
    // is external incoming. Make shield.rs call Player::take_damage too.
    write(dir, "src/shield.rs", "pub fn shield() {}\npub fn guard() { take_damage(1); }");
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let hf = file_id(&conn, &ws, "src/health.rs");
    let res = commands::file_graph(&conn, &FileGraphQuery::new(hf)).unwrap();
    let names: Vec<&str> = res.nodes.iter().map(|n| n.qualified_name.as_str()).collect();
    // Own symbols.
    assert!(names.contains(&"heal") && names.contains(&"mend"), "{names:?}");
    // Incoming edge mend -> heal is internal to the file and included.
    assert!(
        res.edges.iter().any(|e| e.edge_type
            == fc_core::contract::EdgeType::Calls),
        "internal CALLS edge included"
    );

    // The player file sees the incoming CALLS from guard() (shield.rs).
    let pf = file_id(&conn, &ws, "src/player.rs");
    let pres = commands::file_graph(&conn, &FileGraphQuery::new(pf)).unwrap();
    let incoming = pres
        .edges
        .iter()
        .any(|e| e.target_id == node_id_by_qual(&conn, &ws, "Player::take_damage"));
    assert!(incoming, "incoming edge from another file is included");
    assert!(
        pres.nodes
            .iter()
            .any(|n| n.qualified_name == "guard" && n.kind != NodeKind::File),
        "external caller guard() included as endpoint"
    );
}

#[test]
fn file_graph_tombstoned_file_is_empty_and_unknown_is_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let sf = file_id(&conn, &ws, "src/shield.rs");
    std::fs::remove_file(dir.join("src/shield.rs")).unwrap();
    scan(&conn, dir);

    // Tombstoned file: empty graph, not an error (UI greys such files out).
    let res = commands::file_graph(&conn, &FileGraphQuery::new(sf)).unwrap();
    assert!(res.nodes.is_empty() && res.edges.is_empty() && !res.truncated);

    // Unknown id: NotFound error, like get_node_detail.
    let err = commands::file_graph(&conn, &FileGraphQuery::new("no-such-file")).unwrap_err();
    assert!(matches!(err, fc_core::error::CoreError::NotFound(_)), "{err:?}");

    // Live file of the same workspace still answers.
    let pf = file_id(&conn, &ws, "src/player.rs");
    let pres = commands::file_graph(&conn, &FileGraphQuery::new(pf)).unwrap();
    assert!(!pres.nodes.is_empty());
    // Edges whose target got tombstoned are excluded (no dangling ends).
    assert!(pres.nodes.iter().all(|n| n.lifecycle_state != FactState::Removed));
    assert!(pres.edges.iter().all(|e| e.fact_state != FactState::Removed));
}

#[test]
fn file_graph_limit_truncates_edges() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let pf = file_id(&conn, &ws, "src/player.rs");
    let q = FileGraphQuery {
        contract_version: fc_core::CONTRACT_VERSION,
        file_id: pf.clone(),
        limit: 1,
    };
    let res = commands::file_graph(&conn, &q).unwrap();
    assert_eq!(res.edges.len(), 1, "limit caps the edge count");
    assert!(res.truncated, "more edges existed beyond the limit");

    // Full query has strictly more edges than the limited one.
    let full = commands::file_graph(&conn, &FileGraphQuery::new(pf)).unwrap();
    assert!(full.edges.len() > 1, "{:?}", full.edges.len());
    assert!(!full.truncated);
}

#[test]
fn file_graph_file_only_index_returns_file_node_alone() {
    // AST off (v3 default): files have no symbols; the graph is the file
    // node with no edges — never an error, never a blank failure.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let conn = storage::open_db_memory().unwrap();
    let info = commands::open_workspace(&conn, dir.to_str().unwrap()).unwrap();
    scan(&conn, &dir.to_path_buf());

    let pf = file_id(&conn, &info.workspace_id, "src/player.rs");
    let res = commands::file_graph(&conn, &FileGraphQuery::new(pf.clone())).unwrap();
    assert_eq!(res.nodes.len(), 1, "only the file node");
    assert_eq!(res.nodes[0].id, pf);
    assert!(res.edges.is_empty() && !res.truncated);
}
