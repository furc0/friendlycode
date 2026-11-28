//! friendlycode-mcp: MCP server binary (stdio and Streamable HTTP).
//!
//! Opens the SAME fc.db the FriendlyCode desktop app uses (SQLite WAL keeps
//! the app and any number of MCP clients consistent), so Agent Talk threads
//! written here appear in the desktop UI within seconds and vice versa.
//!
//! Usage:
//!   friendlycode-mcp.exe [--db <path>] [--workspace <path>]
//!   friendlycode-mcp.exe --http <IP:PORT> [--key <secret>] [--discover <name>]
//!
//! Defaults: db = %APPDATA%\dev.friendlycode.app\fc.db (the desktop app's DB);
//! workspace = the path FriendlyCode opened last (last_workspace.txt), unless
//! --workspace overrides it. Without --http the binary speaks line-delimited
//! JSON-RPC on stdin/stdout (classic MCP stdio transport).

use std::io::{BufRead, Write};
use std::net::{TcpListener, ToSocketAddrs};
use std::sync::{Arc, Mutex};

use fc_mcp::Server;

fn app_data_dir() -> Option<std::path::PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(std::path::Path::new(&appdata).join("dev.friendlycode.app"))
}

/// Parsed CLI options.
struct Opt {
    db: Option<std::path::PathBuf>,
    workspace: Option<String>,
    http: Option<String>,
    key: Option<String>,
    discover: Option<String>,
}

fn parse_args() -> Opt {
    let mut o = Opt { db: None, workspace: None, http: None, key: None, discover: None };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--db" => o.db = args.next().map(std::path::PathBuf::from),
            "--workspace" | "-w" => o.workspace = args.next(),
            "--http" => o.http = args.next(),
            "--key" => o.key = args.next(),
            "--discover" => o.discover = args.next(),
            "--help" | "-h" => {
                println!("friendlycode-mcp — FriendlyCode MCP server (stdio / Streamable HTTP)");
                println!("  --db <path>            fc.db path (default: %APPDATA%\\dev.friendlycode.app\\fc.db)");
                println!("  --workspace <path>     workspace root (default: last opened in FriendlyCode)");
                println!("  --http <IP:PORT>       serve MCP over Streamable HTTP instead of stdio");
                println!("  --key <secret>         require Authorization: Bearer <secret> on POST /mcp");
                println!("  --discover <name>      answer UDP :41770 FCSHARE-PING with this project name");
                std::process::exit(0);
            }
            other => eprintln!("friendlycode-mcp: ignoring unknown argument: {other}"),
        }
    }
    o
}

/// Open the shared DB and resolve the workspace — shared by stdio and HTTP.
fn open_server(db_opt: Option<std::path::PathBuf>, workspace_opt: Option<String>) -> Server {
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

    Server::new(conn, workspace_id, workspace_path)
}

/// stdio transport: line-delimited JSON-RPC on stdin/stdout.
fn run_stdio(server: Server) {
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

/// Resolve "--http <IP:PORT>" to a bound listener (so a bad port fails fast).
fn bind_http(spec: &str) -> TcpListener {
    let addr = match spec.to_socket_addrs() {
        Ok(mut it) => match it.next() {
            Some(a) => a,
            None => {
                eprintln!("friendlycode-mcp: --http {spec}: cannot resolve address");
                std::process::exit(1);
            }
        },
        Err(e) => {
            eprintln!("friendlycode-mcp: --http {spec}: {e}");
            std::process::exit(1);
        }
    };
    match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("friendlycode-mcp: cannot listen on {addr}: {e}");
            std::process::exit(1);
        }
    }
}

fn main() {
    let o = parse_args();
    let server = open_server(o.db, o.workspace);

    match o.http {
        Some(spec) => {
            let listener = bind_http(&spec);
            let local = listener.local_addr().unwrap_or_else(|e| {
                eprintln!("friendlycode-mcp: local_addr: {e}");
                std::process::exit(1);
            });
            if let Some(name) = o.discover {
                fc_mcp::discover::spawn_advertiser(
                    name,
                    local.ip().to_string(),
                    local.port(),
                    o.key.is_some(),
                );
            }
            eprintln!(
                "friendlycode-mcp: HTTP MCP on http://{local}/mcp (healthz: /healthz){}",
                if o.key.is_some() { ", auth: Bearer key required" } else { ", no auth" }
            );
            // Blocking accept loop on the main thread — the process lives as
            // long as the listener does.
            let _ = fc_mcp::http::serve_blocking(listener, Arc::new(Mutex::new(server)), o.key);
        }
        None => run_stdio(server),
    }
}
