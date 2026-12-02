//! InversifyJS bindings, read from a JavaScript/TypeScript tree into
//! [`FileFacts::view_refs`] (a side channel no call resolver reads;
//! `cgg_resolve::frameworks::inversify` turns it into edges):
//!
//! - `inversify-bind`: `container.bind<IWeapon>(TYPES.Weapon).to(Katana)`
//!   (any receiver, or a bare `bind` as a `ContainerModule` callback gets
//!   it; scope calls chained after `.to(…)` are ignored). `name` is the
//!   implementation's class (last segment), `detail` holds `type` (the
//!   type argument, generics dropped, when written) and `id` (the service
//!   identifier as written);
//! - `inversify-inject`: `@inject(TYPES.Weapon) weapon: IWeapon` on a
//!   constructor parameter or a property. `name` is the declared type
//!   (last segment, generics dropped), `detail` holds `id`, `prop` (the
//!   parameter or property name) and, for a constructor parameter that
//!   declares no property (no `private`/`public`/`readonly`), `param=1`:
//!   it is reached bare inside the constructor, not through `this`;
//! - `inversify-call`: a method call through an injected member as
//!   written, `this.weapon.hit()` (or `weapon.hit()` for a `param=1`
//!   parameter, any bare `weapon` receiver: the resolver keeps the ones
//!   inside its constructor). `name` is the method, `detail` holds `prop`
//!   and, for a bare receiver, `bare=1`. Recorded here, from the tree,
//!   because type propagation rewrites a reference's receiver to its type.
//!
//! `toSelf()`, `toConstantValue`, `toDynamicValue` and factories bind no
//! class and are not recorded.

use cgg_core::{FileFacts, ViewRef};
use tree_sitter::Node;

pub const BIND_KIND: &str = "inversify-bind";
pub const INJECT_KIND: &str = "inversify-inject";
pub const CALL_KIND: &str = "inversify-call";

/// Whether `src` is worth walking: it names InversifyJS.
pub fn applies(src: &[u8]) -> bool {
    let n = b"inversify";
    src.windows(n.len()).any(|w| w == n)
}

/// Record the file's bindings and injections.
pub fn collect(tree: &tree_sitter::Tree, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call_expression" => bind(n, src, &mut out),
            "required_parameter" | "optional_parameter" | "public_field_definition" => {
                inject(n, src, &mut out)
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    let props: Vec<(String, bool)> = out
        .iter()
        .filter(|v| v.kind == INJECT_KIND)
        .filter_map(|v| {
            let prop = detail_field(&v.detail, "prop")?;
            Some((prop.to_string(), detail_field(&v.detail, "param").is_some()))
        })
        .collect();
    if !props.is_empty() {
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            if n.kind() == "call_expression" {
                member_call(n, src, &props, &mut out);
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
    }
    out.sort_by_key(|v| (v.site_byte, v.site_line));
    facts.view_refs.extend(out);
}

fn detail_field<'a>(detail: &'a str, key: &str) -> Option<&'a str> {
    detail
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}

/// `this.prop.m(…)`, or `prop.m(…)` for an injected bare parameter.
fn member_call(
    n: Node<'_>,
    src: &[u8],
    props: &[(String, bool)],
    out: &mut Vec<ViewRef>,
) {
    let Some(f) = n
        .child_by_field_name("function")
        .filter(|f| f.kind() == "member_expression")
    else {
        return;
    };
    let (Some(obj), Some(method)) = (
        f.child_by_field_name("object"),
        f.child_by_field_name("property"),
    ) else {
        return;
    };
    let (prop, bare) = match obj.kind() {
        "member_expression" => {
            let is_this = obj
                .child_by_field_name("object")
                .is_some_and(|o| o.kind() == "this");
            match obj.child_by_field_name("property") {
                Some(p) if is_this => (text(p, src), false),
                _ => return,
            }
        }
        "identifier" => (text(obj, src), true),
        _ => return,
    };
    if !props
        .iter()
        .any(|(p, param)| p == prop && (!bare || *param))
    {
        return;
    }
    let mut detail = format!("prop={prop}");
    if bare {
        detail.push_str("\nbare=1");
    }
    out.push(ViewRef {
        kind: CALL_KIND.into(),
        name: text(method, src).to_string(),
        site_line: method.start_position().row as u32 + 1,
        site_byte: method.start_byte() as u32,
        detail,
    });
}

fn text<'a>(n: Node<'_>, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// The last segment of a type or class reference, generics dropped:
/// `ns.Repo<Movie>` is `Repo`.
fn last_segment(s: &str) -> &str {
    let s = s.split('<').next().unwrap_or(s).trim();
    s.rsplit('.').next().unwrap_or(s).trim()
}

fn first_arg(call: Node<'_>) -> Option<Node<'_>> {
    let args = call.child_by_field_name("arguments")?;
    let mut c = args.walk();
    args.named_children(&mut c).next()
}

/// `….to(Impl)` whose receiver is `….bind<T>(id)` or `bind<T>(id)`.
fn bind(n: Node<'_>, src: &[u8], out: &mut Vec<ViewRef>) {
    let Some(f) = n.child_by_field_name("function") else {
        return;
    };
    if f.kind() != "member_expression"
        || f.child_by_field_name("property").map(|p| text(p, src)) != Some("to")
    {
        return;
    }
    let Some(inner) = f.child_by_field_name("object") else {
        return;
    };
    if inner.kind() != "call_expression" {
        return;
    }
    let Some(bf) = inner.child_by_field_name("function") else {
        return;
    };
    let is_bind = match bf.kind() {
        "identifier" => text(bf, src) == "bind",
        "member_expression" => {
            bf.child_by_field_name("property").map(|p| text(p, src)) == Some("bind")
        }
        _ => false,
    };
    if !is_bind {
        return;
    }
    let Some(implementation) = first_arg(n)
        .filter(|a| matches!(a.kind(), "identifier" | "member_expression"))
        .map(|a| last_segment(text(a, src)))
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let Some(id) = first_arg(inner).map(|a| text(a, src).trim().to_string()) else {
        return;
    };
    let mut detail = String::new();
    if let Some(ta) = inner.child_by_field_name("type_arguments") {
        let mut c = ta.walk();
        if let Some(t) = ta.named_children(&mut c).next() {
            let t = last_segment(text(t, src));
            if !t.is_empty() {
                detail.push_str(&format!("type={t}\n"));
            }
        }
    }
    detail.push_str(&format!("id={id}"));
    out.push(ViewRef {
        kind: BIND_KIND.into(),
        name: implementation.to_string(),
        site_line: n.start_position().row as u32 + 1,
        site_byte: n.start_byte() as u32,
        detail,
    });
}

/// `@inject(id) x: T` on a parameter or a property.
fn inject(n: Node<'_>, src: &[u8], out: &mut Vec<ViewRef>) {
    let mut c = n.walk();
    let Some(id) = n
        .children_by_field_name("decorator", &mut c)
        .filter_map(|d| d.named_child(0))
        .filter(|call| call.kind() == "call_expression")
        .find(|call| {
            call.child_by_field_name("function")
                .is_some_and(|f| last_segment(text(f, src)) == "inject")
        })
        .and_then(first_arg)
        .map(|a| text(a, src).trim().to_string())
    else {
        return;
    };
    let Some(ty) = n
        .child_by_field_name("type")
        .and_then(|t| t.named_child(0))
        .map(|t| last_segment(text(t, src)))
        .filter(|t| !t.is_empty())
    else {
        return;
    };
    let prop = n
        .child_by_field_name(if n.kind() == "public_field_definition" {
            "name"
        } else {
            "pattern"
        })
        .filter(|p| matches!(p.kind(), "identifier" | "property_identifier"))
        .map(|p| text(p, src));
    let Some(prop) = prop else {
        return;
    };
    let mut c = n.walk();
    let declares_property = n.kind() == "public_field_definition"
        || n.children(&mut c).any(|k| {
            matches!(
                k.kind(),
                "accessibility_modifier" | "readonly" | "override_modifier"
            )
        });
    let mut detail = format!("id={id}\nprop={prop}");
    if !declares_property {
        detail.push_str("\nparam=1");
    }
    out.push(ViewRef {
        kind: INJECT_KIND.into(),
        name: ty.to_string(),
        site_line: n.start_position().row as u32 + 1,
        site_byte: n.start_byte() as u32,
        detail,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(src: &str) -> Vec<(String, String, String)> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
            .unwrap();
        let t = p.parse(src, None).unwrap();
        let mut f = FileFacts::default();
        collect(&t, src.as_bytes(), &mut f);
        f.view_refs
            .into_iter()
            .map(|v| (v.kind, v.name, v.detail))
            .collect()
    }

    #[test]
    fn binds_and_injections() {
        let r = refs(
            "container.bind<IWeapon>(TYPES.Weapon).to(Katana).inSingletonScope();\n\
             bind(TYPES.Z).to(m.Zed);\n\
             container.bind<IX>(TYPES.X).toSelf();\n\
             container.bind<IY>('Y').toConstantValue(1);\n\
             x.to(Nope);\n\
             class N { @inject(TYPES.S) private s: IThrowable;\n\
             constructor(@inject(TYPES.Weapon) private weapon: IWeapon, @inject(TYPES.R) r: Repo<Y>, plain: P, @inject(TYPES.Q) readonly q: Q) { r.open(); plain.go(); }\n\
             f() { this.weapon.hit(); this.other.hit(); weapon.hit(); } }\n",
        );
        assert_eq!(
            r,
            vec![
                (
                    BIND_KIND.into(),
                    "Katana".into(),
                    "type=IWeapon\nid=TYPES.Weapon".into()
                ),
                (BIND_KIND.into(), "Zed".into(), "id=TYPES.Z".into()),
                (
                    INJECT_KIND.into(),
                    "IThrowable".into(),
                    "id=TYPES.S\nprop=s".into()
                ),
                (
                    INJECT_KIND.into(),
                    "IWeapon".into(),
                    "id=TYPES.Weapon\nprop=weapon".into()
                ),
                (
                    INJECT_KIND.into(),
                    "Repo".into(),
                    "id=TYPES.R\nprop=r\nparam=1".into()
                ),
                (INJECT_KIND.into(), "Q".into(), "id=TYPES.Q\nprop=q".into()),
                (CALL_KIND.into(), "open".into(), "prop=r\nbare=1".into()),
                (CALL_KIND.into(), "hit".into(), "prop=weapon".into()),
            ]
        );
    }
}
