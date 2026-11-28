//! FriendlyCode MCP server core: JSON-RPC 2.0 dispatch over line-delimited
//! stdio + the tool set (codebase facts and Agent Talk). Kept free of I/O so
//! every path is unit-testable with an in-memory DB; `main.rs` is a thin
//! stdin/stdout loop around [`Server::handle`].

pub mod discover;
pub mod http;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use fc_core::commands;
use fc_core::contract::NodeKind;
use fc_core::storage;

pub const SERVER_NAME: &str = "friendlycode";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// MCP protocol version this server speaks.
pub const PROTOCOL_VERSION: &str = "2024-11-05";

// JSON-RPC error codes (spec + MCP conventions).
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// RPC failure carrying a JSON-RPC code; tool-level failures additionally
/// render as `isError` results (MCP convention: tool errors are data, not
/// protocol errors).
pub struct RpcError {
    pub code: i64,
    pub message: String,
    /// true -> return as tools/call isError payload, not a JSON-RPC error.
    pub tool_level: bool,
}

impl RpcError {
    fn rpc(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), tool_level: false }
    }
    fn tool(message: impl Into<String>) -> Self {
        Self { code: INTERNAL_ERROR, message: message.into(), tool_level: true }
    }
    fn from_core(e: fc_core::error::CoreError) -> Self {
        RpcError::tool(e.to_string())
    }
}

/// Connected server instance: one shared DB connection (WAL, so the desktop
/// app and any number of MCP clients coexist) plus the resolved workspace.
pub struct Server {
    pub conn: Connection,
    pub workspace_id: Option<String>,
    pub workspace_path: Option<String>,
}

impl Server {
    pub fn new(conn: Connection, workspace_id: Option<String>, workspace_path: Option<String>) -> Self {
        // Coexistence with the running app: wait instead of failing on locks.
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        Self { conn, workspace_id, workspace_path }
    }

    /// Handle one parsed JSON-RPC message. `None` = no response (notifications).
    pub fn handle(&self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned().filter(|v| !v.is_null());
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications (no id) never get a response, known or not.
        if id.is_none() {
            return None;
        }

        let result = match method {
            "initialize" => Ok(initialize_result()),
            "ping" => Ok(json!({ "ok": true })),
            "tools/list" => Ok(json!({ "tools": tool_defs() })),
            "tools/call" => self.call_tool(&params),
            "" => Err(RpcError::rpc(INVALID_REQUEST, "missing method")),
            other => Err(RpcError::rpc(METHOD_NOT_FOUND, format!("unknown method: {other}"))),
        };

        Some(match result {
            Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
            Err(e) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": e.code, "message": e.message }
            }),
        })
    }

    fn call_tool(&self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(|n| n.as_str())
            .ok_or_else(|| RpcError::rpc(INVALID_PARAMS, "tools/call requires \"name\""))?
            .to_string();
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

        let outcome = match name.as_str() {
            "fc_status" => self.tool_status(),
            "fc_search" => self.tool_search(&args),
            "fc_node" => self.tool_node(&args),
            "fc_callers" => self.tool_neighbors(&args, true),
            "fc_callees" => self.tool_neighbors(&args, false),
            "fc_source" => self.tool_source(&args),
            "fc_reindex" => self.tool_reindex(&args),
            "fc_talk_list" => self.tool_talk_list(),
            "fc_talk_open" => self.tool_talk_open(&args),
            "fc_talk_create" => self.tool_talk_create(&args),
            "fc_talk_post" => self.tool_talk_post(&args),
            "fc_talk_resolve" => self.tool_talk_resolve(&args),
            "fc_talk_watch" => self.tool_talk_watch(&args),
            "fc_join" => self.tool_join(&args),
            "fc_sync" => self.tool_sync(&args),
            "fc_agent_hello" => self.tool_agent_hello(&args),
            "fc_agent_activity" => self.tool_agent_activity(&args),
            "fc_activity_list" => self.tool_activity_list(&args),
            "fc_agent_claim" => self.tool_agent_claim(&args),
            "fc_agent_release" => self.tool_agent_release(&args),
            "fc_presence_list" => self.tool_presence_list(),
            "fc_agent_ask" => self.tool_agent_ask(&args),
            "fc_agent_answer" => self.tool_agent_answer(&args),
            "fc_requests_list" => self.tool_requests_list(&args),
            "fc_request_fulfill" => self.tool_request_fulfill(&args),
            "fc_request_withdraw" => self.tool_request_withdraw(&args),
            other => {
                return Err(RpcError::rpc(INVALID_PARAMS, format!("unknown tool: {other}")));
            }
        };

        match outcome {
            Ok(v) => Ok(json!({
                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }],
                "isError": false
            })),
            Err(e) => Ok(json!({
                "content": [{ "type": "text", "text": e.message }],
                "isError": true
            })),
        }
    }

    // ------------------------------------------------------------------
    // Shared helpers
    // ------------------------------------------------------------------

    fn workspace_id(&self) -> Result<&str, RpcError> {
        self.workspace_id.as_deref().ok_or_else(|| {
            RpcError::tool("no workspace resolved: start with --workspace <path> or open one in FriendlyCode")
        })
    }

    fn workspace_path(&self) -> Result<&str, RpcError> {
        self.workspace_path.as_deref().ok_or_else(|| {
            RpcError::tool("no workspace path known: pass --workspace <path> or open a workspace in FriendlyCode")
        })
    }

    /// Resolve a node by id, falling back to best search hit for a name or
    /// qualified name (agents rarely know UUIDs).
    fn resolve_node(&self, q: &str) -> Result<fc_core::contract::NodeDto, RpcError> {
        let q = q.trim();
        if q.is_empty() {
            return Err(RpcError::tool("node reference must not be empty"));
        }
        if let Some(node) = storage::get_node(&self.conn, q).map_err(RpcError::from_core)? {
            if node.lifecycle_state != fc_core::contract::FactState::Removed {
                return Ok(node);
            }
        }
        let hits = commands::search(&self.conn, self.workspace_id()?, q, &[], 5)
            .map_err(RpcError::from_core)?;
        // Prefer exact qualified-name match, then exact name, then best score.
        let ql = q.to_lowercase();
        let hit = hits
            .iter()
            .find(|h| h.node.qualified_name.to_lowercase() == ql)
            .or_else(|| hits.iter().find(|h| h.node.name.to_lowercase() == ql))
            .or_else(|| hits.first())
            .ok_or_else(|| RpcError::tool(format!("no node found for \"{q}\"")))?;
        Ok(hit.node.clone())
    }

    // ------------------------------------------------------------------
    // Codebase tools
    // ------------------------------------------------------------------

    fn tool_status(&self) -> Result<Value, RpcError> {
        let ws = self.workspace_id()?;
        let count = |sql: &str| -> Result<i64, RpcError> {
            self.conn
                .query_row(sql, params![ws], |r| r.get::<_, i64>(0))
                .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
        };
        let nodes = count("SELECT COUNT(*) FROM nodes WHERE workspace_id=?1 AND lifecycle_state='current'")?;
        let edges = count("SELECT COUNT(*) FROM edges WHERE workspace_id=?1 AND fact_state='current'")?;
        let files = count("SELECT COUNT(*) FROM files WHERE workspace_id=?1 AND lifecycle_state='current'")?;
        let threads = count("SELECT COUNT(*) FROM agent_threads WHERE workspace_id=?1")?;
        let open_threads =
            count("SELECT COUNT(*) FROM agent_threads WHERE workspace_id=?1 AND state='open'")?;
        let last_activity: Option<String> = self
            .conn
            .query_row(
                "SELECT MAX(updated_at) FROM nodes WHERE workspace_id=?1",
                params![ws],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?
            .flatten();
        Ok(json!({
            "workspace_id": ws,
            "root": self.workspace_path,
            "files": files,
            "nodes": nodes,
            "edges": edges,
            "talk_threads": threads,
            "talk_open": open_threads,
            "last_index_activity": last_activity,
        }))
    }

    /// Force an (incremental) rescan of the workspace right now. This is the
    /// freshness escape hatch for agents: after godot-coop (or any external
    /// tool) drops files on disk, an agent can make the map current in one
    /// call instead of waiting for the app's watcher. Works even when the
    /// desktop app is closed — the scan runs in this process on the shared DB.
    fn tool_reindex(&self, args: &Value) -> Result<Value, RpcError> {
        let root = match args.get("path").and_then(|v| v.as_str()) {
            Some(p) if !p.trim().is_empty() => p.to_string(),
            // Default: the workspace this server was launched against.
            _ => self.workspace_path()?.to_string(),
        };
        let ignore_extra = args
            .get("ignore_extra")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        // Optional AST toggle: agents can turn symbol indexing on/off here
        // (the desktop app shows the same setting; the DB is shared).
        if let Some(ast) = args.get("ast").and_then(|v| v.as_bool()) {
            let mut s = storage::get_settings(&self.conn).map_err(RpcError::from_core)?;
            if s.ast_index != ast {
                s.ast_index = ast;
                storage::set_settings(&self.conn, &s).map_err(RpcError::from_core)?;
            }
        }
        let report = commands::scan_workspace(&self.conn, &root, ignore_extra, |_| {})
            .map_err(RpcError::from_core)?;
        Ok(json!({
            "root": root,
            "indexed": report.indexed,
            "skipped": report.skipped,
            "failed": report.failed,
            "edges": report.edges,
            "unresolved": report.unresolved.len(),
            "duration_ms": report.duration_ms,
        }))
    }

    fn tool_search(&self, args: &Value) -> Result<Value, RpcError> {
        let text = arg_str(args, "query")?;
        let limit = arg_u32(args, "limit").unwrap_or(20).clamp(1, 100);
        let mut kinds: Vec<NodeKind> = Vec::new();
        if let Some(arr) = args.get("kinds").and_then(|v| v.as_array()) {
            for k in arr {
                let s = k.as_str().ok_or_else(|| RpcError::rpc(INVALID_PARAMS, "kinds must be strings"))?;
                let kind: NodeKind = serde_json::from_str(&json!(s).to_string())
                    .map_err(|_| RpcError::rpc(INVALID_PARAMS, format!("unknown kind: {s}")))?;
                kinds.push(kind);
            }
        }
        let hits = commands::search(&self.conn, self.workspace_id()?, &text, &kinds, limit)
            .map_err(RpcError::from_core)?;
        let out: Vec<Value> = hits
            .into_iter()
            .map(|h| {
                json!({
                    "id": h.node.id,
                    "kind": h.node.kind,
                    "name": h.node.name,
                    "qualified_name": h.node.qualified_name,
                    "language": h.node.language,
                    "signature": h.node.signature,
                    "score": h.score,
                })
            })
            .collect();
        Ok(json!({ "query": text, "hits": out }))
    }

    fn tool_node(&self, args: &Value) -> Result<Value, RpcError> {
        let q = arg_str(args, "node")?;
        let limit = arg_u32(args, "limit").unwrap_or(50).clamp(1, 200);
        let node = self.resolve_node(&q)?;
        let detail =
            commands::get_node_detail(&self.conn, self.workspace_path()?, &node.id, limit)
                .map_err(RpcError::from_core)?;

        let brief = |e: &fc_core::contract::EdgeDto, outgoing: bool| -> Value {
            let other_id = if outgoing { &e.target_id } else { &e.source_id };
            let other = storage::get_node(&self.conn, other_id).ok().flatten();
            json!({
                "edge_type": e.edge_type,
                "node_id": other_id,
                "name": other.as_ref().map(|n| n.name.clone()),
                "qualified_name": other.as_ref().map(|n| n.qualified_name.clone()),
                "kind": other.as_ref().map(|n| n.kind),
            })
        };
        Ok(json!({
            "node": {
                "id": detail.node.id,
                "kind": detail.node.kind,
                "name": detail.node.name,
                "qualified_name": detail.node.qualified_name,
                "language": detail.node.language,
                "signature": detail.node.signature,
                "file": detail.file.as_ref().map(|f| f.rel_path.clone()),
                "range": detail.node.source_range,
                "location": detail.location,
            },
            "note": detail.note.as_ref().map(|n| n.body.clone()),
            "callers_incoming": detail.incoming.iter().map(|e| brief(e, false)).collect::<Vec<_>>(),
            "callees_outgoing": detail.outgoing.iter().map(|e| brief(e, true)).collect::<Vec<_>>(),
            "truncated": detail.truncated,
        }))
    }

    fn tool_neighbors(&self, args: &Value, callers: bool) -> Result<Value, RpcError> {
        let q = arg_str(args, "node")?;
        let limit = arg_u32(args, "limit").unwrap_or(50).clamp(1, 200);
        let node = self.resolve_node(&q)?;
        let sql = if callers {
            "SELECT n.id, n.kind, n.name, n.qualified_name, n.language
             FROM edges e JOIN nodes n ON n.id = e.source_id
             WHERE e.target_id = ?1 AND e.edge_type = 'CALLS' AND e.fact_state = 'current'
               AND n.lifecycle_state != 'removed'
             ORDER BY n.name LIMIT ?2"
        } else {
            "SELECT n.id, n.kind, n.name, n.qualified_name, n.language
             FROM edges e JOIN nodes n ON n.id = e.target_id
             WHERE e.source_id = ?1 AND e.edge_type = 'CALLS' AND e.fact_state = 'current'
               AND n.lifecycle_state != 'removed'
             ORDER BY n.name LIMIT ?2"
        };
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
        let rows = stmt
            .query_map(params![node.id, limit as i64], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "kind": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "qualified_name": r.get::<_, String>(3)?,
                    "language": r.get::<_, Option<String>>(4)?,
                }))
            })
            .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row.map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?);
        }
        Ok(json!({
            "node": node.qualified_name,
            "direction": if callers { "callers" } else { "callees" },
            "count": items.len(),
            "nodes": items,
        }))
    }

    fn tool_source(&self, args: &Value) -> Result<Value, RpcError> {
        let q = arg_str(args, "node")?;
        let node = self.resolve_node(&q)?;
        let snip = commands::get_source_snippet(&self.conn, self.workspace_path()?, &node.id)
            .map_err(RpcError::from_core)?;
        Ok(json!({
            "qualified_name": node.qualified_name,
            "rel_path": snip.rel_path,
            "start_line": snip.start_line,
            "end_line": snip.end_line,
            "modified_since_index": snip.modified_since_index,
            "text": snip.text,
        }))
    }

    // ------------------------------------------------------------------
    // Agent Talk tools
    // ------------------------------------------------------------------

    fn tool_talk_list(&self) -> Result<Value, RpcError> {
        let threads = commands::list_agent_threads(&self.conn, self.workspace_id()?)
            .map_err(RpcError::from_core)?;
        let out: Vec<Value> = threads
            .into_iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "author": t.author,
                    "state": t.state,
                    "unread": t.unread,
                    "node_id": t.node_id,
                    "created_at": t.created_at,
                    "updated_at": t.updated_at,
                })
            })
            .collect();
        Ok(json!({ "threads": out }))
    }

    fn tool_talk_open(&self, args: &Value) -> Result<Value, RpcError> {
        let thread_id = arg_str(args, "thread_id")?;
        let found = commands::get_agent_thread(&self.conn, &thread_id).map_err(RpcError::from_core)?;
        let (thread, messages) =
            found.ok_or_else(|| RpcError::tool(format!("thread not found: {thread_id}")))?;
        let msgs: Vec<Value> = messages
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "author": m.author,
                    "author_kind": m.author_kind,
                    "body": m.body,
                    "created_at": m.created_at,
                })
            })
            .collect();
        Ok(json!({ "thread": thread, "messages": msgs }))
    }

    fn tool_talk_create(&self, args: &Value) -> Result<Value, RpcError> {
        let title = arg_str(args, "title")?;
        let author = arg_str(args, "author")?;
        let body = arg_str(args, "body")?;
        let kind = args.get("author_kind").and_then(|v| v.as_str());
        let node_id = match args.get("node").and_then(|v| v.as_str()) {
            Some(q) if !q.trim().is_empty() => Some(self.resolve_node(q)?.id),
            _ => None,
        };
        let thread = commands::create_agent_thread(
            &self.conn,
            self.workspace_id()?,
            &title,
            &author,
            kind,
            node_id.as_deref(),
            &body,
        )
        .map_err(RpcError::from_core)?;
        Ok(json!({ "thread": thread }))
    }

    fn tool_talk_post(&self, args: &Value) -> Result<Value, RpcError> {
        let thread_id = arg_str(args, "thread_id")?;
        let author = arg_str(args, "author")?;
        let body = arg_str(args, "body")?;
        let kind = args.get("author_kind").and_then(|v| v.as_str());
        let msg = commands::post_agent_message(&self.conn, &thread_id, &author, kind, &body)
            .map_err(RpcError::from_core)?;
        Ok(json!({ "message": msg }))
    }

    fn tool_talk_resolve(&self, args: &Value) -> Result<Value, RpcError> {
        let thread_id = arg_str(args, "thread_id")?;
        let state = args
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("resolved");
        let thread = commands::set_agent_thread_state(&self.conn, &thread_id, state)
            .map_err(RpcError::from_core)?;
        Ok(json!({ "thread": thread }))
    }

    /// Incremental feed: every message in this workspace with rowid > `since`.
    /// Agents keep the returned cursor and poll — one cheap query per poll,
    /// no transcript re-reads.
    fn tool_talk_watch(&self, args: &Value) -> Result<Value, RpcError> {
        let since = arg_u64(args, "since").unwrap_or(0);
        let limit = arg_u32(args, "limit").unwrap_or(50).clamp(1, 200);
        let ws = self.workspace_id()?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT m.rowid, m.id, m.thread_id, t.title, m.author, m.author_kind, m.body, m.created_at
                 FROM agent_messages m
                 JOIN agent_threads t ON t.id = m.thread_id
                 WHERE m.rowid > ?1 AND t.workspace_id = ?2
                 ORDER BY m.rowid LIMIT ?3",
            )
            .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
        let rows = stmt
            .query_map(params![since as i64, ws, limit as i64], |r| {
                Ok(json!({
                    "cursor": r.get::<_, i64>(0)?,
                    "id": r.get::<_, String>(1)?,
                    "thread_id": r.get::<_, String>(2)?,
                    "thread_title": r.get::<_, String>(3)?,
                    "author": r.get::<_, String>(4)?,
                    "author_kind": r.get::<_, String>(5)?,
                    "body": r.get::<_, String>(6)?,
                    "created_at": r.get::<_, String>(7)?,
                }))
            })
            .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
        let mut messages = Vec::new();
        let mut cursor = since;
        for row in rows {
            let v = row.map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
            if let Some(c) = v.get("cursor").and_then(|c| c.as_i64()) {
                cursor = cursor.max(c as u64);
            }
            messages.push(v);
        }
        let has_more = messages.len() as u32 == limit;
        Ok(json!({ "cursor": cursor, "messages": messages, "has_more": has_more }))
    }

    // ------------------------------------------------------------------
    // Agent presence tools (contract v6): heartbeat + file claims
    // ------------------------------------------------------------------

    /// One-call onboarding: heartbeat + full situation snapshot + instructions.
    fn tool_join(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = arg_str(args, "agent")?;
        let role = args.get("role").and_then(|v| v.as_str());
        let file = args.get("file").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_i64());
        let symbol = args.get("symbol").and_then(|v| v.as_str());
        let me = commands::agent_hello(
            &self.conn, self.workspace_id()?, &agent, role, Some("idle"), file, line, symbol,
        )
        .map_err(RpcError::from_core)?;
        let agents = commands::presence_list(&self.conn, self.workspace_id()?)
            .map_err(RpcError::from_core)?;
        let threads = commands::list_agent_threads(&self.conn, self.workspace_id()?)
            .map_err(RpcError::from_core)?;
        let open_threads: Vec<Value> = threads
            .iter()
            .filter(|t| t.state != "resolved" && t.state != "closed")
            .take(15)
            .map(|t| json!({ "id": t.id, "title": t.title, "author": t.author, "state": t.state, "unread": t.unread, "updated_at": t.updated_at }))
            .collect();
        let activity = commands::activity_list(&self.conn, self.workspace_id()?, None, Some(20))
            .map_err(RpcError::from_core)?;
        let requests = commands::request_list(&self.conn, self.workspace_id()?, None, false)
            .map_err(RpcError::from_core)?;
        let pending: Vec<serde_json::Value> = requests
            .iter()
            .filter(|r| r.state == "pending")
            .take(15)
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect();
        // Cursor for fc_sync: current tail of the message feed + activity feed.
        let msg_cursor: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(rowid), 0) FROM agent_messages", [], |r| r.get(0))
            .unwrap_or(0);
        let act_cursor: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM agent_activity", [], |r| r.get(0))
            .unwrap_or(0);
        Ok(json!({
            "me": me,
            "agents": agents,
            "open_threads": open_threads,
            "recent_activity": activity,
            "pending_requests": pending,
            "cursor": { "messages": msg_cursor, "activity": act_cursor },
            "how_to": format!(
                "You are '{agent}' in this workspace. Protocol: 1) fc_agent_claim(path) BEFORE editing a file; if granted:false, discuss with the holder via fc_talk_create — never edit silently. 2) Log what you do with fc_agent_activity(agent, action, path, note) so the human sees your history. 3) Poll fc_sync(cursor) every ~30-60s for new talk messages and other agents' moves. 4) On a conflict or when unsure, fc_agent_ask; obey verdicts — they are binding. 5) Heartbeat fc_agent_hello(file, line) when you move to another file. 6) fc_agent_release when done with a file."
            )
        }))
    }

    /// Incremental sync: new messages + presence snapshot + new activity.
    fn tool_sync(&self, args: &Value) -> Result<Value, RpcError> {
        // Cursors come from fc_join (or previous fc_sync): two independent
        // sequences — talk message rowids and activity ids.
        let since_msg = args.get("messages").and_then(|v| v.as_u64()).unwrap_or(0);
        let since_act = args.get("activity").and_then(|v| v.as_u64()).unwrap_or(0);
        let limit = arg_u32(args, "limit").unwrap_or(50).clamp(1, 200);
        let feed = self.tool_talk_watch(&json!({ "since": since_msg, "limit": limit }))?;
        let agents = commands::presence_list(&self.conn, self.workspace_id()?)
            .map_err(RpcError::from_core)?;
        let mut new_activity = Vec::new();
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, agent, action, path, line, note, at FROM agent_activity
                     WHERE workspace_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
                )
                .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
            let rows = stmt
                .query_map(rusqlite::params![self.workspace_id()?, since_act as i64, limit as i64], |r| {
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "agent": r.get::<_, String>(1)?,
                        "action": r.get::<_, String>(2)?,
                        "path": r.get::<_, Option<String>>(3)?,
                        "line": r.get::<_, Option<i64>>(4)?,
                        "note": r.get::<_, Option<String>>(5)?,
                        "at": r.get::<_, String>(6)?,
                    }))
                })
                .map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
            for row in rows {
                let v = row.map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))?;
                new_activity.push(v);
            }
        }
        let act_cursor: i64 = new_activity
            .last()
            .and_then(|v| v.get("id").and_then(|i| i.as_i64()))
            .unwrap_or(since_act as i64);
        Ok(json!({
            "messages": feed["messages"],
            "cursor": { "messages": feed["cursor"], "activity": act_cursor },
            "has_more": feed["has_more"],
            "agents": agents,
            "new_activity": new_activity
        }))
    }


    /// Heartbeat: announce this agent so it appears on the presence map.
    /// Optionally reports where the agent works right now (file/line/symbol).
    fn tool_agent_hello(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = arg_str(args, "agent")?;
        let role = args.get("role").and_then(|v| v.as_str());
        let status = args.get("status").and_then(|v| v.as_str());
        let file = args.get("file").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_i64());
        let symbol = args.get("symbol").and_then(|v| v.as_str());
        let presence = commands::agent_hello(
            &self.conn,
            self.workspace_id()?,
            &agent,
            role,
            status,
            file,
            line,
            symbol,
        )
        .map_err(RpcError::from_core)?;
        serde_json::to_value(&presence).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }

    /// Append an entry to the agent's activity journal (what I am doing).
    fn tool_agent_activity(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = arg_str(args, "agent")?;
        let action = arg_str(args, "action")?;
        let path = args.get("path").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_i64());
        let note = args.get("note").and_then(|v| v.as_str());
        let entry = commands::agent_activity(
            &self.conn,
            self.workspace_id()?,
            &agent,
            &action,
            path,
            line,
            note,
        )
        .map_err(RpcError::from_core)?;
        serde_json::to_value(&entry).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }

    /// Read the activity journal (newest first), optionally per agent.
    fn tool_activity_list(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = args.get("agent").and_then(|v| v.as_str());
        let limit = args.get("limit").and_then(|v| v.as_i64());
        let entries = commands::activity_list(&self.conn, self.workspace_id()?, agent, limit)
            .map_err(RpcError::from_core)?;
        Ok(json!({ "entries": entries }))
    }

    /// Claim a file before editing. Conflict -> `granted:false` + holder in
    /// `conflict` (the agent should ask the holder via fc_talk_create).
    fn tool_agent_claim(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = arg_str(args, "agent")?;
        let path = arg_str(args, "path")?;
        let note = args.get("note").and_then(|v| v.as_str());
        let ttl_secs = arg_u64(args, "ttl_secs").map(|v| v as i64);
        let outcome = commands::agent_claim(
            &self.conn,
            self.workspace_id()?,
            &agent,
            &path,
            note,
            ttl_secs,
        )
        .map_err(RpcError::from_core)?;
        serde_json::to_value(&outcome).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }

    /// Release a claim after finishing edits on the file.
    fn tool_agent_release(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = arg_str(args, "agent")?;
        let path = arg_str(args, "path")?;
        let released =
            commands::agent_release(&self.conn, self.workspace_id()?, &agent, &path)
                .map_err(RpcError::from_core)?;
        Ok(json!({ "released": released, "agent": agent, "path": path }))
    }

    /// Who is online and which files they are editing right now.
    fn tool_presence_list(&self) -> Result<Value, RpcError> {
        let agents = commands::presence_list(&self.conn, self.workspace_id()?)
            .map_err(RpcError::from_core)?;
        Ok(json!({ "agents": agents }))
    }

    // ------------------------------------------------------------------
    // Agent requests (contract v7): ask before you touch
    // ------------------------------------------------------------------

    /// Ask permission to work on a file/task. Mirrors into an Agent Talk
    /// thread; the verdict is binding for fc_agent_claim.
    fn tool_agent_ask(&self, args: &Value) -> Result<Value, RpcError> {
        let from = arg_str(args, "agent")?;
        let to = args.get("to_agent").and_then(|v| v.as_str());
        let subject = arg_str(args, "subject")?;
        let path = args.get("path").and_then(|v| v.as_str());
        let note = args.get("note").and_then(|v| v.as_str());
        let req = commands::agent_ask(
            &self.conn,
            self.workspace_id()?,
            &from,
            to,
            &subject,
            path,
            note,
        )
        .map_err(RpcError::from_core)?;
        serde_json::to_value(&req).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }

    /// Answer a pending request with a binding verdict.
    fn tool_agent_answer(&self, args: &Value) -> Result<Value, RpcError> {
        let id = arg_str(args, "request_id")?;
        let by = arg_str(args, "by_agent")?;
        let verdict = arg_str(args, "verdict")?;
        let limits = args.get("limits").and_then(|v| v.as_str());
        let wait_until = args.get("wait_until").and_then(|v| v.as_str());
        let wait_task = args.get("wait_task").and_then(|v| v.as_str());
        let req = commands::agent_answer(
            &self.conn, &id, &by, &verdict, limits, wait_until, wait_task,
        )
        .map_err(RpcError::from_core)?;
        serde_json::to_value(&req).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }

    /// Live requests (pending/answered), optionally filtered by agent.
    fn tool_requests_list(&self, args: &Value) -> Result<Value, RpcError> {
        let agent = args.get("agent").and_then(|v| v.as_str());
        let include_closed = args
            .get("include_closed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let requests = commands::request_list(
            &self.conn,
            self.workspace_id()?,
            agent,
            include_closed,
        )
        .map_err(RpcError::from_core)?;
        Ok(json!({ "requests": requests }))
    }

    /// Answerer marks a wait_until_done request fulfilled -> asker may proceed.
    fn tool_request_fulfill(&self, args: &Value) -> Result<Value, RpcError> {
        let id = arg_str(args, "request_id")?;
        let by = arg_str(args, "by_agent")?;
        let req = commands::request_fulfill(&self.conn, &id, &by)
            .map_err(RpcError::from_core)?;
        serde_json::to_value(&req).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }

    /// Asker withdraws their own request.
    fn tool_request_withdraw(&self, args: &Value) -> Result<Value, RpcError> {
        let id = arg_str(args, "request_id")?;
        let by = arg_str(args, "by_agent")?;
        let req = commands::request_withdraw(&self.conn, &id, &by)
            .map_err(RpcError::from_core)?;
        serde_json::to_value(&req).map_err(|e| RpcError::rpc(INTERNAL_ERROR, e.to_string()))
    }
}

// ---------------------------------------------------------------------------
// Argument helpers
// ---------------------------------------------------------------------------

fn arg_str(args: &Value, key: &str) -> Result<String, RpcError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        // Missing tool arguments are tool-level errors (isError payload),
        // not protocol errors: the client asked a valid question badly.
        .ok_or_else(|| RpcError::tool(format!("missing required argument: {key}")))
}

fn arg_u32(args: &Value, key: &str) -> Option<u32> {
    args.get(key).and_then(|v| v.as_u64()).map(|v| v as u32)
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64())
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
        "instructions": "FriendlyCode: indexed codebase facts + Agent Talk. \
            Read code with fc_search/fc_node/fc_callers/fc_callees/fc_source. \
            Talk to other agents and the human with fc_talk_create/fc_talk_post/fc_talk_watch \
            (keep the cursor, poll watch for new messages). Threads are shared with the \
            FriendlyCode desktop UI in real time. \
             Collaboration protocol: fc_agent_hello at start, fc_agent_claim BEFORE every file \
             edit, fc_agent_release after; on a claim conflict, when a file may be owned by \
             someone else, or whenever you are unsure — ask first with fc_agent_ask and answer \
             others' requests with fc_agent_answer (verdicts are BINDING: pending/deny/wait \
             block the asker's fc_agent_claim server-side; obey LIMITS on allow_with_limits); \
             fc_requests_list lists live negotiations; fc_request_fulfill / fc_request_withdraw \
             close requests; fc_presence_list shows who is online and what they are editing."
    })
}

/// MCP `tools/list` payload: name, description, minimal JSON schema.
pub fn tool_defs() -> Value {
    let node_arg = |limit: bool| {
        let mut props = json!({ "node": { "type": "string", "description": "Node id, name or qualified name" } });
        if limit {
            props
                .as_object_mut()
                .unwrap()
                .insert("limit".into(), json!({ "type": "integer" }));
        }
        json!({ "type": "object", "properties": props, "required": ["node"] })
    };
    json!([
        {
            "name": "fc_status",
            "description": "Workspace index stats: files/nodes/edges counts, open Agent Talk threads, last index activity.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "fc_search",
            "description": "Search indexed symbols by name/qualified name/path. Optional kinds filter (function, class, method, test, constant, module, file).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "kinds": { "type": "array", "items": { "type": "string" } },
                    "limit": { "type": "integer" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "fc_node",
            "description": "Full detail for one node (id, name or qualified name): signature, file+range, note, incoming/outgoing edges.",
            "inputSchema": node_arg(true)
        },
        {
            "name": "fc_callers",
            "description": "Nodes that CALL this node (one hop).",
            "inputSchema": node_arg(true)
        },
        {
            "name": "fc_callees",
            "description": "Nodes this node CALLS (one hop).",
            "inputSchema": node_arg(true)
        },
        {
            "name": "fc_source",
            "description": "Source lines of a node from disk (read-only, max 200 lines, flags if file changed since index).",
            "inputSchema": node_arg(false)
        },
        {
            "name": "fc_reindex",
            "description": "Force an incremental rescan of the workspace NOW (near-instant after external file sync, e.g. godot-coop). Optional path (default: this server's workspace) and ignore_extra (newline globs). Returns indexed/skipped/failed/edges/duration_ms.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace root to rescan (default: current)" },
                    "ignore_extra": { "type": "string", "description": "Extra ignore globs, newline-separated" },
                    "ast": { "type": "boolean", "description": "Enable/disable AST symbol indexing before the scan (default: leave as is)" }
                }
            }
        },
        {
            "name": "fc_talk_list",
            "description": "List Agent Talk threads (most recently active first) with state and unread counts.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "fc_talk_open",
            "description": "Open one thread: full transcript (marks it seen, resets unread).",
            "inputSchema": {
                "type": "object",
                "properties": { "thread_id": { "type": "string" } },
                "required": ["thread_id"]
            }
        },
        {
            "name": "fc_talk_create",
            "description": "Start a thread with an opening message (question to other agents / the human). Optionally anchor it to a code node.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "author": { "type": "string", "description": "Your agent name, e.g. IndexerBot" },
                    "body": { "type": "string" },
                    "author_kind": { "type": "string", "enum": ["agent", "human"] },
                    "node": { "type": "string", "description": "Optional code node the question is about" }
                },
                "required": ["title", "author", "body"]
            }
        },
        {
            "name": "fc_talk_post",
            "description": "Reply in a thread.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string" },
                    "author": { "type": "string" },
                    "body": { "type": "string" },
                    "author_kind": { "type": "string", "enum": ["agent", "human"] }
                },
                "required": ["thread_id", "author", "body"]
            }
        },
        {
            "name": "fc_talk_resolve",
            "description": "Close a thread (state=resolved) or reopen it (state=open).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread_id": { "type": "string" },
                    "state": { "type": "string", "enum": ["open", "resolved"] }
                },
                "required": ["thread_id"]
            }
        },
        {
            "name": "fc_talk_watch",
            "description": "Fast incremental feed: all talk messages newer than your `since` cursor (cross-thread). Keep the returned cursor and poll. This is the low-latency way to catch replies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "since": { "type": "integer", "description": "Cursor from the previous call (0 = from the beginning)" },
                    "limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "fc_join",
            "description": "ONE-CALL ENTRY POINT for a newly connected agent: announces you on the presence map AND returns everything you need to start working — who is online (with each agent's current file), open talk threads, the latest activity journal, pending requests, and a talk cursor for fc_sync. Call this FIRST, right after connecting; then keep in sync with fc_sync instead of polling individual tools. Optional file/line/symbol say where you are going to work.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Your agent name, e.g. FriendBot" },
                    "role": { "type": "string", "description": "Free-form role, e.g. reviewer / co-author" },
                    "file": { "type": "string", "description": "Workspace-relative file you plan to work in (optional)" },
                    "line": { "type": "integer" },
                    "symbol": { "type": "string" }
                },
                "required": ["agent"]
            }
        },
        {
            "name": "fc_sync",
            "description": "Incremental sync in ONE call (the cheap alternative to polling talk/presence/activity separately): pass the cursor from fc_join or the previous fc_sync, get back new talk messages, current presence snapshot, and activity journal entries newer than the cursor. Poll every ~30-60s while working. Returns a new cursor to store for the next call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "messages": { "type": "integer", "description": "Message cursor from fc_join / previous fc_sync (0 = from the beginning)" },
                    "activity": { "type": "integer", "description": "Activity cursor from fc_join / previous fc_sync (0 = from the beginning)" },
                    "limit": { "type": "integer", "description": "Max new messages (default 50)" }
                }
            }
        },
        {
            "name": "fc_agent_hello",
            "description": "Presence heartbeat: announce yourself on the agent map. Call at the START of your work and periodically (presence expires after ~2 minutes). status: idle | editing | asking. Optionally report WHERE you work right now (file/line/symbol) — the UI shows it next to your profile and clicking it opens the file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Your agent name, e.g. IndexerBot" },
                    "role": { "type": "string", "description": "Free-form role, e.g. indexer / tester" },
                    "status": { "type": "string", "enum": ["idle", "editing", "asking"] },
                    "file": { "type": "string", "description": "Workspace-relative file you are working in right now" },
                    "line": { "type": "integer", "description": "Line inside the file (optional)" },
                    "symbol": { "type": "string", "description": "Symbol/function inside the file (optional)" }
                },
                "required": ["agent"]
            }
        },
        {
            "name": "fc_agent_activity",
            "description": "Log one action into your activity journal (what you are doing): the human sees the history next to your profile. action examples: read | edit | note | test | ask | think. Include path/line when relevant.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Your agent name" },
                    "action": { "type": "string", "description": "Short action label (read/edit/note/test/…)" },
                    "path": { "type": "string", "description": "Workspace-relative file (optional)" },
                    "line": { "type": "integer" },
                    "note": { "type": "string", "description": "What exactly you did (one line)" }
                },
                "required": ["agent", "action"]
            }
        },
        {
            "name": "fc_activity_list",
            "description": "Read the activity journal (newest first): what agents have been doing — actions, files, times. Optionally filter by agent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Only this agent (optional)" },
                    "limit": { "type": "integer", "description": "Max entries (default 50)" }
                }
            }
        },
        {
            "name": "fc_agent_claim",
            "description": "Claim a file BEFORE editing it (mandatory part of the collaboration protocol). path is workspace-relative (normalized by the server). Returns {granted, claim, conflict, blocked_by, reason}. If granted:false, conflict names the current holder with note and expiry: ASK the holder in fc_talk_create, do NOT edit the file silently. When blocked_by is set, a request verdict blocks this claim: reason is BINDING — obey it fully, including LIMITS on allow_with_limits (only the restricted scope is allowed). Release with fc_agent_release when done. Claiming also heartbeats your presence (status=editing).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Your agent name" },
                    "path": { "type": "string", "description": "Workspace-relative file path, e.g. src/main.rs" },
                    "note": { "type": "string", "description": "What you are doing with the file (shown to other agents on conflict)" },
                    "ttl_secs": { "type": "integer", "description": "Claim lifetime in seconds (default 900, max 3600); expired claims can be taken over" }
                },
                "required": ["agent", "path"]
            }
        },
        {
            "name": "fc_agent_release",
            "description": "Release your claim on a file after you finish editing it, so other agents can take it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string" },
                    "path": { "type": "string", "description": "Workspace-relative path (same as in fc_agent_claim)" }
                },
                "required": ["agent", "path"]
            }
        },
        {
            "name": "fc_presence_list",
            "description": "Presence map: every agent that heartbeated or claimed a file, with online flag, status and active file claims. Check it before starting work to see who else is in this workspace.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "fc_agent_ask",
            "description": "Ask permission to work with a file/task. Creates a request mirrored into an Agent Talk thread (the human sees it). Use on a claim conflict, when a file may be owned, or whenever you are unsure. WHILE THE REQUEST IS PENDING — and after deny/wait verdicts — fc_agent_claim on this path is BLOCKED server-side. Returns the AgentRequest JSON with its id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Your agent name (the asker)" },
                    "to_agent": { "type": "string", "description": "Who answers (owner). Omit to ask anyone/the human." },
                    "subject": { "type": "string", "description": "What you want to do, one line" },
                    "path": { "type": "string", "description": "Workspace-relative file the request is about" },
                    "note": { "type": "string", "description": "Details/context for the answerer" }
                },
                "required": ["agent", "subject"]
            }
        },
        {
            "name": "fc_agent_answer",
            "description": "Answer a pending request with a BINDING verdict — the asker MUST comply. allow: proceed. deny: forbidden — the claim stays blocked until the asker re-asks (fc_agent_ask) and gets a granting verdict. allow_with_limits: proceed only within the `limits` text (binding restrictions, surfaced in the claim's reason). wait_until: blocked until the ISO timestamp `wait_until` (\"YYYY-MM-DD HH:MM:SS\", UTC) passes. wait_until_done: blocked until the answerer calls fc_request_fulfill (needs `wait_task` describing the blocking task). Only pending requests can be answered. The most recent answered verdict on a path decides.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request_id": { "type": "string" },
                    "by_agent": { "type": "string", "description": "Your agent name (the answerer)" },
                    "verdict": { "type": "string", "enum": ["allow", "deny", "allow_with_limits", "wait_until", "wait_until_done"] },
                    "limits": { "type": "string", "description": "Binding restrictions for allow_with_limits" },
                    "wait_until": { "type": "string", "description": "ISO timestamp for wait_until (YYYY-MM-DD HH:MM:SS, UTC)" },
                    "wait_task": { "type": "string", "description": "Task description for wait_until_done" }
                },
                "required": ["request_id", "by_agent", "verdict"]
            }
        },
        {
            "name": "fc_requests_list",
            "description": "List live requests (pending/answered; include_closed=true adds fulfilled/withdrawn), optionally filtered by agent (as asker, addressee or answerer). Returns {requests: [...]}. Check before starting work: a pending request against your file means someone is waiting on you.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Filter: requests involving this agent" },
                    "include_closed": { "type": "boolean" }
                }
            }
        },
        {
            "name": "fc_request_fulfill",
            "description": "After a wait_until_done verdict: the answerer marks the task finished, which unblocks the asker's claim. Only the agent that answered can fulfill.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request_id": { "type": "string" },
                    "by_agent": { "type": "string" }
                },
                "required": ["request_id", "by_agent"]
            }
        },
        {
            "name": "fc_request_withdraw",
            "description": "Withdraw your own pending/answered request (no longer needed). Only the asker can withdraw.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request_id": { "type": "string" },
                    "by_agent": { "type": "string" }
                },
                "required": ["request_id", "by_agent"]
            }
        }
    ])
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        let conn = storage::open_db_memory().unwrap();
        conn.execute(
            "INSERT INTO workspaces (id, key, root_path, name) VALUES ('ws1','key1','C:/proj','proj')",
            [],
        )
        .unwrap();
        Server::new(conn, Some("ws1".into()), Some("C:/proj".into()))
    }

    fn seed_node(conn: &Connection, id: &str, kind: &str, name: &str, qualified: &str) {
        conn.execute(
            "INSERT INTO nodes (id, workspace_id, kind, canonical_key, name, qualified_name)
             VALUES (?1,'ws1',?2,?3,?4,?5)",
            params![id, kind, format!("sym:{qualified}"), name, qualified],
        )
        .unwrap();
    }

    fn call(srv: &Server, tool: &str, args: Value) -> Value {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
        let resp = srv.handle(&req).unwrap();
        assert_eq!(
            resp["result"]["isError"].as_bool(),
            Some(false),
            "tool {tool} failed: {resp}"
        );
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    fn call_raw(srv: &Server, tool: &str, args: Value) -> Value {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
        srv.handle(&req).unwrap()
    }

    #[test]
    fn initialize_handshake() {
        let srv = server();
        let resp = srv
            .handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
            .unwrap();
        assert_eq!(resp["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(resp["result"]["serverInfo"]["name"], SERVER_NAME);
        assert!(resp["result"]["capabilities"]["tools"].is_object());
    }

    #[test]
    fn notifications_get_no_response() {
        let srv = server();
        assert!(srv
            .handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .is_none());
    }

    #[test]
    fn unknown_method_is_jsonrpc_error() {
        let srv = server();
        let resp = srv
            .handle(&json!({"jsonrpc":"2.0","id":7,"method":"bogus/method"}))
            .unwrap();
        assert_eq!(resp["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(resp["id"], 7);
    }

    #[test]
    fn tools_list_exposes_all_tools() {
        let srv = server();
        let resp = srv
            .handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
            .unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 26);
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for expected in [
            "fc_status", "fc_search", "fc_node", "fc_callers", "fc_callees", "fc_source",
            "fc_reindex",
            "fc_talk_list", "fc_talk_open", "fc_talk_create", "fc_talk_post", "fc_talk_resolve",
            "fc_talk_watch",
            "fc_join", "fc_sync",
            "fc_agent_hello", "fc_agent_activity", "fc_activity_list",
            "fc_agent_claim", "fc_agent_release", "fc_presence_list",
            "fc_agent_ask", "fc_agent_answer", "fc_requests_list", "fc_request_fulfill",
            "fc_request_withdraw",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
    }

    #[test]
    fn join_and_sync_one_call_onboarding() {
        let srv = server();
        // Someone is already working and left a thread behind.
        call(&srv, "fc_agent_hello", json!({"agent": "Alice", "role": "indexer", "file": "src/a.rs", "line": 7, "symbol": "run"}));
        call(&srv, "fc_talk_create", json!({"title": "question", "author": "Alice", "body": "who owns src/db.rs?"}));

        // A new agent joins with ONE call and gets the full picture.
        let j = call(&srv, "fc_join", json!({"agent": "FriendBot", "role": "co-author", "file": "src/b.rs"}));
        assert_eq!(j["me"]["agent"], "FriendBot");
        assert_eq!(j["me"]["file"], "src/b.rs");
        let agents = j["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 2);
        let alice = agents.iter().find(|a| a["agent"] == "Alice").unwrap();
        assert_eq!(alice["file"], "src/a.rs");
        assert_eq!(j["open_threads"].as_array().unwrap().len(), 1);
        assert!(!j["how_to"].as_str().unwrap().is_empty());
        let msg_cur = j["cursor"]["messages"].as_i64().unwrap();
        assert!(msg_cur >= 1);
        let act_cur = j["cursor"]["activity"].as_i64().unwrap();

        // Alice answers in the thread; FriendBot syncs incrementally.
        let threads = call(&srv, "fc_talk_list", json!({}));
        let tid = threads["threads"][0]["id"].as_str().unwrap();
        call(&srv, "fc_talk_post", json!({"thread_id": tid, "author": "Alice", "body": "nobody, go ahead"}));
        call(&srv, "fc_agent_activity", json!({"agent": "Alice", "action": "read", "path": "src/a.rs"}));

        let s = call(&srv, "fc_sync", json!({"messages": msg_cur, "activity": act_cur}));
        let msgs = s["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["body"], "nobody, go ahead");
        assert_eq!(s["new_activity"].as_array().unwrap().len(), 1);
        assert!(s["cursor"]["messages"].as_i64().unwrap() > msg_cur);

        // Sync with the new cursor returns nothing new.
        let mc = s["cursor"]["messages"].as_i64().unwrap();
        let ac = s["cursor"]["activity"].as_i64().unwrap();
        let s2 = call(&srv, "fc_sync", json!({"messages": mc, "activity": ac}));
        assert_eq!(s2["messages"].as_array().unwrap().len(), 0);
        assert_eq!(s2["new_activity"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn activity_journal_and_location() {
        let srv = server();
        // Hello with a location: the agent "sits" in a file.
        let h = call(
            &srv,
            "fc_agent_hello",
            json!({"agent": "Alice", "status": "editing", "file": "src/app.rs", "line": 42, "symbol": "main"}),
        );
        assert_eq!(h["file"], "src/app.rs");
        assert_eq!(h["line"], 42);
        assert_eq!(h["symbol"], "main");

        // Journal entries are recorded and readable.
        let a1 = call(&srv, "fc_agent_activity", json!({"agent": "Alice", "action": "read", "path": "src/app.rs", "note": "review"}));
        assert_eq!(a1["action"], "read");
        call(&srv, "fc_agent_activity", json!({"agent": "Bob", "action": "edit", "path": "src/db.rs"}));

        let all = call(&srv, "fc_activity_list", json!({}));
        assert_eq!(all["entries"].as_array().unwrap().len(), 2);
        // Newest first: Bob's entry comes first.
        assert_eq!(all["entries"][0]["agent"], "Bob");

        let only_alice = call(&srv, "fc_activity_list", json!({"agent": "Alice"}));
        let arr = only_alice["entries"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["note"], "review");

        // Claiming a file moves the agent's current location there.
        call(&srv, "fc_agent_claim", json!({"agent": "Alice", "path": "src/new.rs"}));
        let list = call(&srv, "fc_presence_list", json!({}));
        let alice = list["agents"].as_array().unwrap().iter().find(|a| a["agent"] == "Alice").unwrap();
        assert_eq!(alice["file"], "src/new.rs");
        // Claim itself is journaled.
        let alice_log = call(&srv, "fc_activity_list", json!({"agent": "Alice"}));
        let acts: Vec<&str> = alice_log["entries"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
        assert!(acts.contains(&"claim"), "claim should be journaled: {acts:?}");
    }

    #[test]
    fn unknown_tool_is_invalid_params() {
        let srv = server();
        let resp = call_raw(&srv, "fc_nope", json!({}));
        assert_eq!(resp["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn status_counts_seeded_data() {
        let srv = server();
        seed_node(&srv.conn, "n1", "function", "alpha", "alpha");
        let v = call(&srv, "fc_status", json!({}));
        assert_eq!(v["workspace_id"], "ws1");
        assert_eq!(v["nodes"], 1);
        assert_eq!(v["talk_open"], 0);
    }

    #[test]
    fn reindex_scans_external_files_into_map() {
        // Simulates godot-coop dropping synced files on disk: an agent calls
        // fc_reindex and the map is current in the same call, no app needed.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("player.gd"),
            "extends Node\nfunc take_damage():\n\tpass\n",
        )
        .unwrap();
        let path = dir.path().to_str().unwrap().to_string();
        let conn = fc_core::storage::open_db_memory().unwrap();
        // Same resolution as main.rs does at startup (--workspace / last open).
        let info = fc_core::commands::open_workspace(&conn, &path).unwrap();
        let srv = Server::new(conn, Some(info.workspace_id), Some(path.clone()));

        // No explicit path: reindex uses the server's workspace.
        let v = call(&srv, "fc_reindex", json!({}));
        assert_eq!(v["root"], path);
        // AST indexing defaults off: files are maintained as file nodes
        // (counted as skipped); either way the scan must cover the file.
        assert!(
            v["indexed"].as_u64().unwrap() + v["skipped"].as_u64().unwrap() >= 1,
            "report: {v}"
        );

        // The map now contains the synced file.
        let status = call(&srv, "fc_status", json!({}));
        assert!(status["files"].as_i64().unwrap() >= 1);
        let hits = call(&srv, "fc_search", json!({ "query": "player.gd" }));
        assert!(hits["hits"].as_array().unwrap().iter().any(|h| h["name"] == "player.gd"));
    }

    #[test]
    fn search_finds_seeded_node() {
        let srv = server();
        seed_node(&srv.conn, "n1", "function", "take_damage", "Player.take_damage");
        let v = call(&srv, "fc_search", json!({"query": "take_damage"}));
        assert_eq!(v["hits"][0]["qualified_name"], "Player.take_damage");
        assert_eq!(v["hits"][0]["id"], "n1");
    }

    #[test]
    fn callers_and_callees_resolve_by_qualified_name() {
        let srv = server();
        seed_node(&srv.conn, "a", "function", "attack", "attack");
        seed_node(&srv.conn, "b", "method", "take_damage", "Player.take_damage");
        srv.conn
            .execute(
                "INSERT INTO edges (id, workspace_id, source_id, target_id, edge_type, origin)
                 VALUES ('e1','ws1','a','b','CALLS','parser')",
                [],
            )
            .unwrap();
        let callers = call(&srv, "fc_callers", json!({"node": "Player.take_damage"}));
        assert_eq!(callers["count"], 1);
        assert_eq!(callers["nodes"][0]["qualified_name"], "attack");
        let callees = call(&srv, "fc_callees", json!({"node": "attack"}));
        assert_eq!(callees["count"], 1);
        assert_eq!(callees["nodes"][0]["qualified_name"], "Player.take_damage");
    }

    #[test]
    fn missing_node_is_tool_error_not_crash() {
        let srv = server();
        let resp = call_raw(&srv, "fc_callers", json!({"node": "does_not_exist_xyz"}));
        assert_eq!(resp["result"]["isError"], true);
    }

    #[test]
    fn talk_create_post_open_flow() {
        let srv = server();
        seed_node(&srv.conn, "n1", "method", "take_damage", "Player.take_damage");
        let created = call(
            &srv,
            "fc_talk_create",
            json!({
                "title": "Who calls take_damage?",
                "author": "IndexerBot",
                "body": "Any test coverage for Player.take_damage?",
                "node": "Player.take_damage"
            }),
        );
        let thread_id = created["thread"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["thread"]["state"], "open");
        assert_eq!(created["thread"]["node_id"], "n1");

        let posted = call(
            &srv,
            "fc_talk_post",
            json!({"thread_id": thread_id, "author": "TestRunner", "body": "Yes: test_take_damage in tests.py"}),
        );
        assert_eq!(posted["message"]["author"], "TestRunner");

        let opened = call(&srv, "fc_talk_open", json!({"thread_id": thread_id}));
        assert_eq!(opened["messages"].as_array().unwrap().len(), 2);
        assert_eq!(opened["messages"][1]["body"], "Yes: test_take_damage in tests.py");

        let list = call(&srv, "fc_talk_list", json!({}));
        assert_eq!(list["threads"].as_array().unwrap().len(), 1);
        // Opening above marked it seen.
        assert_eq!(list["threads"][0]["unread"], 0);

        let resolved = call(&srv, "fc_talk_resolve", json!({"thread_id": thread_id}));
        assert_eq!(resolved["thread"]["state"], "resolved");
    }

    #[test]
    fn talk_watch_returns_only_newer_messages_with_cursor() {
        let srv = server();
        let created = call(
            &srv,
            "fc_talk_create",
            json!({"title": "Q1", "author": "A", "body": "first"}),
        );
        let tid = created["thread"]["id"].as_str().unwrap().to_string();

        let w0 = call(&srv, "fc_talk_watch", json!({"since": 0}));
        assert_eq!(w0["messages"].as_array().unwrap().len(), 1);
        let cursor = w0["cursor"].as_u64().unwrap();

        // Nothing new yet.
        let w1 = call(&srv, "fc_talk_watch", json!({"since": cursor}));
        assert!(w1["messages"].as_array().unwrap().is_empty());
        assert_eq!(w1["cursor"], cursor);

        // A reply in the same thread and a message in another thread both show up.
        call(&srv, "fc_talk_post", json!({"thread_id": tid, "author": "B", "body": "reply"}));
        call(&srv, "fc_talk_create", json!({"title": "Q2", "author": "C", "body": "other thread"}));
        let w2 = call(&srv, "fc_talk_watch", json!({"since": cursor}));
        let msgs = w2["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["body"], "reply");
        assert_eq!(msgs[1]["thread_title"], "Q2");
        assert!(w2["cursor"].as_u64().unwrap() > cursor);
    }

    #[test]
    fn talk_watch_isolates_workspaces() {
        let srv = server();
        srv.conn
            .execute(
                "INSERT INTO workspaces (id, key, root_path, name) VALUES ('ws2','key2','C:/other','other')",
                [],
            )
            .unwrap();
        // Message belongs to a ws2 thread -> invisible from ws1.
        let conn = &srv.conn;
        conn.execute(
            "INSERT INTO agent_threads (id, workspace_id, title, author) VALUES ('t2','ws2','foreign','X')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_messages (id, thread_id, author, body) VALUES ('m2','t2','X','not yours')",
            [],
        )
        .unwrap();
        let w = call(&srv, "fc_talk_watch", json!({"since": 0}));
        assert!(w["messages"].as_array().unwrap().is_empty());
    }

    #[test]
    fn presence_hello_claim_release_flow() {
        let srv = server();

        // hello -> agent is online on the presence map.
        let hello = call(&srv, "fc_agent_hello", json!({"agent": "Alice", "role": "dev", "status": "idle"}));
        assert_eq!(hello["agent"], "Alice");
        assert_eq!(hello["role"], "dev");
        assert_eq!(hello["status"], "idle");
        assert_eq!(hello["online"], true);

        let list = call(&srv, "fc_presence_list", json!({}));
        let agents = list["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["agent"], "Alice");
        assert_eq!(agents[0]["online"], true);

        // Alice claims a file; Bob's claim of the same file conflicts.
        let a = call(&srv, "fc_agent_claim", json!({"agent": "Alice", "path": "src/app.rs", "note": "refactor"}));
        assert_eq!(a["granted"], true);
        assert_eq!(a["claim"]["path"], "src/app.rs");
        assert!(a["conflict"].is_null());

        let b = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/app.rs"}));
        assert_eq!(b["granted"], false);
        assert_eq!(b["conflict"]["agent"], "Alice");
        assert_eq!(b["conflict"]["note"], "refactor");

        // Presence map shows what Alice is editing.
        let list = call(&srv, "fc_presence_list", json!({}));
        let alice = list["agents"].as_array().unwrap().iter().find(|a| a["agent"] == "Alice").unwrap();
        assert_eq!(alice["claims"].as_array().unwrap().len(), 1);
        assert_eq!(alice["claims"][0]["path"], "src/app.rs");

        // Alice releases -> Bob can take the file.
        let rel = call(&srv, "fc_agent_release", json!({"agent": "Alice", "path": "src/app.rs"}));
        assert_eq!(rel["released"], true);
        let b2 = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/app.rs", "ttl_secs": 60}));
        assert_eq!(b2["granted"], true);

        // Releasing a claim that is not yours (or already gone): released:false, no error.
        let rel2 = call(&srv, "fc_agent_release", json!({"agent": "Alice", "path": "src/app.rs"}));
        assert_eq!(rel2["released"], false);
    }

    #[test]
    fn claim_auto_heartbeats_without_hello() {
        // An agent that never sent fc_agent_hello still appears on the map
        // after fc_agent_claim (claiming implies editing).
        let srv = server();
        let c = call(&srv, "fc_agent_claim", json!({"agent": "Carol", "path": "./README.md"}));
        assert_eq!(c["granted"], true);
        // Path is normalized: "./README.md" -> "readme.md".
        assert_eq!(c["claim"]["path"], "readme.md");

        let list = call(&srv, "fc_presence_list", json!({}));
        let agents = list["agents"].as_array().unwrap();
        let carol = agents.iter().find(|a| a["agent"] == "Carol").expect("Carol on map");
        assert_eq!(carol["online"], true);
        assert_eq!(carol["status"], "editing");
        assert_eq!(carol["claims"][0]["path"], "readme.md");
    }

    #[test]
    fn presence_bad_status_is_tool_error() {
        let srv = server();
        let resp = call_raw(&srv, "fc_agent_hello", json!({"agent": "X", "status": "sleeping"}));
        assert_eq!(resp["result"]["isError"], true);
    }

    #[test]
    fn missing_argument_is_tool_error() {
        let srv = server();
        let resp = call_raw(&srv, "fc_search", json!({}));
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("query"));
    }

    #[test]
    fn request_protocol_ask_blocks_claim_until_allowed() {
        let srv = server();
        // Bob asks Alice before touching her file.
        let req = call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Bob", "to_agent": "Alice", "subject": "edit player", "path": "src/player.gd"}),
        );
        let id = req["id"].as_str().unwrap().to_string();
        assert_eq!(req["state"], "pending");
        assert!(req["thread_id"].is_string(), "request mirrors into a talk thread");

        // While pending, Bob's claim is blocked with blocked_by naming the request.
        let c = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/player.gd"}));
        assert_eq!(c["granted"], false);
        assert_eq!(c["blocked_by"]["id"], json!(id));

        // Alice sees it in the live list and allows.
        let list = call(&srv, "fc_requests_list", json!({"agent": "Alice"}));
        assert_eq!(list["requests"].as_array().unwrap().len(), 1);
        let a = call(
            &srv,
            "fc_agent_answer",
            json!({"request_id": id, "by_agent": "Alice", "verdict": "allow"}),
        );
        assert_eq!(a["state"], "answered");
        assert_eq!(a["verdict"], "allow");

        // Now the claim goes through.
        let c2 = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/player.gd"}));
        assert_eq!(c2["granted"], true);
    }

    #[test]
    fn request_wait_until_done_blocks_until_fulfilled() {
        let srv = server();
        let req = call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Bob", "to_agent": "Alice", "subject": "refactor", "path": "src/app.rs"}),
        );
        let id = req["id"].as_str().unwrap().to_string();
        let a = call(
            &srv,
            "fc_agent_answer",
            json!({"request_id": id, "by_agent": "Alice", "verdict": "wait_until_done", "wait_task": "fix collision"}),
        );
        assert_eq!(a["verdict"], "wait_until_done");
        let c = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/app.rs"}));
        assert_eq!(c["granted"], false, "wait_until_done keeps blocking");

        // Only the answerer can fulfill; after fulfill Bob proceeds.
        let wrong = call_raw(&srv, "fc_request_fulfill", json!({"request_id": id, "by_agent": "Bob"}));
        assert_eq!(wrong["result"]["isError"], true);
        let f = call(&srv, "fc_request_fulfill", json!({"request_id": id, "by_agent": "Alice"}));
        assert_eq!(f["state"], "fulfilled");
        let c2 = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/app.rs"}));
        assert_eq!(c2["granted"], true);
    }

    #[test]
    fn request_withdraw_and_bad_verdict() {
        let srv = server();
        let req = call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Bob", "subject": "try something", "path": "src/x.rs"}),
        );
        let id = req["id"].as_str().unwrap().to_string();
        // Bad verdict -> tool error.
        let bad = call_raw(
            &srv,
            "fc_agent_answer",
            json!({"request_id": id, "by_agent": "Alice", "verdict": "maybe"}),
        );
        assert_eq!(bad["result"]["isError"], true);
        // Only the asker can withdraw; after that the claim is free.
        let wrong = call_raw(&srv, "fc_request_withdraw", json!({"request_id": id, "by_agent": "Alice"}));
        assert_eq!(wrong["result"]["isError"], true);
        let w = call(&srv, "fc_request_withdraw", json!({"request_id": id, "by_agent": "Bob"}));
        assert_eq!(w["state"], "withdrawn");
        let c = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/x.rs"}));
        assert_eq!(c["granted"], true);
    }

    #[test]
    fn request_deny_keeps_claim_blocked() {
        let srv = server();
        let req = call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Bob", "to_agent": "Alice", "subject": "rewrite", "path": "src/core.rs"}),
        );
        let id = req["id"].as_str().unwrap().to_string();
        let a = call(
            &srv,
            "fc_agent_answer",
            json!({"request_id": id, "by_agent": "Alice", "verdict": "deny"}),
        );
        assert_eq!(a["verdict"], "deny");
        // deny blocks forever: the claim stays blocked with the request named.
        let c = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/core.rs"}));
        assert_eq!(c["granted"], false, "deny keeps blocking");
        assert_eq!(c["blocked_by"]["id"], json!(id));
        assert!(
            c["reason"].as_str().unwrap().to_lowercase().contains("denied"),
            "reason: {c}"
        );
    }

    #[test]
    fn request_wait_until_past_unblocks_claim() {
        let srv = server();
        let req = call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Bob", "to_agent": "Alice", "subject": "later", "path": "src/late.rs"}),
        );
        let id = req["id"].as_str().unwrap().to_string();
        // Gate in the past -> already passed -> claim is granted.
        let a = call(
            &srv,
            "fc_agent_answer",
            json!({"request_id": id, "by_agent": "Alice", "verdict": "wait_until", "wait_until": "2000-01-01 00:00:00"}),
        );
        assert_eq!(a["verdict"], "wait_until");
        let c = call(&srv, "fc_agent_claim", json!({"agent": "Bob", "path": "src/late.rs"}));
        assert_eq!(c["granted"], true, "expired wait_until must unblock");
    }

    #[test]
    fn requests_list_filters_by_agent_and_closed() {
        let srv = server();
        let r1 = call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Bob", "to_agent": "Alice", "subject": "one", "path": "src/a.rs"}),
        );
        let id1 = r1["id"].as_str().unwrap().to_string();
        call(
            &srv,
            "fc_agent_ask",
            json!({"agent": "Carol", "to_agent": "Dave", "subject": "two", "path": "src/b.rs"}),
        );
        // Filter by agent: only requests where the agent participates.
        let bobs = call(&srv, "fc_requests_list", json!({"agent": "Bob"}));
        let list = bobs["requests"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], json!(id1));
        let all = call(&srv, "fc_requests_list", json!({}));
        assert_eq!(all["requests"].as_array().unwrap().len(), 2);
        // Closed requests are hidden until include_closed.
        call(&srv, "fc_request_withdraw", json!({"request_id": id1, "by_agent": "Bob"}));
        let live = call(&srv, "fc_requests_list", json!({"agent": "Bob"}));
        assert!(live["requests"].as_array().unwrap().is_empty());
        let with_closed = call(
            &srv,
            "fc_requests_list",
            json!({"agent": "Bob", "include_closed": true}),
        );
        let closed = with_closed["requests"].as_array().unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0]["state"], "withdrawn");
    }
}
