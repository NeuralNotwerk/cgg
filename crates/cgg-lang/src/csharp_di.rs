//! .NET dependency-injection registrations, read from a C# tree into
//! [`FileFacts::view_refs`] (a side channel no call resolver reads;
//! `cgg_resolve::frameworks::csharp_di` turns it into edges and roots).
//!
//! Each registration is one `cs-di` view ref whose `name` is the
//! implementation type as written (generics and qualifier dropped) and
//! whose `detail` holds `service=` (the service type as written, the
//! implementation itself for a self registration, or `*` for Autofac's
//! `AsImplementedInterfaces()`) and `container=`:
//!
//! - Microsoft.Extensions.DependencyInjection: `AddScoped<I, C>()`,
//!   `AddTransient`/`AddSingleton`, the `TryAdd…` forms, `AddHostedService<C>()`,
//!   a one-type `AddScoped<C>()` with no factory argument, and
//!   `AddScoped(typeof(I), typeof(C))`;
//! - Autofac: `RegisterType<C>()` (or `RegisterType(typeof(C))`) with the
//!   `.As<I>()`, `.As<I1, I2>()`, `.AsSelf()` and `.AsImplementedInterfaces()`
//!   calls chained after it; none of them means the type itself;
//! - Unity: `RegisterType<I, C>()`, `RegisterSingleton<I, C>()`;
//! - Ninject: `Bind<I>().To<C>()` (`ToSelf()` is the type itself).
//!
//! Factories (`AddScoped<I>(sp => …)`), instances (`RegisterInstance`) and
//! open generics written `typeof(Repo<>)` bind no class the tree declares
//! by that name and are not recorded.

use cgg_core::{FileFacts, ViewRef};
use tree_sitter::Node;

pub const KIND: &str = "cs-di";

const MSDI_VERBS: &[&str] = &[
    "AddScoped",
    "AddTransient",
    "AddSingleton",
    "TryAddScoped",
    "TryAddTransient",
    "TryAddSingleton",
    "AddHostedService",
];

/// Whether `src` is worth walking: it writes a registration verb.
pub fn applies(src: &[u8]) -> bool {
    let has = |n: &[u8]| src.windows(n.len()).any(|w| w == n);
    has(b"AddScoped")
        || has(b"AddTransient")
        || has(b"AddSingleton")
        || has(b"AddHostedService")
        || has(b"RegisterType")
        || has(b"RegisterSingleton")
        || has(b"Bind<")
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// A type as written, reduced to its simple name: `Ns.Repo<T>` → `Repo`.
fn simple(t: &str) -> String {
    let t = t.trim();
    let t = t.split('<').next().unwrap_or(t);
    t.rsplit(['.', ':']).next().unwrap_or(t).trim().to_string()
}

/// The name and type arguments of a call's callee (`x.Verb<A, B>()` or a
/// bare `Verb<A>()`), and the receiver expression when there is one.
fn callee<'t>(
    call: Node<'t>,
    src: &[u8],
) -> Option<(String, Vec<String>, Option<Node<'t>>)> {
    let f = call.child_by_field_name("function")?;
    let (name_node, recv) = match f.kind() {
        "member_access_expression" => (
            f.child_by_field_name("name")?,
            f.child_by_field_name("expression"),
        ),
        "generic_name" | "identifier" => (f, None),
        _ => return None,
    };
    let (name, args) = if name_node.kind() == "generic_name" {
        let mut c = name_node.walk();
        let kids: Vec<Node> = name_node.named_children(&mut c).collect();
        let id = kids.iter().find(|k| k.kind() == "identifier")?;
        let targs: Vec<String> = kids
            .iter()
            .filter(|k| k.kind() == "type_argument_list")
            .flat_map(|l| {
                let mut c = l.walk();
                l.named_children(&mut c)
                    .map(|t| text(t, src).to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
        (text(*id, src).to_string(), targs)
    } else {
        (text(name_node, src).to_string(), Vec::new())
    };
    Some((name, args, recv))
}

/// The call's arguments, as nodes.
fn arguments<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    let Some(list) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut c = list.walk();
    list.named_children(&mut c)
        .filter(|a| a.kind() == "argument")
        .collect()
}

/// `typeof(T)` arguments, as written types.
fn typeof_args(call: Node, src: &[u8]) -> Vec<String> {
    arguments(call)
        .into_iter()
        .filter_map(|a| {
            let e = a.named_child(0)?;
            (e.kind() == "typeof_expression")
                .then(|| {
                    e.child_by_field_name("type")
                        .map(|t| text(t, src).to_string())
                })
                .flatten()
        })
        .collect()
}

/// The calls chained after `call` (`call.As<I>().AsSelf()`), innermost
/// first, with their names and type arguments.
fn chained<'t>(call: Node<'t>, src: &[u8]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut cur = call;
    while let Some(member) = cur
        .parent()
        .filter(|p| p.kind() == "member_access_expression")
        && member.child_by_field_name("expression") == Some(cur)
        && let Some(next) = member
            .parent()
            .filter(|p| p.kind() == "invocation_expression")
    {
        if let Some((name, args, _)) = callee(next, src) {
            out.push((name, args));
        }
        cur = next;
    }
    out
}

/// Record the file's registrations.
pub fn collect(tree: &tree_sitter::Tree, src: &[u8], facts: &mut FileFacts) {
    let mut out: Vec<ViewRef> = Vec::new();
    let mut push = |n: Node, service: &str, impl_: &str, container: &str| {
        let (s, i) = (simple(service), simple(impl_));
        if s.is_empty() || i.is_empty() || impl_.contains("<>") {
            return;
        }
        out.push(ViewRef {
            kind: KIND.into(),
            name: i,
            site_line: n.start_position().row as u32 + 1,
            site_byte: n.start_byte() as u32,
            detail: format!(
                "service={}\ncontainer={container}",
                if service == "*" { "*".to_string() } else { s }
            ),
        });
    };
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.kind() == "invocation_expression"
            && let Some((name, targs, recv)) = callee(n, src)
        {
            let nargs = arguments(n).len();
            match (name.as_str(), targs.len()) {
                (v, 2) if MSDI_VERBS.contains(&v) => {
                    push(n, &targs[0], &targs[1], "msdi")
                }
                (v, 1) if MSDI_VERBS.contains(&v) && nargs == 0 => {
                    push(n, &targs[0], &targs[0], "msdi")
                }
                (v, 0) if MSDI_VERBS.contains(&v) => {
                    let t = typeof_args(n, src);
                    match t.len() {
                        2 => push(n, &t[0], &t[1], "msdi"),
                        1 if nargs == 1 => push(n, &t[0], &t[0], "msdi"),
                        _ => {}
                    }
                }
                ("RegisterType" | "RegisterSingleton", 2) => {
                    push(n, &targs[0], &targs[1], "unity")
                }
                ("RegisterType", 1) | ("RegisterType", 0) => {
                    let impl_ = if targs.len() == 1 {
                        targs[0].clone()
                    } else {
                        match typeof_args(n, src).as_slice() {
                            [t] => t.clone(),
                            _ => String::new(),
                        }
                    };
                    if !impl_.is_empty() {
                        let mut services: Vec<String> = Vec::new();
                        for (verb, args) in chained(n, src) {
                            match verb.as_str() {
                                "As" => services.extend(args),
                                "AsSelf" => services.push(impl_.clone()),
                                "AsImplementedInterfaces" => services.push("*".into()),
                                _ => {}
                            }
                        }
                        if services.is_empty() {
                            services.push(impl_.clone());
                        }
                        for s in services {
                            push(n, &s, &impl_, "autofac");
                        }
                    }
                }
                ("To" | "ToSelf", _) => {
                    // Ninject: the receiver is `Bind<I>()`.
                    if let Some(r) = recv.filter(|r| r.kind() == "invocation_expression")
                        && let Some((b, bargs, _)) = callee(r, src)
                        && b == "Bind"
                        && bargs.len() == 1
                    {
                        let impl_ = if name == "ToSelf" {
                            bargs[0].clone()
                        } else {
                            targs.first().cloned().unwrap_or_default()
                        };
                        if !impl_.is_empty() {
                            push(n, &bargs[0], &impl_, "ninject");
                        }
                    }
                }
                _ => {}
            }
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    out.sort_by_key(|v| v.site_byte);
    facts.view_refs.extend(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(src: &str) -> Vec<(String, String)> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let mut f = FileFacts::new(
            cgg_core::FileId::new(0),
            std::path::PathBuf::from("X.cs"),
            "csharp",
        );
        collect(&tree, src.as_bytes(), &mut f);
        f.view_refs
            .iter()
            .map(|v| (v.name.clone(), v.detail.clone()))
            .collect()
    }

    #[test]
    fn every_container_form() {
        let got = refs(
            "class B { void C(IServiceCollection s, ContainerBuilder b, IUnityContainer u) {\n\
             s.AddScoped<IRepo, Repo>();\n\
             s.AddSingleton<Cache>();\n\
             s.AddSingleton<IClock>(sp => new Clock());\n\
             s.AddTransient(typeof(IMail), typeof(Ns.Mail));\n\
             s.AddHostedService<Worker>();\n\
             b.RegisterType<Svc>().As<ISvc>().As<IOther>().InstancePerLifetimeScope();\n\
             b.RegisterType<Plain>();\n\
             b.RegisterType<Multi>().AsImplementedInterfaces().AsSelf();\n\
             u.RegisterType<IU, U<int>>();\n\
             Bind<INin>().To<Nin>();\n\
             Bind<Self>().ToSelf();\n\
             s.AddScoped(typeof(IGen<>), typeof(Gen<>));\n\
             } }",
        );
        let want: Vec<(&str, &str)> = vec![
            ("Repo", "service=IRepo\ncontainer=msdi"),
            ("Cache", "service=Cache\ncontainer=msdi"),
            ("Mail", "service=IMail\ncontainer=msdi"),
            ("Worker", "service=Worker\ncontainer=msdi"),
            ("Svc", "service=ISvc\ncontainer=autofac"),
            ("Svc", "service=IOther\ncontainer=autofac"),
            ("Plain", "service=Plain\ncontainer=autofac"),
            ("Multi", "service=*\ncontainer=autofac"),
            ("Multi", "service=Multi\ncontainer=autofac"),
            ("U", "service=IU\ncontainer=unity"),
            ("Nin", "service=INin\ncontainer=ninject"),
            ("Self", "service=Self\ncontainer=ninject"),
        ];
        let got: Vec<(&str, &str)> =
            got.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(got, want);
    }
}
