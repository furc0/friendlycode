//! Scratch probes for phase-2 round-2 review (does NOT touch project files).
//! S1: target file deleted -> unresolved ref reconstructed from dangling edge
//!     evidence -> target re-created IN ANOTHER FILE -> must resolve.
//! S2: TESTS and CALLS between the same node pair must be two distinct edges
//!     (no id collision).
//! S3: retry_unresolved must not touch refs of a re-parsed file (no dup refs).

use fc_core::commands;
use rusqlite::Connection;
use std::path::Path;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn setup(dir: &Path) -> (Connection, String) {
    let conn = fc_core::storage::open_db_memory().unwrap();
    let info = commands::open_workspace(&conn, dir.to_str().unwrap()).unwrap();
    (conn, info.workspace_id)
}

fn scan(conn: &Connection, dir: &Path) {
    commands::scan_workspace(conn, &dir.display().to_string(), "", |_| {}).unwrap();
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
}

fn main() {
    // ---------------- S1: target removed -> reconstructed -> reappears elsewhere
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "src/caller.rs", "pub fn call_it() { helper(); }");
        write(dir, "src/help1.rs", "pub fn helper() {}");
        let (conn, _ws) = setup(dir);
        scan(&conn, dir);
        let e1 = count(&conn, "SELECT COUNT(*) FROM edges WHERE edge_type='CALLS'");
        assert_eq!(e1, 1, "S1 baseline edge");

        // Delete the target file.
        std::fs::remove_file(dir.join("src/help1.rs")).unwrap();
        scan(&conn, dir);
        let dangling = count(&conn, "SELECT COUNT(*) FROM edges");
        let ur = count(&conn, "SELECT COUNT(*) FROM unresolved_refs");
        println!("S1 after delete: dangling_edges={dangling} unresolved_refs={ur}");
        assert_eq!(dangling, 0, "S1 dangling parser edges must be dropped");
        assert_eq!(ur, 1, "S1 pending ref must be reconstructed from evidence");
        let callee: String = conn
            .query_row("SELECT callee FROM unresolved_refs", [], |r| r.get(0))
            .unwrap();
        println!("S1 reconstructed callee = {callee:?}");

        // Recreate the same-named function in ANOTHER file (caller unchanged).
        write(dir, "src/help2.rs", "pub fn helper() {}");
        scan(&conn, dir);
        let e2 = count(&conn, "SELECT COUNT(*) FROM edges WHERE edge_type='CALLS'");
        let ur2 = count(&conn, "SELECT COUNT(*) FROM unresolved_refs");
        println!("S1 after reappear: edges={e2} unresolved={ur2}");
        assert_eq!(e2, 1, "S1 reconstructed ref must resolve to the new node");
        assert_eq!(ur2, 0, "S1 pending table must be drained");
        println!("S1 PASS");
    }

    // ---------------- S2: TESTS + CALLS same pair -> distinct ids
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "src/lib_.rs", "pub fn target() {}\npub fn user() { target(); }");
        write(dir, "tests/t.rs", "#[test]\nfn test_it() { target(); }");
        let (conn, _ws) = setup(dir);
        scan(&conn, dir);
        let rows: Vec<(String, String, String)> = conn
            .prepare(
                "SELECT e.id, e.edge_type, s.qualified_name FROM edges e
                 JOIN nodes s ON s.id=e.source_id JOIN nodes t ON t.id=e.target_id
                 WHERE t.qualified_name='target' ORDER BY e.edge_type",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (id, et, src) in &rows {
            println!("S2 edge {et} from {src} id={id}");
        }
        let ids: std::collections::HashSet<String> = rows.iter().map(|(i, ..)| i.clone()).collect();
        assert_eq!(ids.len(), rows.len(), "S2 edge ids must be distinct");
        assert!(
            rows.iter().any(|(_, t, _)| t == "CALLS"),
            "S2 CALLS edge exists"
        );
        println!("S2 PASS (rows={})", rows.len());
    }

    // ---------------- S3: re-parsed file must not duplicate unresolved refs
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "src/caller.rs", "pub fn call_it() { missing_fn(); }");
        let (conn, _ws) = setup(dir);
        scan(&conn, dir);
        let u1 = count(&conn, "SELECT COUNT(*) FROM unresolved_refs");
        // Edit caller (hash changes -> re-parse), missing_fn still missing.
        write(dir, "src/caller.rs", "pub fn call_it() { missing_fn(); let _ = 1; }");
        scan(&conn, dir);
        let u2 = count(&conn, "SELECT COUNT(*) FROM unresolved_refs");
        println!("S3 unresolved after run1={u1}, after re-parse={u2}");
        assert_eq!(u1, 1);
        assert_eq!(u2, 1, "S3 re-parse must replace, not accumulate, pending refs");
        println!("S3 PASS");
    }

    // ---------------- S4: delete -> restore -> DELETE AGAIN.
    // The edge recreated by retry_unresolved has NO evidence row
    // (resolve_and_link is called with evidence=None). The dangling-edge
    // reconstruction requires ee.file_id IS NOT NULL — so the second
    // deletion may lose the reference forever.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "src/caller.rs", "pub fn call_it() { helper(); }");
        write(dir, "src/help1.rs", "pub fn helper() {}");
        let (conn, _ws) = setup(dir);
        scan(&conn, dir);
        // cycle 1: delete -> ref reconstructed -> reappear in another file
        std::fs::remove_file(dir.join("src/help1.rs")).unwrap();
        scan(&conn, dir);
        write(dir, "src/help2.rs", "pub fn helper() {}");
        scan(&conn, dir);
        let ev: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM edge_evidence ee JOIN edges e ON e.id=ee.edge_id
                 WHERE e.edge_type='CALLS'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        println!("S4 evidence rows on retry-created edge = {ev}");
        // cycle 2: delete the target file again
        std::fs::remove_file(dir.join("src/help2.rs")).unwrap();
        scan(&conn, dir);
        let ur = count(&conn, "SELECT COUNT(*) FROM unresolved_refs");
        println!("S4 after 2nd delete: unresolved_refs={ur} (expected 1, bug if 0)");
        // restore once more and see whether the edge ever comes back
        write(dir, "src/help3.rs", "pub fn helper() {}");
        scan(&conn, dir);
        let e = count(&conn, "SELECT COUNT(*) FROM edges WHERE edge_type='CALLS'");
        println!("S4 after 2nd reappear: CALLS edges={e} (expected 1, bug if 0)");
        if e == 0 {
            println!("S4 REPRODUCED: reference lost after second delete/restore cycle");
        } else {
            println!("S4 PASS");
        }
    }

    // ---------------- S5: is_test_scope via starts_with without boundary:
    // test fn `check` is a prefix of sibling fn `checkpoint` -> refs from
    // checkpoint may be mislabeled as TESTS edges.
    {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(
            dir,
            "src/a.rs",
            "#[test]\nfn check() { helper(); }\npub fn checkpoint() { helper(); }\nfn helper() {}",
        );
        let (conn, _ws) = setup(dir);
        scan(&conn, dir);
        let rows: Vec<(String, String)> = conn
            .prepare(
                "SELECT e.edge_type, s.qualified_name FROM edges e
                 JOIN nodes s ON s.id=e.source_id JOIN nodes t ON t.id=e.target_id
                 WHERE t.qualified_name='helper' ORDER BY s.qualified_name",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (et, src) in &rows {
            println!("S5 edge {et} from {src}");
        }
        let bad = rows
            .iter()
            .any(|(et, src)| src == "checkpoint" && et == "TESTS");
        if bad {
            println!("S5 REPRODUCED: checkpoint mislabeled TESTS (starts_with prefix collision)");
        } else {
            println!("S5 not reproduced");
        }
    }

    println!("ALL SCRATCH PROBES DONE");
}
