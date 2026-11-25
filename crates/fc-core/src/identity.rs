//! Stable identity (data-model.md §3).
//!
//! Never line numbers. IDs are UUIDv5 derived from canonical keys inside a
//! repository namespace, so re-indexing the same code yields the same IDs.

use uuid::Uuid;

/// Namespace for a repository/workspace: UUIDv5(DNS, workspace root key).
pub fn workspace_namespace(workspace_key: &str) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_DNS, workspace_key.as_bytes())
}

/// Canonical key for a file: repository-relative, forward slashes, lowercase
/// drive not included. Rename history is preserved separately.
pub fn file_canonical_key(rel_path: &str) -> String {
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    trimmed.to_string()
}

/// Canonical key for a source symbol:
/// `lang:kind:qualified_name:signature_hash8(scope)`.
pub fn symbol_canonical_key(
    language: &str,
    kind: &str,
    qualified_name: &str,
    signature: &str,
    scope_key: &str,
) -> String {
    let sig_hash = crate::hash::content_hash(signature.as_bytes());
    format!(
        "{language}:{kind}:{qualified_name}:{}:{scope_key}",
        &sig_hash[..8]
    )
}

/// Deterministic edge ID: a parser edge is identified by its endpoints and
/// type, so re-indexing refreshes the same row instead of churning ids.
pub fn edge_id(source_id: &str, target_id: &str, edge_type: &str) -> String {
    let ns = Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"friendlycode.edge");
    Uuid::new_v5(&ns, format!("{source_id}|{target_id}|{edge_type}").as_bytes()).to_string()
}

/// Deterministic node ID from a canonical key within a workspace namespace.
pub fn node_id(workspace_key: &str, canonical_key: &str) -> String {
    Uuid::new_v5(&workspace_namespace(workspace_key), canonical_key.as_bytes()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_ids_are_deterministic() {
        let a = node_id("repo:/game", "src/player.rs:function:Player.take_damage:ab12cd34:");
        let b = node_id("repo:/game", "src/player.rs:function:Player.take_damage:ab12cd34:");
        assert_eq!(a, b);
        assert_ne!(a, node_id("repo:/other", "src/player.rs:function:Player.take_damage:ab12cd34:"));
    }

    #[test]
    fn file_key_normalizes_separators_and_dot_prefix() {
        assert_eq!(file_canonical_key(".\\src\\player.rs"), "src/player.rs");
        assert_eq!(file_canonical_key("./src/player.rs"), "src/player.rs");
        assert_eq!(file_canonical_key("src/player.rs"), "src/player.rs");
    }

    #[test]
    fn rename_changes_key_not_id_of_old_symbol() {
        // Rename produces a different canonical key => different ID; the old
        // node is tombstoned and reconciliation may link them (heuristic).
        let old = node_id("repo", symbol_canonical_key("rust", "function", "TakeDamage", "()", "").as_str());
        let new = node_id("repo", symbol_canonical_key("rust", "function", "ApplyDamage", "()", "").as_str());
        assert_ne!(old, new);
    }
}
