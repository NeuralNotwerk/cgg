//! Print the tree-sitter parse tree cgg sees for one file, with field
//! names and leaf text, through the plugin registry (vendored grammars
//! included).
//!
//! ```text
//! cargo run -q --release -p cgg-lang --example tsdump <plugin-id> <file>
//! ```

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let reg = cgg_lang::PluginRegistry::with_v1_plugins();
    let p = reg.by_id(&a[1]).unwrap();
    let src = std::fs::read_to_string(&a[2]).unwrap();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&p.ts_language()).unwrap();
    let t = parser.parse(&src, None).unwrap();
    fn dump(n: tree_sitter::Node, src: &str, d: usize) {
        let txt: String = if n.child_count() == 0 {
            format!(" {:?}", &src[n.byte_range()])
        } else {
            String::new()
        };
        let mut c = n.walk();
        let field = n.parent().and_then(|p| {
            let mut cc = p.walk();
            let mut f = None;
            for (i, ch) in p.children(&mut cc).enumerate() {
                if ch.id() == n.id() {
                    f = p.field_name_for_child(i as u32);
                }
            }
            f
        });
        println!(
            "{}{}{}{}",
            "  ".repeat(d),
            field.map(|f| format!("{f}: ")).unwrap_or_default(),
            n.kind(),
            txt
        );
        for ch in n.children(&mut c) {
            dump(ch, src, d + 1);
        }
    }
    dump(t.root_node(), &src, 0);
}
