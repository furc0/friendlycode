//! friendlycode-mcp: stdio MCP server binary.
//!
//! Opens the SAME fc.db the FriendlyCode desktop app uses (SQLite WAL keeps
//! the app and any number of MCP clients consistent), so Agent Talk threads
//! written here appear in the desktop UI within seconds and vice versa.
//!
//! Usage:
//!   friendlycode-mcp.exe [--db <path>] [--workspace <path>]
//!
//! Defaults: db = %APPDATA%\dev.friendlycode.app\fc.db (the desktop app's DB);
//! workspace = the path FriendlyCode opened last (last_workspace.txt), unless
//! --workspace overrides it.

use std::io::{BufRead, Write};

use fc_mcp::Server;

fn app_data_dir() -> Option<std::path::PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(std::path::Path::new(&appdata).join("dev.friendlycode.app"))
}

fn parse_args() -> (Option<std::path::PathBuf>, Option<String>) {
    let mut db = None;
    let mut workspace = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--db" => db = args.next().map(std::path::PathBuf::from),
            "--workspace" | "-w" => workspace = args.next(),
            "--help" | "-h" => {
                println!("friendlycode-mcp — FriendlyCode MCP server (stdio)");
                println!("  --db <path>          fc.db path (default: %APPDATA%\\dev.friendlycode.app\\fc.db)");
                println!("  --workspace <path>   workspace root (default: last opened in FriendlyCode)");
                std::process::exit(0);
            }
            other => eprintln!("friendlycode-mcp: ignoring unknown argument: {other}"),
        }
    }
    (db, workspace)
}

fn main() {
    let (db_opt, workspace_opt) = parse_args();

    let db_path = db_opt.unwrap_or_else(|| {
        app_data_dir()
            .map(|d| d.join("fc.db"))
            .unwrap_or_else(|| std::path::PathBuf::from("fc.db"))
    });

    // Open (and migrate) the shared index DB. WAL + busy_timeout are set by
    // fc-core's open_db / Server::new.
    let conn = match fc_core::storage::open_db(&db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("friendlycode-mcp: cannot open db {}: {e}", db_path.display());
            std::process::exit(1);
        }
    };

    // Resolve the workspace: explicit --workspace wins; otherwise reuse the
    // workspace FriendlyCode has open (workspaces table, most recently
    // updated) so agents automatically talk about the project the human sees.
    let (workspace_id, workspace_path) = if let Some(path) = workspace_opt {
        match fc_core::commands::open_workspace(&conn, &path) {
            Ok(info) => (Some(info.workspace_id), Some(info.root)),
            Err(e) => {
                eprintln!("friendlycode-mcp: cannot open workspace {path}: {e}");
                std::process::exit(1);
            }
        }
    } else {
        conn.query_row(
            "SELECT id, root_path FROM workspaces ORDER BY updated_at DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .ok()
        .map(|(id, root)| (Some(id), Some(root)))
        .unwrap_or((None, None))
    };

    if workspace_id.is_none() {
        eprintln!(
            "friendlycode-mcp: no workspace known (db: {}). \
             Open one in FriendlyCode or pass --workspace <path>.",
            db_path.display()
        );
    }
    eprintln!(
        "friendlycode-mcp: db={} workspace={:?}",
        db_path.display(),
        workspace_path
    );

    let server = Server::new(conn, workspace_id, workspace_path);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();

    // Line-delimited JSON-RPC: one message per line, responses flushed
    // immediately (latency matters for agent polling).
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break, // stdin closed -> client gone
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parsed: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let resp = serde_json::json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                let _ = writeln!(out, "{resp}");
                let _ = out.flush();
                continue;
            }
        };
        if let Some(resp) = server.handle(&parsed) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
}
