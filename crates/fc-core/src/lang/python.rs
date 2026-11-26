//! Python language adapter (tree-sitter-python).
//!
//! Extracts: classes, functions and methods, `test_*`/pytest tests,
//! module-level UPPER_CASE constants, `import`/`from ... import` statements,
//! and direct call expressions.
//!
//! Qualified names use dot separators (`Player.take_damage`), mirroring the
//! Python dotted path convention. Reference forms produced (resolution
//! happens in the indexer, never here) — same philosophy as rust.rs:
//! - `foo(...)`             -> callee `foo`
//! - `self.foo(...)`        -> callee `EnclosingClass.foo` (class known)
//! - `Class.foo(...)`       -> callee `Class.foo` (receiver root uppercase)
//! - `x.foo(...)` /         -> callee `.foo` (receiver type unknown —
//!   `mod.fn(...)`            module aliases are not type-resolved here)
//!
//! Ambiguity is resolved (or refused) by the indexer; the adapter only
//! reports what the syntax says.

use tree_sitter::{Node, Parser};

use super::{LanguageAdapter, ParsedFile, Reference, Symbol};
use crate::contract::NodeKind;
use crate::error::CoreError;

pub struct PythonAdapter;

fn range_of(n: Node) -> crate::contract::SourceRange {
    let s = n.start_position();
    let e = n.end_position();
    crate::contract::SourceRange {
        start_byte: n.start_byte() as u64,
        end_byte: n.end_byte() as u64,
        start_line: s.row as u32 + 1,
        start_col: s.column as u32 + 1,
        end_line: e.row as u32 + 1,
        end_col: e.column as u32 + 1,
    }
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}

/// `MAX_HP`, `TIMEOUT`, `X` — module-level constant naming convention.
fn is_upper_name(name: &str) -> bool {
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && name.chars().any(|c| c.is_ascii_uppercase())
}

/// pytest-style test names: `test`, `test_foo`, `testFoo` (but not `tester`).
fn is_test_name(name: &str) -> bool {
    name == "test"
        || name.starts_with("test_")
        || name
            .strip_prefix("test")
            .map_or(false, |rest| rest.starts_with(char::is_uppercase))
}

struct Ctx<'s> {
    src: &'s [u8],
    parsed: ParsedFile,
    /// Qualified prefix of the current scope ("" at module level).
    prefix: String,
    /// Enclosing class name, if inside a class body.
    class_type: Option<String>,
    /// Decorators of the definition currently being processed
    /// (from the wrapping decorated_definition).
    decorators: Vec<String>,
}

impl<'s> Ctx<'s> {
    fn qualify(&self, name: &str) -> String {
        if self.prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}.{}", self.prefix, name)
        }
    }

    fn push_symbol(&mut self, node: Node, name: &str, kind: NodeKind, signature: &str) {
        let is_test = kind == NodeKind::Test;
        self.parsed.symbols.push(Symbol {
            name: name.to_string(),
            qualified_name: self.qualify(name),
            kind,
            signature: signature.to_string(),
            range: range_of(node),
            parent_qualified: if self.prefix.is_empty() {
                None
            } else {
                Some(self.prefix.clone())
            },
            is_test,
        });
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "decorated_definition" => {
                // Collect @decorator texts, then process the wrapped def.
                let mut decorators = Vec::new();
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "decorator" {
                        decorators.push(text(ch, self.src).to_string());
                    }
                }
                let saved = std::mem::take(&mut self.decorators);
                self.decorators = decorators;
                if let Some(def) = node.child_by_field_name("definition") {
                    self.walk(def);
                }
                self.decorators = saved;
                return;
            }
            "class_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let qual = self.qualify(&name);
                self.push_symbol(node, &name, NodeKind::Class, "class");
                self.decorators.clear();
                let saved_prefix = std::mem::replace(&mut self.prefix, qual);
                let saved_class = self.class_type.replace(name);
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_children(body);
                }
                self.class_type = saved_class;
                self.prefix = saved_prefix;
                return;
            }
            "function_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let params = node
                    .child_by_field_name("parameters")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_default();
                let ret = node
                    .child_by_field_name("return_type")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_default();
                let signature = format!("{params}{ret}");
                let pytest = self.decorators.iter().any(|d| d.contains("pytest"));
                let kind = if is_test_name(&name) || pytest {
                    NodeKind::Test
                } else if self.class_type.is_some() {
                    NodeKind::Method
                } else {
                    NodeKind::Function
                };
                self.decorators.clear();
                self.push_symbol(node, &name, kind, &signature);
                // Walk body for references with the function's qualified name
                // as the "from" scope.
                if let Some(body) = node.child_by_field_name("body") {
                    let fq = self.qualify(&name);
                    let saved = std::mem::replace(&mut self.prefix, fq);
                    self.walk_children(body);
                    self.prefix = saved;
                }
                return;
            }
            "import_statement" | "import_from_statement" => {
                // Coarse, like rust.rs `use`: record the module path only;
                // resolution is Phase 2+.
                let path = if node.kind() == "import_from_statement" {
                    node.child_by_field_name("module_name")
                        .map(|n| text(n, self.src).to_string())
                        .unwrap_or_else(|| text(node, self.src).to_string())
                } else {
                    // `import os, sys.path` -> one Import per dotted_name.
                    let mut names = Vec::new();
                    let mut c = node.walk();
                    for ch in node.named_children(&mut c) {
                        match ch.kind() {
                            "dotted_name" => names.push(text(ch, self.src).to_string()),
                            "aliased_import" => {
                                if let Some(n) = ch.child_by_field_name("name") {
                                    names.push(text(n, self.src).to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                    if names.is_empty() {
                        names.push(text(node, self.src).to_string());
                    }
                    for n in names {
                        self.parsed.imports.push(super::Import {
                            path: n,
                            range: range_of(node),
                        });
                    }
                    return;
                };
                self.parsed.imports.push(super::Import {
                    path,
                    range: range_of(node),
                });
                return;
            }
            "expression_statement" if self.prefix.is_empty() => {
                // Module level: UPPER_CASE assignments become constants.
                if let Some(assign) = node.child(0) {
                    if assign.kind() == "assignment" {
                        if let Some(left) = assign.child_by_field_name("left") {
                            if left.kind() == "identifier" {
                                let name = text(left, self.src);
                                if is_upper_name(name) {
                                    self.push_symbol(node, name, NodeKind::Constant, "constant");
                                }
                            }
                        }
                        // Values may contain calls (CONST = compute()).
                        if let Some(value) = assign.child_by_field_name("right") {
                            self.walk(value);
                        }
                        return;
                    }
                }
            }
            "call" => {
                if let Some(f) = node.child_by_field_name("function") {
                    if let Some(callee) = self.callee_of(f) {
                        self.parsed.references.push(Reference {
                            from_qualified: self.prefix.clone(),
                            callee,
                            range: range_of(f),
                        });
                    }
                }
                // Arguments may contain nested calls.
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Map the callee expression of a call to a canonical text.
    fn callee_of(&mut self, f: Node) -> Option<String> {
        match f.kind() {
            "identifier" => Some(text(f, self.src).to_string()),
            "attribute" => {
                let attr = f
                    .child_by_field_name("attribute")?
                    .utf8_text(self.src)
                    .ok()?
                    .to_string();
                let object = f.child_by_field_name("object")?;
                // Root identifier of the receiver chain (`a.b.c` -> `a`).
                let mut root = object;
                while matches!(root.kind(), "attribute" | "subscript") {
                    match root.child_by_field_name("object") {
                        Some(o) => root = o,
                        None => break,
                    }
                }
                let root_text = text(root, self.src);
                if object.kind() == "identifier" && root_text == "self" {
                    // `self.foo(...)` -> `Class.foo` (enclosing class known).
                    if let Some(c) = &self.class_type {
                        return Some(format!("{c}.{attr}"));
                    }
                }
                if root_text.starts_with(char::is_uppercase) {
                    // `Class.method(...)` / `Class.Inner.method(...)`:
                    // dotted path kept as written.
                    return Some(format!("{}.{attr}", text(object, self.src)));
                }
                // Unknown receiver (local variable, module alias, chained
                // member): same honest form as rust.rs — `.method`.
                Some(format!(".{attr}"))
            }
            _ => None,
        }
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            self.walk(ch);
        }
    }
}

impl LanguageAdapter for PythonAdapter {
    fn language(&self) -> &'static str {
        "python"
    }

    fn parser_version(&self) -> &'static str {
        "python-ts-0.25-1"
    }

    fn supports(&self, rel_path: &str) -> bool {
        super::extension_of(rel_path) == "py"
    }

    fn parse(&self, source: &str) -> Result<ParsedFile, CoreError> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .map_err(|e| CoreError::Parse(format!("python grammar: {e}")))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| CoreError::Parse("tree-sitter returned no tree".into()))?;
        let root = tree.root_node();
        let mut ctx = Ctx {
            src: source.as_bytes(),
            parsed: ParsedFile::default(),
            prefix: String::new(),
            class_type: None,
            decorators: Vec::new(),
        };
        ctx.walk(root);
        let (has_errors, error_count) = count_errors(root);
        ctx.parsed.has_errors = has_errors;
        ctx.parsed.error_count = error_count;
        Ok(ctx.parsed)
    }
}

/// Count ERROR/MISSING nodes in the tree (indexing.md §6: parser errors must
/// not erase last-known-good data).
fn count_errors(node: Node) -> (bool, usize) {
    let mut count = 0usize;
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            count += 1;
        }
        let mut c = n.walk();
        for ch in n.children(&mut c) {
            stack.push(ch);
        }
    }
    (count > 0, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
import os
from game.health import HealthComponent

MAX_HP = 100
player_name = "hero"

class Player:
    def __init__(self, name):
        self.health = HealthComponent(MAX_HP)

    def take_damage(self, amount):
        self.health.update_health(amount)
        os.system("echo hit")

    def heal(self, amount):
        self.take_damage(-amount)

def spawn_player():
    return Player("hero")

def test_spawn_player():
    p = spawn_player()
    p.take_damage(999)

import pytest

@pytest.mark.slow
def test_with_decorator():
    pass
"#;

    #[test]
    fn extracts_declarations_with_qualified_names() {
        let p = PythonAdapter.parse(SRC).unwrap();
        let q: Vec<&str> = p.symbols.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(q.contains(&"Player"), "{q:?}");
        assert!(q.contains(&"Player.take_damage"), "{q:?}");
        assert!(q.contains(&"Player.__init__"), "{q:?}");
        assert!(q.contains(&"spawn_player"), "{q:?}");
        assert!(q.contains(&"MAX_HP"), "{q:?}");
        assert!(!p.has_errors);
    }

    #[test]
    fn kinds_are_assigned_like_rust_adapter() {
        let p = PythonAdapter.parse(SRC).unwrap();
        let kind = |q: &str| {
            p.symbols
                .iter()
                .find(|s| s.qualified_name == q)
                .map(|s| s.kind)
                .unwrap()
        };
        assert_eq!(kind("Player"), NodeKind::Class);
        assert_eq!(kind("Player.take_damage"), NodeKind::Method);
        assert_eq!(kind("spawn_player"), NodeKind::Function);
        assert_eq!(kind("MAX_HP"), NodeKind::Constant);
        assert_eq!(kind("test_spawn_player"), NodeKind::Test);
        assert_eq!(kind("test_with_decorator"), NodeKind::Test);
        let t = p
            .symbols
            .iter()
            .find(|s| s.qualified_name == "test_spawn_player")
            .unwrap();
        assert!(t.is_test);
    }

    #[test]
    fn lowercase_module_assignment_is_not_a_constant() {
        let p = PythonAdapter.parse(SRC).unwrap();
        assert!(!p.symbols.iter().any(|s| s.name == "player_name"));
    }

    #[test]
    fn call_forms_are_normalized() {
        let p = PythonAdapter.parse(SRC).unwrap();
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        // self.health.update_health -> unknown receiver form ".update_health"
        assert!(callees.contains(&".update_health"), "{callees:?}");
        // os.system -> module alias is an unknown receiver -> ".system"
        assert!(callees.contains(&".system"), "{callees:?}");
        // HealthComponent(...) bare identifier call
        assert!(callees.contains(&"HealthComponent"), "{callees:?}");
        // p.take_damage on a local -> ".take_damage"
        assert!(callees.contains(&".take_damage"), "{callees:?}");
        // spawn_player() free call
        assert!(callees.contains(&"spawn_player"), "{callees:?}");
    }

    #[test]
    fn self_and_class_calls_resolve_to_class_scope() {
        let src = "class Foo:\n    def a(self):\n        self.b()\n        Foo.c()\n        x = obj.d()\n        Foo.Inner.e()\n";
        let p = PythonAdapter.parse(src).unwrap();
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        assert!(callees.contains(&"Foo.b"), "{callees:?}");
        assert!(callees.contains(&"Foo.c"), "{callees:?}");
        assert!(callees.contains(&"Foo.Inner.e"), "{callees:?}");
        assert!(callees.contains(&".d"), "{callees:?}");
        // References are attributed to the enclosing method scope.
        assert!(p
            .references
            .iter()
            .all(|r| r.from_qualified == "Foo.a"));
    }

    #[test]
    fn references_carry_evidence_ranges() {
        let p = PythonAdapter.parse(SRC).unwrap();
        let r = p
            .references
            .iter()
            .find(|r| r.callee == ".update_health")
            .unwrap();
        assert!(r.range.start_line >= 1);
        assert!(r.range.end_byte >= r.range.start_byte);
    }

    #[test]
    fn syntax_errors_are_flagged_not_panicking() {
        let p = PythonAdapter.parse("def broken(:\n    x = = 5\n").unwrap();
        assert!(p.has_errors);
        assert!(p.error_count > 0);
    }

    #[test]
    fn imports_are_captured() {
        let p = PythonAdapter.parse(SRC).unwrap();
        let paths: Vec<&str> = p.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"os"), "{paths:?}");
        assert!(paths.contains(&"game.health"), "{paths:?}");
        assert!(paths.contains(&"pytest"), "{paths:?}");
    }

    #[test]
    fn async_def_is_a_function() {
        let p = PythonAdapter
            .parse("async def run():\n    await tick()\n")
            .unwrap();
        let f = p.symbols.iter().find(|s| s.name == "run").unwrap();
        assert_eq!(f.kind, NodeKind::Function);
        assert!(p.references.iter().any(|r| r.callee == "tick"));
    }

    #[test]
    fn test_name_heuristic_is_precise() {
        assert!(is_test_name("test"));
        assert!(is_test_name("test_foo"));
        assert!(is_test_name("testFoo"));
        assert!(!is_test_name("tester"));
        assert!(!is_test_name("contest"));
        assert!(is_upper_name("MAX_HP"));
        assert!(is_upper_name("X"));
        assert!(!is_upper_name("MAXHp"));
        assert!(!is_upper_name("_HIDDEN"));
    }
}
