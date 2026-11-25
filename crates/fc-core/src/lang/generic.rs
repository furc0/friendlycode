//! Generic fallback adapter: file-level facts only.
//!
//! For languages without a dedicated adapter we still record the file node
//! (and nothing else). The graph must stay honest: no invented symbols,
//! no invented edges (overview.md — provenance over guesswork).

use super::{LanguageAdapter, ParsedFile};
use crate::error::CoreError;

pub struct GenericAdapter;

impl LanguageAdapter for GenericAdapter {
    fn language(&self) -> &'static str {
        "generic"
    }

    fn parser_version(&self) -> &'static str {
        "generic-1"
    }

    fn supports(&self, _rel_path: &str) -> bool {
        // Only reached via Registry fallback; supports nothing explicitly.
        false
    }

    fn parse(&self, _source: &str) -> Result<ParsedFile, CoreError> {
        Ok(ParsedFile::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_parse_is_empty_and_ok() {
        let p = GenericAdapter.parse("anything at all {{{").unwrap();
        assert!(p.symbols.is_empty());
        assert!(p.references.is_empty());
        assert!(!p.has_errors);
    }
}
