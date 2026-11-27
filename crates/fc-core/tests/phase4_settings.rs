//! Phase 4 (contract v3): app settings + AST-index toggle.
//!
//! Covers the brief's exit criteria:
//! (a) default ast_index=false;
//! (b) scan with AST off -> only file nodes are current; symbols/edges from a
//!     previous AST scan become removed tombstones;
//! (c) turning AST back on -> the next scan reparses (files indexed with
//!     parser_version 'ast-off' are never skipped) and symbols/edges return;
//! (d) set/get roundtrip.

use std::path::Path;

use fc_core::commands;
use fc_core::contract::AppSettings;
use fc_core::contract::NodeKind;
use fc_core::index::AST_OFF_PARSER_VERSION;
use fc_core::storage;
use rusqlite::Connection;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const PLAYER_RS: &str = r#"
pub struct Player {
    pub hp: u32,
}

impl Player {
    pub fn take_damage(&mut self, amount: u32) {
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

fn fixture_ws(dir: &Path) {
    write(dir, "src/player.rs", PLAYER_RS);
    write(dir, "src/combat.rs", COMBAT_RS);
}

fn setup(dir: &Path) -> (Connection, String) {
    let conn = storage::open_db_memory().unwrap();
    let info = commands::open_workspace(&conn, dir.to_str().unwrap()).unwrap();
    (conn, info.workspace_id)
}

fn apply_settings(conn: &Connection, ast_index: bool, auto_refresh: bool) {
    commands::set_settings(
        conn,
        AppSettings {
            contract_version: fc_core::CONTRACT_VERSION,
            ast_index,
            auto_refresh,
        },
    )
    .unwrap();
}

fn current_nodes(conn: &Connection, ws: &str, kind: NodeKind) -> Vec<String> {
    let mut stmt = conn
        .prepare(
            "SELECT qualified_name FROM nodes WHERE workspace_id=?1 AND kind=?2
             AND lifecycle_state='current'",
        )
        .unwrap();
    let rows = stmt
        .query_map(rusqlite::params![ws, storage::kind_str_pub(kind)], |r| {
            r.get::<_, String>(0)
        })
        .unwrap();
    rows.map(|r| r.unwrap()).collect()
}

fn removed_symbol_count(conn: &Connection, ws: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM nodes WHERE workspace_id=?1 AND kind != 'file'
         AND lifecycle_state='removed'",
        [ws],
        |r| r.get(0),
    )
    .unwrap()
}

fn current_edges(conn: &Connection, ws: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM edges WHERE workspace_id=?1 AND fact_state='current'",
        [ws],
        |r| r.get(0),
    )
    .unwrap()
}

// ---------------------------------------------------------------------------
// (a) defaults
// ---------------------------------------------------------------------------

#[test]
fn settings_default_to_ast_off_auto_refresh_on() {
    let conn = storage::open_db_memory().unwrap();
    let s = commands::get_settings(&conn).unwrap();
    assert!(!s.ast_index, "AST indexing must default to OFF");
    assert!(s.auto_refresh, "auto refresh must default to ON");
    assert_eq!(s.contract_version, fc_core::CONTRACT_VERSION);
}

// ---------------------------------------------------------------------------
// (d) roundtrip
// ---------------------------------------------------------------------------

#[test]
fn settings_roundtrip_and_apply() {
    let conn = storage::open_db_memory().unwrap();

    let applied = commands::set_settings(
        &conn,
        AppSettings {
            contract_version: fc_core::CONTRACT_VERSION,
            ast_index: true,
            auto_refresh: false,
        },
    )
    .unwrap();
    assert!(applied.ast_index);
    assert!(!applied.auto_refresh);

    let read = commands::get_settings(&conn).unwrap();
    assert_eq!(read, applied);

    // Flip back: both keys are upserted, not appended.
    let back = commands::set_settings(&conn, AppSettings::default()).unwrap();
    assert!(!back.ast_index && back.auto_refresh);
    assert_eq!(commands::get_settings(&conn).unwrap(), back);

    // Values are stored as 'true'/'false' strings.
    let raw: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT key, value FROM app_settings ORDER BY key")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|x| x.unwrap())
            .collect()
    };
    assert_eq!(
        raw,
        vec![
            ("ast_index".to_string(), "false".to_string()),
            ("auto_refresh".to_string(), "true".to_string())
        ]
    );
}

// ---------------------------------------------------------------------------
// (b) scan with AST off: only file nodes
// ---------------------------------------------------------------------------

#[test]
fn scan_with_ast_off_keeps_only_file_nodes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);
    // Default settings: ast_index=false — no set_settings call needed.
    assert!(!commands::get_settings(&conn).unwrap().ast_index);

    let report = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(report.indexed, 0, "no parsing when AST is off: {report:?}");
    assert_eq!(report.edges, 0);

    let files = current_nodes(&conn, &ws, NodeKind::File);
    assert_eq!(files.len(), 2, "both file nodes exist: {files:?}");
    let syms = current_nodes(&conn, &ws, NodeKind::Function)
        .into_iter()
        .chain(current_nodes(&conn, &ws, NodeKind::Method))
        .chain(current_nodes(&conn, &ws, NodeKind::Class))
        .collect::<Vec<_>>();
    assert!(syms.is_empty(), "no symbol nodes when AST is off: {syms:?}");
    assert_eq!(current_edges(&conn, &ws), 0, "no edges when AST is off");

    // Files are marked indexed with the sentinel parser version.
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM file_index_state WHERE parser_version = ?1",
            [AST_OFF_PARSER_VERSION],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2, "both files recorded with ast-off parser version");

    // Idempotence: a second AST-off scan skips everything (no rewrites).
    let r2 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r2.indexed, 0);
    assert_eq!(r2.skipped, 2, "unchanged files are skipped: {r2:?}");
}

#[test]
fn ast_off_tombstones_symbols_from_previous_ast_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    // 1) AST ON: full symbol graph.
    apply_settings(&conn, true, true);
    let r1 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r1.indexed, 2, "both files parsed: {r1:?}");
    assert!(r1.edges > 0, "calls edge expected: {r1:?}");
    assert!(!current_nodes(&conn, &ws, NodeKind::Method).is_empty());
    let edges_on = current_edges(&conn, &ws);
    assert!(edges_on > 0);

    // 2) AST OFF: symbols + edges must become removed, files stay current.
    apply_settings(&conn, false, true);
    let r2 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r2.indexed, 0, "no parsing after turning AST off: {r2:?}");

    let syms = current_nodes(&conn, &ws, NodeKind::Method)
        .into_iter()
        .chain(current_nodes(&conn, &ws, NodeKind::Class))
        .collect::<Vec<_>>();
    assert!(syms.is_empty(), "symbols must not be current: {syms:?}");
    assert!(
        removed_symbol_count(&conn, &ws) > 0,
        "previous symbols are tombstoned (removed), not erased"
    );
    assert_eq!(current_edges(&conn, &ws), 0, "parser edges are gone");
    let files = current_nodes(&conn, &ws, NodeKind::File);
    assert_eq!(files.len(), 2, "file nodes remain current: {files:?}");
}

// ---------------------------------------------------------------------------
// (c) AST back on: forced reparse restores symbols and edges
// ---------------------------------------------------------------------------

#[test]
fn ast_on_after_off_forces_reparse_and_restores_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    // AST off first: files indexed with parser_version 'ast-off'.
    let r0 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r0.skipped, 2, "files maintained without parsing: {r0:?}");

    // Turn AST on: skip logic must NOT skip ast-off files (parser mismatch).
    apply_settings(&conn, true, true);
    let r1 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(
        r1.indexed, 2,
        "ast-off files must reparse when AST is enabled: {r1:?}"
    );
    assert_eq!(r1.skipped, 0);

    // Symbols and edges are back.
    assert!(current_nodes(&conn, &ws, NodeKind::Method).contains(&"Player::take_damage".into()));
    assert!(current_edges(&conn, &ws) > 0, "calls edge restored");

    // And with AST still on, a third scan is a pure skip again.
    let r2 = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r2.indexed, 0);
    assert_eq!(r2.skipped, 2, "same hash + same parser => skip: {r2:?}");
}

#[test]
fn ast_off_then_on_survives_file_edits_between_switches() {
    // Edit while AST off, then enable AST: the file changed AND its parser
    // version mismatches — it must reparse exactly once.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture_ws(dir);
    let (conn, ws) = setup(dir);

    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    write(dir, "src/player.rs", &PLAYER_RS.replace("hp", "health_points"));

    apply_settings(&conn, true, true);
    let r = commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    assert_eq!(r.indexed, 2, "edited + ast-off files reparse: {r:?}");
    assert!(current_nodes(&conn, &ws, NodeKind::Method).contains(&"Player::take_damage".into()));
    // The edited struct name still resolves (call edge exists).
    assert!(current_edges(&conn, &ws) > 0);
}

// ---------------------------------------------------------------------------
// schema/migration sanity
// ---------------------------------------------------------------------------

#[test]
fn settings_survive_reopen_of_same_db() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("fc.db");
    {
        let conn = storage::open_db(&db).unwrap();
        assert_eq!(
            storage::schema_version(&conn).unwrap(),
            storage::SCHEMA_VERSION,
            "migrations applied up to the latest schema"
        );
        apply_settings(&conn, true, false);
    }
    let conn = storage::open_db(&db).unwrap();
    let s = commands::get_settings(&conn).unwrap();
    assert!(s.ast_index);
    assert!(!s.auto_refresh);
}
