//! SQLite repository + migration runner.
//!
//! The database is a *derived* store: it can be deleted and rebuilt from
//! source + project metadata. Never store raw source code here.

use std::path::Path;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::contract::{FactState, NodeDto, NodeKind, SearchHit};
use crate::error::CoreError;

const MIGRATION_0001: &str = include_str!("../migrations/0001_init.sql");

/// Latest schema version shipped with this build.
pub const SCHEMA_VERSION: u32 = 1;

/// Open (or create) the index database and apply pending migrations.
pub fn open_db(path: impl AsRef<Path>) -> Result<Connection, CoreError> {
    let conn = Connection::open(path).map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    migrate(&conn)?;
    Ok(conn)
}

/// In-memory database for tests.
pub fn open_db_memory() -> Result<Connection, CoreError> {
    let conn = Connection::open_in_memory().map_err(|e| CoreError::Storage(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    migrate(&conn)?;
    Ok(conn)
}

/// Apply embedded migrations inside transactions; record them in
/// `schema_migrations`. Idempotent and monotonic: refuses down-migration.
pub fn migrate(conn: &Connection) -> Result<u32, CoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version     INTEGER PRIMARY KEY,
            name        TEXT NOT NULL,
            applied_at  TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )
    .map_err(|e| CoreError::Migration(e.to_string()))?;

    let current: u32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .map_err(|e| CoreError::Migration(e.to_string()))?;

    if current > SCHEMA_VERSION {
        return Err(CoreError::Migration(format!(
            "database schema {current} is newer than application schema {SCHEMA_VERSION}"
        )));
    }

    let migrations: &[(u32, &str, &str)] = &[(1, "init", MIGRATION_0001)];
    for (version, name, sql) in migrations {
        if *version <= current {
            continue;
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| CoreError::Migration(e.to_string()))?;
        tx.execute_batch(sql)
            .map_err(|e| CoreError::Migration(format!("{name}: {e}")))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
            params![version, name],
        )
        .map_err(|e| CoreError::Migration(e.to_string()))?;
        tx.commit().map_err(|e| CoreError::Migration(e.to_string()))?;
    }
    Ok(SCHEMA_VERSION)
}

pub fn schema_version(conn: &Connection) -> Result<u32, CoreError> {
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )
    .map_err(|e| CoreError::Storage(e.to_string()))
}

// ---------------------------------------------------------------------------
// Repository operations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewWorkspace {
    pub id: String,
    pub key: String,
    pub root_path: String,
    pub name: String,
}

pub fn upsert_workspace(conn: &Connection, w: &NewWorkspace) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO workspaces (id, key, root_path, name, schema_version)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
            root_path = excluded.root_path,
            name = excluded.name,
            schema_version = excluded.schema_version,
            updated_at = datetime('now')",
        params![w.id, w.key, w.root_path, w.name, SCHEMA_VERSION as i64],
    )?;
    Ok(())
}

pub fn upsert_file(
    conn: &Connection,
    id: &str,
    workspace_id: &str,
    canonical_key: &str,
    rel_path: &str,
    size_bytes: u64,
    content_hash: &str,
) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO files (id, workspace_id, canonical_key, rel_path, size_bytes, content_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
            size_bytes = excluded.size_bytes,
            content_hash = excluded.content_hash,
            lifecycle_state = 'current',
            updated_at = datetime('now')",
        params![id, workspace_id, canonical_key, rel_path, size_bytes as i64, content_hash],
    )?;
    Ok(())
}

pub fn upsert_node(conn: &Connection, n: &NodeDto) -> Result<(), CoreError> {
    conn.execute(
        "INSERT INTO nodes (id, workspace_id, kind, canonical_key, name, qualified_name,
                            file_id, parent_id, language, signature, content_hash,
                            extractor_version, lifecycle_state)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            qualified_name = excluded.qualified_name,
            file_id = excluded.file_id,
            parent_id = excluded.parent_id,
            signature = excluded.signature,
            content_hash = excluded.content_hash,
            extractor_version = excluded.extractor_version,
            lifecycle_state = excluded.lifecycle_state,
            updated_at = datetime('now')",
        params![
            n.id,
            n.workspace_id,
            kind_str(n.kind),
            n.canonical_key,
            n.name,
            n.qualified_name,
            n.file_id,
            n.parent_id,
            n.language,
            n.signature,
            n.content_hash,
            n.extractor_version,
            fact_state_str(n.lifecycle_state),
        ],
    )?;
    Ok(())
}

fn kind_str(k: NodeKind) -> &'static str {
    match k {
        NodeKind::Workspace => "workspace",
        NodeKind::Directory => "directory",
        NodeKind::File => "file",
        NodeKind::Module => "module",
        NodeKind::Function => "function",
        NodeKind::Method => "method",
        NodeKind::Class => "class",
        NodeKind::Interface => "interface",
        NodeKind::Trait => "trait",
        NodeKind::Enum => "enum",
        NodeKind::TypeAlias => "type_alias",
        NodeKind::Constant => "constant",
        NodeKind::Variable => "variable",
        NodeKind::Field => "field",
        NodeKind::Parameter => "parameter",
        NodeKind::Macro => "macro",
        NodeKind::UiComponent => "ui_component",
        NodeKind::Event => "event",
        NodeKind::State => "state",
        NodeKind::ApiEndpoint => "api_endpoint",
        NodeKind::Asset => "asset",
        NodeKind::Configuration => "configuration",
        NodeKind::Test => "test",
        NodeKind::Feature => "feature",
        NodeKind::Workflow => "workflow",
        NodeKind::WorkflowStep => "workflow_step",
        NodeKind::Constraint => "constraint",
        NodeKind::ExternalDependency => "external_dependency",
    }
}

fn fact_state_str(s: FactState) -> &'static str {
    match s {
        FactState::Current => "current",
        FactState::Stale => "stale",
        FactState::Unresolved => "unresolved",
        FactState::Removed => "removed",
    }
}

fn fact_state_from(s: &str) -> FactState {
    match s {
        "stale" => FactState::Stale,
        "unresolved" => FactState::Unresolved,
        "removed" => FactState::Removed,
        _ => FactState::Current,
    }
}

fn kind_from(s: &str) -> NodeKind {
    match s {
        "file" => NodeKind::File,
        "directory" => NodeKind::Directory,
        "function" => NodeKind::Function,
        "method" => NodeKind::Method,
        "class" => NodeKind::Class,
        "interface" => NodeKind::Interface,
        "constant" => NodeKind::Constant,
        "variable" => NodeKind::Variable,
        "test" => NodeKind::Test,
        _ => NodeKind::Module,
    }
}

pub fn get_node(conn: &Connection, id: &str) -> Result<Option<NodeDto>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, canonical_key, name, qualified_name, workspace_id, file_id,
                parent_id, language, signature, content_hash, extractor_version,
                lifecycle_state, created_at, updated_at
         FROM nodes WHERE id = ?1",
    )?;
    let mut rows = stmt.query_map([id], map_node)?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

fn map_node(r: &rusqlite::Row) -> rusqlite::Result<NodeDto> {
    let kind_s: String = r.get(1)?;
    let state_s: String = r.get(12)?;
    Ok(NodeDto {
        id: r.get(0)?,
        kind: kind_from(&kind_s),
        canonical_key: r.get(2)?,
        name: r.get(3)?,
        qualified_name: r.get(4)?,
        workspace_id: r.get(5)?,
        file_id: r.get(6)?,
        parent_id: r.get(7)?,
        language: r.get(8)?,
        signature: r.get(9)?,
        content_hash: r.get(10)?,
        extractor_version: r.get(11)?,
        lifecycle_state: fact_state_from(&state_s),
        source_range: None,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

/// Search by name/qualified name/path with a simple deterministic score
/// (exact name > prefix > substring). Never returns removed nodes.
pub fn search_nodes(
    conn: &Connection,
    workspace_id: &str,
    text: &str,
    limit: u32,
) -> Result<Vec<SearchHit>, CoreError> {
    let like = format!("%{}%", text.replace('%', "\\%").to_lowercase());
    let mut stmt = conn.prepare(
        "SELECT id, kind, canonical_key, name, qualified_name, workspace_id, file_id,
                parent_id, language, signature, content_hash, extractor_version,
                lifecycle_state, created_at, updated_at,
                CASE
                  WHEN lower(name) = lower(:q) THEN 1000
                  WHEN lower(name) LIKE lower(:q) || '%' THEN 500
                  WHEN lower(qualified_name) LIKE lower(:q) || '%' THEN 300
                  ELSE 100
                END AS score
         FROM nodes
         WHERE workspace_id = :ws
           AND lifecycle_state != 'removed'
           AND (lower(name) LIKE :like ESCAPE '\\'
                OR lower(qualified_name) LIKE :like ESCAPE '\\'
                OR lower(canonical_key) LIKE :like ESCAPE '\\')
         ORDER BY score DESC, name ASC
         LIMIT :limit",
    )?;
    let hits = stmt
        .query_map(
            rusqlite::named_params! {
                ":q": text, ":like": like, ":ws": workspace_id, ":limit": limit as i64
            },
            |r| {
                let node = map_node(r)?;
                let score: i64 = r.get(15)?;
                Ok(SearchHit { node, score })
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(hits)
}

/// Tombstone nodes of a file that disappeared from a newer scan of that file
/// (indexing.md §5: mark removed, do not erase).
pub fn mark_file_nodes_removed(conn: &Connection, file_id: &str) -> Result<usize, CoreError> {
    let n = conn.execute(
        "UPDATE nodes SET lifecycle_state = 'removed', updated_at = datetime('now')
         WHERE file_id = ?1 AND lifecycle_state != 'removed'",
        [file_id],
    )?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::FactState;
    use crate::identity;

    fn node(ws: &str, name: &str, qual: &str) -> NodeDto {
        let key = identity::symbol_canonical_key("rust", "function", qual, "()", "");
        NodeDto {
            id: identity::node_id(ws, &key),
            kind: NodeKind::Function,
            canonical_key: key,
            name: name.into(),
            qualified_name: qual.into(),
            workspace_id: ws.into(),
            file_id: None,
            parent_id: None,
            language: Some("rust".into()),
            source_range: None,
            signature: Some("()".into()),
            content_hash: None,
            extractor_version: Some("test-1".into()),
            lifecycle_state: FactState::Current,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn migrations_apply_once_and_are_idempotent() {
        let conn = open_db_memory().unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
        // Re-running migrate must not fail (IF NOT EXISTS + version guard).
        assert_eq!(migrate(&conn).unwrap(), SCHEMA_VERSION);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn all_expected_tables_exist() {
        let conn = open_db_memory().unwrap();
        let names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for t in [
            "workspaces",
            "files",
            "nodes",
            "node_locations",
            "edges",
            "edge_evidence",
            "semantic_records",
            "summaries",
            "index_runs",
            "file_index_state",
            "schema_migrations",
            "sync_outbox",
        ] {
            assert!(names.iter().any(|n| n == t), "missing table {t}: {names:?}");
        }
    }

    #[test]
    fn upsert_and_search_roundtrip() {
        let conn = open_db_memory().unwrap();
        let ws = "ws-test";
        upsert_workspace(
            &conn,
            &NewWorkspace {
                id: ws.into(),
                key: "/game".into(),
                root_path: "C:/game".into(),
                name: "game".into(),
            },
        )
        .unwrap();
        upsert_node(&conn, &node(ws, "TakeDamage", "Player.TakeDamage")).unwrap();
        upsert_node(&conn, &node(ws, "UpdateHealth", "HealthComponent.UpdateHealth")).unwrap();
        // Idempotent upsert: same ID, no duplicate.
        upsert_node(&conn, &node(ws, "TakeDamage", "Player.TakeDamage")).unwrap();

        let hits = search_nodes(&conn, ws, "take", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].node.name, "TakeDamage");

        let exact = search_nodes(&conn, ws, "UpdateHealth", 10).unwrap();
        assert_eq!(exact[0].score, 1000);
    }

    #[test]
    fn removed_nodes_are_tombstoned_not_deleted() {
        let conn = open_db_memory().unwrap();
        let ws = "ws-test";
        upsert_workspace(
            &conn,
            &NewWorkspace { id: ws.into(), key: "/g".into(), root_path: "C:/g".into(), name: "g".into() },
        )
        .unwrap();
        upsert_file(&conn, "f1", ws, "src/a.rs", "src/a.rs", 10, "h1").unwrap();
        let mut n = node(ws, "Old", "old");
        n.file_id = Some("f1".into());
        upsert_node(&conn, &n).unwrap();

        let removed = mark_file_nodes_removed(&conn, "f1").unwrap();
        assert_eq!(removed, 1);
        let got = get_node(&conn, &n.id).unwrap().unwrap();
        assert_eq!(got.lifecycle_state, FactState::Removed);
        // Not searchable anymore.
        assert!(search_nodes(&conn, ws, "Old", 10).unwrap().is_empty());
    }
}
