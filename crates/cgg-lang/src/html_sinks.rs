//! HTML written into the page without encoding, in JavaScript and
//! TypeScript: the function holding the write carries
//! `unencoded-output:<sink>` (the attribute AngularJS's `$sce.trustAsHtml`
//! uses too), so a reader can find where markup is built from data.
//!
//! - React's `dangerouslySetInnerHTML={…}` JSX attribute;
//! - an assignment to `x.innerHTML` or `x.outerHTML` (`=` and `+=`);
//! - a call of `x.insertAdjacentHTML(…)`, `document.write(…)` or
//!   `document.writeln(…)`.
//!
//! The innermost definition whose span holds the site is marked; a site
//! outside every definition marks nothing.

use cgg_core::FileFacts;
use tree_sitter::Node;

pub const PREFIX: &str = "unencoded-output:";

/// Whether `src` is worth walking: it names a sink.
pub fn applies(src: &[u8]) -> bool {
    let has = |n: &[u8]| src.windows(n.len()).any(|w| w == n);
    has(b"dangerouslySetInnerHTML")
        || has(b"innerHTML")
        || has(b"outerHTML")
        || has(b"insertAdjacentHTML")
        || has(b"document.write")
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// The sink a node writes through, if any.
fn sink(n: Node, src: &[u8]) -> Option<&'static str> {
    match n.kind() {
        "jsx_attribute" => {
            let name = n.named_child(0)?;
            (text(name, src) == "dangerouslySetInnerHTML")
                .then_some("dangerouslySetInnerHTML")
        }
        "assignment_expression" | "augmented_assignment_expression" => {
            let left = n.child_by_field_name("left")?;
            if left.kind() != "member_expression" {
                return None;
            }
            match text(left.child_by_field_name("property")?, src) {
                "innerHTML" => Some("innerHTML"),
                "outerHTML" => Some("outerHTML"),
                _ => None,
            }
        }
        "call_expression" => {
            let f = n.child_by_field_name("function")?;
            if f.kind() != "member_expression" {
                return None;
            }
            let prop = text(f.child_by_field_name("property")?, src);
            let obj = text(f.child_by_field_name("object")?, src);
            match prop {
                "insertAdjacentHTML" => Some("insertAdjacentHTML"),
                "write" | "writeln" if obj == "document" => Some("document.write"),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Mark the definitions of `facts` holding a sink.
pub fn mark(tree: &tree_sitter::Tree, src: &[u8], facts: &mut FileFacts) {
    let mut sites: Vec<(usize, &'static str)> = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if let Some(s) = sink(n, src) {
            sites.push((n.start_byte(), s));
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    sites.sort();
    for (byte, s) in sites {
        let attr = format!("{PREFIX}{s}");
        if let Some(d) = facts
            .definitions
            .iter_mut()
            .filter(|d| (d.start_byte as usize) <= byte && byte < d.end_byte as usize)
            .min_by_key(|d| d.end_byte - d.start_byte)
            && !d.attributes.contains(&attr)
        {
            d.attributes.push(attr);
        }
    }
}
