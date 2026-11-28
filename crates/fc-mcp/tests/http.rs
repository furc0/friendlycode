//! Integration tests for the Streamable HTTP transport: real TCP server on
//! an ephemeral port, raw TcpStream client (no external deps).

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fc_mcp::{http, Server, SERVER_NAME};

fn test_server() -> Server {
    let conn = fc_core::storage::open_db_memory().unwrap();
    conn.execute(
        "INSERT INTO workspaces (id, key, root_path, name) VALUES ('ws1','key1','C:/proj','proj')",
        [],
    )
    .unwrap();
    Server::new(conn, Some("ws1".into()), Some("C:/proj".into()))
}

/// Start the HTTP server on 127.0.0.1:0 with the given key; returns the port.
fn spawn_http(key: Option<&str>) -> u16 {
    let server = Arc::new(Mutex::new(test_server()));
    let addr = "127.0.0.1:0".to_socket_addrs().unwrap().next().unwrap();
    let local = http::serve(addr, server, key.map(str::to_string)).unwrap();
    local.port()
}

fn connect(port: u16) -> TcpStream {
    let s = TcpStream::connect(("127.0.0.1", port)).expect("connect to test server");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s
}

/// Send raw request bytes, read until the peer stops (single response).
fn roundtrip(port: u16, request: &str) -> String {
    let mut s = connect(port);
    s.write_all(request.as_bytes()).unwrap();
    s.flush().unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf); // read_to_end ends on server close/timeout
    String::from_utf8_lossy(&buf).into_owned()
}

/// Same, but keep the connection open (keep-alive): read exactly one
/// response, then send another request on the same socket.
fn read_one(s: &mut TcpStream) -> String {
    let mut buf = vec![0u8; 4096];
    let mut out = Vec::new();
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                // Heuristic: headers + full body received (Content-Length known).
                let text = String::from_utf8_lossy(&out).into_owned();
                if let Some(idx) = text.find("\r\n\r\n") {
                    let head = &text[..idx];
                    if let Some(cl) = head
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                        .and_then(|l| l.split(':').nth(1))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                    {
                        if out.len() >= idx + 4 + cl {
                            break;
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn init_request(id: u64) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"initialize\",\"params\":\
         {{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{{}},\
         \"clientInfo\":{{\"name\":\"t\",\"version\":\"1\"}}}}}}"
    )
}

fn post_mcp(port: u16, body: &str, auth: Option<&str>) -> String {
    let auth_line = match auth {
        Some(a) => format!("Authorization: Bearer {a}\r\n"),
        None => String::new(),
    };
    roundtrip(
        port,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth_line}\
             Content-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

#[test]
fn healthz_ok_without_key() {
    let port = spawn_http(Some("sekret"));
    let resp = roundtrip(
        port,
        &format!("GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"),
    );
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains("Content-Length: 2"), "{resp}");
    assert!(resp.ends_with("ok"), "{resp}");
}

#[test]
fn initialize_with_key_returns_sse() {
    let port = spawn_http(Some("sekret"));
    let body = init_request(1);
    let resp = post_mcp(port, &body, Some("sekret"));
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(
        resp.contains("Content-Type: text/event-stream"),
        "must be SSE: {resp}"
    );
    let idx = resp.find("\r\n\r\n").unwrap();
    let sse = &resp[idx + 4..];
    assert!(sse.starts_with("event: message\ndata: "), "SSE frame: {sse:?}");
    assert!(sse.ends_with("\n\n"), "SSE frame terminator: {sse:?}");
    let data = &sse["event: message\ndata: ".len()..sse.len() - 2];
    let v: serde_json::Value = serde_json::from_str(data).expect("SSE data is JSON");
    assert_eq!(v["result"]["serverInfo"]["name"], SERVER_NAME);
    assert_eq!(v["id"], 1);
}

#[test]
fn missing_or_wrong_key_is_401() {
    let port = spawn_http(Some("sekret"));
    let body = init_request(1);

    let no_auth = post_mcp(port, &body, None);
    assert!(no_auth.starts_with("HTTP/1.1 401"), "no key: {no_auth}");

    let bad = post_mcp(port, &body, Some("wrong"));
    assert!(bad.starts_with("HTTP/1.1 401"), "wrong key: {bad}");
}

#[test]
fn no_key_configured_means_open_access() {
    let port = spawn_http(None);
    let resp = post_mcp(port, &init_request(5), None);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains(SERVER_NAME));
}

#[test]
fn tools_list_contains_fc_status() {
    let port = spawn_http(None);
    let body = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}";
    let resp = post_mcp(port, body, None);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains("fc_status"), "tools/list must include fc_status: {resp}");
}

#[test]
fn notification_gets_202_empty() {
    let port = spawn_http(None);
    let body = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}";
    let resp = post_mcp(port, body, None);
    assert!(resp.starts_with("HTTP/1.1 202"), "notification: {resp}");
    assert!(resp.contains("Content-Length: 0"), "{resp}");
}

#[test]
fn invalid_json_returns_parse_error_over_sse() {
    let port = spawn_http(None);
    let resp = post_mcp(port, "{not json", None);
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
    assert!(resp.contains("text/event-stream"), "{resp}");
    assert!(resp.contains("-32700"), "parse error code: {resp}");
}

#[test]
fn unknown_route_is_404() {
    let port = spawn_http(None);
    let resp = roundtrip(
        port,
        "GET /nope HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    assert!(resp.starts_with("HTTP/1.1 404"), "{resp}");
}

#[test]
fn keep_alive_serves_two_requests_on_one_connection() {
    let port = spawn_http(None);
    let mut s = connect(port);

    let body1 = init_request(1);
    s.write_all(
        format!(
            "POST /mcp HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body1}",
            body1.len()
        )
        .as_bytes(),
    )
    .unwrap();
    s.flush().unwrap();
    let r1 = read_one(&mut s);
    assert!(r1.starts_with("HTTP/1.1 200 OK"), "req1: {r1}");
    assert!(r1.contains("Connection: keep-alive"), "req1: {r1}");

    // Second request on the SAME socket.
    let body2 = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}";
    s.write_all(
        format!(
            "POST /mcp HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body2}",
            body2.len()
        )
        .as_bytes(),
    )
    .unwrap();
    s.flush().unwrap();
    let r2 = read_one(&mut s);
    assert!(r2.starts_with("HTTP/1.1 200 OK"), "req2: {r2}");
    assert!(r2.contains("\"id\":2"), "req2: {r2}");

    // Connection: close -> server shuts the socket down.
    s.write_all(
        b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    s.flush().unwrap();
    let r3 = read_one(&mut s);
    assert!(r3.starts_with("HTTP/1.1 200 OK"), "req3: {r3}");
    assert!(r3.ends_with("ok"), "req3: {r3}");
}
