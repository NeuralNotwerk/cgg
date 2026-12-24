fn main() {
    let s = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let mut p = tree_sitter::Parser::new();
    p.set_language(&tree_sitter_kotlin_sg::LANGUAGE.into())
        .unwrap();
    let t = p.parse(&s, None).unwrap();
    fn w(n: tree_sitter::Node, s: &[u8], d: usize) {
        let leaf = n.child_count() == 0;
        println!(
            "{}{}{}{}",
            " ".repeat(d),
            if n.is_named() { "" } else { "'" },
            n.kind(),
            if leaf && n.is_named() {
                format!(" {:?}", n.utf8_text(s).unwrap())
            } else {
                String::new()
            }
        );
        let mut c = n.walk();
        let v: Vec<_> = n.children(&mut c).collect();
        for x in v {
            w(x, s, d + 1)
        }
    }
    w(t.root_node(), &s, 0);
}
