//! Peer sync (contract v8, migration 0010): offline-first replication of
//! user data (notes, agent-talk threads/messages, activity) and project files
//! between two FriendlyCode instances connected through the shared fc-mcp
//! server (LAN or ngrok).
//!
//! Design rules (why it looks like this):
//! - **Offline-first.** Every side writes only to its local DB. A background
//!   engine in the desktop shell exchanges deltas whenever the peer answers.
//! - **Identity across machines.** Node ids are UUIDv5 over the LOCAL
//!   workspace path, so they differ per machine: notes and thread anchors
//!   travel by node `canonical_key` and are re-resolved on import.
//!   Thread/message ids are UUIDv4 — globally unique, merge = insert-if-absent
//!   + last-write-wins on mutable fields (`updated_at`).
//! - **Files, git-style.** Each side keeps `base_hash` (content hash as of the
//!   last agreed exchange) in `sync_state`. A push carries (rel, base_hash,
//!   body); the receiver applies it only if its file still hashes to
//!   `base_hash`, otherwise BOTH sides record a conflict and the local file is
//!   never silently overwritten.
//! - **Small payloads.** Deltas carry file *metadata* (rel+hash); bodies are
//!   fetched one-by-one with `file_get`, so a flaky ngrok link never loses a
//!   whole batch.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::hash::content_hash;
use crate::ignore::IgnoreRules;
use crate::workspace::WorkspaceRoot;

/// Max file size synced as text (bytes). Bigger files are skipped with a note.
pub const MAX_SYNC_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Cap for one delta stream (notes/threads/messages each).
pub const DELTA_CAP: i64 = 2000;
/// Cap for one activity export batch.
pub const ACTIVITY_CAP: i64 = 500;
/// Max changed files reported per scan cycle (freshest first).
pub const SCAN_CAP: usize = 200;

// ---------------------------------------------------------------------------
// Delta payloads (wire format of fc_delta_export / fc_delta_import)
// ---------------------------------------------------------------------------

/// A note travelling by node canonical key (ids are machine-local).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteDelta {
    pub canonical_key: String,
    pub body: String,
    pub updated_at: String,
}

/// A thread with its transcript. `node_canon` is the anchor resolved by key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadDelta {
    pub id: String,
    pub title: String,
    pub author: String,
    pub node_canon: Option<String>,
    pub state: String,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<MessageDelta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageDelta {
    pub id: String,
    pub author: String,
    pub author_kind: String,
    pub body: String,
    pub created_at: String,
}

/// Activity journal row (append-only; deduped by content hash on import).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityDelta {
    pub agent: String,
    pub action: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<i64>,
    #[serde(default)]
    pub note: Option<String>,
    pub at: String,
}

/// File metadata: what changed on the sender, bodies fetched on demand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileMeta {
    pub rel_path: String,
    pub hash: String,
    pub mtime: i64,
}

/// One replication delta in both directions (same shape host <-> friend).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Delta {
    /// Workspace name (informational; peers may have different roots).
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default)]
    pub notes: Vec<NoteDelta>,
    #[serde(default)]
    pub threads: Vec<ThreadDelta>,
    #[serde(default)]
    pub activity: Vec<ActivityDelta>,
    #[serde(default)]
    pub files: Vec<FileMeta>,
    /// Sender cursor for its activity stream (max local activity id exported).
    #[serde(default)]
    pub activity_cursor: i64,
}

/// Result of importing a delta, so the caller can log/report what moved.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportReport {
    pub notes_applied: usize,
    pub notes_pending: usize, // target node not indexed here yet
    pub threads_new: usize,
    pub threads_updated: usize,
    pub messages_new: usize,
    pub activity_new: usize,
    /// Files the sender says changed; receiver should fetch+apply them.
    pub files_to_fetch: Vec<FileMeta>,
}

// ---------------------------------------------------------------------------
// sync_config / sync_cursors helpers
// ---------------------------------------------------------------------------

pub fn config_get(conn: &Connection, key: &str) -> Result<Option<String>, CoreError> {
    conn.query_row(
        "SELECT value FROM sync_config WHERE key = ?1",
        [key],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| CoreError::Storage(e.to_string()))
}

pub fn config_set(conn: &Connection, key: &str, value: &str) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO sync_config (key, value, updated_at) VALUES (?1, ?2, datetime('now'))
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')",
        params![key, value],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(())
}

/// Full sync config for the UI: peer_url, peer_key, enabled, self_name.
pub fn config_all(conn: &Connection) -> Result<std::collections::BTreeMap<String, String>, CoreError> {
    let mut out = std::collections::BTreeMap::new();
    for key in ["peer_url", "peer_key", "enabled", "self_name"] {
        if let Some(v) = config_get(conn, key)? {
            out.insert(key.to_string(), v);
        }
    }
    Ok(out)
}

fn cursor_get(conn: &Connection, key: &str) -> Result<i64, CoreError> {
    Ok(conn
        .query_row("SELECT value FROM sync_cursors WHERE key = ?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0))
}

fn cursor_set(conn: &Connection, key: &str, value: i64) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO sync_cursors (key, value, updated_at) VALUES (?1, ?2, datetime('now'))
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')",
        params![key, value.to_string()],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Export (our side -> peer)
// ---------------------------------------------------------------------------

/// Build the outgoing delta: all notes/threads (small, idempotent LWW merge),
/// activity newer than our export cursor, and files marked pending by the
/// local scanner. Export is idempotent — importing twice changes nothing.
/// `root` is used to compute the CURRENT hash of pending files (base_hash in
/// sync_state is the last agreed hash, not the present content).
pub fn export_delta(conn: &Connection, workspace_id: &str, root: Option<&WorkspaceRoot>) -> Result<Delta, CoreError> {
    let mut delta = Delta::default();

    delta.workspace_name = conn
        .query_row(
            "SELECT name FROM workspaces WHERE id = ?1",
            [workspace_id],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_default();

    // Notes joined to their node canonical key (machine-independent identity).
    let mut stmt = conn
        .prepare(
            "SELECT n.canonical_key, nn.body, nn.updated_at
             FROM node_notes nn JOIN nodes n ON n.id = nn.node_id
             WHERE n.workspace_id = ?1
             ORDER BY nn.updated_at DESC LIMIT ?2",
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![workspace_id, DELTA_CAP], |r| {
            Ok(NoteDelta {
                canonical_key: r.get(0)?,
                body: r.get(1)?,
                updated_at: r.get(2)?,
            })
        })
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    delta.notes = rows.collect::<Result<Vec<_>, _>>().map_err(|e| CoreError::Storage(e.to_string()))?;

    // Threads with transcripts.
    let mut stmt = conn
        .prepare(
            "SELECT t.id, t.title, t.author, n.canonical_key, t.state, t.created_at, t.updated_at
             FROM agent_threads t LEFT JOIN nodes n ON n.id = t.node_id
             WHERE t.workspace_id = ?1
             ORDER BY t.updated_at DESC LIMIT ?2",
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let threads: Vec<ThreadDelta> = stmt
        .query_map(params![workspace_id, DELTA_CAP], |r| {
            Ok(ThreadDelta {
                id: r.get(0)?,
                title: r.get(1)?,
                author: r.get(2)?,
                node_canon: r.get(3)?,
                state: r.get(4)?,
                created_at: r.get(5)?,
                updated_at: r.get(6)?,
                messages: Vec::new(),
            })
        })
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    delta.threads = threads;
    for t in &mut delta.threads {
        let mut ms = conn
            .prepare(
                "SELECT id, author, author_kind, body, created_at
                 FROM agent_messages WHERE thread_id = ?1 ORDER BY created_at LIMIT ?2",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        t.messages = ms
            .query_map(params![t.id, DELTA_CAP], |r| {
                Ok(MessageDelta {
                    id: r.get(0)?,
                    author: r.get(1)?,
                    author_kind: r.get(2)?,
                    body: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
    }

    // Activity: append-only stream after our exported cursor.
    let since = cursor_get(conn, "export_activity")?;
    let mut stmt = conn
        .prepare(
            "SELECT agent, action, path, line, note, at, id FROM agent_activity
             WHERE workspace_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let mut max_id = since;
    let rows = stmt
        .query_map(params![workspace_id, since, ACTIVITY_CAP], |r| {
            let id: i64 = r.get(6)?;
            max_id = max_id.max(id);
            Ok(ActivityDelta {
                agent: r.get(0)?,
                action: r.get(1)?,
                path: r.get(2)?,
                line: r.get(3)?,
                note: r.get(4)?,
                at: r.get(5)?,
            })
        })
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    delta.activity = rows.collect::<Result<Vec<_>, _>>().map_err(|e| CoreError::Storage(e.to_string()))?;
    delta.activity_cursor = max_id;

    // Files the local scanner marked pending.
    let mut stmt = conn
        .prepare(
            "SELECT entity_key, base_hash FROM sync_state
             WHERE entity = 'file' AND status = 'pending' ORDER BY updated_at DESC LIMIT ?1",
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let mut files = Vec::new();
    for row in stmt
        .query_map(params![SCAN_CAP as i64], |r| Ok(r.get::<_, String>(0)?))
        .map_err(|e| CoreError::Storage(e.to_string()))?
    {
        let rel = row.map_err(|e| CoreError::Storage(e.to_string()))?;
        // Current content hash from disk; skip when the file vanished.
        let hash = match root {
            Some(r) => match std::fs::read(r.root.join(&rel)) {
                Ok(b) if (b.len() as u64) <= MAX_SYNC_FILE_BYTES && !b.contains(&0) => content_hash(&b),
                _ => continue,
            },
            // No filesystem context (MCP server without workspace path): fall
            // back to the stored base hash — receiver re-checks anyway.
            None => match conn
                .query_row(
                    "SELECT base_hash FROM sync_state WHERE entity = 'file' AND entity_key = ?1",
                    [&rel],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(|e| CoreError::Storage(e.to_string()))?
            {
                Some(Some(h)) => h,
                _ => continue,
            },
        };
        let mtime = root.map(|r| mtime_millis(&r.root.join(&rel))).unwrap_or(0);
        files.push(FileMeta { rel_path: rel, hash, mtime });
    }
    delta.files = files;

    Ok(delta)
}

/// Remember that our activity up to `cursor` was handed to the peer.
pub fn note_activity_exported(conn: &Connection, cursor: i64) -> Result<(), CoreError> {
    let cur = cursor_get(conn, "export_activity")?;
    if cursor > cur {
        cursor_set(conn, "export_activity", cursor)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Import (peer -> our side), idempotent LWW merge
// ---------------------------------------------------------------------------

pub fn import_delta(
    conn: &Connection,
    workspace_id: &str,
    delta: &Delta,
) -> Result<ImportReport, CoreError> {
    let mut rep = ImportReport::default();

    // Notes: resolve node by canonical_key; park in pending when unknown.
    for n in &delta.notes {
        let node_id: Option<String> = conn
            .query_row(
                "SELECT id FROM nodes WHERE workspace_id = ?1 AND canonical_key = ?2 LIMIT 1",
                params![workspace_id, n.canonical_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let Some(node_id) = node_id else {
            conn.execute(
                "INSERT INTO sync_pending_notes (canonical_key, body, remote_at, updated_at)
                 VALUES (?1, ?2, ?3, datetime('now'))
                 ON CONFLICT(canonical_key) DO UPDATE SET
                    body = excluded.body, remote_at = excluded.remote_at,
                    updated_at = datetime('now')
                 WHERE excluded.remote_at > sync_pending_notes.remote_at
                    OR (excluded.remote_at = sync_pending_notes.remote_at AND excluded.body != sync_pending_notes.body)",
                params![n.canonical_key, n.body, n.updated_at],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
            rep.notes_pending += 1;
            continue;
        };
        if n.body.trim().is_empty() {
            conn.execute("DELETE FROM node_notes WHERE node_id = ?1", [&node_id])
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            rep.notes_applied += 1;
            continue;
        }
        // LWW: apply only when the remote copy is fresher or differs.
        let changed = conn
            .execute(
                "INSERT INTO node_notes (node_id, body, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT(node_id) DO UPDATE SET
                    body = excluded.body, updated_at = excluded.updated_at
                 WHERE excluded.updated_at >= node_notes.updated_at
                   AND excluded.body != node_notes.body",
                params![node_id, n.body, n.updated_at],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        if changed > 0 {
            rep.notes_applied += 1;
        }
    }

    // Threads: insert-if-absent, LWW on title/state; anchor re-resolved by key.
    for t in &delta.threads {
        let anchor: Option<String> = match &t.node_canon {
            Some(canon) => conn
                .query_row(
                    "SELECT id FROM nodes WHERE workspace_id = ?1 AND canonical_key = ?2 LIMIT 1",
                    params![workspace_id, canon],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| CoreError::Storage(e.to_string()))?,
            None => None,
        };
        let exists: Option<String> = conn
            .query_row("SELECT updated_at FROM agent_threads WHERE id = ?1", [&t.id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        match exists {
            None => {
                conn.execute(
                    "INSERT INTO agent_threads
                        (id, workspace_id, title, author, node_id, state, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![t.id, workspace_id, t.title, t.author, anchor, t.state, t.created_at, t.updated_at],
                )
                .map_err(|e| CoreError::Storage(e.to_string()))?;
                rep.threads_new += 1;
            }
            Some(local_at) => {
                if t.updated_at > local_at {
                    conn.execute(
                        "UPDATE agent_threads SET title = ?2, state = ?3, node_id = COALESCE(?4, node_id),
                            updated_at = ?5 WHERE id = ?1",
                        params![t.id, t.title, t.state, anchor, t.updated_at],
                    )
                    .map_err(|e| CoreError::Storage(e.to_string()))?;
                    rep.threads_updated += 1;
                }
            }
        }
        // Messages: append-only, dedup by UUIDv4 id.
        for m in &t.messages {
            let n = conn
                .execute(
                    "INSERT INTO agent_messages (id, thread_id, author, author_kind, body, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO NOTHING",
                    params![m.id, t.id, m.author, m.author_kind, m.body, m.created_at],
                )
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            if n > 0 {
                rep.messages_new += 1;
            }
        }
    }

    // Activity: dedupe by content hash (ids are per-machine autoincrements).
    for a in &delta.activity {
        let h = activity_hash(&a.agent, &a.action, a.path.as_deref(), a.line, a.note.as_deref(), &a.at);
        let seen: bool = conn
            .query_row(
                "SELECT 1 FROM sync_state WHERE entity = 'activity' AND entity_key = ?1",
                [&h],
                |_| Ok(true),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .is_some();
        if seen {
            continue;
        }
        conn.execute(
            "INSERT INTO agent_activity (workspace_id, agent, action, path, line, note, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![workspace_id, a.agent, a.action, a.path, a.line, a.note, a.at],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT INTO sync_state (entity, entity_key, status, updated_at)
             VALUES ('activity', ?1, 'synced', datetime('now'))
             ON CONFLICT(entity, entity_key) DO NOTHING",
            [&h],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        rep.activity_new += 1;
    }

    // Files: receiver decides which ones it must fetch (hash differs from base).
    for f in &delta.files {
        let base: Option<String> = conn
            .query_row(
                "SELECT base_hash FROM sync_state WHERE entity = 'file' AND entity_key = ?1",
                [&f.rel_path],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .flatten();
        if base.as_deref() != Some(f.hash.as_str()) {
            rep.files_to_fetch.push(f.clone());
        }
    }

    Ok(rep)
}

fn activity_hash(agent: &str, action: &str, path: Option<&str>, line: Option<i64>, note: Option<&str>, at: &str) -> String {
    let raw = format!("{agent}|{action}|{}|{}|{}|{at}", path.unwrap_or(""), line.unwrap_or(-1), note.unwrap_or(""));
    content_hash(raw.as_bytes())
}

/// Apply notes that arrived before their node was indexed. Call after reindex
/// (and periodically): inserts notes for nodes that now exist, LWW-safe.
pub fn apply_pending_notes(conn: &Connection, workspace_id: &str) -> Result<usize, CoreError> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare("SELECT canonical_key, body, remote_at FROM sync_pending_notes")
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let collected = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        collected
    };
    let mut applied = 0;
    for (canon, body, at) in rows {
        let node_id: Option<String> = conn
            .query_row(
                "SELECT id FROM nodes WHERE workspace_id = ?1 AND canonical_key = ?2 LIMIT 1",
                params![workspace_id, canon],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let Some(node_id) = node_id else { continue };
        if body.trim().is_empty() {
            conn.execute("DELETE FROM node_notes WHERE node_id = ?1", [&node_id])
                .map_err(|e| CoreError::Storage(e.to_string()))?;
        } else {
            conn.execute(
                "INSERT INTO node_notes (node_id, body, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT(node_id) DO UPDATE SET
                    body = excluded.body, updated_at = excluded.updated_at
                 WHERE excluded.updated_at >= node_notes.updated_at",
                params![node_id, body, at],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        }
        conn.execute("DELETE FROM sync_pending_notes WHERE canonical_key = ?1", [&canon])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        applied += 1;
    }
    Ok(applied)
}

// ---------------------------------------------------------------------------
// Files: scan / snapshot / put with base-hash conflict detection
// ---------------------------------------------------------------------------

/// A file payload for fc_file_get / fc_file_put.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSnapshot {
    pub rel_path: String,
    pub hash: String,
    pub body: String,
    pub mtime: i64,
}

/// Outcome of applying a remote file version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePutOutcome {
    /// true — file written; false — conflict recorded, local file untouched.
    pub applied: bool,
    pub rel_path: String,
    pub local_hash: String,
    pub remote_hash: String,
    #[serde(default)]
    pub detail: Option<String>,
}

fn walk(dir: &Path, root: &Path, rules: &IgnoreRules, out: &mut Vec<String>) -> Result<(), CoreError> {
    let entries = std::fs::read_dir(dir).map_err(|_| CoreError::Storage("walk failed".into()))?;
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name == ".git" || name == "node_modules" || name == "target" {
            continue;
        }
        let ft = match e.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_dir() {
            let rel = rel_of(root, &p);
            if !rel.is_empty() && rules.is_ignored(&rel) {
                continue;
            }
            walk(&p, root, rules, out)?;
        } else if ft.is_file() {
            let rel = rel_of(root, &p);
            if !rel.is_empty() && !rules.is_ignored(&rel) {
                out.push(rel);
            }
        }
    }
    Ok(())
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn mtime_millis(p: &Path) -> i64 {
    p.metadata()
        .and_then(|m| m.modified())
        .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
        .unwrap_or(0)
}

/// Scan the workspace for files whose current hash differs from the agreed
/// base in `sync_state` (or that have no base yet = never exchanged).
/// Returns freshest-first metadata capped to SCAN_CAP; the engine pushes them.
pub fn scan_changes(conn: &Connection, root: &WorkspaceRoot) -> Result<Vec<FileMeta>, CoreError> {
    let rules = IgnoreRules::default();
    let mut rels = Vec::new();
    walk(&root.root, &root.root, &rules, &mut rels)?;

    let mut changed: Vec<FileMeta> = Vec::new();
    for rel in rels {
        let path = root.root.join(&rel);
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.len() > MAX_SYNC_FILE_BYTES {
            continue;
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        if bytes.contains(&0) {
            continue; // binary — out of scope for text sync
        }
        let h = content_hash(&bytes);
        let base: Option<String> = conn
            .query_row(
                "SELECT base_hash FROM sync_state WHERE entity = 'file' AND entity_key = ?1",
                [&rel],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .flatten();
        if base.as_deref() == Some(h.as_str()) {
            continue; // already agreed
        }
        changed.push(FileMeta { rel_path: rel, hash: h, mtime: mtime_millis(&path) });
    }
    changed.sort_by(|a, b| b.mtime.cmp(&a.mtime));
    changed.truncate(SCAN_CAP);
    Ok(changed)
}

/// Mark files as pending-push (scanner output -> delta.files source of truth).
pub fn mark_pending(conn: &Connection, files: &[FileMeta]) -> Result<usize, CoreError> {
    let mut n = 0;
    for f in files {
        conn.execute(
            "INSERT INTO sync_state (entity, entity_key, base_hash, status, updated_at)
             VALUES ('file', ?1, NULL, 'pending', datetime('now'))
             ON CONFLICT(entity, entity_key) DO UPDATE SET
                status = 'pending', updated_at = datetime('now')",
            [&f.rel_path],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        n += 1;
    }
    Ok(n)
}

/// Read a file for transfer (fc_file_get). Rejects traversal, binaries, huge.
pub fn file_snapshot(root: &WorkspaceRoot, rel: &str) -> Result<FileSnapshot, CoreError> {
    let path = root.resolve_checked(rel)?;
    let bytes = std::fs::read(&path).map_err(|_| CoreError::NotFound(rel.to_string()))?;
    if bytes.len() as u64 > MAX_SYNC_FILE_BYTES {
        return Err(CoreError::Parse(format!("file too large to sync: {rel}")));
    }
    if bytes.contains(&0) {
        return Err(CoreError::Parse(format!("binary file not syncable: {rel}")));
    }
    let body = String::from_utf8(bytes.clone())
        .map_err(|_| CoreError::Parse(format!("non-utf8 file not syncable: {rel}")))?;
    Ok(FileSnapshot {
        rel_path: rel.to_string(),
        hash: content_hash(&bytes),
        body,
        mtime: mtime_millis(&path),
    })
}

/// Apply a remote version of a file (fc_file_put). Git-style safety:
/// write only when our current hash equals `base_hash`; otherwise record a
/// conflict on our side and return applied=false with our current content so
/// the sender can record the mirrored conflict too.
pub fn file_put(
    conn: &Connection,
    root: &WorkspaceRoot,
    rel: &str,
    base_hash: Option<&str>,
    body: &str,
) -> Result<FilePutOutcome, CoreError> {
    let path = root.resolve_checked(rel)?;
    let local_bytes = std::fs::read(&path).ok();
    let local_hash = local_bytes.as_deref().map(content_hash);
    let remote_hash = content_hash(body.as_bytes());

    // No-op fast path: both sides already identical.
    if local_hash.as_deref() == Some(remote_hash.as_str()) {
        set_file_state(conn, rel, Some(&remote_hash), "synced", None)?;
        return Ok(FilePutOutcome {
            applied: true,
            rel_path: rel.to_string(),
            local_hash: remote_hash.clone(),
            remote_hash,
            detail: Some("identical".into()),
        });
    }

    let clean = match (&local_hash, base_hash) {
        (Some(h), Some(b)) => h == b,
        // New file on the sender: receiver must NOT have a local copy.
        (None, None) => true,
        _ => false,
    };

    if clean {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::Storage(e.to_string()))?;
        }
        std::fs::write(&path, body.as_bytes()).map_err(|e| CoreError::Storage(e.to_string()))?;
        set_file_state(conn, rel, Some(&remote_hash), "synced", None)?;
        return Ok(FilePutOutcome {
            applied: true,
            rel_path: rel.to_string(),
            local_hash: remote_hash.clone(),
            remote_hash,
            detail: None,
        });
    }

    // Divergence: park the remote payload, never touch the local file.
    conn.execute(
        "INSERT INTO sync_conflicts (rel_path, base_hash, local_hash, remote_hash, remote_body, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, 'remote')",
        params![rel, base_hash, local_hash, remote_hash, body],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    set_file_state(conn, rel, base_hash, "conflict", Some("remote diverged"))?;
    Ok(FilePutOutcome {
        applied: false,
        rel_path: rel.to_string(),
        local_hash: local_hash.unwrap_or_default(),
        remote_hash,
        detail: Some("conflict".into()),
    })
}

fn set_file_state(
    conn: &Connection,
    rel: &str,
    base: Option<&str>,
    status: &str,
    detail: Option<&str>,
) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO sync_state (entity, entity_key, base_hash, status, detail, updated_at)
         VALUES ('file', ?1, ?2, ?3, ?4, datetime('now'))
         ON CONFLICT(entity, entity_key) DO UPDATE SET
            base_hash = COALESCE(excluded.base_hash, sync_state.base_hash),
            status = excluded.status, detail = excluded.detail, updated_at = datetime('now')",
        params![rel, base, status, detail],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(())
}

/// Sender-side bookkeeping after a successful push.
pub fn note_pushed(conn: &Connection, rel: &str, new_hash: &str) -> Result<(), CoreError> {
    set_file_state(conn, rel, Some(new_hash), "synced", None)
}

/// Sender-side conflict mirror (receiver said "diverged"): keep our version
/// available for the human, mark pending so it is not re-pushed silently.
pub fn note_push_conflict(conn: &Connection, rel: &str, local_hash: &str, remote_hash: &str, remote_body: &str) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO sync_conflicts (rel_path, local_hash, remote_hash, remote_body, origin)
         VALUES (?1, ?2, ?3, ?4, 'local')",
        params![rel, local_hash, remote_hash, remote_body],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    set_file_state(conn, rel, None, "conflict", Some("local diverged"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Conflicts: list & resolve (UI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictRow {
    pub id: i64,
    pub rel_path: String,
    pub base_hash: Option<String>,
    pub local_hash: Option<String>,
    pub remote_hash: Option<String>,
    pub origin: String,
    pub state: String,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

pub fn conflicts_list(conn: &Connection, state: Option<&str>) -> Result<Vec<ConflictRow>, CoreError> {
    let sql = match state {
        Some(_) => "SELECT id, rel_path, base_hash, local_hash, remote_hash, origin, state, created_at, resolved_at
                    FROM sync_conflicts WHERE state = ?1 ORDER BY created_at DESC LIMIT 200",
        None => "SELECT id, rel_path, base_hash, local_hash, remote_hash, origin, state, created_at, resolved_at
                 FROM sync_conflicts ORDER BY created_at DESC LIMIT 200",
    };
    let mut stmt = conn.prepare(sql).map_err(|e| CoreError::Storage(e.to_string()))?;
    let map = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ConflictRow> {
        Ok(ConflictRow {
            id: r.get(0)?,
            rel_path: r.get(1)?,
            base_hash: r.get(2)?,
            local_hash: r.get(3)?,
            remote_hash: r.get(4)?,
            origin: r.get(5)?,
            state: r.get(6)?,
            created_at: r.get(7)?,
            resolved_at: r.get(8)?,
        })
    };
    let rows = match state {
        Some(s) => stmt.query_map([s], map),
        None => stmt.query_map([], map),
    }
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| CoreError::Storage(e.to_string()))
}

/// Resolve a conflict. `choice`:
/// - "mine": keep our file, rebase state to our hash (peer will conflict on
///   its next push until it fetches — which the engine does automatically).
/// - "theirs": write the parked remote_body to disk, rebase to it.
pub fn conflict_resolve(
    conn: &Connection,
    root: &WorkspaceRoot,
    id: i64,
    choice: &str,
) -> Result<(), CoreError> {
    let (rel, remote_body, remote_hash): (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT rel_path, remote_body, remote_hash FROM sync_conflicts WHERE id = ?1 AND state = 'open'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .ok_or_else(|| CoreError::NotFound(format!("conflict {id}")))?;
    match choice {
        "mine" => {
            let path = root.resolve_checked(&rel)?;
            let h = std::fs::read(&path).map(|b| content_hash(&b)).unwrap_or_default();
            set_file_state(conn, &rel, Some(&h), "pending", Some("resolved: mine kept"))?;
        }
        "theirs" => {
            let body = remote_body.ok_or_else(|| CoreError::Parse("no remote body stored".into()))?;
            let path = root.resolve_checked(&rel)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| CoreError::Storage(e.to_string()))?;
            }
            std::fs::write(&path, body.as_bytes()).map_err(|e| CoreError::Storage(e.to_string()))?;
            set_file_state(conn, &rel, remote_hash.as_deref(), "synced", Some("resolved: theirs"))?;
        }
        other => return Err(CoreError::Parse(format!("unknown resolution: {other}"))),
    }
    conn.execute(
        "UPDATE sync_conflicts SET state = ?2, resolved_at = datetime('now') WHERE id = ?1",
        params![id, choice],
    )
    .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(())
}

/// Absolute path helper for the UI ("open the conflicting file").
pub fn abs_path(root: &WorkspaceRoot, rel: &str) -> PathBuf {
    root.root.join(rel)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::FactState;
    use crate::identity;
    use crate::storage::{
        create_thread, open_db_memory, set_note, upsert_node, upsert_workspace, NewWorkspace,
    };
    use crate::contract::NodeDto;

    fn seed_ws(conn: &Connection, id: &str, key: &str) {
        upsert_workspace(
            conn,
            &NewWorkspace { id: id.into(), key: key.into(), root_path: key.into(), name: id.into() },
        )
        .unwrap();
    }

    fn node_dto(ws: &str, canon: &str, name: &str) -> NodeDto {
        NodeDto {
            id: identity::node_id(ws, canon),
            kind: crate::contract::NodeKind::Function,
            canonical_key: canon.into(),
            name: name.into(),
            qualified_name: name.into(),
            workspace_id: ws.into(),
            file_id: None,
            parent_id: None,
            language: Some("rust".into()),
            source_range: None,
            signature: None,
            content_hash: None,
            extractor_version: Some("test-1".into()),
            lifecycle_state: FactState::Current,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn node_id_of(conn: &Connection, ws: &str, canon: &str) -> String {
        conn.query_row(
            "SELECT id FROM nodes WHERE workspace_id = ?1 AND canonical_key = ?2",
            params![ws, canon],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn notes_sync_by_canonical_key_between_different_node_ids() {
        // Two machines: same canonical keys, different node ids (different ws key).
        let a = open_db_memory().unwrap();
        let b = open_db_memory().unwrap();
        seed_ws(&a, "wsA", "c:/proj");
        seed_ws(&b, "wsB", "d:/other/proj");
        upsert_node(&a, &node_dto("wsA", "file:src/a.rs", "a.rs")).unwrap();
        upsert_node(&b, &node_dto("wsB", "file:src/a.rs", "a.rs")).unwrap();
        assert_ne!(node_id_of(&a, "wsA", "file:src/a.rs"), node_id_of(&b, "wsB", "file:src/a.rs"));

        let nid_a = node_id_of(&a, "wsA", "file:src/a.rs");
        set_note(&a, &nid_a, "host note").unwrap();

        let delta = export_delta(&a, "wsA", None).unwrap();
        assert_eq!(delta.notes.len(), 1);
        let rep = import_delta(&b, "wsB", &delta).unwrap();
        assert_eq!(rep.notes_applied, 1);

        let nid_b = node_id_of(&b, "wsB", "file:src/a.rs");
        let note = crate::storage::get_note(&b, &nid_b).unwrap().unwrap();
        assert_eq!(note.body, "host note");

        // Idempotent: re-import changes nothing.
        let rep2 = import_delta(&b, "wsB", &delta).unwrap();
        assert_eq!(rep2.notes_applied, 0);
    }

    #[test]
    fn note_for_unknown_node_parks_and_applies_after_index() {
        let b = open_db_memory().unwrap();
        seed_ws(&b, "wsB", "d:/other");
        let delta = Delta {
            notes: vec![NoteDelta {
                canonical_key: "sym:src/new.rs|Thing".into(),
                body: "future node note".into(),
                updated_at: "2026-11-28 09:00:00".into(),
            }],
            ..Default::default()
        };
        let rep = import_delta(&b, "wsB", &delta).unwrap();
        assert_eq!(rep.notes_pending, 1);
        assert_eq!(apply_pending_notes(&b, "wsB").unwrap(), 0); // node still absent
        upsert_node(&b, &node_dto("wsB", "sym:src/new.rs|Thing", "Thing")).unwrap();
        assert_eq!(apply_pending_notes(&b, "wsB").unwrap(), 1);
        let nid = node_id_of(&b, "wsB", "sym:src/new.rs|Thing");
        assert_eq!(crate::storage::get_note(&b, &nid).unwrap().unwrap().body, "future node note");
    }

    #[test]
    fn threads_merge_two_way_with_message_dedup() {
        let a = open_db_memory().unwrap();
        let b = open_db_memory().unwrap();
        seed_ws(&a, "wsA", "c:/p");
        seed_ws(&b, "wsB", "d:/q");
        create_thread(&a, "wsA", "From host", "Goose", "agent", None, "hello from A").unwrap();
        create_thread(&b, "wsB", "From friend", "Bot", "agent", None, "hello from B").unwrap();

        let da = export_delta(&a, "wsA", None).unwrap();
        let db = export_delta(&b, "wsB", None).unwrap();
        let r1 = import_delta(&b, "wsB", &da).unwrap();
        let r2 = import_delta(&a, "wsA", &db).unwrap();
        assert_eq!(r1.threads_new, 1);
        assert_eq!(r2.threads_new, 1);
        // Both sides now see both threads; re-import adds no messages.
        let r3 = import_delta(&b, "wsB", &da).unwrap();
        assert_eq!(r3.messages_new, 0);
        let count: i64 = b
            .query_row("SELECT COUNT(*) FROM agent_threads WHERE workspace_id='wsB'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn activity_dedupes_by_content_hash() {
        let a = open_db_memory().unwrap();
        let b = open_db_memory().unwrap();
        seed_ws(&a, "wsA", "c:/p");
        seed_ws(&b, "wsB", "d:/q");
        crate::storage::log_activity(&a, "wsA", "Goose", "read", Some("src/a.rs"), Some(10), Some("x")).unwrap();
        let d = export_delta(&a, "wsA", None).unwrap();
        assert_eq!(d.activity.len(), 1);
        assert_eq!(import_delta(&b, "wsB", &d).unwrap().activity_new, 1);
        assert_eq!(import_delta(&b, "wsB", &d).unwrap().activity_new, 0);
    }

    #[test]
    fn file_put_applies_with_base_and_conflicts_without_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::open(tmp.path()).unwrap();
        let conn = open_db_memory().unwrap();
        seed_ws(&conn, "ws", &root.key);

        // New file: no base, none local -> applied.
        let out = file_put(&conn, &root, "src/new.rs", None, "fn a() {}").unwrap();
        assert!(out.applied);
        assert_eq!(std::fs::read_to_string(tmp.path().join("src/new.rs")).unwrap(), "fn a() {}");

        // Clean update with correct base.
        let base = out.remote_hash.clone();
        let out2 = file_put(&conn, &root, "src/new.rs", Some(&base), "fn a() { /*b*/ }").unwrap();
        assert!(out2.applied);

        // Stale base + different local content -> conflict, file untouched.
        std::fs::write(tmp.path().join("src/new.rs"), "fn a() { /*LOCAL*/ }").unwrap();
        let out3 = file_put(&conn, &root, "src/new.rs", Some(&base), "fn a() { /*REMOTE*/ }").unwrap();
        assert!(!out3.applied);
        assert_eq!(std::fs::read_to_string(tmp.path().join("src/new.rs")).unwrap(), "fn a() { /*LOCAL*/ }");
        let open = conflicts_list(&conn, Some("open")).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].rel_path, "src/new.rs");

        // Resolve "theirs" writes the remote body.
        conflict_resolve(&conn, &root, open[0].id, "theirs").unwrap();
        assert_eq!(std::fs::read_to_string(tmp.path().join("src/new.rs")).unwrap(), "fn a() { /*REMOTE*/ }");
        assert!(conflicts_list(&conn, Some("open")).unwrap().is_empty());
    }

    #[test]
    fn scan_and_snapshot_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::open(tmp.path()).unwrap();
        let conn = open_db_memory().unwrap();
        seed_ws(&conn, "ws", &root.key);
        std::fs::write(tmp.path().join("a.txt"), "one").unwrap();
        std::fs::write(tmp.path().join("bin.dat"), [1u8, 2, 0, 3]).unwrap();

        let changed = scan_changes(&conn, &root).unwrap();
        assert_eq!(changed.len(), 1); // binary skipped
        assert_eq!(changed[0].rel_path, "a.txt");

        mark_pending(&conn, &changed).unwrap();
        let d = export_delta(&conn, "ws", Some(&root)).unwrap();
        assert_eq!(d.files.len(), 1);
        assert_eq!(d.files[0].hash, changed[0].hash);

        let snap = file_snapshot(&root, "a.txt").unwrap();
        assert_eq!(snap.body, "one");
        // Receiver applies, then scan sees nothing changed.
        let out = file_put(&conn, &root, "a.txt", None, &snap.body).unwrap();
        assert!(out.applied);
        note_pushed(&conn, "a.txt", &snap.hash).unwrap();
        assert!(scan_changes(&conn, &root).unwrap().is_empty());
    }

    #[test]
    fn file_put_refuses_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::open(tmp.path()).unwrap();
        let conn = open_db_memory().unwrap();
        seed_ws(&conn, "ws", &root.key);
        assert!(file_put(&conn, &root, "../evil.txt", None, "x").is_err());
    }
}
