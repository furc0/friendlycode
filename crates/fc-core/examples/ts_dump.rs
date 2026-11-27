use tree_sitter::Parser;

fn dump(n: tree_sitter::Node, src: &str, d: usize) {
    let name = n
        .child_by_field_name("name")
        .map(|x| x.utf8_text(src.as_bytes()).unwrap_or("?").to_string())
        .unwrap_or_default();
    println!(
        "{}{} [{}] {}..{}",
        " ".repeat(d * 2),
        n.kind(),
        name,
        n.start_byte(),
        n.end_byte()
    );
    let mut c = n.walk();
    for ch in n.children(&mut c) {
        dump(ch, src, d + 1);
    }
}

fn main() {
    let mut p = Parser::new();
    p.set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
        .unwrap();
    let src = "class A { handle = (n: number): void => { this.heal(n); }; readonly x: number; }";
    let t = p.parse(src, None).unwrap();
    dump(t.root_node(), src, 0);
}
