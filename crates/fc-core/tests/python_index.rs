//! Python adapter end-to-end indexing tests (by the phase2_index.rs sample):
//! a mini python project produces stable nodes, CALLS/TESTS edges with
//! evidence, ambiguity stays a diagnostic, and incremental re-index is a
//! no-op.

use std::path::Path;

use fc_core::commands;
use fc_core::contract::{EdgeType, NodeKind};
use fc_core::storage;
use rusqlite::Connection;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const PLAYER_PY: &str = r#"
from health import HealthComponent

MAX_HP = 100

class Player:
    def __init__(self, name):
        self.health = HealthComponent()

    def take_damage(self, amount):
        self.health.update_health(amount)
"#;

const HEALTH_PY: &str = r#"
class HealthComponent:
    def update_health(self, amount):
        pass
"#;

const COMBAT_PY: &str = r#"
from player import Player

class CombatSystem:
    def resolve_hit(self, player, amount):
        player.take_damage(amount)
"#;

const TEST_PY: &str = r#"
from player import Player

def test_player_death():
    p = Player("hero")
    p.take_damage(999)
"#;

fn fixture_ws(dir: &Path) {
    write(dir, "src/player.py", PLAYER_PY);
    write(dir, "src/health.py", HEALTH_PY);
    write(dir, "src/combat.py", COMBAT_PY);
    write(dir, "tests/test_player_death.py", TEST_PY);
}

fn setup(dir: &Path) -> (Connection, String) {
    let conn = storage::open_db_memory().unwrap();
    // AST pipeline must be opted in (contract v3 default is off).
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
fn python_index_produces_nodes_and_edges() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(report.indexed, 4, "all four files indexed: {report:?}");
    assert_eq!(report.failed, 0);

    // Symbols with dotted qualified names.
    for q in [
        "Player",
        "Player.take_damage",
        "Player.__init__",
        "HealthComponent",
        "HealthComponent.update_health",
        "CombatSystem.resolve_hit",
        "test_player_death",
        "MAX_HP",
    ] {
        let id: Result<String, _> = conn.query_row(
            "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
             AND lifecycle_state='current'",
            rusqlite::params![&ws, q],
            |r| r.get(0),
        );
        assert!(id.is_ok(), "missing symbol {q}");
    }

    // Kinds: class/method/function/test/constant.
    let kind_of = |q: &str| -> String {
        conn.query_row(
            "SELECT kind FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
             AND lifecycle_state='current'",
            [&ws, q],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(kind_of("Player"), "class");
    assert_eq!(kind_of("Player.take_damage"), "method");
    assert_eq!(kind_of("test_player_death"), "test");
    assert_eq!(kind_of("MAX_HP"), "constant");

    // CALLS: combat.py player.take_damage -> Player.take_damage (unique name)
    assert!(
        edge_exists(&conn, &ws, "CombatSystem.resolve_hit", "Player.take_damage", EdgeType::Calls),
        "expected CALLS resolve_hit -> take_damage"
    );
    // CALLS: player.py self.health.update_health -> HealthComponent.update_health
    assert!(
        edge_exists(&conn, &ws, "Player.take_damage", "HealthComponent.update_health", EdgeType::Calls),
        "expected CALLS take_damage -> update_health"
    );
    // TESTS: test scope call becomes a TESTS edge.
    assert!(
        edge_exists(&conn, &ws, "test_player_death", "Player.take_damage", EdgeType::Tests),
        "expected TESTS test_player_death -> take_damage"
    );

    // DEFINES/CONTAINS structural relation: class node contains its method
    // (parent link recorded on the node by the indexer).
    let method_parent: String = conn
        .query_row(
            "SELECT n2.qualified_name FROM nodes n1
             JOIN nodes n2 ON n2.id = n1.parent_id
             WHERE n1.workspace_id=?1 AND n1.qualified_name='Player.take_damage'
               AND n1.lifecycle_state='current'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(method_parent, "Player", "method is defined under its class");

    // Every parser CALLS/TESTS edge carries file+line evidence.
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
}

#[test]
fn python_reindex_is_incremental() {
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

    let snap2 = snapshot(&conn, &ws);
    assert_eq!(snap, snap2, "re-index must not change the graph");

    // Edit one file: only it re-indexes; renamed symbol is tombstoned.
    write(
        dir,
        "src/health.py",
        "class HealthComponent:\n    def apply_damage(self, amount):\n        pass\n",
    );
    let r3 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r3.indexed, 1, "only the edited file re-indexed: {r3:?}");
    assert_eq!(r3.skipped, 3);
    let state: Option<String> = conn
        .query_row(
            "SELECT lifecycle_state FROM nodes WHERE workspace_id=?1
             AND qualified_name='HealthComponent.update_health'",
            [&ws],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(state.as_deref(), Some("removed"), "renamed symbol tombstoned");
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
fn python_ambiguous_calls_are_diagnostics_not_edges() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(dir, "src/a.py", "def attack():\n    pass\n\ndef use_a():\n    attack()\n");
    write(dir, "src/b.py", "def attack():\n    pass\n\ndef use_b():\n    attack()\n");
    let (conn, _ws) = setup(dir);
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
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
fn python_syntax_error_keeps_last_known_good() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let good_id = node_id_by_qual(&conn, &ws, "Player.take_damage");

    write(dir, "src/player.py", "class Player:\n    def broken(:\n        x = = 5\n");
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r.failed, 1, "broken file reported failed: {r:?}");

    let state: String = conn
        .query_row("SELECT lifecycle_state FROM nodes WHERE id=?1", [&good_id], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "current", "parse failure must not erase facts");
}

#[test]
fn python_registry_routes_py_only() {
    use fc_core::lang::Registry;
    let reg = Registry::default();
    assert_eq!(reg.adapter_for("pkg/mod.py").language(), "python");
    assert_eq!(reg.adapter_for("pkg/mod.pyi").language(), "generic");
    assert_eq!(reg.adapter_for("pkg/mod.rs").language(), "rust");
    let _ = NodeKind::Test;
}
