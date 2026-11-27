//! Phase 9 (contract v7): agent requests — ask before you touch.
//! A request mirrors into an Agent Talk thread; its verdict is BINDING:
//! pending/deny/wait verdicts block fc_agent_claim server-side, allow and
//! expired waits unblock it.

use fc_core::commands;
use fc_core::storage::{self, NewWorkspace};

const WS: &str = "ws-req";

fn conn() -> rusqlite::Connection {
    let conn = storage::open_db_memory().unwrap();
    storage::upsert_workspace(
        &conn,
        &NewWorkspace {
            id: WS.into(),
            key: "/req".into(),
            root_path: "C:/req".into(),
            name: "req".into(),
        },
    )
    .unwrap();
    conn
}

#[test]
fn ask_creates_pending_request_and_thread() {
    let conn = conn();
    let r = commands::agent_ask(
        &conn, WS, "Bob", Some("Alice"), "refactor collision", Some("src/player.gd"), Some("bug #12"),
    )
    .unwrap();
    assert_eq!(r.state, "pending");
    assert_eq!(r.from_agent, "Bob");
    assert_eq!(r.to_agent.as_deref(), Some("Alice"));
    assert_eq!(r.path.as_deref(), Some("src/player.gd"));
    assert!(r.thread_id.is_some(), "request must mirror into a talk thread");

    // The thread carries the negotiation for the human.
    let (thread, msgs) = commands::get_agent_thread(&conn, r.thread_id.as_ref().unwrap())
        .unwrap()
        .expect("mirrored thread must exist");
    assert!(thread.title.contains("Bob"));
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].body.contains("refactor collision"));

    // Asking heartbeats presence as 'asking'.
    let p = commands::presence_list(&conn, WS).unwrap();
    let bob = p.iter().find(|a| a.agent == "Bob").unwrap();
    assert_eq!(bob.status, "asking");
}

#[test]
fn pending_request_blocks_claim() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(!c.granted, "pending request must block the claim");
    let b = c.blocked_by.expect("blocked_by must name the request");
    assert_eq!(b.id, r.id);
    assert!(c.reason.unwrap().contains("pending"));
}

#[test]
fn deny_verdict_blocks_forever() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    let a = commands::agent_answer(&conn, &r.id, "Alice", "deny", None, None, None).unwrap();
    assert_eq!(a.state, "answered");
    assert_eq!(a.verdict.as_deref(), Some("deny"));

    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(!c.granted, "deny must keep blocking");
    assert!(c.reason.unwrap().to_uppercase().contains("DENIED"));

    // Verdict is mirrored into the thread.
    let (_, msgs) = commands::get_agent_thread(&conn, &r.thread_id.unwrap())
        .unwrap()
        .expect("mirrored thread must exist");
    assert!(msgs.iter().any(|m| m.author == "Alice" && m.body.contains("Отклоняю")));
}

#[test]
fn allow_verdict_unblocks_and_claim_works() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    commands::agent_answer(&conn, &r.id, "Alice", "allow", None, None, None).unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(c.granted, "allow must unblock the claim");
    assert!(c.reason.unwrap().contains("Allowed by Alice"));
}

#[test]
fn allow_with_limits_surfaces_limits_in_reason() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    commands::agent_answer(
        &conn, &r.id, "Alice", "allow_with_limits",
        Some("не трогай класс CollisionShape"), None, None,
    )
    .unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(c.granted);
    let reason = c.reason.unwrap();
    assert!(reason.contains("LIMITS"), "reason must flag limits: {reason}");
    assert!(reason.contains("CollisionShape"));
}

#[test]
fn wait_until_future_blocks_past_passes() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    // Gate in the future -> blocked.
    commands::agent_answer(
        &conn, &r.id, "Alice", "wait_until", None, Some("2999-01-01 00:00:00"), None,
    )
    .unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(!c.granted, "future wait_until must block");

    // Gate in the past -> unblocked.
    let r2 = commands::agent_ask(&conn, WS, "Carl", Some("Alice"), "edit hud", Some("src/hud.gd"), None)
        .unwrap();
    commands::agent_answer(
        &conn, &r2.id, "Alice", "wait_until", None, Some("2000-01-01 00:00:00"), None,
    )
    .unwrap();
    let c2 = commands::agent_claim(&conn, WS, "Carl", "src/hud.gd", None, None).unwrap();
    assert!(c2.granted, "expired wait_until must unblock");
}

#[test]
fn wait_until_done_blocks_until_fulfilled() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    commands::agent_answer(
        &conn, &r.id, "Alice", "wait_until_done", None, None, Some("миграция 0008"),
    )
    .unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(!c.granted, "wait_until_done must block");

    // Only the answerer may fulfill.
    assert!(commands::request_fulfill(&conn, &r.id, "Bob").is_err());
    let f = commands::request_fulfill(&conn, &r.id, "Alice").unwrap();
    assert_eq!(f.state, "fulfilled");

    let c2 = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(c2.granted, "fulfill must unblock");
}

#[test]
fn reask_after_deny_then_allow_unblocks() {
    let conn = conn();
    let r1 = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    commands::agent_answer(&conn, &r1.id, "Alice", "deny", None, None, None).unwrap();
    assert!(!commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap().granted);

    // Bob re-asks; Alice allows. The NEWEST answered verdict decides — the old
    // deny must not keep blocking.
    let r2 = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player v2", Some("src/player.gd"), None)
        .unwrap();
    commands::agent_answer(&conn, &r2.id, "Alice", "allow", None, None, None).unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(c.granted, "newest allow must override the older deny: {:?}", c.reason);
}

#[test]
fn pending_request_beats_older_allow() {
    let conn = conn();
    let r1 = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "v1", Some("src/player.gd"), None).unwrap();
    commands::agent_answer(&conn, &r1.id, "Alice", "allow", None, None, None).unwrap();
    // A fresh pending request on the same path blocks again.
    commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "v2", Some("src/player.gd"), None).unwrap();
    assert!(!commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap().granted);
}

#[test]
fn withdraw_unblocks_and_wrong_verdict_rejected() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    // Bad verdict rejected.
    assert!(commands::agent_answer(&conn, &r.id, "Alice", "maybe", None, None, None).is_err());
    // allow_with_limits without limits text rejected.
    assert!(commands::agent_answer(&conn, &r.id, "Alice", "allow_with_limits", None, None, None).is_err());
    // Only the asker may withdraw.
    assert!(commands::request_withdraw(&conn, &r.id, "Alice").is_err());
    let w = commands::request_withdraw(&conn, &r.id, "Bob").unwrap();
    assert_eq!(w.state, "withdrawn");
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(c.granted, "withdrawn request must not block");
}

#[test]
fn double_answer_rejected() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    commands::agent_answer(&conn, &r.id, "Alice", "allow", None, None, None).unwrap();
    assert!(commands::agent_answer(&conn, &r.id, "Alice", "deny", None, None, None).is_err());
}

#[test]
fn list_requests_filters_live_and_by_agent() {
    let conn = conn();
    let r1 = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "one", Some("a.gd"), None).unwrap();
    commands::agent_ask(&conn, WS, "Carl", Some("Dora"), "two", Some("b.gd"), None).unwrap();
    commands::agent_answer(&conn, &r1.id, "Alice", "allow", None, None, None).unwrap();

    let live = commands::request_list(&conn, WS, None, false).unwrap();
    assert_eq!(live.len(), 2, "pending + answered are live");
    let for_alice = commands::request_list(&conn, WS, Some("Alice"), false).unwrap();
    assert_eq!(for_alice.len(), 1);
    assert_eq!(for_alice[0].id, r1.id);
    // Pending sorts before answered.
    assert_eq!(live[0].state, "pending");
}

#[test]
fn request_without_path_does_not_block_any_claim() {
    let conn = conn();
    let r = commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "общая задача рефакторинга", None, None)
        .unwrap();
    assert!(r.path.is_none());
    let c = commands::agent_claim(&conn, WS, "Bob", "src/anything.gd", None, None).unwrap();
    assert!(c.granted, "task-only request must not block file claims");
}

#[test]
fn claim_conflict_still_wins_over_request() {
    let conn = conn();
    // Alice holds the file; Bob asks AND tries to claim -> conflict names Alice.
    commands::agent_claim(&conn, WS, "Alice", "src/player.gd", Some("busy"), None).unwrap();
    commands::agent_ask(&conn, WS, "Bob", Some("Alice"), "edit player", Some("src/player.gd"), None)
        .unwrap();
    let c = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(!c.granted);
    assert!(c.conflict.is_some(), "holder conflict takes priority");
    assert!(c.blocked_by.is_none());
}
