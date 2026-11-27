//! TypeScript language adapter (tree-sitter-typescript, .ts + .tsx).
//!
//! Extracts: classes, methods (incl. arrow-function properties), functions
//! (declarations and top-level arrow consts), `test_*`/`testXxx` tests,
//! interfaces/enums/type aliases/namespaces, UPPER_CASE constants,
//! `import`/re-export statements, JSX component usages (tsx) and direct
//! call expressions.
//!
//! Qualified names use dot separators (`Player.take_damage`), mirroring the
//! JS dotted-path convention (same philosophy as python.rs). Reference forms
//! produced (resolution happens in the indexer, never here):
//! - `foo(...)`             -> callee `foo`
//! - `new Foo(...)`         -> callee `Foo`
//! - `this.foo(...)`        -> callee `EnclosingClass.foo` (class known)
//! - `Class.foo(...)`       -> callee `Class.foo` (receiver root uppercase;
//!   `Foo.Inner.foo(...)`     dotted path kept as written)
//! - `x.foo(...)`           -> callee `.foo` (receiver type unknown)
//! - `<Foo/>` / `<Foo.Bar/>`-> callee `Foo` / `Foo.Bar` (JSX components;
//!   lowercase intrinsics like `<div>` are not references)
//!
//! Ambiguity is resolved (or refused) by the indexer; the adapter only
//! reports what the syntax says.

use tree_sitter::{Node, Parser};

use super::{LanguageAdapter, ParsedFile, Reference, Symbol};
use crate::contract::NodeKind;
use crate::error::CoreError;

pub struct TsAdapter;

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

/// Jest/mocha-style test names: `test`, `test_foo`, `testFoo` (but not
/// `tester`, `contest`). Same heuristic as python.rs.
fn is_test_name(name: &str) -> bool {
    name == "test"
        || name.starts_with("test_")
        || name
            .strip_prefix("test")
            .map_or(false, |rest| rest.starts_with(char::is_uppercase))
}

/// `"react"` -> `react`, `'./foo'` -> `./foo`.
fn unquote(s: &str) -> &str {
    s.trim().strip_prefix(['"', '\'']).unwrap_or(s.trim()).strip_suffix(['"', '\'']).unwrap_or(s.trim())
}

/// True for `arrow_function` / `function_expression` / generator variants.
fn is_function_value(n: Node) -> bool {
    matches!(
        n.kind(),
        "arrow_function" | "function_expression" | "generator_function"
    )
}

struct Ctx<'s> {
    src: &'s [u8],
    parsed: ParsedFile,
    /// Qualified prefix of the current scope ("" at module level).
    prefix: String,
    /// Enclosing class name, if inside a class body.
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

    fn name_of(&self, node: Node) -> String {
        node.child_by_field_name("name")
            .map(|n| text(n, self.src).to_string())
            .unwrap_or_else(|| "anon".to_string())
    }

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
            // `export ...` / `export default ...` never changes extraction:
            // unwrap to the wrapped declaration; re-exports are imports.
            "export_statement" => {
                if let Some(src) = node.child_by_field_name("source") {
                    self.parsed.imports.push(super::Import {
                        path: unquote(text(src, self.src)).to_string(),
                        range: range_of(node),
                    });
                    return;
                }
                self.walk_children(node);
                return;
            }
            "class_declaration" | "class_expression" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "default".to_string());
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
            "method_definition" => {
                let name = self.name_of(node);
                let signature = self.signature_of(node);
                let kind = if is_test_name(&name) {
                    NodeKind::Test
                } else {
                    NodeKind::Method
                };
                self.push_symbol(node, &name, kind, &signature);
                if let Some(body) = node.child_by_field_name("body") {
                    let fq = self.qualify(&name);
                    self.walk_body(body, fq);
                }
                return;
            }
            // Class property holding a function is a method:
            // `handle = (x) => {...}` / `handle = function () {...}`
            "public_field_definition" | "field_definition" | "property_definition" => {
                if let (Some(name_n), Some(value)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) {
                    if name_n.kind() == "property_identifier" && is_function_value(value) {
                        let name = text(name_n, self.src).to_string();
                        let signature = self.signature_of(value);
                        let kind = if is_test_name(&name) {
                            NodeKind::Test
                        } else {
                            NodeKind::Method
                        };
                        self.push_symbol(node, &name, kind, &signature);
                        let fq = self.qualify(&name);
                        self.walk_body(value, fq);
                        return;
                    }
                }
                // Plain data property: walk for calls in the initializer.
                self.walk_children(node);
                return;
            }
            "function_declaration" | "generator_function_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "default".to_string());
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
            "lexical_declaration" | "variable_declaration" => {
                let mut c = node.walk();
                let declarators: Vec<Node> = node
                    .named_children(&mut c)
                    .filter(|ch| ch.kind() == "variable_declarator")
                    .collect();
                for d in declarators {
                    let Some(name_n) = d.child_by_field_name("name") else {
                        continue;
                    };
                    if name_n.kind() != "identifier" {
                        // Destructuring etc.: only scan the initializer.
                        if let Some(v) = d.child_by_field_name("value") {
                            self.walk(v);
                        }
                        continue;
                    }
                    let name = text(name_n, self.src).to_string();
                    let value = d.child_by_field_name("value");
                    match value {
                        Some(v) if is_function_value(v) => {
                            // Top-level arrow/function const -> Function.
                            // Nested ones stay anonymous (like python
                            // lambdas) but their body is still scanned.
                            if self.prefix.is_empty() {
                                let signature = self.signature_of(v);
                                let kind = if is_test_name(&name) {
                                    NodeKind::Test
                                } else {
                                    NodeKind::Function
                                };
                                self.push_symbol(d, &name, kind, &signature);
                                let fq = self.qualify(&name);
                                self.walk_body(v, fq);
                            } else {
                                self.walk(v);
                            }
                        }
                        // Module-level UPPER_CASE -> Constant (python rule).
                        Some(_) | None if self.prefix.is_empty() && is_upper_name(&name) => {
                            self.push_symbol(d, &name, NodeKind::Constant, "constant");
                            if let Some(v) = value {
                                self.walk(v);
                            }
                        }
                        other => {
                            if let Some(v) = other {
                                self.walk(v);
                            }
                        }
                    }
                }
                return;
            }
            "interface_declaration" => {
                let name = self.name_of(node);
                self.push_symbol(node, &name, NodeKind::Class, "interface");
                return;
            }
            "enum_declaration" => {
                let name = self.name_of(node);
                self.push_symbol(node, &name, NodeKind::Class, "enum");
                return;
            }
            "type_alias_declaration" => {
                let name = self.name_of(node);
                self.push_symbol(node, &name, NodeKind::TypeAlias, "type");
                return;
            }
            "internal_module" => {
                // `namespace Foo {}` / `module Foo {}`
                let name = self.name_of(node);
                let qual = self.qualify(&name);
                self.push_symbol(node, &name, NodeKind::Module, "namespace");
                let saved = std::mem::replace(&mut self.prefix, qual);
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_children(body);
                }
                self.prefix = saved;
                return;
            }
            "import_statement" => {
                // Coarse, like python/rust: record the module source only;
                // resolution is Phase 2+.
                if let Some(src) = node.child_by_field_name("source") {
                    self.parsed.imports.push(super::Import {
                        path: unquote(text(src, self.src)).to_string(),
                        range: range_of(node),
                    });
                }
                return;
            }
            "call_expression" => {
                if let Some(f) = node.child_by_field_name("function") {
                    if let Some(callee) = self.callee_of(f) {
                        self.parsed.references.push(Reference {
                            from_qualified: self.prefix.clone(),
                            callee,
                            range: range_of(f),
                        });
                    }
                }
                // Arguments may contain nested calls/JSX.
                self.walk_children(node);
                return;
            }
            "new_expression" => {
                if let Some(ctor) = node.child_by_field_name("constructor") {
                    let callee = match ctor.kind() {
                        "identifier" | "member_expression" | "scoped_identifier" => {
                            Some(text(ctor, self.src).to_string())
                        }
                        _ => None,
                    };
                    if let Some(callee) = callee {
                        self.parsed.references.push(Reference {
                            from_qualified: self.prefix.clone(),
                            callee,
                            range: range_of(ctor),
                        });
                    }
                }
                self.walk_children(node);
                return;
            }
            // JSX component usages are dependencies: <Foo/>, <Foo.Bar/>.
            // Lowercase intrinsics (<div>, <span>) are plain HTML, skipped.
            "jsx_opening_element" | "jsx_self_closing_element" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let callee = match name.kind() {
                        "identifier" => {
                            let t = text(name, self.src);
                            t.starts_with(char::is_uppercase)
                                .then(|| t.to_string())
                        }
                        "member_expression" => Some(text(name, self.src).to_string()),
                        _ => None,
                    };
                    if let Some(callee) = callee {
                        self.parsed.references.push(Reference {
                            from_qualified: self.prefix.clone(),
                            callee,
                            range: range_of(name),
                        });
                    }
                }
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Map the callee expression of a call_expression to a canonical text.
    fn callee_of(&mut self, f: Node) -> Option<String> {
        match f.kind() {
            "identifier" => Some(text(f, self.src).to_string()),
            "member_expression" => {
                let prop = f.child_by_field_name("property")?;
                if prop.kind() != "property_identifier" {
                    // Computed member `obj[fn]()` — no honest static name.
                    return None;
                }
                let attr = text(prop, self.src).to_string();
                let object = f.child_by_field_name("object")?;
                // `this.foo(...)` -> `Class.foo` (enclosing class known).
                if object.kind() == "this" {
                    if let Some(c) = &self.class_type {
                        return Some(format!("{c}.{attr}"));
                    }
                    return Some(format!(".{attr}"));
                }
                // Root identifier of the receiver chain (`a.b.c` -> `a`).
                let mut root = object;
                while matches!(root.kind(), "member_expression" | "subscript_expression") {
                    match root.child_by_field_name("object").or_else(|| root.child_by_field_name("value")) {
                        Some(o) => root = o,
                        None => break,
                    }
                }
                let root_text = text(root, self.src);
                if root_text.starts_with(char::is_uppercase) {
                    // `Class.method(...)` / `Class.Inner.method(...)`:
                    // dotted path kept as written.
                    return Some(format!("{}.{attr}", text(object, self.src)));
                }
                // Unknown receiver (local variable, module alias, chained
                // member): same honest form as python.rs — `.method`.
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

impl LanguageAdapter for TsAdapter {
    fn language(&self) -> &'static str {
        "typescript"
    }

    fn parser_version(&self) -> &'static str {
        "ts-v1"
    }

    fn supports(&self, rel_path: &str) -> bool {
        matches!(super::extension_of(rel_path).as_str(), "ts" | "tsx")
    }

    fn parse(&self, source: &str) -> Result<ParsedFile, CoreError> {
        // Without a path, default to the plain TypeScript grammar.
        self.parse_as(source, false)
    }

    /// `.tsx` requires the TSX grammar (JSX is only enabled there).
    fn parse_path(&self, rel_path: &str, source: &str) -> Result<ParsedFile, CoreError> {
        self.parse_as(source, super::extension_of(rel_path) == "tsx")
    }
}

impl TsAdapter {
    /// `.tsx` files need the TSX grammar (JSX is only enabled there).
    pub fn parse_as(&self, source: &str, tsx: bool) -> Result<ParsedFile, CoreError> {
        let mut parser = Parser::new();
        let lang = if tsx {
            tree_sitter_typescript::LANGUAGE_TSX
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT
        };
        parser
            .set_language(&lang.into())
            .map_err(|e| CoreError::Parse(format!("typescript grammar: {e}")))?;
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

    fn parse_ts(src: &str) -> ParsedFile {
        TsAdapter.parse(src).unwrap()
    }

    fn parse_tsx(src: &str) -> ParsedFile {
        TsAdapter.parse_as(src, true).unwrap()
    }

    const SRC: &str = r#"
import { useState } from "react";
import { HealthComponent } from "./health";

export const MAX_HP = 100;
const player_name = "hero";

export class Player {
    readonly health: HealthComponent;

    handle = (amount: number): void => {
        this.take_damage(amount);
    };

    constructor(name: string) {
        this.health = new HealthComponent(MAX_HP);
    }

    take_damage(amount: number): void {
        this.health.update_health(amount);
        Player.log(amount);
        obj.ping();
    }

    static log(amount: number): void {}
}

export function spawn_player(): Player {
    function inner(): void {
        tick();
    }
    inner();
    return new Player("hero");
}

const helper = (x: number): number => x * 2;

export function test_spawn_player(): void {
    const p = spawn_player();
    p.take_damage(999);
}

interface Movable {
    speed: number;
}

enum Direction {
    Up,
}

namespace Game {
    export function start(): void {}
}

type Score = number;
"#;

    #[test]
    fn extracts_declarations_with_qualified_names() {
        let p = parse_ts(SRC);
        let q: Vec<&str> = p.symbols.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(q.contains(&"Player"), "{q:?}");
        assert!(q.contains(&"Player.take_damage"), "{q:?}");
        assert!(q.contains(&"Player.handle"), "{q:?}");
        assert!(q.contains(&"Player.constructor"), "{q:?}");
        assert!(q.contains(&"spawn_player"), "{q:?}");
        assert!(q.contains(&"spawn_player.inner"), "{q:?}");
        assert!(q.contains(&"helper"), "{q:?}");
        assert!(q.contains(&"MAX_HP"), "{q:?}");
        assert!(q.contains(&"Movable"), "{q:?}");
        assert!(q.contains(&"Direction"), "{q:?}");
        assert!(q.contains(&"Game"), "{q:?}");
        assert!(q.contains(&"Game.start"), "{q:?}");
        assert!(q.contains(&"Score"), "{q:?}");
        assert!(!p.has_errors);
    }

    #[test]
    fn kinds_are_assigned_like_python_adapter() {
        let p = parse_ts(SRC);
        let kind = |q: &str| {
            p.symbols
                .iter()
                .find(|s| s.qualified_name == q)
                .map(|s| s.kind)
                .unwrap()
        };
        assert_eq!(kind("Player"), NodeKind::Class);
        assert_eq!(kind("Player.take_damage"), NodeKind::Method);
        assert_eq!(kind("Player.handle"), NodeKind::Method);
        assert_eq!(kind("spawn_player"), NodeKind::Function);
        // Nested function: Function with dotted qualified name (python rule).
        assert_eq!(kind("spawn_player.inner"), NodeKind::Function);
        assert_eq!(kind("helper"), NodeKind::Function);
        assert_eq!(kind("MAX_HP"), NodeKind::Constant);
        assert_eq!(kind("Movable"), NodeKind::Class);
        assert_eq!(kind("Direction"), NodeKind::Class);
        assert_eq!(kind("Game"), NodeKind::Module);
        assert_eq!(kind("Score"), NodeKind::TypeAlias);
        let t = p
            .symbols
            .iter()
            .find(|s| s.qualified_name == "test_spawn_player")
            .unwrap();
        assert_eq!(t.kind, NodeKind::Test);
        assert!(t.is_test);
    }

    #[test]
    fn lowercase_module_assignment_is_not_a_constant() {
        let p = parse_ts(SRC);
        assert!(!p.symbols.iter().any(|s| s.name == "player_name"));
    }

    #[test]
    fn call_forms_are_normalized() {
        let p = parse_ts(SRC);
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        // this.health.update_health -> unknown receiver ".update_health"
        assert!(callees.contains(&".update_health"), "{callees:?}");
        // Player.log(...) -> Class-scoped form kept as written
        assert!(callees.contains(&"Player.log"), "{callees:?}");
        // obj.ping() -> local receiver ".ping"
        assert!(callees.contains(&".ping"), "{callees:?}");
        // new HealthComponent(...) -> bare "HealthComponent"
        assert!(callees.contains(&"HealthComponent"), "{callees:?}");
        // new Player(...) -> bare "Player"
        assert!(callees.contains(&"Player"), "{callees:?}");
        // bare call inner()
        assert!(callees.contains(&"inner"), "{callees:?}");
    }

    #[test]
    fn this_and_class_calls_resolve_to_class_scope() {
        let src = "class Foo {\n  a(): void {\n    this.b();\n    Foo.c();\n    Foo.Inner.e();\n    const x = obj.d();\n  }\n}\n";
        let p = parse_ts(src);
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        assert!(callees.contains(&"Foo.b"), "{callees:?}");
        assert!(callees.contains(&"Foo.c"), "{callees:?}");
        assert!(callees.contains(&"Foo.Inner.e"), "{callees:?}");
        assert!(callees.contains(&".d"), "{callees:?}");
        // References are attributed to the enclosing method scope.
        assert!(p.references.iter().all(|r| r.from_qualified == "Foo.a"));
    }

    #[test]
    fn arrow_property_method_resolves_this_calls() {
        let src = "class A {\n  onHit = (n: number): void => {\n    this.heal(n);\n  };\n}\n";
        let p = parse_ts(src);
        let m = p.symbols.iter().find(|s| s.qualified_name == "A.onHit").unwrap();
        assert_eq!(m.kind, NodeKind::Method);
        assert!(p
            .references
            .iter()
            .any(|r| r.callee == "A.heal" && r.from_qualified == "A.onHit"));
    }

    #[test]
    fn jsx_components_are_references_in_tsx() {
        let src = r#"
import { App } from "./App";
export function Root(): JSX.Element {
    return (
        <div className="x">
            <App title="hi" />
            <Foo.Bar />
            <Inner>
                <span>text</span>
            </Inner>
        </div>
    );
}
"#;
        let p = parse_tsx(src);
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        assert!(callees.contains(&"App"), "{callees:?}");
        assert!(callees.contains(&"Foo.Bar"), "{callees:?}");
        assert!(callees.contains(&"Inner"), "{callees:?}");
        // Lowercase intrinsics are not dependencies.
        assert!(!callees.contains(&"div"), "{callees:?}");
        assert!(!callees.contains(&"span"), "{callees:?}");
        assert!(p
            .references
            .iter()
            .all(|r| r.from_qualified == "Root"));
        assert!(!p.has_errors);
    }

    #[test]
    fn export_prefix_does_not_break_extraction() {
        let p = parse_ts("export function foo(): void {}\nexport default function bar(): void {}\nexport class Baz {}\nexport const QUX = 1;\n");
        let q: Vec<&str> = p.symbols.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(q.contains(&"foo"), "{q:?}");
        assert!(q.contains(&"bar"), "{q:?}");
        assert!(q.contains(&"Baz"), "{q:?}");
        assert!(q.contains(&"QUX"), "{q:?}");
        assert!(!p.has_errors);
    }

    #[test]
    fn syntax_errors_are_flagged_not_panicking() {
        let p = parse_ts("function broken(: {\n  const = = 5\n");
        assert!(p.has_errors);
        assert!(p.error_count > 0);
    }

    #[test]
    fn imports_and_reexports_are_captured() {
        let p = parse_ts(SRC);
        let paths: Vec<&str> = p.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"react"), "{paths:?}");
        assert!(paths.contains(&"./health"), "{paths:?}");
        // Re-export `export { X } from "./y"` is an import edge too.
        let p2 = parse_ts("export { Thing } from \"./thing\";\nexport * from './other';\n");
        let paths2: Vec<&str> = p2.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths2.contains(&"./thing"), "{paths2:?}");
        assert!(paths2.contains(&"./other"), "{paths2:?}");
    }

    #[test]
    fn supports_ts_tsx_case_insensitive_and_dts() {
        assert!(TsAdapter.supports("src/main.ts"));
        assert!(TsAdapter.supports("src/ui/App.tsx"));
        assert!(TsAdapter.supports("SRC/UI/APP.TSX"));
        assert!(TsAdapter.supports("types/global.d.ts"));
        assert!(!TsAdapter.supports("src/main.js"));
        assert!(!TsAdapter.supports("README.md"));
        assert_eq!(TsAdapter.language(), "typescript");
        assert_eq!(TsAdapter.parser_version(), "ts-v1");
    }

    #[test]
    fn references_carry_evidence_ranges() {
        let p = parse_ts(SRC);
        let r = p
            .references
            .iter()
            .find(|r| r.callee == ".update_health")
            .unwrap();
        assert!(r.range.start_line >= 1);
        assert!(r.range.end_byte >= r.range.start_byte);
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
