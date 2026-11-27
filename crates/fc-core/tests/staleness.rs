//! Staleness detection (migration 0005): the index must admit it is out of
//! date instead of silently lying. Covers:
//! (a) right after a scan the report is clean;
//! (b) an edited file (size moved) is reported as `changed`;
//! (c) a rewritten-but-identical file (mtime moved, hash matches) is
//!     `touched`, not `changed`, and refreshes the recorded mtime;
//! (d) a deleted file is `removed`, a new file is `new_files`;
//! (e) after a re-scan the report is clean again.

use std::path::Path;

use fc_core::commands;
use fc_core::storage;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn scan(conn: &rusqlite::Connection, dir: &Path) {
    commands::scan_workspace(conn, dir.to_str().unwrap(), "", |_| {}).unwrap();
}

#[test]
fn staleness_probe_tracks_disk_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/a.rs", "fn a() {}\n");
    write(root, "src/b.rs", "fn b() { a(); }\n");

    let conn = storage::open_db_memory().unwrap();
    commands::open_workspace(&conn, root.to_str().unwrap()).unwrap();
    scan(&conn, root);

    // (a) fresh scan: nothing stale.
    let r = commands::check_staleness(&conn, root.to_str().unwrap()).unwrap();
    assert_eq!(r.indexed_total, 2, "two files indexed");
    assert_eq!((r.changed, r.removed, r.new_files, r.touched), (0, 0, 0, 0));

    // (b) edit changes size -> hash check -> changed.
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(root, "src/a.rs", "fn a() {}\nfn a_extra() {}\n");
    let r = commands::check_staleness(&conn, root.to_str().unwrap()).unwrap();
    assert_eq!(r.changed, 1, "edited file is changed");
    assert_eq!(r.removed, 0);
    assert_eq!(r.new_files, 0);

    // (c) rewrite identical content: mtime moves, hash matches -> touched.
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(root, "src/b.rs", "fn b() { a(); }\n");
    let r = commands::check_staleness(&conn, root.to_str().unwrap()).unwrap();
    assert_eq!(r.changed, 1, "touched file must not count as changed");
    assert_eq!(r.touched, 1, "identical rewrite is touched");
    // The touched mtime was refreshed: a second probe sees it as unchanged.
    let r2 = commands::check_staleness(&conn, root.to_str().unwrap()).unwrap();
    assert_eq!(r2.touched, 0, "refreshed mtime makes the next probe clean");

    // (d) delete + add.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::remove_file(root.join("src/b.rs")).unwrap();
    write(root, "src/c.rs", "fn c() {}\n");
    let r = commands::check_staleness(&conn, root.to_str().unwrap()).unwrap();
    assert_eq!(r.removed, 1, "deleted file is removed");
    assert_eq!(r.new_files, 1, "unseen file is new_files");

    // (e) re-scan reconciles everything.
    scan(&conn, root);
    let r = commands::check_staleness(&conn, root.to_str().unwrap()).unwrap();
    assert_eq!(r.indexed_total, 2, "b removed, c added");
    assert_eq!(
        (r.changed, r.removed, r.new_files, r.touched),
        (0, 0, 0, 0),
        "clean after re-scan"
    );
}

#[test]
fn staleness_on_empty_workspace_is_clean() {
    let dir = tempfile::tempdir().unwrap();
    let conn = storage::open_db_memory().unwrap();
    commands::open_workspace(&conn, dir.path().to_str().unwrap()).unwrap();
    let r = commands::check_staleness(&conn, dir.path().to_str().unwrap()).unwrap();
    assert_eq!(r.indexed_total, 0);
    assert_eq!((r.changed, r.removed, r.new_files, r.touched), (0, 0, 0, 0));
}
