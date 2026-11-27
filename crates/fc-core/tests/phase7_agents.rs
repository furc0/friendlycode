//! Phase 7 (contract v5): agent talk — threads where project agents and the
//! human ask each other questions about the codebase.
//!
//! Exit criteria:
//! (a) create thread with opening message, list it, open it with transcript;
//! (b) replies append in order and bump updated_at; validation rejects blank
//!     body/author, unknown thread, unknown node anchor, bad author_kind;
//! (c) unread badge counts messages newer than last_seen; opening clears it;
//! (d) state transitions open <-> resolved; bad state rejected;
//! (e) conversations survive a re-index (user data, migration 0006);
//! (f) deleting a thread removes its messages (FK cascade).

use std::path::Path;

use fc_core::commands;
use fc_core::storage;
use rusqlite::Connection;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

const PLAYER_TS: &str = r#"
export class Player {
  hp = 100;
  takeDamage(amount: number): void {
    this.hp -= amount;
  }
}

export function heal(target: Player, amount: number): void {
  target.hp += amount;
}
"#;

fn setup(dir: &Path) -> (Connection, String) {
    write(dir, "src/player.ts", PLAYER_TS);
    let conn = storage::open_db_memory().unwrap();
    let info = commands::open_workspace(&conn, dir.to_str().unwrap()).unwrap();
    // AST on: symbol nodes exist for node-anchor tests.
    commands::set_settings(
        &conn,
        fc_core::contract::AppSettings {
            contract_version: fc_core::CONTRACT_VERSION,
            ast_index: true,
            auto_refresh: false,
        },
    )
    .unwrap();
    commands::scan_workspace(&conn, dir.to_str().unwrap(), "", |_| {}).unwrap();
    (conn, info.workspace_id)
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
// (a) create + list + open
// ---------------------------------------------------------------------------

#[test]
fn thread_create_list_open() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());

    assert!(commands::list_agent_threads(&conn, &ws).unwrap().is_empty());

    let t = commands::create_agent_thread(
        &conn, &ws, "Who calls takeDamage?", "IndexerBot", Some("agent"), None,
        "I found 3 call sites of Player.takeDamage — which are tests?",
    )
    .unwrap();
    assert_eq!(t.author, "IndexerBot");
    assert_eq!(t.state, "open");
    assert_eq!(t.node_id, None);
    // The opening message is unread until the thread is opened.
    assert_eq!(t.unread, 1);

    let list = commands::list_agent_threads(&conn, &ws).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, t.id);
    assert_eq!(list[0].title, "Who calls takeDamage?");

    let (thread, msgs) = commands::get_agent_thread(&conn, &t.id).unwrap().unwrap();
    assert_eq!(thread.id, t.id);
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].author, "IndexerBot");
    assert_eq!(msgs[0].author_kind, "agent");
    assert!(msgs[0].body.contains("takeDamage"));

    // Opening marked it seen: unread is 0 now.
    let again = commands::get_agent_thread(&conn, &t.id).unwrap().unwrap();
    assert_eq!(again.0.unread, 0);

    // Unknown thread -> None, not an error.
    assert!(commands::get_agent_thread(&conn, "no-such-thread").unwrap().is_none());
}

// ---------------------------------------------------------------------------
// (b) replies + validation
// ---------------------------------------------------------------------------

#[test]
fn replies_and_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());

    let t = commands::create_agent_thread(
        &conn, &ws, "Q", "Bot1", None, None, "first question",
    )
    .unwrap();

    let m2 = commands::post_agent_message(&conn, &t.id, "Human", Some("human"), "let me check")
        .unwrap();
    assert_eq!(m2.author_kind, "human");
    let m3 = commands::post_agent_message(&conn, &t.id, "Bot2", Some("agent"), "answer here")
        .unwrap();

    let (_, msgs) = commands::get_agent_thread(&conn, &t.id).unwrap().unwrap();
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[1].id, m2.id);
    assert_eq!(msgs[2].id, m3.id);
    // Chronological order.
    assert!(msgs[0].created_at <= msgs[1].created_at && msgs[1].created_at <= msgs[2].created_at);

    // Validation.
    assert!(commands::post_agent_message(&conn, &t.id, "Bot", None, "   ").is_err());
    assert!(commands::post_agent_message(&conn, &t.id, " ", None, "hi").is_err());
    assert!(commands::post_agent_message(&conn, "ghost-thread", "Bot", None, "hi").is_err());
    assert!(commands::post_agent_message(&conn, &t.id, "Bot", Some("alien"), "hi").is_err());
    assert!(commands::create_agent_thread(&conn, &ws, "", "Bot", None, None, "hi").is_err());
    assert!(commands::create_agent_thread(&conn, &ws, "t", "Bot", None, None, " ").is_err());
    assert!(commands::create_agent_thread(&conn, "ghost-ws", "t", "Bot", None, None, "hi").is_err());
    assert!(commands::create_agent_thread(
        &conn, &ws, "t", "Bot", None, Some("ghost-node"), "hi"
    )
    .is_err());

    // Anchoring to a real node works and is stored.
    let nid = symbol_id(&conn, &ws, "Player.takeDamage");
    let anchored = commands::create_agent_thread(
        &conn, &ws, "About takeDamage", "Bot", Some("agent"), Some(&nid), "why two callers?",
    )
    .unwrap();
    assert_eq!(anchored.node_id.as_deref(), Some(nid.as_str()));
}

// ---------------------------------------------------------------------------
// (c) unread badge
// ---------------------------------------------------------------------------

#[test]
fn unread_badge_tracks_last_seen() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());

    let t = commands::create_agent_thread(&conn, &ws, "Q", "Bot1", None, None, "q")
        .unwrap();
    commands::get_agent_thread(&conn, &t.id).unwrap(); // seen
    assert_eq!(commands::list_agent_threads(&conn, &ws).unwrap()[0].unread, 0);

    // datetime('now') has second granularity: wait so new messages are
    // strictly newer than the watermark.
    std::thread::sleep(std::time::Duration::from_secs(1));
    // Two new messages from others -> unread 2.
    commands::post_agent_message(&conn, &t.id, "Bot2", None, "a1").unwrap();
    commands::post_agent_message(&conn, &t.id, "Human", Some("human"), "a2").unwrap();
    assert_eq!(commands::list_agent_threads(&conn, &ws).unwrap()[0].unread, 2);

    // Opening reports the unread count and clears it afterwards.
    let (thread, msgs) = commands::get_agent_thread(&conn, &t.id).unwrap().unwrap();
    assert_eq!(thread.unread, 2);
    assert_eq!(msgs.len(), 3);
    assert_eq!(commands::list_agent_threads(&conn, &ws).unwrap()[0].unread, 0);
}

// ---------------------------------------------------------------------------
// (d) state transitions
// ---------------------------------------------------------------------------

#[test]
fn thread_state_transitions() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());

    let t = commands::create_agent_thread(&conn, &ws, "Q", "Bot", None, None, "q").unwrap();
    let r = commands::set_agent_thread_state(&conn, &t.id, "resolved").unwrap();
    assert_eq!(r.state, "resolved");
    let back = commands::set_agent_thread_state(&conn, &t.id, "open").unwrap();
    assert_eq!(back.state, "open");
    assert!(commands::set_agent_thread_state(&conn, &t.id, "wontfix").is_err());
    assert!(commands::set_agent_thread_state(&conn, "ghost", "open").is_err());
}

// ---------------------------------------------------------------------------
// (e) conversations survive re-index
// ---------------------------------------------------------------------------

#[test]
fn threads_survive_reindex() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());
    let nid = symbol_id(&conn, &ws, "Player.takeDamage");

    let t = commands::create_agent_thread(
        &conn, &ws, "Anchor test", "Bot", None, Some(&nid), "question",
    )
    .unwrap();
    commands::post_agent_message(&conn, &t.id, "Human", Some("human"), "answer").unwrap();

    // Touch the file and rescan: nodes churn, conversation must not.
    write(tmp.path(), "src/player.ts", &PLAYER_TS.replace("100", "120"));
    commands::scan_workspace(&conn, tmp.path().to_str().unwrap(), "", |_| {}).unwrap();

    let list = commands::list_agent_threads(&conn, &ws).unwrap();
    assert_eq!(list.len(), 1);
    let (_, msgs) = commands::get_agent_thread(&conn, &t.id).unwrap().unwrap();
    assert_eq!(msgs.len(), 2);
}

// ---------------------------------------------------------------------------
// (f) delete cascades to messages
// ---------------------------------------------------------------------------

#[test]
fn delete_thread_cascades() {
    let tmp = tempfile::tempdir().unwrap();
    let (conn, ws) = setup(tmp.path());

    let t = commands::create_agent_thread(&conn, &ws, "Q", "Bot", None, None, "q").unwrap();
    commands::post_agent_message(&conn, &t.id, "Bot2", None, "a").unwrap();

    assert!(commands::delete_agent_thread(&conn, &t.id).unwrap());
    assert!(!commands::delete_agent_thread(&conn, &t.id).unwrap());
    let msgs: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(msgs, 0, "FK cascade must remove messages");
}
