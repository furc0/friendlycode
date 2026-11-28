//! Headless live test of the share manager core (no Tauri runtime, no GUI):
//! share_start("lan") must spawn fc-mcp.exe under the job object, answer the
//! MCP initialize handshake over HTTP with the Bearer key, and share_stop
//! must kill the child (job terminate) so the port goes free.
//!
//! Skips gracefully when fc-mcp.exe is not built (find_fc_mcp error).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use friendly_code_shell::share::{self, ShareManager};

/// start() sweeps ALL orphaned fc-mcp/ngrok processes system-wide (by design),
/// so tests that spawn/share must not overlap: one mutex serializes them.
static SHARE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    SHARE_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn http_post(url_path: &str, host_port: &str, auth: Option<&str>, body: &str) -> (u16, String) {
    let mut req = format!(
        "POST {url_path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(a) = auth {
        req.push_str(&format!("Authorization: Bearer {a}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    req.push_str(body);

    let mut s = match TcpStream::connect(host_port) {
        Ok(s) => s,
        Err(_) => return (0, String::new()), // server not up yet
    };
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, text)
}

#[test]
fn lan_share_start_handshake_stop() {
    let _g = lock();
    let mgr = ShareManager::default();
    let port = match share::pick_port(18899) {
        Ok(p) => p,
        Err(_) => return, // no free ports — environment issue, not ours
    };
    let info = match mgr.start("lan", Some(port), None) {
        Ok(i) => i,
        Err(e) => {
            // fc-mcp.exe not built on this machine -> nothing to test here.
            eprintln!("skipping live share test: {e}");
            return;
        }
    };
    assert_eq!(info.mode, "lan");
    assert_eq!(info.port, port);
    assert_eq!(info.key.len(), 6);
    assert!(info.url.ends_with(&format!("/mcp")));
    assert!(info.public_url.is_none());

    // Wait until the child's HTTP port answers (spawn + bind latency).
    let host_port = format!("127.0.0.1:{}", info.port);
    let t0 = Instant::now();
    loop {
        if TcpStream::connect(&host_port).is_ok() {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "fc-mcp never came up");
        std::thread::sleep(Duration::from_millis(100));
    }

    // (a) initialize with the key -> 200 + SSE serverInfo
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let (status, text) = http_post("/mcp", &host_port, Some(&info.key), body);
    assert_eq!(status, 200, "initialize response: {text}");
    assert!(text.contains("text/event-stream"), "SSE content-type: {text}");
    assert!(text.contains("serverInfo"), "serverInfo in: {text}");

    // (b) no key -> 401
    let (status, _) = http_post("/mcp", &host_port, None, body);
    assert_eq!(status, 401);

    // (c) healthz -> 200
    let mut s = TcpStream::connect(&host_port).unwrap();
    s.write_all(
        format!("GET /healthz HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    assert!(String::from_utf8_lossy(&buf).starts_with("HTTP/1.1 200"));

    // (d) share_connect handshake through the manager's own client path.
    let res = share::share_connect(format!("http://{host_port}/mcp"), info.key.clone());
    assert!(res.ok, "share_connect failed: {:?}", res.error);
    assert!(res.config.contains("\"friendlycode\""));
    assert!(res.config.contains(&format!("Bearer {}", info.key)));

    // (e) stop kills the child: the port must stop answering.
    mgr.stop().unwrap();
    assert!(mgr.status().is_none());
    let t0 = Instant::now();
    loop {
        match TcpStream::connect(&host_port) {
            Ok(mut c) => {
                // Connection may still succeed briefly (TIME_WAIT backlog);
                // check the server actually responds instead.
                let ok = c
                    .write_all(
                        format!("GET /healthz HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n")
                            .as_bytes(),
                    )
                    .and_then(|_| {
                        let mut b = [0u8; 16];
                        c.read(&mut b)?;
                        Ok::<_, std::io::Error>(())
                    });
                if ok.is_err() && t0.elapsed() > Duration::from_millis(500) {
                    break;
                }
            }
            Err(_) => break,
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "child survived stop");
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Regression for ERR_NGROK_8012: ngrok must reach the local fc-mcp.
/// Bare port / "localhost" made ngrok dial [::1]:port (IPv6) while fc-mcp
/// binds IPv4-only -> tunnel answered 8012 even with a live server.
/// start("ngrok") now targets http://127.0.0.1:<port>; this test proves the
/// full chain: public https URL + key -> initialize 200.
/// Skips when ngrok is not installed / authtoken missing (no URL in 20 s).
#[test]
fn ngrok_share_end_to_end() {
    let _g = lock();
    if share::find_ngrok().is_err() {
        eprintln!("skipping: ngrok not installed");
        return;
    }
    let mgr = ShareManager::default();
    let port = match share::pick_port(18999) {
        Ok(p) => p,
        Err(_) => return,
    };
    let info = match mgr.start("ngrok", Some(port), None) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("skipping ngrok e2e: {e}");
            mgr.stop().unwrap();
            return;
        }
    };
    let public = info.public_url.clone().expect("ngrok public url");
    // The tunnel needs a moment after the URL is logged.
    let t0 = Instant::now();
    let res = loop {
        let r = share::share_connect(public.clone(), info.key.clone());
        if r.ok || t0.elapsed() > Duration::from_secs(20) {
            break r;
        }
        std::thread::sleep(Duration::from_millis(1000));
    };
    mgr.stop().unwrap();
    assert!(
        res.ok,
        "ngrok e2e failed: {:?} (url {public})",
        res.error
    );
}

#[test]
fn restart_replaces_previous_share() {
    let _g = lock();
    let mgr = ShareManager::default();
    let p1 = match share::pick_port(18950) {
        Ok(p) => p,
        Err(_) => return,
    };
    let i1 = match mgr.start("lan", Some(p1), None) {
        Ok(i) => i,
        Err(_) => return, // fc-mcp missing
    };
    let i2 = mgr.start("lan", Some(p1), None).expect("re-share");
    assert_ne!(i1.key, i2.key, "fresh key on re-share");
    assert!(mgr.status().unwrap().key == i2.key);
    mgr.stop().unwrap();
}

/// Regression: an orphaned fc-mcp from a dead session (survives via the
/// "no job" fallback when the shell ran inside a foreign job) keeps the old
/// port + old key; the UI shows the NEW key and the friend gets 401.
/// `start()` must sweep orphans so the key the UI shows is the key that
/// answers the network.
#[test]
fn start_sweeps_orphan_fc_mcp() {
    let _g = lock();
    let base = match share::pick_port(19899) {
        Ok(p) => p,
        Err(_) => return,
    };
    // 1) Spawn a "zombie" fc-mcp exactly like a leaked one: detached child of
    //    this test process via cmd /C start (its cmd parent exits immediately
    //    -> the fc-mcp is an orphan by the parent-liveness rule).
    let zombie_key = "ZOMB1E";
    let exe = match share::find_fc_mcp() {
        Ok(e) => e,
        Err(_) => return, // fc-mcp not built -> nothing to test
    };
    let _z = std::process::Command::new("cmd")
        .args([
            "/C",
            "start",
            "/B",
            "",
            exe.to_string_lossy().as_ref(),
            "--http",
            &format!("0.0.0.0:{base}"),
            "--key",
            zombie_key,
        ])
        .status()
        .expect("spawn cmd");
    assert!(_z.success(), "cmd start failed: {_z}");
    // `start /B` returns once the child exists; give the sweep rule a moment
    // so cmd (the zombie's parent) is already reaped.
    std::thread::sleep(Duration::from_millis(300));
    // Wait for the zombie to own the port with its old key.
    let host_port = format!("127.0.0.1:{base}");
    let t0 = Instant::now();
    loop {
        let (st, _) = http_post(
            "/mcp",
            &host_port,
            Some(zombie_key),
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
        );
        if st == 200 {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "zombie never came up");
        std::thread::sleep(Duration::from_millis(200));
    }

    // 2) share_start on the same base must kill the zombie and take the port
    //    with the FRESH key (not silently shift ports behind the UI).
    let mgr = ShareManager::default();
    let info = mgr.start("lan", Some(base), None).expect("start after sweep");
    assert_eq!(info.port, base, "zombie must be swept, not port-shifted");

    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let t0 = Instant::now();
    loop {
        let (st, _) = http_post("/mcp", &host_port, Some(&info.key), body);
        if st == 200 {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "new server never came up");
        std::thread::sleep(Duration::from_millis(200));
    }
    // The OLD key must now be rejected (401) — proof the zombie is gone.
    let (old_st, _) = http_post("/mcp", &host_port, Some(zombie_key), body);
    assert_eq!(old_st, 401, "old zombie key must no longer work");
    mgr.stop().unwrap();
}
