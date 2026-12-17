//! gRPC client calls, recorded as `channel-call` view refs (protocol
//! `grpc`, space `rpc`) for `cgg_resolve::frameworks::channels`.
//!
//! A gRPC client calls a method of a generated stub, so the call names
//! the rpc and the stub's construction or declared type names the
//! service. A file is read when it imports something gRPC-shaped or
//! names gRPC at all; the file's stub bindings are collected first:
//!
//! * a variable or field assigned a stub construction: Python
//!   `GreeterStub(ch)`, Java/Kotlin `GreeterGrpc.newBlockingStub(ch)` and
//!   `GreeterCoroutineStub(ch)`, Go/connect-go `pb.NewGreeterClient(conn)`,
//!   C++ `Greeter::NewStub(ch)` (member initializers too), C#
//!   `new Greeter.GreeterClient(ch)`, Rust `GreeterClient::connect(…)`,
//!   Ruby `Greeter::Stub.new(…)`, JS/TS/PHP/Dart/Swift `new GreeterClient(…)`
//!   (`Promise`/`NIO`/`Async` variants), connect-es
//!   `createClient(Greeter, transport)`;
//! * a declaration typed as a stub (`GreeterGrpc.GreeterBlockingStub s`,
//!   `Greeter.GreeterClient _c`, `std::unique_ptr<Greeter::Stub> stub_`,
//!   Go `c pb.GreeterClient`, `client: GreeterClient<Channel>`).
//!
//! Then every call through one of those names (last receiver segment:
//! `self.stub.SayHello`, `s.client.SayHello`, `stub_->SayHello`), or
//! straight off a construction, is the rpc `Service.method`. The key is
//! written as the client spells it (`sayHello`, `say_hello`,
//! `SayHelloAsync`); the linker compares it to the tree's `.proto` rpcs
//! ignoring case and `_`. A binding whose service no `.proto` or server
//! declares links nothing, which is what keeps these broad patterns
//! honest.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use cgg_core::FileFacts;
use cgg_core::facts::{ImportRecord, ViewRef};
use regex::Regex;
use tree_sitter::Node;

use crate::channels::{CALL_KIND, callee_path, is_call, verb_of};

/// The protocol name gRPC calls are recorded under.
pub const PROTOCOL: &str = "grpc";
/// The key space of an rpc.
pub const SPACE: &str = "rpc";

const LANGUAGES: &[&str] = &[
    "python",
    "java",
    "kotlin",
    "scala",
    "go",
    "csharp",
    "cpp",
    "rust",
    "ruby",
    "javascript",
    "typescript",
    "php",
    "dart",
    "swift",
];

/// Whether a file of `language` may hold gRPC client calls.
pub fn applies(language: &str, imports: &[ImportRecord], src: &[u8]) -> bool {
    if !LANGUAGES.contains(&language) {
        return false;
    }
    let shaped = |p: &str| {
        let p = p.to_ascii_lowercase();
        ["grpc", "proto", "_pb", "connect", "tonic", "twirp"]
            .iter()
            .any(|m| p.contains(m))
    };
    imports.iter().any(|i| shaped(&i.path))
        || src.windows(4).any(|w| w.eq_ignore_ascii_case(b"grpc"))
}

static GRPC_NEW_STUB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\.)(\w+)Grpc(?:Kt)?\.new\w*Stub$").unwrap());
static STUB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\.)(\w+?)(?:Coroutine|Blocking|Future)?Stub$").unwrap()
});
static GO_NEW_CLIENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\.)New(\w+)Client$").unwrap());
static CPP_NEW_STUB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\.)(\w+)\.NewStub$").unwrap());
static RUST_CLIENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\.)(\w+)Client\.(?:new|connect|with_interceptor|with_origin)$")
        .unwrap()
});
static RUBY_STUB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\.)(\w+)\.Stub\.new$").unwrap());
static NESTED_CLIENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\.)(\w+)\.(\w+)Client$").unwrap());
static PLAIN_CLIENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\.)(\w+?)(?:Promise|NIO|Async)?Client$").unwrap());

/// Declarations typed as a stub: `(regex, var group, service group)`.
/// `(languages, pattern, variable group, service group, package
/// qualifier group or 0)`.
type TypedPattern = (&'static [&'static str], Regex, usize, usize, usize);

static TYPED: LazyLock<Vec<TypedPattern>> = LazyLock::new(|| {
    vec![
            (
                &["java", "scala"][..],
                Regex::new(r"\b(\w+)Grpc\.\w+?Stub\s+(\w+)\s*[;=,)]").unwrap(),
                2,
                1,
                0,
            ),
            (
                &["csharp"][..],
                Regex::new(r"\b(\w+)\.\w+Client\s+(\w+)\s*[;=,)]").unwrap(),
                2,
                1,
                0,
            ),
            (
                &["cpp"][..],
                Regex::new(r"\b(\w+)::Stub(?:Interface)?\s*>?\s*[*&]?\s*(\w+)\s*[;=,){]").unwrap(),
                2,
                1,
                0,
            ),
            (
                &["go"][..],
                Regex::new(r"(?m)^\s*(\w+)\s+\*?(\w+)\.(\w+)Client\s*$").unwrap(),
                1,
                3,
                2,
            ),
            (
                &["go"][..],
                Regex::new(r"[(,]\s*(\w+)\s+\*?(\w+)\.(\w+)Client\s*[,)]").unwrap(),
                1,
                3,
                2,
            ),
            (
                &[
                    "python",
                    "kotlin",
                    "rust",
                    "typescript",
                    "scala",
                    "swift",
                    "dart",
                ][..],
                Regex::new(
                    r"\b(\w+)\s*:\s*(?:[\w]+(?:\.|::))*(\w+?)(?:Coroutine|Blocking|Future|Async|NIO|Promise)?(?:Stub|Client)\b",
                )
                .unwrap(),
                1,
                2,
                0,
            ),
        ]
});

/// The service a stub constructor's callee names, `ctor` written with
/// `.` for every separator.
fn service_of_ctor(language: &str, ctor: &str, is_new: bool) -> Option<String> {
    let grab = |re: &Regex| re.captures(ctor).map(|c| c[1].to_string());
    let svc = grab(&GRPC_NEW_STUB)
        .or_else(|| grab(&CPP_NEW_STUB))
        .or_else(|| grab(&RUBY_STUB))
        .or_else(|| grab(&RUST_CLIENT))
        .or_else(|| (language == "go").then(|| grab(&GO_NEW_CLIENT)).flatten())
        .or_else(|| {
            NESTED_CLIENT
                .captures(ctor)
                .filter(|c| c[1] == c[2])
                .map(|c| c[1].to_string())
        })
        .or_else(|| {
            (!ctor.ends_with("newStub") && !ctor.contains("Grpc."))
                .then(|| grab(&STUB))
                .flatten()
        })
        .or_else(|| {
            (is_new || matches!(language, "dart" | "swift" | "kotlin"))
                .then(|| grab(&PLAIN_CLIENT))
                .flatten()
        })?;
    let svc = if language == "swift" {
        svc.rsplit('_').next().unwrap_or(&svc).to_string()
    } else {
        svc
    };
    (!svc.is_empty() && svc != "new" && svc != "New").then_some(svc)
}

/// The segment before a constructor's own name: `fnv1` of
/// `fnv1.NewFunctionRunnerServiceClient`.
fn qualifier(ctor: &str) -> String {
    let mut segs = ctor.rsplit('.');
    segs.next();
    segs.next().unwrap_or("").to_string()
}

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// A construction's callee, `.`-separated, without `new`, generics or
/// whitespace; whether it was a `new` expression.
/// The kinds [`ctor_text`] reads as constructions.
fn is_new_kind(k: &str) -> bool {
    k.contains("creation") || k == "new_expression" || k == "instance_creation_expression"
}

fn ctor_text(node: Node, src: &[u8]) -> Option<(String, bool)> {
    let is_new = is_new_kind(node.kind());
    if !is_new && !is_call(node) {
        return None;
    }
    let t = text(node, src);
    let head = t.split('(').next()?.trim();
    let head = head.strip_prefix("new ").unwrap_or(head);
    let mut out = String::new();
    let mut depth = 0usize;
    for ch in head.chars() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            c if depth == 0 && !c.is_whitespace() => out.push(c),
            _ => {}
        }
    }
    for sep in ["?.", "->", "::", "\\", "&"] {
        out = out.replace(sep, ".");
    }
    let out = out.trim_start_matches('.').to_string();
    (!out.is_empty()).then_some((out, is_new))
}

/// The last plain identifier of an assignment's left side: `self.stub`
/// → `stub`, `val stub: T` → `stub`, `$client` → `client`.
fn lhs_name(lhs: &str) -> Option<String> {
    let lhs = lhs.trim();
    let lhs = match lhs.find(':') {
        Some(i) if !lhs[i..].starts_with("::") => &lhs[..i],
        _ => lhs,
    };
    let ident: String = lhs
        .chars()
        .rev()
        .skip_while(|c| !(c.is_alphanumeric() || *c == '_'))
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (!ident.is_empty() && !ident.starts_with(|c: char| c.is_ascii_digit()))
        .then_some(ident)
}

/// The name a construction is bound to: the left side of the assignment
/// or declaration holding it, or a C++ member initializer's member.
fn bound_name(node: Node, src: &[u8]) -> Option<String> {
    let mut cur = node;
    for _ in 0..6 {
        let parent = cur.parent()?;
        let k = parent.kind();
        if k == "field_initializer" || k == "member_initializer" {
            let t = text(parent, src);
            return lhs_name(t.split('(').next()?);
        }
        if k.contains("assignment")
            || k.contains("declarat")
            || k.contains("let")
            || k.contains("short_var")
            || k.contains("variable")
            || k.contains("property")
            || k == "keyed_element"
            || k == "pair"
        {
            let before = &src[parent.start_byte()..node.start_byte()];
            let before = std::str::from_utf8(before).ok()?;
            let cut = before.rfind(":=").or_else(|| before.rfind('='))?;
            return lhs_name(&before[..cut]);
        }
        if k.contains("block") || k.contains("body") || k == "program" || k == "module" {
            return None;
        }
        cur = parent;
    }
    None
}

/// Record every gRPC client call of the file.
pub fn collect(
    language: &str,
    tree: &tree_sitter::Tree,
    src: &[u8],
    facts: &mut FileFacts,
) {
    let mut stubs: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut nodes = Vec::new();
    let calls = crate::KindTable::new(&tree.language(), crate::channels::is_call_kind);
    let news = crate::KindTable::new(&tree.language(), is_new_kind);
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        let is_call_node = calls.has(node);
        if (is_call_node || news.has(node))
            && let Some((ctor, is_new)) = ctor_text(node, src)
        {
            let svc = if ctor.ends_with("createClient")
                || ctor.ends_with("createPromiseClient")
            {
                // connect-es: the service descriptor is the first argument.
                crate::plugins::registrar::arguments_of(node)
                    .and_then(|a| a.named_child(0))
                    .map(|a| text(a, src).trim().to_string())
                    .filter(|a| a.chars().all(|c| c.is_alphanumeric() || c == '_'))
            } else {
                service_of_ctor(language, &ctor, is_new)
            };
            if let Some(svc) = svc
                && let Some(var) = bound_name(node, src)
            {
                stubs.insert(var, (svc, qualifier(&ctor)));
            }
        }
        if is_call_node {
            nodes.push(node);
        }
        crate::push_named_children(&mut stack, node, &mut cursor);
    }
    if let Ok(whole) = std::str::from_utf8(src) {
        for (langs, re, var, svc, qual) in TYPED.iter() {
            if !langs.contains(&language) {
                continue;
            }
            for c in re.captures_iter(whole) {
                let s = c[*svc].to_string();
                let s = if language == "swift" {
                    s.rsplit('_').next().unwrap_or(&s).to_string()
                } else {
                    s
                };
                if !s.is_empty() {
                    let q = if *qual > 0 {
                        c[*qual].to_string()
                    } else {
                        String::new()
                    };
                    stubs.entry(c[*var].to_string()).or_insert((s, q));
                }
            }
        }
    }

    let mut out = Vec::new();
    for node in nodes {
        let Some(mut verb) = verb_of(node, src) else {
            continue;
        };
        let Some(path) = callee_path(node, src) else {
            continue;
        };
        let path = path.replace('\\', ".");
        let Some(mut recv) = path
            .strip_suffix(verb)
            .and_then(|r| r.strip_suffix('.'))
            .map(str::to_string)
        else {
            continue;
        };
        // Python's `stub.SayHello.future(req)` / `.with_call(req)`.
        if matches!(verb, "future" | "with_call")
            && let Some((r, v)) = recv.rsplit_once('.')
        {
            let v = v.to_string();
            recv = r.to_string();
            verb = match path.find(&format!(".{v}.")) {
                Some(i) => &path[i + 1..i + 1 + v.len()],
                None => continue,
            };
        }
        let last = recv.rsplit('.').next().unwrap_or(&recv);
        let svc = if last.contains('(') || recv.ends_with(')') {
            // Straight off a construction: `GreeterGrpc.newBlockingStub(ch).sayHello(r)`.
            let head = recv.split('(').next().unwrap_or("");
            service_of_ctor(language, head, false).map(|s| (s, qualifier(head)))
        } else {
            stubs.get(last.trim_start_matches('$')).cloned()
        };
        let Some((svc, qual)) = svc else { continue };
        // A Go package qualifier names the generated package's import,
        // which tells versioned copies of one service apart.
        let import = (language == "go" && !qual.is_empty())
            .then(|| {
                facts.imports.iter().find(|i| {
                    i.alias == qual
                        || (i.alias.is_empty()
                            && i.path.rsplit('/').next() == Some(qual.as_str()))
                })
            })
            .flatten()
            .map(|i| format!("\nimport={}", i.path))
            .unwrap_or_default();
        out.push(ViewRef {
            kind: CALL_KIND.into(),
            name: format!("{svc}.{verb}"),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            detail: format!("protocol={PROTOCOL}\nspace={SPACE}\ncall={verb}{import}"),
        });
    }
    facts.view_refs.extend(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors() {
        let s = |l: &str, c: &str, n: bool| service_of_ctor(l, c, n);
        assert_eq!(
            s("python", "pb2_grpc.GreeterStub", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("java", "GreeterGrpc.newBlockingStub", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("kotlin", "GreeterCoroutineStub", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("go", "pb.NewGreeterClient", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("cpp", "helloworld.Greeter.NewStub", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("csharp", "Greeter.GreeterClient", true).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("rust", "GreeterClient.connect", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("ruby", "Helloworld.Greeter.Stub.new", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("typescript", "GreeterPromiseClient", true).as_deref(),
            Some("Greeter")
        );
        assert_eq!(
            s("swift", "Helloworld_GreeterNIOClient", false).as_deref(),
            Some("Greeter")
        );
        assert_eq!(s("python", "HttpClient", false), None);
        assert_eq!(s("go", "http.NewClient", false), None);
    }

    #[test]
    fn lhs_names() {
        assert_eq!(lhs_name("self.stub ").as_deref(), Some("stub"));
        assert_eq!(
            lhs_name("val stub: GreeterCoroutineStub ").as_deref(),
            Some("stub")
        );
        assert_eq!(
            lhs_name("GreeterGrpc.GreeterBlockingStub stub ").as_deref(),
            Some("stub")
        );
        assert_eq!(lhs_name("$client ").as_deref(), Some("client"));
        assert_eq!(lhs_name("let mut client ").as_deref(), Some("client"));
    }
}
