//! TypeScript adapter end-to-end indexing tests (by python_index.rs):
//! a mini TS project produces dotted-qualified symbols, CALLS/TESTS edges,
//! JSX component usages become edges, and incremental re-index is a no-op.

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

const PLAYER_TS: &str = r#"
import { HealthComponent } from "./health";

export const MAX_HP = 100;

export class Player {
  health = new HealthComponent();

  takeDamage(amount: number): void {
    this.health.updateHealth(amount);
  }
}
"#;

const HEALTH_TS: &str = r#"
export class HealthComponent {
  updateHealth(amount: number): void {}
}
"#;

const COMBAT_TS: &str = r#"
import { Player } from "./player";

export class CombatSystem {
  resolveHit(player: Player, amount: number): void {
    player.takeDamage(amount);
  }
}
"#;

const APP_TSX: &str = r#"
import { Player } from "./player";

export function test_app_renders_player(): void {
  const p = new Player();
  p.takeDamage(1);
}
"#;

fn setup(dir: &Path) -> (Connection, String) {
    let conn = storage::open_db_memory().unwrap();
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

fn edge_exists(conn: &Connection, ws: &str, from_qual: &str, to_qual: &str, et: EdgeType) -> bool {
    let id = |q: &str| {
        conn.query_row(
            "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
             AND lifecycle_state='current'",
            rusqlite::params![ws, q],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_else(|e| panic!("node {q} not found: {e}"))
    };
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM edges WHERE source_id=?1 AND target_id=?2 AND edge_type=?3",
            rusqlite::params![id(from_qual), id(to_qual), storage::edge_type_str_pub(et)],
            |r| r.get(0),
        )
        .unwrap();
    n > 0
}

#[test]
fn ts_index_produces_nodes_and_edges() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(dir, "src/player.ts", PLAYER_TS);
    write(dir, "src/health.ts", HEALTH_TS);
    write(dir, "src/combat.ts", COMBAT_TS);
    write(dir, "src/app.tsx", APP_TSX);

    let (conn, ws) = setup(dir);
    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(report.indexed, 4, "all four files indexed: {report:?}");
    assert_eq!(report.failed, 0);

    let kind_of = |q: &str| -> String {
        conn.query_row(
            "SELECT kind FROM nodes WHERE workspace_id=?1 AND qualified_name=?2
             AND lifecycle_state='current'",
            [&ws, q],
            |r| r.get(0),
        )
        .unwrap_or_else(|e| panic!("missing symbol {q}: {e}"))
    };
    assert_eq!(kind_of("Player"), "class");
    assert_eq!(kind_of("Player.takeDamage"), "method");
    assert_eq!(kind_of("HealthComponent.updateHealth"), "method");
    assert_eq!(kind_of("CombatSystem.resolveHit"), "method");
    assert_eq!(kind_of("MAX_HP"), "constant");
    assert_eq!(kind_of("test_app_renders_player"), "test");

    // CALLS: combat.ts player.takeDamage -> Player.takeDamage
    assert!(
        edge_exists(&conn, &ws, "CombatSystem.resolveHit", "Player.takeDamage", EdgeType::Calls),
        "expected CALLS resolveHit -> takeDamage"
    );
    // CALLS: this.health.updateHealth -> HealthComponent.updateHealth
    assert!(
        edge_exists(&conn, &ws, "Player.takeDamage", "HealthComponent.updateHealth", EdgeType::Calls),
        "expected CALLS takeDamage -> updateHealth"
    );
    // TESTS: test-scope call becomes a TESTS edge.
    assert!(
        edge_exists(&conn, &ws, "test_app_renders_player", "Player.takeDamage", EdgeType::Tests),
        "expected TESTS test_app_renders_player -> takeDamage"
    );
}

#[test]
fn ts_incremental_reindex_skips_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(dir, "src/player.ts", PLAYER_TS);
    write(dir, "src/health.ts", HEALTH_TS);
    let (conn, _ws) = setup(dir);

    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(report.indexed, 0, "second scan must skip everything");
    assert_eq!(report.skipped, 2);
}

#[test]
fn ts_broken_file_keeps_last_known_good() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(dir, "src/ok.ts", "export function helper(): number { return 1; }\n");
    let (conn, ws) = setup(dir);
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();

    // Break the file with a syntax error: the previous graph must survive.
    write(dir, "src/ok.ts", "export function helper(: { ???\n");
    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(report.failed, 1);
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE workspace_id=?1 AND qualified_name='helper'
             AND lifecycle_state='current'",
            [&ws],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "last-known-good symbol survives a broken edit");
}

#[test]
fn tsx_jsx_component_usage_becomes_edge() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(
        dir,
        "src/button.tsx",
        "export function Button(): number { return 1; }\n",
    );
    write(
        dir,
        "src/page.tsx",
        "import { Button } from \"./button\";\nexport function Page() { return <Button />; }\n",
    );
    let (conn, ws) = setup(dir);
    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(report.failed, 0);
    assert!(
        edge_exists(&conn, &ws, "Page", "Button", EdgeType::Calls),
        "JSX <Button/> usage must link Page -> Button"
    );
    let _ = NodeKind::Function;
}
