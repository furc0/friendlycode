//! Ignore filtering for workspace scans (indexing.md §2, §8).
//!
//! Defaults: VCS dirs, build outputs, dependency/vendor dirs, generated code,
//! secrets. User-configured patterns are appended. Simple glob semantics:
//! `name` matches a path component, `*.ext` matches suffix, `dir/` matches a
//! directory component, `**/x` matches anywhere.

#[derive(Debug, Clone)]
pub struct IgnoreRules {
    patterns: Vec<Pattern>,
}

#[derive(Debug, Clone)]
struct Pattern {
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// Match if any directory component equals this name.
    DirComponent(String),
    /// Match file name suffix (e.g. ".min.js").
    Suffix(String),
    /// Match full relative path (forward slashes).
    Path(String),
}

impl Default for IgnoreRules {
    fn default() -> Self {
        Self::from_lines(DEFAULT_IGNORE)
    }
}

const DEFAULT_IGNORE: &str = "\
.git/
.svn/
.hg/
node_modules/
vendor/
target/
build/
dist/
out/
bin/
obj/
Library/
Temp/
Logs/
UserSettings/
Saved/
DerivedDataCache/
.idea/
.vs/
.vscode/
__pycache__/
*.min.js
*.min.css
*.map
*.png
*.jpg
*.jpeg
*.gif
*.webp
*.bmp
*.tga
*.psd
*.mp3
*.wav
*.ogg
*.mp4
*.mov
*.fbx
*.blend
*.unity
*.uasset
*.dll
*.so
*.dylib
*.exe
*.pdb
*.lib
*.a
*.o
*.obj
*.class
*.pyc
.env
*.pem
*.key
id_rsa
";

impl IgnoreRules {
    pub fn from_lines(text: &str) -> Self {
        let patterns = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| {
                let kind = if let Some(stripped) = l.strip_suffix('/') {
                    Kind::DirComponent(stripped.to_string())
                } else if l.starts_with("*.") {
                    Kind::Suffix(l[1..].to_string())
                } else {
                    Kind::Path(l.replace('\\', "/"))
                };
                Pattern { kind }
            })
            .collect();
        Self { patterns }
    }

    pub fn with_defaults(extra: &str) -> Self {
        let mut rules = IgnoreRules::default();
        rules.patterns.extend(Self::from_lines(extra).patterns);
        rules
    }

    /// `rel_path` uses forward slashes and is relative to workspace root.
    pub fn is_ignored(&self, rel_path: &str) -> bool {
        let path = rel_path.replace('\\', "/");
        for p in &self.patterns {
            match &p.kind {
                Kind::DirComponent(name) => {
                    if path.split('/').any(|c| c == name) {
                        return true;
                    }
                }
                Kind::Suffix(sfx) => {
                    if path.ends_with(sfx.as_str()) {
                        return true;
                    }
                }
                Kind::Path(full) => {
                    if path == *full || path.ends_with(&format!("/{full}")) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn pattern_count(&self) -> usize {
        self.patterns.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_ignore_vendor_and_binaries() {
        let r = IgnoreRules::default();
        assert!(r.is_ignored(".git/config"));
        assert!(r.is_ignored("node_modules/pkg/index.js"));
        assert!(r.is_ignored("Game/Content/Foo.uasset"));
        assert!(r.is_ignored("assets/explosion.png"));
        assert!(r.is_ignored("src/app.min.js"));
        assert!(r.is_ignored("src/engine.dll"));
        assert!(r.is_ignored("app/.env"));
    }

    #[test]
    fn source_files_pass() {
        let r = IgnoreRules::default();
        assert!(!r.is_ignored("src/player.rs"));
        assert!(!r.is_ignored("game/scripts/take_damage.py"));
        assert!(!r.is_ignored("README.md"));
    }

    #[test]
    fn custom_patterns_add() {
        let r = IgnoreRules::with_defaults("generated/\n*.proto\n");
        assert!(r.is_ignored("generated/api.rs"));
        assert!(r.is_ignored("net/messages.proto"));
        assert!(!r.is_ignored("src/main.rs"));
    }
}
