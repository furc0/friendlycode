//! Phase 3 exit-criteria tests: navigation over the indexed graph.
//! File list with symbol counts, hierarchy drill-down, node detail with
//! edge evidence, on-demand source snippets, and path-traversal defense.

use std::path::Path;

use fc_core::commands;
use fc_core::contract::{EdgeType, FactState, NodeKind};
use fc_core::error::CoreError;
use fc_core::storage;
use rusqlite::Connection;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const PLAYER_RS: &str = r#"
use crate::health::HealthComponent;

pub struct Player {
    pub health: HealthComponent,
}

impl Player {
    pub fn take_damage(&mut self, amount: u32) {
        self.health.update_health(amount);
    }
}
"#;

const HEALTH_RS: &str = r#"
pub struct HealthComponent {
    pub hp: u32,
}

impl HealthComponent {
    pub fn update_health(&mut self, amount: u32) {
        self.hp = self.hp.saturating_sub(amount);
    }
}
"#;

const COMBAT_RS: &str = r#"
use crate::player::Player;

pub struct CombatSystem;

impl CombatSystem {
    pub fn resolve_hit(player: &mut Player, amount: u32) {
        player.take_damage(amount);
    }
}
"#;

const TEST_RS: &str = r#"
use friendly_game::player::Player;

#[test]
fn test_player_death() {
    let mut p = Player { health: crate::health::HealthComponent { hp: 0 } };
    p.take_damage(999);
}
"#;

fn fixture_ws(dir: &Path) {
    write(dir, "src/player.rs", PLAYER_RS);
    write(dir, "src/health.rs", HEALTH_RS);
    write(dir, "src/combat.rs", COMBAT_RS);
    write(dir, "tests/test_player_death.rs", TEST_RS);
}

fn setup(dir: &Path) -> (Connection, String) {
    let conn = storage::open_db_memory().unwrap();
    // Phase 3 navigates symbol graphs: opt into AST indexing (v3 default is off).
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

fn node_id_by_qual(conn: &Connection, ws: &str, qual: &str) -> String {
    conn.query_row(
        "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
         AND lifecycle_state='current'",
        rusqlite::params![ws, qual],
        |r| r.get(0),
    )
    .unwrap_or_else(|e| panic!("node {qual} not found: {e}"))
}

fn file_id(conn: &Connection, ws: &str, rel: &str) -> String {
    conn.query_row(
        "SELECT id FROM files WHERE workspace_id=?1 AND rel_path=?2",
        rusqlite::params![ws, rel],
        |r| r.get(0),
    )
    .unwrap()
}

// ---------------------------------------------------------------------------

#[test]
fn list_files_is_sorted_and_counts_symbols() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let files = commands::list_files(&conn, &ws).unwrap();
    assert_eq!(files.len(), 4, "all indexed files listed: {files:?}");

    // Sorted by rel_path.
    let paths: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "src/combat.rs",
            "src/health.rs",
            "src/player.rs",
            "tests/test_player_death.rs"
        ]
    );

    // Names derived from the path; symbol counts > 0 for symbol-bearing files.
    let player = files.iter().find(|f| f.rel_path == "src/player.rs").unwrap();
    assert_eq!(player.name, "player.rs");
    assert_eq!(player.workspace_id, ws);
    assert!(player.symbol_count >= 2, "Player + take_damage: {player:?}");
    assert_eq!(player.lifecycle_state, FactState::Current);
    assert!(!player.content_hash.is_empty());

    // Count excludes the file node itself: cross-check against the DB.
    let fid = file_id(&conn, &ws, "src/player.rs");
    let real: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE file_id=?1 AND lifecycle_state!='removed'
             AND kind != 'file'",
            [&fid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(player.symbol_count, real as u64);
}

#[test]
fn list_children_drills_down_file_and_nested_module() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(
        dir,
        "src/lib.rs",
        "pub mod inner { pub fn helper() {} }\npub fn top() { helper(); }\npub fn second() {}",
    );
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    // File node -> its top-level symbols (module `inner`, `top`, `second`).
    let file_node: String = conn
        .query_row(
            "SELECT id FROM nodes WHERE workspace_id=?1 AND kind='file'
             AND qualified_name='src/lib.rs'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    let (kids, trunc) = commands::list_children(&conn, &file_node, 50).unwrap();
    let names: Vec<&str> = kids.iter().map(|n| n.name.as_str()).collect();
    assert!(names.contains(&"inner"), "{names:?}");
    assert!(names.contains(&"top"), "{names:?}");
    assert!(names.contains(&"second"), "{names:?}");
    assert!(!trunc);
    assert!(kids.iter().all(|n| n.lifecycle_state != FactState::Removed));

    // Module -> nested function (mod -> fn drill-down).
    let inner = kids.iter().find(|n| n.name == "inner").unwrap();
    assert_eq!(inner.kind, NodeKind::Module);
    let (nested, _) = commands::list_children(&conn, &inner.id, 50).unwrap();
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0].name, "helper");
    assert_eq!(nested[0].kind, NodeKind::Function);
    // Children carry their indexed source location (Phase 3 storage fix).
    assert!(nested[0].source_range.is_some(), "helper must have a location");

    // limit -> truncated flag.
    let (few, trunc) = commands::list_children(&conn, &file_node, 2).unwrap();
    assert_eq!(few.len(), 2);
    assert!(trunc, "3 children exist, limit 2 must truncate");
}

#[test]
fn node_detail_carries_incoming_calls_with_evidence_and_location() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let tid = node_id_by_qual(&conn, &ws, "Player::take_damage");
    let detail = commands::get_node_detail(&conn, &dir.display().to_string(), &tid, 20).unwrap();

    assert_eq!(detail.node.id, tid);
    assert_eq!(detail.node.kind, NodeKind::Method);

    // File row attached.
    let file = detail.file.as_ref().expect("method belongs to a file");
    assert_eq!(file.rel_path, "src/player.rs");

    // Incoming CALLS edge from resolve_hit with parser evidence (file + line).
    let caller = node_id_by_qual(&conn, &ws, "CombatSystem::resolve_hit");
    let call = detail
        .incoming
        .iter()
        .find(|e| e.edge_type == EdgeType::Calls && e.source_id == caller)
        .unwrap_or_else(|| panic!("CALLS edge expected, incoming: {:?}", 
            detail.incoming.iter().map(|e| (e.edge_type, &e.source_id)).collect::<Vec<_>>()));
    assert!(!call.evidence.is_empty(), "call edge must carry evidence");
    let ev = &call.evidence[0];
    assert_eq!(ev.edge_id, call.id);
    assert_eq!(ev.file_id.as_deref(), Some(file_id(&conn, &ws, "src/combat.rs").as_str()));
    let range = ev.range.as_ref().expect("evidence range");
    assert!(range.start_line >= 1 && range.end_line >= range.start_line);

    // TESTS edge from the test function is also visible incoming.
    assert!(
        detail.incoming.iter().any(|e| e.edge_type == EdgeType::Tests),
        "test edge visible"
    );

    // Outgoing: take_damage -> update_health.
    let uh = node_id_by_qual(&conn, &ws, "HealthComponent::update_health");
    assert!(
        detail.outgoing.iter().any(|e| e.edge_type == EdgeType::Calls && e.target_id == uh),
        "outgoing CALLS to update_health"
    );

    // Editor location: canonical path inside the workspace root.
    let loc = detail.location.expect("location for a file-backed symbol");
    let root_canon = fc_core::workspace::WorkspaceRoot::open(dir).unwrap().root;
    let loc_path = std::path::Path::new(&loc.path);
    assert!(loc_path.starts_with(&root_canon), "loc {loc_path:?} inside {root_canon:?}");
    assert!(loc_path.is_file(), "location points at a real file");
    assert!(loc.line >= 1);

    // limit -> truncated.
    let small = commands::get_node_detail(&conn, &dir.display().to_string(), &tid, 1).unwrap();
    assert!(small.truncated, "incoming has >1 edge, limit 1 must truncate");
}

#[test]
fn source_snippet_reads_disk_and_detects_unindexed_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let tid = node_id_by_qual(&conn, &ws, "Player::take_damage");
    let snip = commands::get_source_snippet(&conn, &dir.display().to_string(), &tid).unwrap();
    assert_eq!(snip.node_id, tid);
    assert_eq!(snip.rel_path, "src/player.rs");
    assert!(snip.text.contains("take_damage"), "text: {}", snip.text);
    assert!(snip.text.contains("update_health"), "body included: {}", snip.text);
    assert!(snip.start_line >= 1 && snip.end_line >= snip.start_line);
    assert!(!snip.modified_since_index, "fresh index => not modified");

    // Edit on disk WITHOUT re-indexing: the snippet must flag staleness.
    write(dir, "src/player.rs", &PLAYER_RS.replace("amount", "damage"));
    let snip2 = commands::get_source_snippet(&conn, &dir.display().to_string(), &tid).unwrap();
    assert!(snip2.modified_since_index, "disk hash != indexed hash => modified");
    assert!(snip2.text.contains("damage"), "returns CURRENT disk text");

    // File shrunk on disk below the indexed range: no panic, empty stale view.
    write(dir, "src/player.rs", "fn tiny() {}\n");
    let snip3 = commands::get_source_snippet(&conn, &dir.display().to_string(), &tid).unwrap();
    assert!(snip3.modified_since_index);
    assert!(snip3.text.is_empty(), "range beyond EOF => empty text");
}

#[test]
fn snippet_truncates_very_long_nodes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut body = String::from("pub fn huge() {\n");
    for i in 0..300 {
        body.push_str(&format!("    let _x{i} = {i};\n"));
    }
    body.push_str("}\n");
    write(dir, "src/huge.rs", &body);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let hid = node_id_by_qual(&conn, &ws, "huge");
    let snip = commands::get_source_snippet(&conn, &dir.display().to_string(), &hid).unwrap();
    assert_eq!(
        snip.text.lines().count(),
        commands::MAX_SNIPPET_LINES + 1, // 200 lines + marker
        "must cap at MAX_SNIPPET_LINES"
    );
    assert!(snip.text.ends_with(commands::SNIPPET_TRUNCATION_MARKER));
    assert_eq!(
        snip.end_line as usize - snip.start_line as usize + 1,
        commands::MAX_SNIPPET_LINES
    );
}

#[test]
fn tampered_rel_path_cannot_escape_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    // A file OUTSIDE the workspace that must never be read.
    let outside = dir.parent().unwrap().join("p3_outside_secret.rs");
    std::fs::write(&outside, "pub fn secret() {}").unwrap();

    // Compromise the DB: point player.rs at a traversal path.
    let fid = file_id(&conn, &ws, "src/player.rs");
    conn.execute(
        "UPDATE files SET rel_path = '../p3_outside_secret.rs' WHERE id = ?1",
        [&fid],
    )
    .unwrap();

    let tid = node_id_by_qual(&conn, &ws, "Player::take_damage");
    let err = commands::get_source_snippet(&conn, &dir.display().to_string(), &tid)
        .expect_err("traversal rel_path must be refused");
    assert!(
        matches!(err, CoreError::PathOutsideWorkspace { .. }),
        "expected PathOutsideWorkspace, got {err:?}"
    );

    // Detail must not leak an editor location for the tampered file either.
    let detail = commands::get_node_detail(&conn, &dir.display().to_string(), &tid, 5).unwrap();
    assert!(detail.location.is_none(), "no location for escaping path");

    std::fs::remove_file(&outside).ok();
}

#[test]
fn removed_files_stay_listed_as_tombstones() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    std::fs::remove_file(dir.join("src/combat.rs")).unwrap();
    scan(&conn, dir);

    let files = commands::list_files(&conn, &ws).unwrap();
    let combat = files
        .iter()
        .find(|f| f.rel_path == "src/combat.rs")
        .expect("tombstoned file stays listed for the UI");
    assert_eq!(combat.lifecycle_state, FactState::Removed);
    assert_eq!(combat.symbol_count, 0, "its nodes are tombstoned too");
    // Live files unaffected.
    let player = files.iter().find(|f| f.rel_path == "src/player.rs").unwrap();
    assert_eq!(player.lifecycle_state, FactState::Current);
}

#[test]
fn unknown_ids_return_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let err = commands::get_node_detail(&conn, &dir.display().to_string(), "no-such-node", 5)
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)));
    let err = commands::get_source_snippet(&conn, &dir.display().to_string(), "no-such-node")
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound(_)));
    // Empty children/edges are fine, not errors.
    let (kids, trunc) = commands::list_children(&conn, "no-such-node", 10).unwrap();
    assert!(kids.is_empty() && !trunc);
    let _ = ws;
}

#[test]
fn neighborhood_honors_depth_beyond_one_hop() {
    // Chain: resolve_hit --CALLS--> take_damage --CALLS--> update_health.
    // From resolve_hit: depth 1 reaches only take_damage; depth 2 must also
    // reach update_health (2 hops away).
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    scan(&conn, dir);

    let hit = node_id_by_qual(&conn, &ws, "CombatSystem::resolve_hit");
    let update = node_id_by_qual(&conn, &ws, "HealthComponent::update_health");

    let nb1 = commands::neighborhood(&conn, &hit, 1, 100).unwrap();
    assert!(nb1.nodes.iter().any(|n| n.id == hit));
    assert!(
        !nb1.nodes.iter().any(|n| n.id == update),
        "depth 1 must not reach a 2-hop node"
    );

    let nb2 = commands::neighborhood(&conn, &hit, 2, 100).unwrap();
    assert!(
        nb2.nodes.iter().any(|n| n.id == update),
        "depth 2 must reach a 2-hop node"
    );
    // Every returned edge must carry at least one evidence row (parser origin).
    assert!(!nb2.edges.is_empty());
    assert!(
        nb2.edges.iter().all(|e| !e.evidence.is_empty()),
        "neighborhood edges must carry evidence"
    );
}
