//! Language adapter layer (indexing.md §2-§3).
//!
//! A language adapter turns one source file into *candidate* symbols and
//! unresolved references. It never touches the database and never invents
//! relationships: ambiguous references stay unresolved and are reported as
//! diagnostics by the indexer.
//!
//! Multi-language by design: every language implements [`LanguageAdapter`]
//! and registers by file extension. Unknown extensions fall back to the
//! generic adapter, which produces at least a file node — the graph stays
//! honest about what it does not understand.

pub mod gd;
pub mod generic;
pub mod python;
pub mod rust;
pub mod ts;

use serde::{Deserialize, Serialize};

use crate::contract::{NodeKind, SourceRange};
use crate::error::CoreError;

/// A declaration extracted from source (parser fact, origin=parser).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    pub name: String,
    /// Dot/colon-qualified path inside the crate, e.g. `player::Player::take_damage`.
    pub qualified_name: String,
    pub kind: NodeKind,
    /// Textual signature used for stable identity (params + return type).
    pub signature: String,
    pub range: SourceRange,
    /// Qualified name of the enclosing symbol (module/impl/type), if any.
    pub parent_qualified: Option<String>,
    /// Marked as a test by language attributes (#[test], [TestMethod], ...).
    pub is_test: bool,
}

/// A call/reference candidate that the indexer resolves against the graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// Qualified name of the enclosing symbol where the reference occurs.
    pub from_qualified: String,
    /// Callee text as written/resolved by the adapter:
    /// `foo`, `Type::method` (self-calls resolved to the enclosing type).
    pub callee: String,
    pub range: SourceRange,
}

/// An import/use candidate (kept coarse; resolution is Phase 2+).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Import {
    pub path: String,
    pub range: SourceRange,
}

/// Result of parsing one file.
#[derive(Debug, Clone, Default)]
pub struct ParsedFile {
    pub symbols: Vec<Symbol>,
    pub references: Vec<Reference>,
    pub imports: Vec<Import>,
    /// Parser produced syntax errors: the indexer must keep last-known-good
    /// data and record the failure (indexing.md §6).
    pub has_errors: bool,
    pub error_count: usize,
}

/// One adapter per language family. Adapters are stateless w.r.t. the repo:
/// the same source text must always produce the same output (determinism).
pub trait LanguageAdapter: Send + Sync {
    /// Stable language id stored on nodes (e.g. "rust", "csharp").
    fn language(&self) -> &'static str;
    /// Bump when extraction rules change so cached file states invalidate.
    fn parser_version(&self) -> &'static str;
    /// Does this adapter handle the given repo-relative path?
    fn supports(&self, rel_path: &str) -> bool;
    /// Parse source text into candidate facts.
    fn parse(&self, source: &str) -> Result<ParsedFile, CoreError>;
    /// Parse with path context. Default: plain `parse`. Adapters whose
    /// grammar depends on the file extension (e.g. TS vs TSX) override this.
    fn parse_path(&self, rel_path: &str, source: &str) -> Result<ParsedFile, CoreError> {
        let _ = rel_path;
        self.parse(source)
    }
}

/// Registry mapping file paths to adapters, with a generic fallback.
pub struct Registry {
    adapters: Vec<Box<dyn LanguageAdapter>>,
    fallback: Box<dyn LanguageAdapter>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            adapters: vec![
                Box::new(rust::RustAdapter),
                Box::new(python::PythonAdapter),
                Box::new(ts::TsAdapter),
                Box::new(gd::GdAdapter),
            ],
            fallback: Box::new(generic::GenericAdapter),
        }
    }
}

impl Registry {
    /// Register (or replace) an adapter. Later registrations win on overlap.
    pub fn register(&mut self, adapter: Box<dyn LanguageAdapter>) {
        self.adapters.retain(|a| a.language() != adapter.language());
        self.adapters.push(adapter);
    }

    /// Adapter for a repo-relative path (fallback: generic file-only adapter).
    pub fn adapter_for(&self, rel_path: &str) -> &dyn LanguageAdapter {
        self.adapters
            .iter()
            .rev()
            .find(|a| a.supports(rel_path))
            .map(|a| a.as_ref())
            .unwrap_or(self.fallback.as_ref())
    }

    pub fn languages(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.adapters.iter().map(|a| a.language()).collect();
        v.push(self.fallback.language());
        v
    }
}

/// Repo-relative extension, lowercase, without dot ("" if none).
pub fn extension_of(rel_path: &str) -> String {
    rel_path
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, ext)| ext.to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_routes_by_extension_with_fallback() {
        let reg = Registry::default();
        assert_eq!(reg.adapter_for("src/player.rs").language(), "rust");
        assert_eq!(reg.adapter_for("SRC/PLAYER.RS").language(), "rust");
        assert_eq!(reg.adapter_for("game/player.py").language(), "python");
        assert_eq!(reg.adapter_for("GAME/PLAYER.PY").language(), "python");
        assert_eq!(reg.adapter_for("src/ui/App.tsx").language(), "typescript");
        assert_eq!(reg.adapter_for("src/main.ts").language(), "typescript");
        assert_eq!(reg.adapter_for("donut.gd").language(), "gdscript");
        assert_eq!(reg.adapter_for("DONUT.GD").language(), "gdscript");
        // Unknown language: generic fallback, never panics.
        assert_eq!(reg.adapter_for("scripts/boss.lua").language(), "generic");
        assert_eq!(reg.adapter_for("Makefile").language(), "generic");
    }

    #[test]
    fn extension_helper() {
        assert_eq!(extension_of("a/b.Rs"), "rs");
        assert_eq!(extension_of("Makefile"), "");
        assert_eq!(extension_of(".gitignore"), "");
        assert_eq!(extension_of("a.tar.gz"), "gz");
    }
}
