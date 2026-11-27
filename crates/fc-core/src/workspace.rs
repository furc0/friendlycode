//! Workspace discovery and safe path handling (roadmap Phase 1).
//!
//! Safety rules (indexing.md §8):
//! - All scanned paths stay inside the selected workspace root.
//! - Symlinks are not followed by default (prevents escape + cycles).
//! - Source files are never modified: scan is read-only.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::identity;
use crate::ignore::IgnoreRules;

/// Result of validating a user-provided workspace root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRoot {
    /// Canonical absolute path (canonicalized).
    pub root: PathBuf,
    /// Stable key for identity namespace (lowercase, forward slashes).
    pub key: String,
    pub name: String,
}

impl WorkspaceRoot {
    /// Validate that `path` exists and is a directory; canonicalize it.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let p = path.as_ref();
        if !p.exists() {
            return Err(CoreError::WorkspaceNotFound { path: p.display().to_string() });
        }
        let canonical = p
            .canonicalize()
            .map_err(|_| CoreError::PermissionDenied { path: p.display().to_string() })?;
        if !canonical.is_dir() {
            return Err(CoreError::WorkspaceNotDirectory { path: canonical.display().to_string() });
        }
        let key = canonical_key(&canonical);
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| key.clone());
        Ok(Self { root: canonical, key, name })
    }

    pub fn workspace_id(&self) -> String {
        identity::node_id(&self.key, "workspace:/")
    }

    /// Resolve a workspace-relative path, refusing traversal outside root.
    pub fn resolve_checked(&self, rel: &str) -> Result<PathBuf, CoreError> {
        let rel_path = Path::new(rel);
        for c in rel_path.components() {
            match c {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(CoreError::PathOutsideWorkspace { path: rel.to_string() });
                }
                _ => {}
            }
        }
        let joined = self.root.join(rel_path);
        // If the target exists, canonicalize and re-check containment
        // (catches symlink escapes).
        if joined.exists() {
            let canon = joined
                .canonicalize()
                .map_err(|_| CoreError::PermissionDenied { path: rel.to_string() })?;
            if !canon.starts_with(&self.root) {
                return Err(CoreError::PathOutsideWorkspace { path: rel.to_string() });
            }
            return Ok(canon);
        }
        Ok(joined)
    }
}

/// Canonicalize `p` and return it only when it provably stays inside the
/// workspace root. For paths that do not exist yet, the nearest existing
/// ancestor is canonicalized and the remainder re-joined (no symlink can
/// hide below it without being caught).
pub fn canonical_inside(root: &WorkspaceRoot, p: &Path) -> Option<PathBuf> {
    if let Ok(canon) = p.canonicalize() {
        return if canon.starts_with(&root.root) { Some(canon) } else { None };
    }
    // Non-existing target: walk up to the nearest existing ancestor.
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        match cur.canonicalize() {
            Ok(canon) => {
                if !canon.starts_with(&root.root) {
                    return None;
                }
                let mut out = canon;
                for name in tail.iter().rev() {
                    out.push(name);
                }
                return Some(out);
            }
            Err(_) => {
                let name = cur.file_name()?.to_os_string();
                tail.push(name);
                cur = cur.parent()?.to_path_buf();
            }
        }
    }
}

fn canonical_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/").to_lowercase();
    s.trim_end_matches('/').to_string()
}

/// A discovered file entry (relative path + size, no contents).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedFile {
    pub rel_path: String,
    pub size_bytes: u64,
    /// Last modification time, ms since UNIX epoch (0 when unknown).
    pub mtime_ms: i64,
}

/// Read-only workspace scan: enumerate files honoring ignore rules.
/// Does not follow symlinks; does not modify anything.
pub fn scan_files(root: &WorkspaceRoot, rules: &IgnoreRules) -> Vec<ScannedFile> {
    let mut out = Vec::new();
    scan_into(&root.root, &root.root, rules, &mut out);
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

fn scan_into(base: &Path, dir: &Path, rules: &IgnoreRules, out: &mut Vec<ScannedFile>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return, // unreadable dirs are skipped, scan continues
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        // Never follow symlinks.
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = match path.strip_prefix(base) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        if meta.is_dir() {
            if rules.is_ignored(&rel) {
                continue;
            }
            scan_into(base, &path, rules, out);
        } else if meta.is_file() && !rules.is_ignored(&rel) {
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            out.push(ScannedFile { rel_path: rel, size_bytes: meta.len(), mtime_ms });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_ws() -> (tempfile::TempDir, WorkspaceRoot) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), b"fn main() {}").unwrap();
        std::fs::write(dir.path().join(".git/config"), b"x").unwrap();
        let root = WorkspaceRoot::open(dir.path()).unwrap();
        (dir, root)
    }

    #[test]
    fn open_validates_and_canonicalizes() {
        let (_d, root) = tmp_ws();
        assert!(root.root.is_dir());
        assert!(!root.key.is_empty());
        assert!(!root.workspace_id().is_empty());
    }

    #[test]
    fn open_missing_dir_fails() {
        let err = WorkspaceRoot::open("Z:/definitely-not-here").unwrap_err();
        assert!(matches!(err, CoreError::WorkspaceNotFound { .. }));
    }

    #[test]
    fn traversal_is_refused() {
        let (_d, root) = tmp_ws();
        assert!(matches!(
            root.resolve_checked("../outside.txt").unwrap_err(),
            CoreError::PathOutsideWorkspace { .. }
        ));
        assert!(root.resolve_checked("src/main.rs").is_ok());
    }

    #[test]
    fn scan_skips_ignored_and_is_sorted() {
        let (_d, root) = tmp_ws();
        let files = scan_files(&root, &IgnoreRules::default());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel_path, "src/main.rs");
    }
}
