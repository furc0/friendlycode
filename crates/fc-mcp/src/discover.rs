//! LAN discovery responder ("FCSHARE-PING" -> JSON descriptor).
//!
//! A listener thread on UDP 0.0.0.0:41770. If the port is already taken
//! (another fc-mcp instance advertises for this machine) the bind error is
//! ignored silently — the other instance answers for us.

use std::net::UdpSocket;

/// UDP port all fc-mcp instances listen on for discovery pings.
pub const DISCOVER_PORT: u16 = 41770;
/// The exact ping payload we answer to (surrounding whitespace tolerated).
pub const PING: &str = "FCSHARE-PING";

/// Spawn the discovery responder. `host`/`port` describe the HTTP endpoint
/// (taken from `--http`), `key_required` mirrors whether `--key` was given.
pub fn spawn_advertiser(name: String, host: String, port: u16, key_required: bool) {
    let socket = match UdpSocket::bind(("0.0.0.0", DISCOVER_PORT)) {
        Ok(s) => s,
        Err(_) => return, // another instance already listens — stay quiet
    };
    std::thread::spawn(move || {
        let payload = serde_json::json!({
            "name": name,
            "host": host,
            "port": port,
            "key_required": key_required,
            "proto": "fc-mcp",
        })
        .to_string();
        let mut buf = [0u8; 2048];
        loop {
            if let Ok((n, peer)) = socket.recv_from(&mut buf) {
                let text = std::str::from_utf8(&buf[..n]).unwrap_or("").trim();
                if text == PING {
                    let _ = socket.send_to(payload.as_bytes(), peer);
                }
            }
        }
    });
}
