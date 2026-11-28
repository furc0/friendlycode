//! Native Streamable HTTP transport (MCP) on bare `std`: no tokio/axum,
//! thread-per-connection, hand-rolled HTTP/1.1 parsing.
//!
//! Routes:
//!   GET  /healthz  -> 200 "ok" (never requires the key)
//!   POST /mcp      -> one JSON-RPC message per request; the reply is an SSE
//!                     stream (`event: message\ndata: <json>\n\n`) per the MCP
//!                     Streamable HTTP spec. Notifications -> 202 empty.
//!   anything else  -> 404
//!
//! When `--key` is set, POST /mcp additionally requires
//! `Authorization: Bearer <key>`; otherwise -> 401.
//! Keep-alive is supported; `Connection: close` (or HTTP/1.0) closes.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::json;

use crate::Server;

/// Idle/read timeout for a connection: 30 s, then the socket is dropped.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Refuse absurd bodies (a JSON-RPC message is a few KB in practice).
const MAX_BODY: u64 = 16 * 1024 * 1024;

/// Shared handler context: the server (SQLite conn behind a mutex — one
/// writer at a time, WAL keeps the desktop app responsive) + optional key.
struct Ctx {
    server: Arc<Mutex<Server>>,
    key: Option<String>,
}

/// Bind `addr` and start the accept loop on a background thread.
/// Returns the bound local address (useful with port 0 in tests).
pub fn serve(addr: SocketAddr, server: Arc<Mutex<Server>>, key: Option<String>) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    let ctx = Arc::new(Ctx { server, key });
    thread::spawn(move || accept_loop(listener, ctx));
    Ok(local)
}

/// Bind and run the accept loop on the CURRENT thread (never returns).
/// This is what the binary uses in `--http` mode.
pub fn serve_blocking(listener: TcpListener, server: Arc<Mutex<Server>>, key: Option<String>) -> std::io::Result<SocketAddr> {
    let local = listener.local_addr()?;
    accept_loop(listener, Arc::new(Ctx { server, key }));
    Ok(local) // unreachable: accept_loop loops forever
}

fn accept_loop(listener: TcpListener, ctx: Arc<Ctx>) {
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let ctx = Arc::clone(&ctx);
                thread::spawn(move || {
                    if let Err(e) = handle_connection(stream, &ctx) {
                        if e.kind() != ErrorKind::UnexpectedEof && e.kind() != ErrorKind::TimedOut {
                            // Connection resets from clients are normal noise.
                            if e.raw_os_error() != Some(10054) {
                                eprintln!("fc-mcp http: {e}");
                            }
                        }
                    }
                });
            }
            Err(e) => eprintln!("fc-mcp http: accept: {e}"),
        }
    }
}

/// One TCP connection: request loop until keep-alive ends.
fn handle_connection(stream: TcpStream, ctx: &Ctx) -> std::io::Result<()> {
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    loop {
        // --- request line -------------------------------------------------
        let Some(line) = read_line(&mut reader)? else { break }; // client closed
        if line.is_empty() {
            continue; // tolerate stray CRLF between pipelined requests
        }
        let mut parts = line.split_whitespace();
        let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
            break; // malformed request line
        };
        let version = parts.next().unwrap_or("HTTP/1.1").to_string();

        // --- headers ------------------------------------------------------
        let mut content_length: u64 = 0;
        let mut auth: Option<String> = None;
        let mut want_close = version == "HTTP/1.0";
        let mut expect_continue = false;
        loop {
            let Some(h) = read_line(&mut reader)? else { return Ok(()) };
            if h.is_empty() {
                break;
            }
            let Some((name, value)) = h.split_once(':') else { continue };
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            match name.as_str() {
                "content-length" => content_length = value.parse().unwrap_or(0),
                "authorization" => auth = Some(value.to_string()),
                "connection" => {
                    let v = value.to_ascii_lowercase();
                    if v.contains("close") {
                        want_close = true;
                    }
                }
                "expect" => {
                    if value.eq_ignore_ascii_case("100-continue") {
                        expect_continue = true;
                    }
                }
                _ => {}
            }
        }

        if expect_continue {
            writer.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }

        // --- body ----------------------------------------------------------
        if content_length > MAX_BODY {
            respond(&mut writer, 413, "Payload Too Large", "text/plain; charset=utf-8", b"too large", want_close)?;
            break;
        }
        let mut body = vec![0u8; content_length as usize];
        if content_length > 0 {
            reader.read_exact(&mut body)?;
        }

        let path = target.split_once('?').map(|(p, _)| p).unwrap_or(target);
        let close = route(&mut writer, ctx, method, path, auth.as_deref(), &body, want_close)?;
        if close {
            break;
        }
    }
    let _ = writer.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// Route one request. Returns `true` when the connection must be closed.
fn route(
    writer: &mut TcpStream,
    ctx: &Ctx,
    method: &str,
    path: &str,
    auth: Option<&str>,
    body: &[u8],
    want_close: bool,
) -> std::io::Result<bool> {
    match (method, path) {
        ("GET", "/healthz") => {
            respond(writer, 200, "OK", "text/plain; charset=utf-8", b"ok", want_close)
        }
        ("POST", "/mcp") => {
            if let Some(key) = &ctx.key {
                let expected = format!("Bearer {key}");
                if auth != Some(expected.as_str()) {
                    return respond(
                        writer,
                        401,
                        "Unauthorized",
                        "text/plain; charset=utf-8",
                        b"unauthorized\n",
                        want_close,
                    );
                }
            }
            handle_mcp(writer, ctx, body, want_close)
        }
        _ => respond(
            writer,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"not found\n",
            want_close,
        ),
    }
}

/// POST /mcp after auth: one JSON-RPC message -> SSE reply / 202.
fn handle_mcp(writer: &mut TcpStream, ctx: &Ctx, body: &[u8], want_close: bool) -> std::io::Result<bool> {
    let parsed: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            // Parse errors travel as a JSON-RPC error inside SSE (spec).
            let err = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("parse error: {e}") }
            });
            return sse(writer, &err.to_string(), want_close);
        }
    };

    let resp = {
        let server = ctx.server.lock().unwrap_or_else(|p| p.into_inner());
        server.handle(&parsed)
    };
    match resp {
        Some(v) => sse(writer, &v.to_string(), want_close),
        // Notification: acknowledged, no body.
        None => respond(writer, 202, "Accepted", "text/plain; charset=utf-8", b"", want_close),
    }
}

/// One SSE frame: `event: message\ndata: <json>\n\n`.
fn sse(writer: &mut TcpStream, data: &str, want_close: bool) -> std::io::Result<bool> {
    let body = format!("event: message\ndata: {data}\n\n");
    respond(
        writer,
        200,
        "OK",
        "text/event-stream",
        body.as_bytes(),
        want_close,
    )
}

fn respond(
    writer: &mut TcpStream,
    status: u16,
    status_text: &str,
    content_type: &str,
    body: &[u8],
    want_close: bool,
) -> std::io::Result<bool> {
    let head = format!(
        "HTTP/1.1 {status} {status_text}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: {}\r\n\r\n",
        body.len(),
        if want_close { "close" } else { "keep-alive" }
    );
    writer.write_all(head.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(want_close)
}

/// Read one CRLF/LF-terminated line (returned without the terminator).
/// `Ok(None)` = clean EOF or idle timeout -> connection is done.
fn read_line(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    let mut s = String::new();
    loop {
        match reader.read_line(&mut s) {
            Ok(0) => return Ok(None),
            Ok(_) => {
                while s.ends_with('\n') || s.ends_with('\r') {
                    s.pop();
                }
                return Ok(Some(s));
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => return Ok(None),
            Err(e) => return Err(e),
        }
    }
}
