//! Phase 2 exit-criteria tests (roadmap): fixtures produce stable nodes/
//! edges; repeated indexing is idempotent; edits/deletes are reflected;
//! parser errors do not erase last-known-good data.

use std::path::Path;

use fc_core::commands;
use fc_core::contract::{EdgeType, FactState, NodeKind};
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
    // Phase 2 exercises the AST pipeline: opt in (contract v3 default is off).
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

fn node_id_by_qual(conn: &Connection, ws: &str, qual: &str) -> String {
    conn.query_row(
        "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
         AND lifecycle_state='current'",
        rusqlite::params![ws, qual],
        |r| r.get(0),
    )
    .unwrap_or_else(|e| panic!("node {qual} not found: {e}"))
}

fn edge_exists(conn: &Connection, ws: &str, from_qual: &str, to_qual: &str, et: EdgeType) -> bool {
    let from = node_id_by_qual(conn, ws, from_qual);
    let to = node_id_by_qual(conn, ws, to_qual);
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE source_id=?1 AND target_id=?2 AND edge_type=?3",
            rusqlite::params![from, to, storage::edge_type_str_pub(et)],
            |r| r.get(0),
        )
        .unwrap();
    n > 0
}

#[test]
fn phase2_full_index_produces_stable_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {})
        .unwrap();
    assert_eq!(report.indexed, 4, "all four files indexed: {report:?}");
    assert_eq!(report.failed, 0);

    // Symbols exist with qualified names.
    for q in [
        "Player",
        "Player::take_damage",
        "HealthComponent",
        "HealthComponent::update_health",
        "CombatSystem::resolve_hit",
        "test_player_death",
    ] {
        let id: Result<String, _> = conn.query_row(
            "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
             AND lifecycle_state='current'",
            rusqlite::params![&ws, q],
            |r| r.get(0),
        );
        assert!(id.is_ok(), "missing symbol {q}");
    }

    // Test node has kind=test.
    let kind: String = conn
        .query_row(
            "SELECT kind FROM nodes WHERE workspace_id=?1 AND qualified_name='test_player_death'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kind, "test");

    // CALLS edges resolved:
    // combat.rs: player.take_damage -> Player::take_damage (unique method name)
    assert!(
        edge_exists(&conn, &ws, "CombatSystem::resolve_hit", "Player::take_damage", EdgeType::Calls),
        "expected CALLS resolve_hit -> take_damage"
    );
    // player.rs: self.health.update_health -> HealthComponent::update_health
    assert!(
        edge_exists(&conn, &ws, "Player::take_damage", "HealthComponent::update_health", EdgeType::Calls),
        "expected CALLS take_damage -> update_health"
    );
    // test scope: TESTS edge to take_damage
    assert!(
        edge_exists(&conn, &ws, "test_player_death", "Player::take_damage", EdgeType::Tests),
        "expected TESTS test_player_death -> take_damage"
    );

    // Every parser CALLS/TESTS edge carries evidence with a file + line.
    let ev: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edge_evidence ee JOIN edges e ON e.id=ee.edge_id
             WHERE e.edge_type IN ('CALLS','TESTS') AND ee.origin='parser'
               AND ee.file_id IS NOT NULL AND ee.start_line IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let edges_total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE edge_type IN ('CALLS','TESTS')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(edges_total >= 3, "expected >=3 call/test edges");
    assert_eq!(ev, edges_total, "every call/test edge must carry evidence");

    // Neighborhood query works from a symbol.
    let pid = node_id_by_qual(&conn, &ws, "Player::take_damage");
    let nb = commands::neighborhood(&conn, &pid, 1, 20).unwrap();
    assert_eq!(nb.root_id, pid);
    assert!(nb.edges.len() >= 3, "callers+test visible: {:?}", nb.edges.len());
}

#[test]
fn repeated_index_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    let r1 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r1.indexed, 4);

    let snap = snapshot(&conn, &ws);
    let r2 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r2.indexed, 0, "unchanged files must be skipped: {r2:?}");
    assert_eq!(r2.skipped, 4);

    // Graph identical: same node ids/states, same edge count.
    let snap2 = snapshot(&conn, &ws);
    assert_eq!(snap, snap2, "re-index must not change the graph");
}

fn snapshot(conn: &Connection, ws: &str) -> (Vec<(String, String, String)>, i64) {
    let nodes: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT qualified_name, kind, lifecycle_state FROM nodes
             WHERE workspace_id=?1 ORDER BY qualified_name, kind",
        )
        .unwrap()
        .query_map([ws], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN nodes n ON n.id=e.source_id
             WHERE e.workspace_id=?1",
            [ws],
            |r| r.get(0),
        )
        .unwrap();
    (nodes, edges)
}

#[test]
fn edit_updates_graph_and_removes_gone_symbols() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let old_id = node_id_by_qual(&conn, &ws, "HealthComponent::update_health");

    // Edit: rename update_health -> apply_damage.
    write(
        dir,
        "src/health.rs",
        r#"
pub struct HealthComponent;
impl HealthComponent {
    pub fn apply_damage(&mut self, amount: u32) { let _ = amount; }
}
"#,
    );
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r.indexed, 1, "only the edited file re-indexed: {r:?}");
    assert_eq!(r.skipped, 3);

    // New symbol is current; old one is tombstoned (not deleted).
    let new: Option<String> = conn
        .query_row(
            "SELECT lifecycle_state FROM nodes WHERE workspace_id=?1
             AND qualified_name='HealthComponent::apply_damage'",
            [&ws],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(new.as_deref(), Some("current"));
    let old_state: String = conn
        .query_row("SELECT lifecycle_state FROM nodes WHERE id=?1", [&old_id], |r| r.get(0))
        .unwrap();
    assert_eq!(old_state, "removed", "renamed symbol must be tombstoned");
    assert!(
        storage::get_node(&conn, &old_id).unwrap().is_some(),
        "tombstone keeps the row"
    );

    // Stale CALLS edge to the removed symbol is gone (parser edges refresh).
    let stale: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE target_id=?1 AND fact_state='current'",
            [&old_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stale, 0, "edges to removed symbols must not stay current");
}

#[test]
fn deleted_file_is_tombstoned_not_erased() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();

    std::fs::remove_file(dir.join("src/combat.rs")).unwrap();
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();

    let state: String = conn
        .query_row(
            "SELECT lifecycle_state FROM nodes WHERE workspace_id=?1
             AND qualified_name='CombatSystem::resolve_hit'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "removed");
    // File row survives as tombstone.
    let fstate: String = conn
        .query_row(
            "SELECT lifecycle_state FROM files WHERE workspace_id=?1 AND rel_path='src/combat.rs'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fstate, "removed");
}

#[test]
fn syntax_error_keeps_last_known_good() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let good_id = node_id_by_qual(&conn, &ws, "Player::take_damage");

    // Break the file syntactically.
    write(dir, "src/player.rs", "pub struct Player { fn broken( {{{ ;;;");
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r.failed, 1, "broken file reported failed: {r:?}");

    // Last-known-good data intact and still current.
    let state: String = conn
        .query_row("SELECT lifecycle_state FROM nodes WHERE id=?1", [&good_id], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "current", "parse failure must not erase facts");

    // File state records the failure.
    let (hash, _pv, status) = storage::file_index_state(&conn, &file_id(&conn, &ws, "src/player.rs"))
        .unwrap()
        .expect("file state exists");
    assert_eq!(status, "failed");
    assert!(!hash.is_empty());

    // Fixing the file re-indexes it cleanly.
    write(dir, "src/player.rs", PLAYER_RS);
    let r2 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r2.indexed, 1);
    assert_eq!(r2.failed, 0);
}

fn file_id(conn: &Connection, ws: &str, rel: &str) -> String {
    conn.query_row(
        "SELECT id FROM files WHERE workspace_id=?1 AND rel_path=?2",
        rusqlite::params![ws, rel],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn unknown_language_yields_file_node_only() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    write(dir, "scripts/boss.gd", "extends CharacterBody2D\nfunc attack(): pass\n");
    let (conn, ws) = setup(dir);
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r.failed, 0, "generic adapter must not fail: {r:?}");

    // File node exists, no invented symbols inside it.
    let fid = file_id(&conn, &ws, "scripts/boss.gd");
    let syms: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE file_id=?1 AND kind != 'file'",
            [&fid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(syms, 0, "no invented symbols for unknown language");
    let lang: String = conn
        .query_row("SELECT language FROM files WHERE id=?1", [&fid], |r| r.get(0))
        .unwrap_or_default();
    // language column may be null; either way, no symbols is the contract.
    let _ = lang;
}

#[test]
fn ambiguous_calls_are_diagnostics_not_edges() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(
        dir,
        "src/a.rs",
        "pub fn attack() {}\npub fn use_a() { attack(); }",
    );
    write(
        dir,
        "src/b.rs",
        "pub fn attack() {}\npub fn use_b() { attack(); }",
    );
    let (conn, _ws) = setup(dir);
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    // Two `attack` symbols => bare call is ambiguous: diagnostic, no edge.
    let amb = r
        .unresolved
        .iter()
        .filter(|(_, _, callee, reason)| callee == "attack" && reason.starts_with("ambiguous"))
        .count();
    assert_eq!(amb, 2, "both bare calls ambiguous: {:?}", r.unresolved);
    let edges: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN nodes s ON s.id=e.source_id
             WHERE s.qualified_name IN ('use_a','use_b') AND e.edge_type='CALLS'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(edges, 0, "no invented edges for ambiguous calls");
}

#[test]
fn node_kinds_map_roundtrip() {
    // kind mapping used by storage must cover the contract enum.
    assert_eq!(storage::kind_from_pub("test"), NodeKind::Test);
    assert_eq!(storage::kind_str_pub(NodeKind::TypeAlias), "type_alias");
    assert_eq!(storage::kind_from_pub("type_alias"), NodeKind::TypeAlias);
    let _ = FactState::Current;
}

// ---------------------------------------------------------------------------
// Regressions found by independent review (Phase 2, REJECT round)
// ---------------------------------------------------------------------------

#[test]
fn restored_file_revives_nodes_even_with_same_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();

    std::fs::remove_file(dir.join("src/player.rs")).unwrap();
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let state: String = conn
        .query_row(
            "SELECT lifecycle_state FROM nodes WHERE workspace_id=?1
             AND qualified_name='Player::take_damage'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "removed");

    // Restore the exact same content (same hash!) -> must re-index & revive.
    write(dir, "src/player.rs", PLAYER_RS);
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r.indexed, 1, "restored file must re-index despite same hash: {r:?}");
    let state: String = conn
        .query_row(
            "SELECT lifecycle_state FROM nodes WHERE workspace_id=?1
             AND qualified_name='Player::take_damage'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(state, "current", "restored file nodes must be current");
    // Edges into it are rebuilt too (combat.rs unchanged, its ref retried).
    assert!(
        edge_exists(&conn, &ws, "CombatSystem::resolve_hit", "Player::take_damage", EdgeType::Calls),
        "cross-file edge must be restored via unresolved-retry"
    );
}

#[test]
fn suffix_match_respects_segment_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // Callee written as `foo::bar` must NOT resolve to `afoo::bar`.
    write(dir, "src/a.rs", "pub mod afoo { pub fn bar() {} }\npub fn use_it() { afoo::bar(); }");
    write(dir, "src/b.rs", "pub fn call_it() { foo::bar(); }");
    let (conn, _ws) = setup(dir);
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let invented: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges e JOIN nodes s ON s.id=e.source_id
             WHERE s.qualified_name='call_it'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(invented, 0, "foo::bar must not match afoo::bar");
    assert!(r.unresolved.iter().any(|(_, _, c, _)| c == "foo::bar"));
}

#[test]
fn edge_ids_are_stable_across_reindex() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, _ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let id1: String = conn
        .query_row(
            "SELECT id FROM edges WHERE edge_type='CALLS' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();

    // Edit the callee's file so the edge is deleted and recreated.
    write(dir, "src/health.rs", &health_rs_touched());
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let id2: String = conn
        .query_row(
            "SELECT id FROM edges WHERE edge_type='CALLS' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(id1, id2, "parser edge id must be deterministic (no churn)");
}

fn health_rs_touched() -> String {
    format!("// touched\n{HEALTH_RS}")
}

#[test]
fn duplicate_qualified_names_attribute_edges_per_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // Same qualified name `outer` in two files; each calls a DIFFERENT helper.
    write(dir, "src/a.rs", "pub fn helper_a() {}\npub fn outer() { helper_a(); }");
    write(dir, "src/b.rs", "pub fn helper_b() {}\npub fn outer() { helper_b(); }");
    let (conn, ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();

    // Each outer node must have exactly one outgoing CALLS edge, to its own
    // file's helper (file-local attribution, not first-wins).
    let mut stmt = conn
        .prepare(
            "SELECT n.qualified_name, f.rel_path,
                    (SELECT COUNT(*) FROM edges e WHERE e.source_id = n.id) AS out_deg,
                    (SELECT COUNT(*) FROM edges e JOIN nodes t ON t.id = e.target_id
                        WHERE e.source_id = n.id AND t.name = 'helper_a') AS to_a,
                    (SELECT COUNT(*) FROM edges e JOIN nodes t ON t.id = e.target_id
                        WHERE e.source_id = n.id AND t.name = 'helper_b') AS to_b
             FROM nodes n JOIN files f ON f.id = n.file_id
             WHERE n.workspace_id = ?1 AND n.qualified_name = 'outer'
               AND n.lifecycle_state = 'current'
             ORDER BY f.rel_path",
        )
        .unwrap();
    let rows: Vec<(String, String, i64, i64, i64)> = stmt
        .query_map([&ws], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2, "two current 'outer' nodes");
    for (_, rel, out_deg, to_a, to_b) in &rows {
        assert_eq!(*out_deg, 1, "outer in {rel}: exactly one edge");
        if rel.contains("a.rs") {
            assert_eq!((*to_a, *to_b), (1, 0), "a.rs outer -> helper_a");
        } else {
            assert_eq!((*to_a, *to_b), (0, 1), "b.rs outer -> helper_b");
        }
    }
}

#[test]
fn unresolved_ref_resolves_when_callee_appears_later() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(dir, "src/caller.rs", "pub fn call_later() { future_fn(); }");
    let (conn, _ws) = setup(dir);
    let r1 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert!(r1.unresolved.iter().any(|(_, _, c, _)| c == "future_fn"));

    // Add the callee in a NEW file; caller.rs is unchanged (will be skipped).
    write(dir, "src/future.rs", "pub fn future_fn() {}");
    let r2 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r2.skipped, 1, "caller.rs unchanged => skipped");
    assert!(
        edge_exists(&conn, &_ws, "call_later", "future_fn", EdgeType::Calls),
        "deferred callee must resolve via retry of persisted unresolved refs"
    );
    // And the pending diagnostic is cleared.
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM unresolved_refs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0, "resolved refs leave the pending table");
}
