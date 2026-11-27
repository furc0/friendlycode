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
    /// Match if any directory component ends with this suffix (e.g. ".dist-info").
    DirSuffix(String),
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
.godot/
.coop/
fc.db
fc.db-wal
fc.db-shm
*.uid
*.import
*.gdc
node_modules/
vendor/
target/
.venv/
venv/
.conda/
site-packages/
*.dist-info/
*.egg-info/
.pytest_cache/
.mypy_cache/
.ruff_cache/
.pytype/
.tox/
.nox/
.eggs/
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
                    // `*.ext/` is a directory-suffix rule (e.g. `*.dist-info/`);
                    // a bare `*foo/` is treated as a literal directory name to
                    // avoid accidental wildcard matches.
                    if let Some(sfx) = stripped.strip_prefix("*.") {
                        Kind::DirSuffix(format!(".{sfx}"))
                    } else {
                        Kind::DirComponent(stripped.to_string())
                    }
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
                Kind::DirSuffix(sfx) => {
                    if path.split('/').any(|c| c.ends_with(sfx.as_str())) {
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
        // Python virtualenvs and package metadata must never pollute the map.
        assert!(r.is_ignored(".venv/Lib/site-packages/aiohttp/web.py"));
        assert!(r.is_ignored("venv/lib/python3.11/site.py"));
        assert!(r.is_ignored(
            ".venv/Lib/site-packages/aiofiles-25.1.0.dist-info/INSTALLER"
        ));
        assert!(r.is_ignored("pkg.egg-info/PKG-INFO"));
        assert!(r.is_ignored("tests/__pycache__/test_x.cpython-311.pyc"));
        assert!(r.is_ignored("src/.pytest_cache/v/cache/lastfailed"));
    }

    #[test]
    fn defaults_ignore_godot_artifacts() {
        let r = IgnoreRules::default();
        // Godot editor cache and godot-coop sync state must never pollute the map.
        assert!(r.is_ignored(".godot/editor/project_build_rules.cfg"));
        assert!(r.is_ignored(".coop/sync_state.json"));
        assert!(r.is_ignored(".coop/conflicts/donut.gd"));
        assert!(r.is_ignored("donut.gd.uid"));
        assert!(r.is_ignored("icon.svg.import"));
        assert!(r.is_ignored("built/game.gdc"));
        // A DB placed inside a workspace must never feed the watcher (no
        // indexing feedback loop from WAL writes).
        assert!(r.is_ignored("fc.db"));
        assert!(r.is_ignored("fc.db-wal"));
        assert!(r.is_ignored("fc.db-shm"));
        // Real sources of a Godot project stay visible.
        assert!(!r.is_ignored("donut.gd"));
        assert!(!r.is_ignored("node_3d.tscn"));
        assert!(!r.is_ignored("project.godot"));
    }

    #[test]
    fn source_files_pass() {
        let r = IgnoreRules::default();
        assert!(!r.is_ignored("src/player.rs"));
        assert!(!r.is_ignored("game/scripts/take_damage.py"));
        assert!(!r.is_ignored("README.md"));
        // A file merely named like a venv artifact is still source.
        assert!(!r.is_ignored("docs/venv.md"));
        assert!(!r.is_ignored("src/venv_tools.py"));
    }

    #[test]
    fn custom_patterns_add() {
        let r = IgnoreRules::with_defaults("generated/\n*.proto\n");
        assert!(r.is_ignored("generated/api.rs"));
        assert!(r.is_ignored("net/messages.proto"));
        assert!(!r.is_ignored("src/main.rs"));
    }
}
