//! Phase 8 (contract v6): agent presence — heartbeat, file claims,
//! conflicts, TTL expiry, release. Presence is what makes agents visible on
//! the map even when they never opened it: heartbeat + claims alone show
//! "who is editing what".

use fc_core::commands;
use fc_core::contract::PRESENCE_TTL_SECS;
use fc_core::storage::{self, NewWorkspace};

const WS: &str = "ws-pres";

fn conn() -> rusqlite::Connection {
    let conn = storage::open_db_memory().unwrap();
    storage::upsert_workspace(
        &conn,
        &NewWorkspace {
            id: WS.into(),
            key: "/pres".into(),
            root_path: "C:/pres".into(),
            name: "pres".into(),
        },
    )
    .unwrap();
    conn
}

#[test]
fn heartbeat_registers_online_agent() {
    let conn = conn();
    let p = commands::agent_hello(&conn, WS, "IndexerBot", Some("indexer"), None, None, None, None).unwrap();
    assert_eq!(p.agent, "IndexerBot");
    assert_eq!(p.role.as_deref(), Some("indexer"));
    assert_eq!(p.status, "idle");
    assert!(p.online);
    assert!(p.claims.is_empty());

    // Second heartbeat with a new status refreshes, not duplicates.
    let p2 = commands::agent_hello(&conn, WS, "IndexerBot", None, Some("asking"), None, None, None).unwrap();
    assert_eq!(p2.status, "asking");
    // Role survives when not re-sent (COALESCE).
    assert_eq!(p2.role.as_deref(), Some("indexer"));
    let snap = commands::presence_list(&conn, WS).unwrap();
    assert_eq!(snap.len(), 1);
}

#[test]
fn claim_grants_then_conflicts_with_holder_name() {
    let conn = conn();
    let a = commands::agent_claim(&conn, WS, "Alice", "src/player.gd", Some("fix collision"), None)
        .unwrap();
    assert!(a.granted);
    assert_eq!(a.claim.path, "src/player.gd");
    assert!(a.claim.active);
    assert!(a.conflict.is_none());

    // Bob claims the same file -> conflict naming Alice and her note.
    let b = commands::agent_claim(&conn, WS, "Bob", "src/player.gd", None, None).unwrap();
    assert!(!b.granted);
    let c = b.conflict.expect("conflict must name the holder");
    assert_eq!(c.agent, "Alice");
    assert_eq!(c.note.as_deref(), Some("fix collision"));

    // Re-claim by the holder renews (granted), not conflicts.
    let again = commands::agent_claim(&conn, WS, "Alice", "src/player.gd", None, None).unwrap();
    assert!(again.granted);
}

#[test]
fn claim_paths_are_normalized() {
    let conn = conn();
    commands::agent_claim(&conn, WS, "Alice", ".\\Src\\Player.GD", None, None).unwrap();
    // Same file, different spelling -> still a conflict for Bob.
    let b = commands::agent_claim(&conn, WS, "Bob", "./src/player.gd", None, None).unwrap();
    assert!(!b.granted);
    assert_eq!(b.conflict.unwrap().agent, "Alice");
}

#[test]
fn claim_heartbeats_presence_as_editing() {
    // The key product rule: an agent that never said hello and never opened
    // the map still shows up as online+editing purely from its claim.
    let conn = conn();
    commands::agent_claim(&conn, WS, "SilentBot", "src/main.gd", None, None).unwrap();
    let snap = commands::presence_list(&conn, WS).unwrap();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].agent, "SilentBot");
    assert!(snap[0].online);
    assert_eq!(snap[0].status, "editing");
    assert_eq!(snap[0].claims.len(), 1);
    assert_eq!(snap[0].claims[0].path, "src/main.gd");
}

#[test]
fn release_frees_the_file_for_others() {
    let conn = conn();
    commands::agent_claim(&conn, WS, "Alice", "src/a.gd", None, None).unwrap();
    // Bob cannot release Alice's claim.
    assert!(!commands::agent_release(&conn, WS, "Bob", "src/a.gd").unwrap());
    assert!(commands::agent_release(&conn, WS, "Alice", "src/a.gd").unwrap());
    let b = commands::agent_claim(&conn, WS, "Bob", "src/a.gd", None, None).unwrap();
    assert!(b.granted, "released file must be claimable");
}

#[test]
fn expired_claim_can_be_taken_over() {
    let conn = conn();
    commands::agent_claim(&conn, WS, "Crashed", "src/b.gd", None, Some(1)).unwrap();
    // Expire it manually (simulate time passing beyond the 1s TTL).
    conn.execute(
        "UPDATE agent_claims SET expires_at = datetime('now','-10 seconds') WHERE agent='Crashed'",
        [],
    )
    .unwrap();
    let b = commands::agent_claim(&conn, WS, "Bob", "src/b.gd", None, None).unwrap();
    assert!(b.granted, "expired claim must not block");
    // The stale row was replaced by Bob's claim.
    let claims = storage::agent_claims(&conn, WS, None).unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].agent, "Bob");
}

#[test]
fn stale_heartbeat_goes_offline() {
    let conn = conn();
    commands::agent_hello(&conn, WS, "Ghost", None, None, None, None, None).unwrap();
    // Age the heartbeat beyond the presence TTL.
    conn.execute(
        &format!(
            "UPDATE agent_presence SET last_seen_at = datetime('now','-{ttl} seconds')",
            ttl = PRESENCE_TTL_SECS + 10
        ),
        [],
    )
    .unwrap();
    let snap = commands::presence_list(&conn, WS).unwrap();
    assert_eq!(snap.len(), 1, "row is kept for history");
    assert!(!snap[0].online, "stale heartbeat = offline");
}

#[test]
fn new_claim_replaces_agents_previous_one() {
    let conn = conn();
    commands::agent_claim(&conn, WS, "Alice", "src/one.gd", None, None).unwrap();
    commands::agent_claim(&conn, WS, "Alice", "src/two.gd", None, None).unwrap();
    let claims = storage::agent_claims(&conn, WS, Some("Alice")).unwrap();
    assert_eq!(claims.len(), 1, "one active claim per agent");
    assert_eq!(claims[0].path, "src/two.gd");
}

#[test]
fn unknown_workspace_and_bad_status_rejected() {
    let conn = conn();
    assert!(commands::agent_hello(&conn, "nope", "X", None, None, None, None, None).is_err());
    assert!(commands::agent_hello(&conn, WS, "X", None, Some("sleeping"), None, None, None).is_err());
    assert!(commands::agent_claim(&conn, WS, "X", "   ", None, None).is_err());
}

#[test]
fn remove_presence_forgets_agent() {
    let conn = conn();
    commands::agent_claim(&conn, WS, "Alice", "src/c.gd", None, None).unwrap();
    assert!(storage::remove_presence(&conn, WS, "Alice").unwrap());
    assert!(commands::presence_list(&conn, WS).unwrap().is_empty());
    assert!(storage::agent_claims(&conn, WS, None).unwrap().is_empty());
}

#[test]
fn presence_tables_migrated() {
    let conn = storage::open_db_memory().unwrap();
    assert_eq!(storage::schema_version(&conn).unwrap(), storage::SCHEMA_VERSION);
    assert_eq!(storage::SCHEMA_VERSION, 10);
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_activity", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_presence", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_claims", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_requests", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}
