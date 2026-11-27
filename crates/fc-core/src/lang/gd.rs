//! GDScript language adapter (tree-sitter-gdscript 6.1, .gd).
//!
//! Extracts: inner `class Foo:` declarations, `func` functions and methods,
//! `test_*`/`testXxx` tests, `const` UPPER_CASE constants and `enum`
//! definitions, `preload("res://...")`/`load("...")` imports and direct call
//! expressions.
//!
//! Qualified names use dot separators (`Player.take_damage`), mirroring the
//! GDScript/Python dotted convention (same philosophy as python.rs).
//! Reference forms produced (resolution happens in the indexer, never here):
//! - `foo(...)`             -> callee `foo`
//! - `self.bar(...)`        -> callee `EnclosingClass.bar` (class known;
//!                             `self` is a plain identifier in this grammar)
//! - `SomeClass.baz(...)`   -> callee `SomeClass.baz` (receiver root uppercase;
//!   `Foo.Inner.e(...)`       dotted path kept as written)
//! - `x.qux(...)`           -> callee `.qux` (receiver type unknown)
//! - `.bar(...)`            -> callee `.bar` (`base_call`: explicit
//!                             parent/super-style call in GDScript)
//!
//! Deliberate non-goals (decisions fixed by tests):
//! - `extends`/`class_name` base classes are NOT turned into references —
//!   the adapter never invents relationships it cannot resolve.
//! - `signal foo` declarations are skipped (no NodeKind fits); the call
//!   `foo.emit()` is recorded as an ordinary `.emit` reference.
//! - `static var` is ignored (a mutable variable, not a constant); only
//!   `const` UPPER_CASE and `enum` become Constants.
//! - `class_name Foo` emits no symbol (the file node is the class), but it
//!   sets the enclosing class so `self.bar()` resolves to `Foo.bar`.
//!
//! Ambiguity is resolved (or refused) by the indexer; the adapter only
//! reports what the syntax says.

use tree_sitter::{Node, Parser};

use super::{LanguageAdapter, ParsedFile, Reference, Symbol};
use crate::contract::NodeKind;
use crate::error::CoreError;

pub struct GdAdapter;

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

/// `MAX_HP`, `TIMEOUT`, `X` — constant naming convention (python.rs rule).
fn is_upper_name(name: &str) -> bool {
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && name.chars().any(|c| c.is_ascii_uppercase())
}

/// GUT/gdUnit-style test names: `test`, `test_foo`, `testFoo` (but not
/// `tester`, `contest`). Same heuristic as python.rs.
fn is_test_name(name: &str) -> bool {
    name == "test"
        || name.starts_with("test_")
        || name
            .strip_prefix("test")
            .map_or(false, |rest| rest.starts_with(char::is_uppercase))
}

/// `"res://foo.gd"` -> `res://foo.gd`.
fn unquote(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix(['"', '\''])
        .and_then(|x| x.strip_suffix(['"', '\'']))
        .unwrap_or(t)
        .to_string()
}

/// First dotted identifier of a receiver text (`Foo.Inner` -> `Foo`,
/// `get_tree()` -> `get_tree`).
fn root_ident(s: &str) -> &str {
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    &s[..end]
}

struct Ctx<'s> {
    src: &'s [u8],
    parsed: ParsedFile,
    /// Qualified prefix of the current scope ("" at module level).
    prefix: String,
    /// Enclosing class name, if inside a class body (or set by `class_name`).
    class_type: Option<String>,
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

    /// `func` signature: parameter list + return type (python.rs rule).
    fn signature_of(&self, node: Node) -> String {
        let params = node
            .child_by_field_name("parameters")
            .map(|n| text(n, self.src).to_string())
            .unwrap_or_default();
        let ret = node
            .child_by_field_name("return_type")
            .map(|n| text(n, self.src).to_string())
            .unwrap_or_default();
        format!("{params}{ret}")
    }

    /// Walk a definition body with its qualified name as the "from" scope.
    fn walk_body(&mut self, body: Node, fq: String) {
        let saved = std::mem::replace(&mut self.prefix, fq);
        self.walk_children(body);
        self.prefix = saved;
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            // Inner class: `class Foo:` — methods inside become `Foo.bar`.
            "class_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let qual = self.qualify(&name);
                self.push_symbol(node, &name, NodeKind::Class, "class");
                let saved_prefix = std::mem::replace(&mut self.prefix, qual);
                let saved_class = self.class_type.replace(name);
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_children(body);
                }
                self.class_type = saved_class;
                self.prefix = saved_prefix;
                return;
            }
            // `class_name Foo` defines the file's global class: no symbol
            // (the file node already is the class), but `self.x()` calls
            // resolve against it. `extends` inside is ignored on purpose.
            "class_name_statement" => {
                if let Some(n) = node.child_by_field_name("name") {
                    self.class_type = Some(text(n, self.src).to_string());
                }
                return;
            }
            // Base class is not a resolvable call — never invent edges.
            "extends_statement" => return,
            // Signals have no NodeKind; `foo.emit()` is an ordinary call.
            "signal_statement" => return,
            "function_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let signature = self.signature_of(node);
                let kind = if is_test_name(&name) {
                    NodeKind::Test
                } else if self.class_type.is_some() {
                    NodeKind::Method
                } else {
                    NodeKind::Function
                };
                self.push_symbol(node, &name, kind, &signature);
                if let Some(body) = node.child_by_field_name("body") {
                    let fq = self.qualify(&name);
                    self.walk_body(body, fq);
                }
                return;
            }
            // `func _init(...)` is a distinct node kind in this grammar.
            "constructor_definition" => {
                let name = "_init".to_string();
                let signature = self.signature_of(node);
                let kind = if self.class_type.is_some() {
                    NodeKind::Method
                } else {
                    NodeKind::Function
                };
                self.push_symbol(node, &name, kind, &signature);
                if let Some(body) = node.child_by_field_name("body") {
                    let fq = self.qualify(&name);
                    self.walk_body(body, fq);
                }
                return;
            }
            // Lambdas stay anonymous (python lambda rule); body is scanned.
            "lambda" => {
                self.walk_children(node);
                return;
            }
            // `const NAME = ...`: UPPER_CASE -> Constant (python rule);
            // the value may contain preload()/calls.
            "const_statement" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = text(n, self.src).to_string();
                    if is_upper_name(&name) {
                        self.push_symbol(node, &name, NodeKind::Constant, "constant");
                    }
                }
                if let Some(v) = node.child_by_field_name("value") {
                    self.walk(v);
                }
                return;
            }
            // `enum Foo { ... }` -> Constant (ts.rs treats enums as type
            // constants; anonymous enums have no name to key on).
            "enum_definition" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = text(n, self.src).to_string();
                    self.push_symbol(node, &name, NodeKind::Constant, "enum");
                }
                self.walk_children(node);
                return;
            }
            // `var` / `@onready var` / `export var` / `static var`: never
            // symbols (static var is mutable, not a constant — decision
            // fixed by a test); walk initializers for preload()/calls.
            "variable_statement" | "onready_variable_statement" | "export_variable_statement" => {
                self.walk_children(node);
                return;
            }
            // Explicit parent call `.bar(...)` (grammar `base_call`).
            "base_call" => {
                let id = node.child_by_field_name("name").or_else(|| {
                    let mut c = node.walk();
                    let x = node
                        .named_children(&mut c)
                        .find(|ch| ch.kind() == "identifier");
                    x
                });
                if let Some(id) = id {
                    let attr = text(id, self.src).to_string();
                    self.parsed.references.push(Reference {
                        from_qualified: self.prefix.clone(),
                        callee: format!(".{attr}"),
                        range: range_of(node),
                    });
                }
                self.walk_children(node);
                return;
            }
            "call" => {
                // `preload("res://x.gd")` / `load("res://x.gd")` with a
                // single string literal are imports, not call edges.
                if self.try_import(node) {
                    return;
                }
                // Grammar: `call` = seq($._primary_expression, arguments);
                // the callee is the first named child. When that child is an
                // `attribute` (`x.foo(...)`), the attribute arm below names
                // it — here only bare/subscript callees are emitted.
                let func = {
                    let mut c = node.walk();
                    let kids: Vec<Node> = node.named_children(&mut c).collect();
                    kids.first().copied()
                };
                if let Some(f) = func {
                    if f.kind() != "attribute" {
                        if let Some(callee) = self.callee_of(f) {
                            self.parsed.references.push(Reference {
                                from_qualified: self.prefix.clone(),
                                callee,
                                range: range_of(f),
                            });
                        }
                    }
                }
                // Arguments may contain nested calls/preloads.
                self.walk_children(node);
                return;
            }
            // Member call: this grammar parses `self.tick(1)` /
            // `Foo.bar(2)` / `x.qux(3)` as `attribute` (object, then
            // identifier/attribute_call parts) — NOT as call+attribute.
            // The last part names the callee; every part is still walked
            // for nested calls in receivers and arguments.
            "attribute" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node.named_children(&mut c).collect();
                // Only real calls are references: the last chain part is an
                // `attribute_call` (`x.foo(...)`). A plain identifier tail is
                // a property read (`self.health`, `Foo.BAR`) — python.rs
                // emits no edge for those.
                if kids.len() < 2 {
                    self.walk_children(node);
                    return;
                }
                let last = kids[kids.len() - 1];
                if last.kind() != "attribute_call" {
                    self.walk_children(node);
                    return;
                }
                // attribute_call = identifier + arguments: take the
                // identifier text only (`foo(...)` -> `foo`).
                let mut lc = last.walk();
                let attr = last
                    .named_children(&mut lc)
                    .find(|ch| ch.kind() == "identifier")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_default();
                if attr.is_empty() {
                    self.walk_children(node);
                    return;
                }
                // Rebuild the dotted receiver path from the flat chain:
                // `Foo.Inner.e()` -> receiver text `Foo.Inner`. A subscript
                // part (`a.b[0].c()`) breaks the honest static path.
                let mut path = match kids[0].kind() {
                    "identifier" | "attribute" | "call" | "base_call" => {
                        Some(text(kids[0], self.src).to_string())
                    }
                    _ => None,
                };
                for k in &kids[1..kids.len() - 1] {
                    match k.kind() {
                        "identifier" => {
                            path = Some(format!("{}.{}", path.take().unwrap_or_default(), text(*k, self.src)));
                        }
                        "attribute_call" => {
                            let mut kc = k.walk();
                            let id: Option<Node> =
                                k.named_children(&mut kc).find(|ch| ch.kind() == "identifier");
                            if let Some(id) = id {
                                path = Some(format!("{}.{}", path.take().unwrap_or_default(), text(id, self.src)));
                            } else {
                                path = None;
                            }
                        }
                        _ => path = None,
                    }
                    if path.is_none() {
                        break;
                    }
                }
                if let Some(receiver) = path {
                    let callee = self.member_callee_text(&receiver, kids[0].kind(), &attr);
                    self.parsed.references.push(Reference {
                        from_qualified: self.prefix.clone(),
                        callee,
                        range: range_of(node),
                    });
                }
                self.walk_children(node);
                return;
            }
            // Standalone `foo(...)` inside an attribute chain tail cannot
            // appear named; a bare attribute_call is only reachable as a
            // child of `attribute` (handled above) — defensive fallback.
            "attribute_call" => {
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Record `preload("...")`/`load("...")` as an Import; true if handled.
    fn try_import(&mut self, node: Node) -> bool {
        let mut c = node.walk();
        let kids: Vec<Node> = node.named_children(&mut c).collect();
        let Some(f) = kids.first() else {
            return false;
        };
        if f.kind() != "identifier" {
            return false;
        }
        if !matches!(text(*f, self.src), "preload" | "load") {
            return false;
        }
        let Some(args) = kids.iter().find(|k| k.kind() == "arguments") else {
            return false;
        };
        let mut ac = args.walk();
        let arg_kids: Vec<Node> = args.named_children(&mut ac).collect();
        if arg_kids.len() == 1 && arg_kids[0].kind() == "string" {
            self.parsed.imports.push(super::Import {
                path: unquote(text(arg_kids[0], self.src)),
                range: range_of(node),
            });
            true
        } else {
            false
        }
    }

    /// Map the callee expression of a bare `call` to a canonical text.
    /// Member calls are named by the `attribute` arm of `walk`.
    fn callee_of(&mut self, f: Node) -> Option<String> {
        match f.kind() {
            "identifier" => Some(text(f, self.src).to_string()),
            // `arr[0](...)` — no honest static name.
            _ => None,
        }
    }

    /// Canonical callee for a member call: dotted receiver text `receiver`
    /// + method name `attr` (the last identifier part of an `attribute`
    /// chain). `recv_kind` is the node kind of the receiver root.
    fn member_callee_text(&self, receiver: &str, recv_kind: &str, attr: &str) -> String {
        // `self.foo(...)` -> `Class.foo` (enclosing class known;
        // `self` is a plain identifier in this grammar).
        if recv_kind == "identifier" && receiver == "self" {
            if let Some(cls) = &self.class_type {
                return format!("{cls}.{attr}");
            }
            return format!(".{attr}");
        }
        if root_ident(receiver).starts_with(char::is_uppercase) {
            // `Class.method(...)` / `Class.Inner.method(...)`:
            // dotted path kept as written.
            return format!("{receiver}.{attr}");
        }
        // Unknown receiver (local variable, node path, chained
        // member): same honest form as python.rs — `.method`.
        format!(".{attr}")
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            self.walk(ch);
        }
    }
}

impl LanguageAdapter for GdAdapter {
    fn language(&self) -> &'static str {
        "gdscript"
    }

    fn parser_version(&self) -> &'static str {
        "gd-v1"
    }

    fn supports(&self, rel_path: &str) -> bool {
        super::extension_of(rel_path) == "gd"
    }

    fn parse(&self, source: &str) -> Result<ParsedFile, CoreError> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_gdscript::LANGUAGE.into())
            .map_err(|e| CoreError::Parse(format!("gdscript grammar: {e}")))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| CoreError::Parse("tree-sitter returned no tree".into()))?;
        let root = tree.root_node();
        let mut ctx = Ctx {
            src: source.as_bytes(),
            parsed: ParsedFile::default(),
            prefix: String::new(),
            class_type: None,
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

    fn parse_gd(src: &str) -> ParsedFile {
        GdAdapter.parse(src).unwrap()
    }

    fn callees(p: &ParsedFile) -> Vec<&str> {
        p.references.iter().map(|r| r.callee.as_str()).collect()
    }

    const SRC: &str = r#"
extends Node

const MAX_HP = 100
const health_bar = "low"
static var counter := 0
enum Direction { UP, DOWN }
signal died(who)

class Inner:
    func helper(a: int) -> void:
        pass

func _ready() -> void:
    self.tick(1)
    Inner.helper(2)
    other.do_thing()
    .legacy()
    tick(3)
    died.emit(self)

func tick(n: int) -> void:
    pass

func test_tick_moves() -> void:
    tick(1)
"#;

    #[test]
    fn extracts_declarations_with_qualified_names() {
        let p = parse_gd(SRC);
        let q: Vec<&str> = p.symbols.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(q.contains(&"Inner"), "{q:?}");
        assert!(q.contains(&"Inner.helper"), "{q:?}");
        assert!(q.contains(&"_ready"), "{q:?}");
        assert!(q.contains(&"tick"), "{q:?}");
        assert!(q.contains(&"MAX_HP"), "{q:?}");
        assert!(q.contains(&"Direction"), "{q:?}");
        assert!(!p.has_errors);
    }

    #[test]
    fn kinds_are_assigned_like_python_adapter() {
        let p = parse_gd(SRC);
        let kind = |q: &str| {
            p.symbols
                .iter()
                .find(|s| s.qualified_name == q)
                .map(|s| s.kind)
                .unwrap()
        };
        assert_eq!(kind("Inner"), NodeKind::Class);
        assert_eq!(kind("Inner.helper"), NodeKind::Method);
        assert_eq!(kind("_ready"), NodeKind::Function);
        assert_eq!(kind("tick"), NodeKind::Function);
        assert_eq!(kind("MAX_HP"), NodeKind::Constant);
        assert_eq!(kind("Direction"), NodeKind::Constant);
        let t = p
            .symbols
            .iter()
            .find(|s| s.qualified_name == "test_tick_moves")
            .unwrap();
        assert_eq!(t.kind, NodeKind::Test);
        assert!(t.is_test);
    }

    #[test]
    fn non_symbol_declarations_are_skipped_by_decision() {
        let p = parse_gd(SRC);
        // lowercase const, `static var` and `signal` are NOT symbols.
        assert!(!p.symbols.iter().any(|s| s.name == "health_bar"), "{:?}", p.symbols);
        assert!(!p.symbols.iter().any(|s| s.name == "counter"), "{:?}", p.symbols);
        assert!(!p.symbols.iter().any(|s| s.name == "died"), "{:?}", p.symbols);
        // ...but the signal emit call is still an ordinary reference.
        assert!(callees(&p).contains(&".emit"), "{:?}", callees(&p));
    }

    #[test]
    fn call_forms_are_normalized() {
        let p = parse_gd(SRC);
        let c = callees(&p);
        // self.tick(1) inside _ready -> enclosing class unknown at file
        // level (no class_name): honest ".tick" form.
        assert!(c.contains(&".tick"), "{c:?}");
        // Inner.helper(2): receiver root uppercase -> kept as written.
        assert!(c.contains(&"Inner.helper"), "{c:?}");
        // other.do_thing(): unknown receiver -> ".do_thing".
        assert!(c.contains(&".do_thing"), "{c:?}");
        // .legacy(): explicit parent call (base_call).
        assert!(c.contains(&".legacy"), "{c:?}");
        // bare call tick(3).
        assert!(c.contains(&"tick"), "{c:?}");
        // References are attributed to the enclosing function scope.
        assert!(p
            .references
            .iter()
            .filter(|r| r.callee == "tick")
            .any(|r| r.from_qualified == "_ready"));
    }

    #[test]
    fn self_and_class_calls_resolve_to_class_scope() {
        let src = "class Foo:\n    func a():\n        self.b()\n        Foo.c()\n        Foo.Inner.e()\n        var x = obj.d()\n";
        let p = parse_gd(src);
        let c = callees(&p);
        assert!(c.contains(&"Foo.b"), "{c:?}");
        assert!(c.contains(&"Foo.c"), "{c:?}");
        assert!(c.contains(&"Foo.Inner.e"), "{c:?}");
        assert!(c.contains(&".d"), "{c:?}");
        assert!(p.references.iter().all(|r| r.from_qualified == "Foo.a"));
    }

    #[test]
    fn class_name_sets_self_scope_without_a_symbol() {
        let src = "class_name Player\nextends Node2D\n\nfunc take_damage(n: int) -> void:\n    self.heal(n)\n";
        let p = parse_gd(src);
        assert!(!p.symbols.iter().any(|s| s.name == "Player"), "{:?}", p.symbols);
        assert!(p
            .references
            .iter()
            .any(|r| r.callee == "Player.heal" && r.from_qualified == "take_damage"));
        assert!(!p.has_errors);
    }

    #[test]
    fn init_constructor_and_static_func_are_methods() {
        let src = "class Box:\n    func _init(x: int) -> void:\n        pass\n\n    static func make() -> Box:\n        return Box.new(1)\n";
        let p = parse_gd(src);
        let kind = |q: &str| {
            p.symbols
                .iter()
                .find(|s| s.qualified_name == q)
                .map(|s| s.kind)
                .unwrap()
        };
        assert_eq!(kind("Box._init"), NodeKind::Method);
        assert_eq!(kind("Box.make"), NodeKind::Method);
        // Box.new(1): uppercase receiver kept as written.
        assert!(callees(&p).contains(&"Box.new"), "{:?}", callees(&p));
        assert!(!p.has_errors);
    }

    #[test]
    fn signature_is_params_plus_return_type() {
        let p = parse_gd("func tick(n: int, d: float = 0.0) -> void:\n    pass\n");
        let f = p.symbols.iter().find(|s| s.name == "tick").unwrap();
        assert_eq!(f.signature, "(n: int, d: float = 0.0)void");
    }

    #[test]
    fn preload_and_load_become_imports() {
        let src = "const CoopPlaytest = preload(\"res://addons/coop/playtest.gd\")\nvar other = load(\"res://other.gd\")\n";
        let p = parse_gd(src);
        let paths: Vec<&str> = p.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"res://addons/coop/playtest.gd"), "{paths:?}");
        assert!(paths.contains(&"res://other.gd"), "{paths:?}");
        // preload/load are imports, not call edges.
        assert!(!callees(&p).contains(&"preload"), "{:?}", callees(&p));
        assert!(!callees(&p).contains(&"load"), "{:?}", callees(&p));
    }

    #[test]
    fn syntax_errors_are_flagged_not_panicking() {
        let p = parse_gd("func foo(:\n");
        assert!(p.has_errors);
        assert!(p.error_count > 0);
    }

    #[test]
    fn supports_gd_case_insensitive() {
        assert!(GdAdapter.supports("scripts/player.gd"));
        assert!(GdAdapter.supports("SCRIPTS/PLAYER.GD"));
        assert!(!GdAdapter.supports("scripts/player.cs"));
        assert!(!GdAdapter.supports("README.md"));
        assert_eq!(GdAdapter.language(), "gdscript");
        assert_eq!(GdAdapter.parser_version(), "gd-v1");
    }

    #[test]
    fn references_carry_evidence_ranges() {
        let p = parse_gd(SRC);
        let r = p.references.iter().find(|r| r.callee == ".legacy").unwrap();
        assert!(r.range.start_line >= 1);
        assert!(r.range.end_byte >= r.range.start_byte);
    }

    // --- real-world fixtures (friend's Godot project, d:\godot) ----------

    const DONUT_GD: &str = r#"extends MeshInstance3D


# Called when the node enters the scene tree for the first time.
func _ready() -> void:
	pass # Replace with function body.


# Called every frame. 'delta' is the elapsed time since the previous frame.
func _process(delta: float) -> void:
	#position.x += 2.0 * delta
	pass
"#;

    const NODE_3D_GD: &str = r#"extends Node3D

const CoopPlaytest = preload("res://addons/godot_coop/runtime/coop_playtest.gd")

func _ready():
	if CoopPlaytest.is_active():
		multiplayer.multiplayer_peer = CoopPlaytest.create_peer()  # server on host, client elsewhere
"#;

    #[test]
    fn real_fixture_donut_gd() {
        let p = parse_gd(DONUT_GD);
        let q: Vec<&str> = p.symbols.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(q.contains(&"_ready"), "{q:?}");
        assert!(q.contains(&"_process"), "{q:?}");
        let proc = p.symbols.iter().find(|s| s.name == "_process").unwrap();
        assert_eq!(proc.kind, NodeKind::Function);
        assert_eq!(proc.signature, "(delta: float)void");
        assert!(!p.has_errors);
    }

    #[test]
    fn real_fixture_node_3d_gd() {
        let p = parse_gd(NODE_3D_GD);
        assert!(!p.has_errors);
        let paths: Vec<&str> = p.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(
            paths.contains(&"res://addons/godot_coop/runtime/coop_playtest.gd"),
            "{paths:?}"
        );
        let c = callees(&p);
        // CoopPlaytest.is_active(): uppercase receiver root -> as written.
        assert!(c.contains(&"CoopPlaytest.is_active"), "{c:?}");
        assert!(c.contains(&"CoopPlaytest.create_peer"), "{c:?}");
        // multiplayer.multiplayer_peer = ...: lowercase receiver -> ".create_peer"
        // is covered above; the assignment itself adds no bogus symbol.
        assert!(!p.symbols.iter().any(|s| s.name == "multiplayer"), "{:?}", p.symbols);
        let r = p
            .references
            .iter()
            .find(|r| r.callee == "CoopPlaytest.is_active")
            .unwrap();
        assert_eq!(r.from_qualified, "_ready");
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
