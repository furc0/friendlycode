//! Phase 6 (contract v4): user notes attached to graph nodes.
//!
//! Exit criteria:
//! (a) create/update/read/delete roundtrip via commands (one note per node);
//! (b) blank body deletes the note; unknown node id is rejected;
//! (c) get_node_detail carries the note of the node;
//! (d) notes are user data: a rescan never touches them;
//! (e) notes survive reopening the same DB file.

use std::path::Path;

use fc_core::commands;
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

fn setup(dir: &Path) -> (Connection, String) {
    write(dir, "src/player.rs", PLAYER_RS);
    let conn = storage::open_db_memory().unwrap();
    let info = commands::open_workspace(&conn, dir.to_str().unwrap()).unwrap();
    // Default settings (AST off) still maintain file nodes.
    commands::scan_workspace(&conn, dir.to_str().unwrap(), "", |_| {}).unwrap();
    (conn, info.workspace_id)
}

/// Index a node id for the fixture: file node after a scan.
fn file_node_id(conn: &Connection, ws: &str) -> String {
    conn.query_row(
        "SELECT id FROM nodes WHERE workspace_id=?1 AND kind='file' AND lifecycle_state='current'",
        [ws],
        |r| r.get(0),
    )
    .unwrap()
}

fn symbol_id(conn: &Connection, ws: &str, qname: &str) -> String {
    conn.query_row(
        "SELECT id FROM nodes WHERE workspace_id=?1 AND qualified_name=?2 AND lifecycle_state='current'",
        [ws, qname],
        |r| r.get(0),
    )
    .unwrap()
}

// ---------------------------------------------------------------------------
// (a) roundtrip
// ---------------------------------------------------------------------------

#[test]
fn note_crud_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());
    let id = file_node_id(&conn, &ws);

    // No note initially.
    assert_eq!(commands::get_node_note(&conn, &id).unwrap(), None);

    // Create.
    let n1 = commands::set_node_note(&conn, &id, "first note").unwrap().unwrap();
    assert_eq!(n1.node_id, id);
    assert_eq!(n1.body, "first note");
    assert_eq!(n1.created_at, n1.updated_at);

    // Update in place — one note per node, created_at preserved.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let n2 = commands::set_node_note(&conn, &id, "second note").unwrap().unwrap();
    assert_eq!(n2.body, "second note");
    assert_eq!(n2.created_at, n1.created_at, "created_at must not change");
    assert!(n2.updated_at >= n1.updated_at);
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM node_notes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1, "still exactly one row");

    // Delete.
    assert!(commands::delete_node_note(&conn, &id).unwrap());
    assert_eq!(commands::get_node_note(&conn, &id).unwrap(), None);
    // Deleting an absent note is not an error.
    assert!(!commands::delete_node_note(&conn, &id).unwrap());
}

// ---------------------------------------------------------------------------
// (b) blank body deletes; unknown node rejected
// ---------------------------------------------------------------------------

#[test]
fn blank_body_deletes_and_unknown_node_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());
    let id = file_node_id(&conn, &ws);

    commands::set_node_note(&conn, &id, "keep me").unwrap();
    // Whitespace-only body == delete.
    let r = commands::set_node_note(&conn, &id, "   \n ").unwrap();
    assert!(r.is_none(), "blank body must remove the note");
    assert_eq!(commands::get_node_note(&conn, &id).unwrap(), None);

    // Notes may only attach to real nodes (no UI-invented ids).
    let err = commands::set_node_note(&conn, "no-such-node", "orphan").unwrap_err();
    assert!(format!("{err:?}").contains("no-such-node"), "err: {err}");
}

// ---------------------------------------------------------------------------
// (c) note appears in node detail
// ---------------------------------------------------------------------------

#[test]
fn node_detail_carries_note() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (conn, ws) = setup(dir);
    // Symbols require an AST scan.
    commands::set_settings(
        &conn,
        fc_core::contract::AppSettings {
            contract_version: fc_core::CONTRACT_VERSION,
            ast_index: true,
            auto_refresh: false,
        },
    )
    .unwrap();
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    commands::set_node_note(&conn, &file_node_id(&conn, &ws), "x").unwrap();
    let root = dir.to_str().unwrap();

    let id = symbol_id(&conn, &ws, "Player::take_damage");
    // No note yet.
    let d = commands::get_node_detail(&conn, root, &id, 20).unwrap();
    assert_eq!(d.note, None);

    commands::set_node_note(&conn, &id, "danger: mutates hp").unwrap();
    let d = commands::get_node_detail(&conn, root, &id, 20).unwrap();
    assert_eq!(d.note.unwrap().body, "danger: mutates hp");
}

// ---------------------------------------------------------------------------
// (d) rescan never touches notes
// ---------------------------------------------------------------------------

#[test]
fn rescan_preserves_notes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (conn, ws) = setup(dir);

    // Enable AST so symbols exist, then scan + note a symbol.
    commands::set_settings(
        &conn,
        fc_core::contract::AppSettings {
            contract_version: fc_core::CONTRACT_VERSION,
            ast_index: true,
            auto_refresh: false,
        },
    )
    .unwrap();
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();
    let sid = symbol_id(&conn, &ws, "Player::take_damage");
    commands::set_node_note(&conn, &sid, "survive the rescan").unwrap();

    // Edit the file and rescan: the node row is rewritten, the note stays.
    write(dir, "src/player.rs", &PLAYER_RS.replace("hp", "health"));
    commands::scan_workspace(&conn, &dir.display().to_string(), "", |_| {}).unwrap();

    let sid2 = symbol_id(&conn, &ws, "Player::take_damage");
    assert_eq!(sid, sid2, "identity is stable across rescan");
    let note = commands::get_node_note(&conn, &sid2)
        .unwrap()
        .expect("note must survive a rescan");
    assert_eq!(note.body, "survive the rescan");
}

// ---------------------------------------------------------------------------
// (e) persistence across reopen
// ---------------------------------------------------------------------------

#[test]
fn notes_survive_db_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("fc.db");
    write(tmp.path(), "src/player.rs", PLAYER_RS);
    let id;
    {
        let conn = storage::open_db(&db).unwrap();
        assert_eq!(
            storage::schema_version(&conn).unwrap(),
            storage::SCHEMA_VERSION,
            "latest migration applied"
        );
        let info = commands::open_workspace(&conn, tmp.path().to_str().unwrap()).unwrap();
        commands::scan_workspace(&conn, tmp.path().to_str().unwrap(), "", |_| {}).unwrap();
        id = file_node_id(&conn, &info.workspace_id);
        commands::set_node_note(&conn, &id, "persisted").unwrap();
    }
    let conn = storage::open_db(&db).unwrap();
    let note = commands::get_node_note(&conn, &id).unwrap().expect("note after reopen");
    assert_eq!(note.body, "persisted");
}
