//! Rust language adapter (tree-sitter-rust).
//!
//! Extracts: modules, structs/enums/unions/traits/type aliases/consts/statics,
//! functions and methods (incl. trait signatures), `#[test]` functions,
//! `use` imports, and direct call expressions.
//!
//! Reference forms produced (resolution happens in the indexer, never here):
//! - `foo(...)`            -> callee `foo`
//! - `a::b::foo(...)`      -> callee `a::b::foo` (path as written)
//! - `self.foo(...)` /     -> callee `EnclosingType::foo` (impl type known)
//!   `Self::foo(...)`
//! - `x.foo(...)`          -> callee `.foo` (receiver type unknown)
//!
//! Ambiguity is resolved (or refused) by the indexer; the adapter only
//! reports what the syntax says.

use tree_sitter::{Node, Parser};

use super::{LanguageAdapter, ParsedFile, Reference, Symbol};
use crate::contract::NodeKind;
use crate::error::CoreError;

pub struct RustAdapter;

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

/// True if the node (or its immediately preceding attribute siblings)
/// carries `#[test]` / `#[test(...)]`.
fn is_test_fn(node: Node, src: &[u8]) -> bool {
    let mut sib = node.prev_named_sibling();
    while let Some(s) = sib {
        if s.kind() != "attribute_item" {
            break;
        }
        let t = text(s, src);
        // #[test] or #[test(...)] but not #[test_case]/#[rstest] etc.
        let inner = t.trim_start_matches('#').trim_start();
        if let Some(rest) = inner.strip_prefix('[') {
            let attr = rest.trim_start();
            if attr.starts_with("test]") || attr.starts_with("test(") {
                return true;
            }
        }
        sib = s.prev_named_sibling();
    }
    false
}

struct Ctx<'s> {
    src: &'s [u8],
    parsed: ParsedFile,
    /// Qualified prefix of the current scope ("" at file root).
    prefix: String,
    /// Current impl target type, if inside an impl block.
    impl_type: Option<String>,
}

impl<'s> Ctx<'s> {
    fn qualify(&self, name: &str) -> String {
        if self.prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}::{}", self.prefix, name)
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
            "mod_item" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let qual = self.qualify(&name);
                self.push_symbol(node, &name, NodeKind::Module, "mod");
                let saved = std::mem::replace(&mut self.prefix, qual.clone());
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_children(body);
                }
                self.prefix = saved;
                return;
            }
            "impl_item" => {
                let ty = node
                    .child_by_field_name("type")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "impl".to_string());
                let saved_prefix = { let q = self.qualify(&ty); std::mem::replace(&mut self.prefix, q) };
                let saved_impl = self.impl_type.replace(ty);
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_children(body);
                }
                self.impl_type = saved_impl;
                self.prefix = saved_prefix;
                return;
            }
            "trait_item" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| text(n, self.src).to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let qual = self.qualify(&name);
                self.push_symbol(node, &name, NodeKind::Trait, "trait");
                let saved = std::mem::replace(&mut self.prefix, qual.clone());
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk_children(body);
                }
                self.prefix = saved;
                return;
            }
            "struct_item" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let name = text(n, self.src);
                    self.push_symbol(node, name, NodeKind::Class, "struct");
                    // Fields as members (structural facts).
                    if let Some(body) = node.child_by_field_name("body") {
                        let mut c = body.walk();
                        for f in body.named_children(&mut c) {
                            if f.kind() == "field_declaration" {
                                if let Some(fn_) = f.child_by_field_name("name") {
                                    let fname = text(fn_, self.src);
                                    self.parsed.symbols.push(Symbol {
                                        name: fname.to_string(),
                                        qualified_name: format!(
                                            "{}::{}",
                                            self.qualify(name),
                                            fname
                                        ),
                                        kind: NodeKind::Field,
                                        signature: "field".to_string(),
                                        range: range_of(f),
                                        parent_qualified: Some(self.qualify(name)),
                                        is_test: false,
                                    });
                                }
                            }
                        }
                    }
                }
                return;
            }
            "enum_item" => {
                if let Some(n) = node.child_by_field_name("name") {
                    self.push_symbol(node, text(n, self.src), NodeKind::Enum, "enum");
                }
                return;
            }
            "union_item" => {
                if let Some(n) = node.child_by_field_name("name") {
                    self.push_symbol(node, text(n, self.src), NodeKind::Class, "union");
                }
                return;
            }
            "type_item" => {
                if let Some(n) = node.child_by_field_name("name") {
                    self.push_symbol(node, text(n, self.src), NodeKind::TypeAlias, "type");
                }
                return;
            }
            "const_item" | "static_item" => {
                if let Some(n) = node.child_by_field_name("name") {
                    self.push_symbol(node, text(n, self.src), NodeKind::Constant, "const");
                }
                return;
            }
            "function_item" | "function_signature_item" => {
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
                let kind = if is_test_fn(node, self.src) {
                    NodeKind::Test
                } else if self.impl_type.is_some() || node.kind() == "function_signature_item" {
                    NodeKind::Method
                } else {
                    NodeKind::Function
                };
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
            "use_declaration" => {
                if let Some(arg) = node.child_by_field_name("argument") {
                    self.parsed.imports.push(super::Import {
                        path: text(arg, self.src).to_string(),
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
                // Arguments may contain nested calls.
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
            "scoped_identifier" => {
                // Type::method / path::fn — keep as written, normalize `Self`.
                let t = text(f, self.src).replace("Self::", &format!("{}::", self.impl_type.clone().unwrap_or_default()));
                Some(t)
            }
            "field_expression" => {
                let field = f.child_by_field_name("field").map(|n| text(n, self.src).to_string())?;
                let value = f.child_by_field_name("value")?;
                let vtext = text(value, self.src);
                if vtext == "self" || vtext == "Self" {
                    if let Some(t) = &self.impl_type {
                        return Some(format!("{t}::{field}"));
                    }
                }
                Some(format!(".{field}"))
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

impl LanguageAdapter for RustAdapter {
    fn language(&self) -> &'static str {
        "rust"
    }

    fn parser_version(&self) -> &'static str {
        "rust-ts-0.24.2-1"
    }

    fn supports(&self, rel_path: &str) -> bool {
        super::extension_of(rel_path) == "rs"
    }

    fn parse(&self, source: &str) -> Result<ParsedFile, CoreError> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .map_err(|e| CoreError::Parse(format!("rust grammar: {e}")))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| CoreError::Parse("tree-sitter returned no tree".into()))?;
        let root = tree.root_node();
        let mut ctx = Ctx {
            src: source.as_bytes(),
            parsed: ParsedFile::default(),
            prefix: String::new(),
            impl_type: None,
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
use crate::health::HealthComponent;

pub struct Player {
    pub health: HealthComponent,
}

impl Player {
    pub fn take_damage(&mut self, amount: u32) {
        self.health.update_health(amount);
        crate::combat::CombatSystem::resolve_hit(self, amount);
    }
}

pub fn spawn_player() -> Player {
    Player::new(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_player_death() {
        let mut p = spawn_player();
        p.take_damage(999);
    }
}
"#;

    #[test]
    fn extracts_declarations_with_qualified_names() {
        let p = RustAdapter.parse(SRC).unwrap();
        let q: Vec<&str> = p.symbols.iter().map(|s| s.qualified_name.as_str()).collect();
        assert!(q.contains(&"Player"), "{q:?}");
        assert!(q.contains(&"Player::take_damage"), "{q:?}");
        assert!(q.contains(&"Player::health"), "{q:?}");
        assert!(q.contains(&"spawn_player"), "{q:?}");
        assert!(q.contains(&"tests"), "{q:?}");
        assert!(q.contains(&"tests::test_player_death"), "{q:?}");
        assert!(!p.has_errors);
    }

    #[test]
    fn test_attribute_marks_test_kind() {
        let p = RustAdapter.parse(SRC).unwrap();
        let t = p
            .symbols
            .iter()
            .find(|s| s.name == "test_player_death")
            .unwrap();
        assert_eq!(t.kind, NodeKind::Test);
        assert!(t.is_test);
    }

    #[test]
    fn call_forms_are_normalized() {
        let p = RustAdapter.parse(SRC).unwrap();
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        // self.health.update_health -> unknown receiver form ".update_health"
        assert!(callees.contains(&".update_health"), "{callees:?}");
        // fully scoped path kept as written
        assert!(
            callees.contains(&"crate::combat::CombatSystem::resolve_hit"),
            "{callees:?}"
        );
        // Player::new scoped call
        assert!(callees.contains(&"Player::new"), "{callees:?}");
        // inside test: free call + method call on local
        assert!(callees.contains(&"spawn_player"), "{callees:?}");
        assert!(callees.contains(&".take_damage"), "{callees:?}");
    }

    #[test]
    fn self_calls_resolve_to_impl_type() {
        let src = "impl Foo { fn a(&self) { self.b(); Self::c(); } fn b(&self) {} fn c() {} }";
        let p = RustAdapter.parse(src).unwrap();
        let callees: Vec<&str> = p.references.iter().map(|r| r.callee.as_str()).collect();
        assert!(callees.contains(&"Foo::b"), "{callees:?}");
        assert!(callees.contains(&"Foo::c"), "{callees:?}");
    }

    #[test]
    fn syntax_errors_are_flagged_not_panicking() {
        let p = RustAdapter.parse("fn broken( { let x = ; ").unwrap();
        assert!(p.has_errors);
        assert!(p.error_count > 0);
    }

    #[test]
    fn imports_are_captured() {
        let p = RustAdapter.parse(SRC).unwrap();
        assert!(p
            .imports
            .iter()
            .any(|i| i.path == "crate::health::HealthComponent"));
    }
}
