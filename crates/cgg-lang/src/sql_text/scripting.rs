//! Call and text readers for the functional and scripting languages:
//! Elixir, Erlang, Haskell, OCaml, Clojure, R, Julia, Lua, Perl, Zig
//! here, and the shells (Bash, PowerShell) in [`shell`].
//!
//! Their calls do not share the C-like shape the generic walk reads
//! (`f(args)` with a callee field): Haskell and OCaml apply curried
//! functions, Clojure calls are lists, Erlang qualifies a call by module
//! (`epgsql:squery(C, Sql)`), Perl writes `$dbh->do(…)`, and a shell runs
//! a command with flags. [`call`] reads each into a [`LangCall`] (callee,
//! receiver, arguments), and [`eval`] reads the text an argument holds:
//! the language's string literals (interpolation holes read as `?`), its
//! concatenation and formatting forms, and a variable through its last
//! assignment before the call in the same function (else at the top
//! level), a parameter being computed text.

use cgg_core::stdlib::SqlTextApi;
use tree_sitter::Node;

use super::{Built, Cx, HOLE, MAX_DEPTH, strip_quotes, text};

mod shell;

/// The verb of a script file a client runs (`psql -f f.sql`).
pub(super) const SCRIPT_VERB: &str = "SCRIPT";

/// Languages read here.
pub(super) fn reads(lang: &str) -> bool {
    matches!(
        lang,
        "elixir"
            | "erlang"
            | "haskell"
            | "ocaml"
            | "clojure"
            | "r"
            | "julia"
            | "lua"
            | "perl"
            | "zig"
            | "bash"
            | "powershell"
    )
}

/// One call, read the language's way.
pub(super) struct LangCall<'t> {
    /// The callee's last segment, as the rows name it.
    pub callee: String,
    /// The receiver or module as written (`""` when bare).
    pub receiver: String,
    pub args: Vec<(Option<String>, Node<'t>)>,
    /// A template-like argument (a Haskell quasi-quote) is the text.
    pub tagged: bool,
    pub construct: bool,
    /// A client running a script file: no text to read.
    pub script_file: bool,
    /// The node whose start is the call's site (the byte the plugin
    /// records for the call).
    pub site: Node<'t>,
    /// The callee the plugin records at the site, when not the row's
    /// (`sudo` for `sudo psql …`, `invoke-sqlcmd` as written), so the
    /// `--externals` pass claims that site.
    pub claim: Option<String>,
}

impl<'t> LangCall<'t> {
    fn new(callee: &str, receiver: &str, site: Node<'t>) -> Self {
        LangCall {
            callee: callee.trim().to_string(),
            receiver: receiver.trim().to_string(),
            args: Vec::new(),
            tagged: false,
            construct: false,
            script_file: false,
            site,
            claim: None,
        }
    }
    fn positional(mut self, args: impl IntoIterator<Item = Node<'t>>) -> Self {
        self.args.extend(args.into_iter().map(|a| (None, a)));
        self
    }
}

fn named<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|x| !x.kind().contains("comment"))
        .collect()
}

/// The call `node` is, if any.
pub(super) fn call<'t>(
    cx: &Cx<'t>,
    node: Node<'t>,
    apis: &[&'static SqlTextApi],
) -> Option<LangCall<'t>> {
    let src = cx.src;
    match cx.lang {
        "elixir" => elixir_call(node, src),
        "erlang" => erlang_call(node, src),
        "haskell" => haskell_call(node, src),
        "ocaml" => ocaml_call(node, src),
        "clojure" => clojure_call(node, src).filter(|c| {
            !clojure_in_comment(node, src)
                && if c.receiver.is_empty() {
                    clojure_bare_admits(src, &c.callee, apis)
                } else {
                    clojure_ns_admits(src, &c.receiver, apis)
                }
        }),
        "r" => r_call(node, src),
        "julia" => julia_call(node, src),
        "lua" => lua_call(node, src),
        "perl" => perl_call(node, src),
        "zig" => zig_call(node, src),
        "bash" => shell::bash_call(node, src, apis),
        "powershell" => shell::powershell_call(node, src, apis),
        _ => None,
    }
}

// ---------------------------------------------------------------- calls

fn elixir_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "call" {
        return None;
    }
    let target = node.child_by_field_name("target")?;
    let mut c = match target.kind() {
        "dot" => LangCall::new(
            text(target.child_by_field_name("right")?, src),
            text(target.child_by_field_name("left")?, src),
            node,
        ),
        "identifier" => LangCall::new(text(target, src), "", node),
        _ => return None,
    };
    let args = named(node).into_iter().find(|n| n.kind() == "arguments")?;
    for a in named(args) {
        if a.kind() == "keywords" {
            for p in named(a) {
                let (Some(k), Some(v)) =
                    (p.child_by_field_name("key"), p.child_by_field_name("value"))
                else {
                    continue;
                };
                let k = text(k, src).trim().trim_end_matches(':').trim();
                c.args.push((Some(k.to_string()), v));
            }
        } else {
            c.args.push((None, a));
        }
    }
    Some(c)
}

fn erlang_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    let (module, call) = match node.kind() {
        "remote" => {
            let m = node.child_by_field_name("module")?;
            let m = m.child_by_field_name("module").unwrap_or(m);
            (text(m, src), node.child_by_field_name("fun")?)
        }
        // The call under a `remote` is read through it.
        "call" if node.parent().is_some_and(|p| p.kind() == "remote") => return None,
        "call" => ("", node),
        _ => return None,
    };
    if call.kind() != "call" {
        return None;
    }
    let f = call.child_by_field_name("expr")?;
    if f.kind() != "atom" {
        return None;
    }
    let args = call
        .child_by_field_name("args")
        .map(named)
        .unwrap_or_default();
    // The plugin records the call at the inner `call` node.
    Some(LangCall::new(text(f, src), module, call).positional(args))
}

/// An application `f a b`: read at the outermost `apply` of its spine.
fn haskell_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    match node.kind() {
        "apply" => {
            if let Some(p) = node.parent()
                && p.kind() == "apply"
                && p.child_by_field_name("function")
                    .is_some_and(|f| f.id() == node.id())
            {
                return None;
            }
            let mut args = Vec::new();
            let mut head = node;
            while head.kind() == "apply" {
                args.push(head.child_by_field_name("argument")?);
                head = head.child_by_field_name("function")?;
            }
            args.reverse();
            let (callee, receiver) = match head.kind() {
                "variable" | "constructor" => (text(head, src), ""),
                "qualified" => {
                    let id = head.child_by_field_name("id")?;
                    let m = head
                        .child_by_field_name("module")
                        .map_or("", |m| text(m, src).trim_end_matches('.'));
                    (text(id, src), m)
                }
                _ => return None,
            };
            Some(LangCall::new(callee, receiver, node).positional(args))
        }
        // `[singletonStatement| … |]`: the quote is the call and its text.
        "quasiquote" => {
            let q = node.child_by_field_name("quoter")?;
            let name = text(q, src);
            let name = name.rsplit('.').next().unwrap_or(name);
            let mut c = LangCall::new(name, "", node).positional([node]);
            c.tagged = true;
            Some(c)
        }
        _ => None,
    }
}

/// Caqti's request constructors: `(t ->! u) "…"`.
const CAQTI_ARROWS: &[&str] = &["->.", "->!", "->?", "->*"];

fn ocaml_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    match node.kind() {
        "application_expression" => {
            let f = node.child_by_field_name("function")?;
            let mut c = match f.kind() {
                "value_path" => {
                    let name =
                        named(f).into_iter().rfind(|n| n.kind() == "value_name")?;
                    let module = named(f)
                        .into_iter()
                        .find(|n| n.kind() == "module_path")
                        .map_or("", |m| text(m, src));
                    LangCall::new(text(name, src), module, node)
                }
                "method_invocation" => LangCall::new(
                    text(f.child_by_field_name("method")?, src),
                    text(f.child_by_field_name("object")?, src),
                    node,
                ),
                _ => LangCall::new(caqti_arrow(f, src)?, "", node),
            };
            let mut cur = node.walk();
            for a in node.children_by_field_name("argument", &mut cur) {
                if a.kind() == "labeled_argument" {
                    let label = named(a)
                        .first()
                        .map(|l| text(*l, src).to_string())
                        .unwrap_or_default();
                    if let Some(v) = named(a).get(1) {
                        c.args.push((Some(label), *v));
                    }
                } else {
                    c.args.push((None, a));
                }
            }
            Some(c)
        }
        // Caqti 2: `(t ->! u) @:- "…"`.
        "infix_expression" => {
            let op = text(node.child_by_field_name("operator")?, src).trim();
            // `"…" |> (t ->. u)`: the text piped into the arrow.
            if op == "|>" {
                let arrow = caqti_arrow(node.child_by_field_name("right")?, src)?;
                let left = node.child_by_field_name("left")?;
                return Some(LangCall::new(arrow, "", node).positional([left]));
            }
            if !matches!(op, "@:-" | "@@:-") {
                return None;
            }
            let right = node.child_by_field_name("right")?;
            Some(LangCall::new(op, "", node).positional([right]))
        }
        // `[%rapper get_one {sql| … |sql}]`.
        "extension" => {
            let id = named(node)
                .into_iter()
                .find(|n| n.kind() == "attribute_id")?;
            if text(id, src) != "rapper" {
                return None;
            }
            let s = descendants(node, 64)
                .into_iter()
                .find(|n| matches!(n.kind(), "quoted_string" | "string"))?;
            Some(LangCall::new("%rapper", "", node).positional([s]))
        }
        _ => None,
    }
}

/// The Caqti arrow a function position holds: `(a ->! b)`, or that
/// under a local open (`Caqti_request.Infix.(a ->! b)`).
fn caqti_arrow<'s>(f: Node, src: &'s [u8]) -> Option<&'s str> {
    let mut n = f;
    for _ in 0..4 {
        match n.kind() {
            "parenthesized_expression" | "local_open_expression" => {
                n = n
                    .child_by_field_name("expression")
                    .or_else(|| named(n).into_iter().last())?;
            }
            "infix_expression" => {
                let op = text(n.child_by_field_name("operator")?, src).trim();
                return CAQTI_ARROWS.contains(&op).then_some(op);
            }
            _ => return None,
        }
    }
    None
}

/// The forms of a Clojure list after its head, metadata skipped.
fn clojure_forms<'t>(list: Node<'t>) -> Vec<Node<'t>> {
    let mut c = list.walk();
    list.children_by_field_name("value", &mut c).collect()
}

fn clojure_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "list_lit" {
        return None;
    }
    let forms = clojure_forms(node);
    let head = *forms.first()?;
    if head.kind() != "sym_lit" {
        return None;
    }
    let name = head.child_by_field_name("name")?;
    let ns = head
        .child_by_field_name("namespace")
        .map_or("", |n| text(n, src));
    Some(LangCall::new(text(name, src), ns, node).positional(forms[1..].iter().copied()))
}

/// Whether a call's namespace part names a gated library: the namespace
/// itself, or the alias a `[lib.ns :as x]` require gives it (so
/// `lib/query` through another namespace is not `clojure.java.jdbc`'s).
fn clojure_ns_admits(src: &[u8], ns: &str, apis: &[&'static SqlTextApi]) -> bool {
    let file = String::from_utf8_lossy(src);
    apis.iter().flat_map(|a| a.detect.iter()).any(|d| {
        if ns == *d || ns.strip_prefix(*d).is_some_and(|r| r.starts_with('.')) {
            return true;
        }
        file.match_indices(*d).any(|(at, _)| {
            let spec = &file[at + d.len()..];
            if spec.starts_with(|c: char| c.is_alphanumeric() || c == '-') {
                return false;
            }
            let spec = &spec[..spec.find(']').unwrap_or(spec.len()).min(200)];
            let mut words = spec.split_whitespace();
            while let Some(w) = words.next() {
                if matches!(w, ":as" | ":as-alias") && words.next() == Some(ns) {
                    return true;
                }
            }
            false
        })
    })
}

/// Whether `node` sits in a `(comment …)` form or a `#_` discarded form,
/// which Clojure never evaluates.
fn clojure_in_comment(node: Node, src: &[u8]) -> bool {
    let mut n = node.parent();
    while let Some(p) = n {
        if p.kind() == "dis_expr" {
            return true;
        }
        if p.kind() == "list_lit"
            && let Some(head) = clojure_forms(p).first()
            && head.kind() == "sym_lit"
            && head
                .child_by_field_name("name")
                .is_some_and(|h| text(h, src) == "comment")
            && head
                .child_by_field_name("namespace")
                .is_none_or(|ns| text(ns, src) == "clojure.core")
        {
            return true;
        }
        n = p.parent();
    }
    false
}

/// Whether a bare call of `name` reaches a gated library: the file
/// `:refer`s the name from it (`[next.jdbc :refer [execute!]]`, or an
/// `:only` list of a `:use`), or refers all of it (`:refer :all`, a
/// `:use` with no `:only`). A function of the file's own, or of another
/// namespace, named like a library function is not that library's call.
fn clojure_bare_admits(src: &[u8], name: &str, apis: &[&'static SqlTextApi]) -> bool {
    let file = String::from_utf8_lossy(src);
    let bytes = file.as_bytes();
    apis.iter().flat_map(|a| a.detect.iter()).any(|d| {
        file.match_indices(*d).any(|(at, _)| {
            let before = bytes[..at].last().copied().unwrap_or(b' ');
            if before.is_ascii_alphanumeric() || matches!(before, b'-' | b'.' | b'/') {
                return false;
            }
            // A sub-namespace (`next.jdbc.sql`) counts; a longer name does not.
            let mut end = at + d.len();
            if bytes
                .get(end)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'-')
            {
                return false;
            }
            while bytes.get(end).is_some_and(|c| {
                c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_')
            }) {
                end += 1;
            }
            // The rest of the libspec: up to the bracket closing it.
            let mut depth = 0i32;
            let mut stop = end;
            while stop < bytes.len() && stop - end < 400 {
                match bytes[stop] {
                    b'[' | b'(' | b'{' => depth += 1,
                    b']' | b')' | b'}' => {
                        depth -= 1;
                        if depth < 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                stop += 1;
            }
            let spec = &file[end..stop];
            let words: Vec<&str> = spec
                .split(|c: char| {
                    c.is_whitespace() || matches!(c, '[' | ']' | '(' | ')' | ',')
                })
                .filter(|w| !w.is_empty())
                .collect();
            let listed = |key: &str| {
                spec.find(key).is_some_and(|k| {
                    let rest = &spec[k + key.len()..];
                    let rest = rest.trim_start();
                    if let Some(r) = rest.strip_prefix(":all") {
                        return !r.starts_with(|c: char| c.is_alphanumeric() || c == '-');
                    }
                    rest.strip_prefix('[').is_some_and(|r| {
                        r[..r.find(']').unwrap_or(r.len())]
                            .split_whitespace()
                            .any(|w| w == name)
                    })
                })
            };
            if words.contains(&":refer") {
                return listed(":refer");
            }
            if clojure_in_use_form(bytes, at) {
                return if words.contains(&":only") {
                    listed(":only")
                } else {
                    true
                };
            }
            false
        })
    })
}

/// Whether the text at `at` sits in a `(:use …)` or `(use …)` form.
fn clojure_in_use_form(bytes: &[u8], at: usize) -> bool {
    let mut depth = 0i32;
    let mut i = at;
    while i > 0 && at - i < 2000 {
        i -= 1;
        match bytes[i] {
            b']' | b')' | b'}' => depth += 1,
            // An enclosing vector or map (a libspec): keep looking out.
            b'[' | b'{' => depth = (depth - 1).max(0),
            b'(' => {
                if depth == 0 {
                    let head: Vec<u8> = bytes[i + 1..]
                        .iter()
                        .copied()
                        .take_while(|c| {
                            !c.is_ascii_whitespace() && !matches!(c, b'[' | b'(' | b'\'')
                        })
                        .collect();
                    return head == b":use" || head == b"use";
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

fn r_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "call" {
        return None;
    }
    let f = node.child_by_field_name("function")?;
    let mut c = match f.kind() {
        "identifier" => LangCall::new(text(f, src), "", node),
        "namespace_operator" => LangCall::new(
            text(f.child_by_field_name("rhs")?, src),
            text(f.child_by_field_name("lhs")?, src),
            node,
        ),
        _ => return None,
    };
    if let Some(args) = node.child_by_field_name("arguments") {
        let mut cur = args.walk();
        for a in args.children_by_field_name("argument", &mut cur) {
            let Some(v) = a.child_by_field_name("value") else {
                continue;
            };
            let k = a
                .child_by_field_name("name")
                .map(|k| text(k, src).to_string());
            c.args.push((k, v));
        }
    }
    Some(c)
}

fn julia_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "call_expression" {
        return None;
    }
    let kids = named(node);
    let f = *kids.first()?;
    let c = match f.kind() {
        "identifier" => LangCall::new(text(f, src), "", node),
        "field_expression" => {
            let value = f.child_by_field_name("value")?;
            let last = named(f).into_iter().last()?;
            LangCall::new(text(last, src), text(value, src), node)
        }
        _ => return None,
    };
    let args = kids
        .iter()
        .find(|n| n.kind() == "argument_list")
        .map(|a| {
            named(*a)
                .into_iter()
                .filter(|x| !matches!(x.kind(), "named_argument" | "assignment"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(c.positional(args))
}

fn lua_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "function_call" {
        return None;
    }
    let f = node.child_by_field_name("name")?;
    let c = match f.kind() {
        "identifier" => LangCall::new(text(f, src), "", node),
        "dot_index_expression" => LangCall::new(
            text(f.child_by_field_name("field")?, src),
            text(f.child_by_field_name("table")?, src),
            node,
        ),
        "method_index_expression" => LangCall::new(
            text(f.child_by_field_name("method")?, src),
            text(f.child_by_field_name("table")?, src),
            node,
        ),
        _ => return None,
    };
    let args = node
        .child_by_field_name("arguments")
        .map(named)
        .unwrap_or_default();
    Some(c.positional(args))
}

/// Perl's argument separators and wrappers.
fn perl_args<'t>(args: Node<'t>) -> Vec<Node<'t>> {
    let mut n = args;
    for _ in 0..3 {
        match n.kind() {
            "parenthesized_argument" | "arguments" if n.named_child_count() == 1 => {
                let inner = n.named_child(0).unwrap();
                if inner.kind() == "arguments" {
                    n = inner;
                    continue;
                }
                return vec![inner];
            }
            _ => break,
        }
    }
    named(n)
        .into_iter()
        .filter(|x| !x.kind().ends_with("comma"))
        .collect()
}

fn perl_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "method_invocation" {
        return None;
    }
    let name = node.child_by_field_name("function_name")?;
    let recv = node
        .child_by_field_name("object_return_value")
        .or_else(|| node.child_by_field_name("invocant"))
        .map_or("", |r| text(r, src));
    let args = node
        .child_by_field_name("args")
        .map(perl_args)
        .unwrap_or_default();
    Some(LangCall::new(text(name, src), recv, node).positional(args))
}

fn zig_call<'t>(node: Node<'t>, src: &[u8]) -> Option<LangCall<'t>> {
    if node.kind() != "call_expression" {
        return None;
    }
    let f = node.child_by_field_name("function")?;
    let c = match f.kind() {
        "field_expression" => LangCall::new(
            text(f.child_by_field_name("member")?, src),
            text(f.child_by_field_name("object")?, src),
            node,
        ),
        "identifier" => LangCall::new(text(f, src), "", node),
        _ => return None,
    };
    let args = named(node).into_iter().filter(|a| a.id() != f.id());
    Some(c.positional(args))
}

// ---------------------------------------------------------------- text

/// Descendants of `n` (itself included), breadth-bounded.
fn descendants(n: Node, cap: usize) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = vec![n];
    while let Some(x) = stack.pop() {
        if out.len() >= cap {
            break;
        }
        out.push(x);
        let mut c = x.walk();
        let kids: Vec<Node> = x.named_children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// A variable's name as bindings write it (`$x`, `${x}` → `x`).
fn var_name(lang: &str, raw: &str) -> String {
    let t = raw.trim();
    match lang {
        "perl" => t.trim_start_matches(['$', '@', '%']).to_string(),
        "powershell" => t.trim_start_matches(['$', '@']).to_ascii_lowercase(),
        "bash" => t
            .trim_start_matches('$')
            .trim_start_matches('{')
            .trim_end_matches('}')
            .to_string(),
        _ => t.to_string(),
    }
}

/// Node kinds naming a variable, per language.
fn is_var(lang: &str, n: Node) -> bool {
    match lang {
        "erlang" => n.kind() == "var",
        "haskell" => n.kind() == "variable",
        "ocaml" => n.kind() == "value_name",
        "clojure" => n.kind() == "sym_name",
        "perl" => n.kind() == "scalar_variable",
        "powershell" => n.kind() == "variable",
        "bash" => n.kind() == "variable_name",
        _ => n.kind() == "identifier",
    }
}

/// Whether `name` is a parameter of the definition holding `site`.
fn is_param(cx: &Cx, name: &str, site: usize) -> bool {
    if cx.is_param(name, site) {
        return true;
    }
    match cx.lang {
        "bash" => {
            name.chars().all(|c| c.is_ascii_digit()) && name != "0"
                || matches!(name, "@" | "*")
        }
        "elixir" | "erlang" | "perl" | "powershell" | "zig" | "ocaml" => {
            let Some(f) = enclosing_function(cx, site) else {
                return false;
            };
            own_params(cx, f).iter().any(|p| *p == name)
        }
        _ => false,
    }
}

/// The parameter names a definition declares, for languages whose
/// locals table does not record them.
fn own_params(cx: &Cx, f: Node) -> Vec<String> {
    let src = cx.src;
    let lang = cx.lang;
    let vars_in = |n: Node| -> Vec<String> {
        descendants(n, 256)
            .into_iter()
            .filter(|x| is_var(lang, *x))
            .map(|x| var_name(lang, text(x, src)))
            .collect()
    };
    match lang {
        // `def f(a, b)` / `def f(a) when …`: the head's arguments.
        "elixir" => named(f)
            .into_iter()
            .find(|n| n.kind() == "arguments")
            .and_then(|a| a.named_child(0))
            .map(|h| {
                let h = if h.kind() == "binary_operator" {
                    h.child_by_field_name("left").unwrap_or(h)
                } else {
                    h
                };
                named(h)
                    .into_iter()
                    .find(|n| n.kind() == "arguments")
                    .map(|a| {
                        descendants(a, 256)
                            .into_iter()
                            .filter(|x| x.kind() == "identifier")
                            .map(|x| text(x, src).to_string())
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default(),
        "erlang" => f
            .child_by_field_name("args")
            .map(vars_in)
            .unwrap_or_default(),
        "zig" => named(f)
            .into_iter()
            .find(|n| n.kind() == "parameters")
            .map(|p| {
                named(p)
                    .into_iter()
                    .filter_map(|x| x.child_by_field_name("name"))
                    .map(|x| text(x, src).to_string())
                    .collect()
            })
            .unwrap_or_default(),
        "ocaml" => {
            let mut c = f.walk();
            f.children_by_field_name("parameter", &mut c)
                .flat_map(vars_in)
                .collect::<Vec<_>>()
                .into_iter()
                .chain(
                    named(f)
                        .into_iter()
                        .filter(|n| n.kind() == "parameter")
                        .flat_map(vars_in),
                )
                .collect()
        }
        // `function f($a) { param($b) … }`.
        "powershell" => descendants(f, 4096)
            .into_iter()
            .filter(|x| x.kind() == "script_parameter")
            .flat_map(|p| {
                named(p)
                    .into_iter()
                    .filter(|x| x.kind() == "variable")
                    .map(|x| var_name("powershell", text(x, src)))
                    .collect::<Vec<_>>()
            })
            .collect(),
        // `my ($a, $b) = @_;`, `my $x = shift;`, `my $x = $_[0];`.
        "perl" => descendants(f, 4096)
            .into_iter()
            .filter(|x| x.kind() == "binary_expression")
            .filter_map(|x| {
                let (l, op, r) = binary_parts(x, src)?;
                let rt = text(r, src).trim();
                (op == "=" && (rt == "@_" || rt == "shift" || rt.starts_with("$_[")))
                    .then(|| vars_in(l))
            })
            .flatten()
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether `n` is a function definition of `cx.lang`.
fn is_function(cx: &Cx, n: Node) -> bool {
    match (cx.lang, n.kind()) {
        ("elixir", "call") => n.child_by_field_name("target").is_some_and(|t| {
            matches!(
                text(t, cx.src),
                "def" | "defp" | "defmacro" | "defmacrop" | "test"
            )
        }),
        ("elixir", "anonymous_function") => true,
        ("erlang", "function_clause" | "fun_clause" | "anonymous_fun") => true,
        ("haskell", "function") => true,
        ("ocaml", "let_binding") => named(n).iter().any(|c| c.kind() == "parameter"),
        ("ocaml", "fun_expression" | "method_definition") => true,
        ("clojure", "list_lit") => clojure_forms(n).first().is_some_and(|h| {
            h.kind() == "sym_lit"
                && matches!(
                    h.child_by_field_name("name").map(|x| text(x, cx.src)),
                    Some("defn" | "defn-" | "fn" | "defmethod")
                )
        }),
        ("r", "function_definition") => true,
        ("julia", "function_definition" | "short_function_definition") => true,
        ("lua", "function_declaration" | "function_definition") => true,
        ("perl", "function_definition" | "anonymous_function") => true,
        ("zig", "function_declaration") => true,
        ("bash", "function_definition") => true,
        ("powershell", "function_statement" | "script_block_expression") => true,
        _ => false,
    }
}

/// The nearest function holding byte `at`.
fn enclosing_function<'t>(cx: &Cx<'t>, at: usize) -> Option<Node<'t>> {
    let mut n = cx.root.descendant_for_byte_range(at, at)?;
    loop {
        if is_function(cx, n) {
            return Some(n);
        }
        n = n.parent()?;
    }
}

/// `(left, operator, right)` of a binary node whose operator is an
/// anonymous child (or the `operator` field).
fn binary_parts<'t>(n: Node<'t>, src: &'t [u8]) -> Option<(Node<'t>, &'t str, Node<'t>)> {
    let kids = named(n);
    if kids.len() < 2 {
        return None;
    }
    let (l, r) = (kids[0], kids[kids.len() - 1]);
    let op = match n.child_by_field_name("operator").or_else(|| {
        kids[1..kids.len() - 1]
            .iter()
            .copied()
            .find(|k| k.kind() == "operator")
    }) {
        Some(o) => text(o, src),
        None => {
            let mut c = n.walk();
            n.children(&mut c)
                .find(|x| {
                    !x.is_named()
                        && x.start_byte() >= l.end_byte()
                        && x.end_byte() <= r.start_byte()
                })
                .map(|o| text(o, src))
                .unwrap_or("")
        }
    };
    Some((l, op.trim(), r))
}

/// A binding `name = value` a node writes, per language:
/// `(name, value, appends)`.
fn binding<'t>(cx: &Cx<'t>, x: Node<'t>) -> Option<(String, Node<'t>, bool)> {
    let src = cx.src;
    let lang = cx.lang;
    match (lang, x.kind()) {
        ("elixir", "binary_operator") => {
            let (l, op, r) = binary_parts(x, src)?;
            (op == "=" && l.kind() == "identifier")
                .then(|| (text(l, src).into(), r, false))
        }
        ("erlang", "match_expr") => {
            let l = x.child_by_field_name("lhs")?;
            let r = x.child_by_field_name("rhs")?;
            (l.kind() == "var").then(|| (text(l, src).into(), r, false))
        }
        ("haskell", "function" | "bind") => {
            if x.child_by_field_name("patterns").is_some() {
                return None;
            }
            let name = x.child_by_field_name("name")?;
            let m = x.child_by_field_name("match")?;
            let v = m.child_by_field_name("expression")?;
            Some((text(name, src).into(), v, false))
        }
        ("ocaml", "let_binding") => {
            if named(x).iter().any(|c| c.kind() == "parameter") {
                return None;
            }
            let p = x.child_by_field_name("pattern")?;
            let v = x.child_by_field_name("body")?;
            (p.kind() == "value_name").then(|| (text(p, src).into(), v, false))
        }
        ("clojure", "list_lit") => {
            let forms = clojure_forms(x);
            let head = forms.first()?;
            let hn = head.child_by_field_name("name").map(|h| text(h, src))?;
            if matches!(hn, "def" | "defonce") && forms.len() >= 3 {
                let name = forms[1].child_by_field_name("name")?;
                return Some((text(name, src).into(), *forms.last()?, false));
            }
            None
        }
        ("r", "binary_operator") => {
            let l = x.child_by_field_name("lhs")?;
            let r = x.child_by_field_name("rhs")?;
            let op = text(x.child_by_field_name("operator")?, src).trim();
            match op {
                "<-" | "=" | "<<-" if l.kind() == "identifier" => {
                    Some((text(l, src).into(), r, false))
                }
                "->" | "->>" if r.kind() == "identifier" => {
                    Some((text(r, src).into(), l, false))
                }
                _ => None,
            }
        }
        ("julia", "assignment") => {
            let kids = named(x);
            let (l, r) = (*kids.first()?, *kids.last()?);
            (kids.len() >= 2 && l.kind() == "identifier")
                .then(|| (text(l, src).into(), r, false))
        }
        ("julia", "compound_assignment_expression") => {
            let kids = named(x);
            let (l, r) = (*kids.first()?, *kids.last()?);
            (l.kind() == "identifier").then(|| (text(l, src).into(), r, true))
        }
        ("zig", "variable_declaration") => {
            let kids = named(x);
            let l = kids.iter().find(|k| k.kind() == "identifier")?;
            let r = *kids.last()?;
            (r.id() != l.id()).then(|| (text(*l, src).into(), r, false))
        }
        ("zig", "assignment_expression") => {
            let l = x.child_by_field_name("left")?;
            let r = x.child_by_field_name("right")?;
            (l.kind() == "identifier").then(|| (text(l, src).into(), r, false))
        }
        ("perl", "binary_expression" | "assignment_expression") => {
            let (l, op, r) = binary_parts(x, src)?;
            let append = match op {
                "=" => false,
                ".=" => true,
                _ => return None,
            };
            let v = if l.kind() == "variable_declaration" {
                l.child_by_field_name("variable_name")?
            } else {
                l
            };
            (v.kind() == "scalar_variable")
                .then(|| (var_name("perl", text(v, src)), r, append))
        }
        ("powershell", "assignment_expression") => {
            let l = named(x)
                .into_iter()
                .find(|n| n.kind() == "left_assignment_expression")?;
            let v = x.child_by_field_name("value")?;
            let op = named(x)
                .into_iter()
                .find(|n| n.kind() == "assignement_operator")
                .map_or("=", |o| text(o, src).trim());
            let name = text(l, src).trim();
            if !name.starts_with('$') || name.contains(['.', '[']) {
                return None;
            }
            let append = match op {
                "=" => false,
                "+=" => true,
                _ => return None,
            };
            Some((var_name("powershell", name), v, append))
        }
        ("bash", "variable_assignment") => {
            let n = x.child_by_field_name("name")?;
            let v = x.child_by_field_name("value")?;
            let append = text(x, src)
                .get(text(n, src).len()..)
                .is_some_and(|t| t.starts_with("+="));
            Some((text(n, src).into(), v, append))
        }
        _ => None,
    }
    .or_else(|| lua_binding(cx, x))
}

/// Lua `local a, b = x, y` / `a = x`: the pair naming one variable is
/// read by [`lua_values`].
fn lua_binding<'t>(cx: &Cx<'t>, x: Node<'t>) -> Option<(String, Node<'t>, bool)> {
    (cx.lang == "lua" && x.kind() == "assignment_statement").then_some(())?;
    // Only the first pair here; `lua_values` reads the others.
    lua_values(cx, x).into_iter().next()
}

fn lua_values<'t>(cx: &Cx<'t>, x: Node<'t>) -> Vec<(String, Node<'t>, bool)> {
    let kids = named(x);
    let (Some(names), Some(values)) = (
        kids.iter().find(|k| k.kind() == "variable_list"),
        kids.iter().find(|k| k.kind() == "expression_list"),
    ) else {
        return Vec::new();
    };
    named(*names)
        .into_iter()
        .zip(named(*values))
        .filter(|(n, _)| n.kind() == "identifier")
        .map(|(n, v)| (text(n, cx.src).to_string(), v, false))
        .collect()
}

/// The value `name` holds at `before`: the last binding of it before
/// then in `scope`, then the appends after it.
fn assigned_in(
    cx: &Cx,
    scope: Node,
    name: &str,
    before: usize,
    site: usize,
    depth: u8,
) -> Option<Built> {
    let mut found: Vec<(usize, Node, bool)> = Vec::new();
    let mut stack = vec![scope];
    let mut seen = 0usize;
    // Haskell and OCaml bindings are not ordered by position.
    let ordered = !matches!(cx.lang, "haskell" | "clojure");
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 || ordered && x.start_byte() >= before {
            continue;
        }
        if x.id() != scope.id() && is_function(cx, x) {
            continue;
        }
        let pairs = if cx.lang == "lua" && x.kind() == "assignment_statement" {
            lua_values(cx, x)
        } else {
            binding(cx, x).into_iter().collect()
        };
        for (n, v, append) in pairs {
            if n == name && (v.end_byte() <= before || !ordered) {
                found.push((x.start_byte(), v, append));
            }
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    found.sort_by_key(|(b, _, _)| *b);
    let at = found.iter().rposition(|(_, _, a)| !a)?;
    let mut b = eval(cx, found[at].1, site, depth + 1)?;
    for (_, r, _) in &found[at + 1..] {
        let part = eval(cx, *r, site, depth + 1)
            .unwrap_or_else(|| Built::hole(names_param(cx, *r, site)));
        b = b.join(part);
    }
    Some(b)
}

/// A Clojure `let`-style binding vector around `site` naming `name`.
fn clojure_let<'t>(cx: &Cx<'t>, name: &str, at: usize) -> Option<Node<'t>> {
    let mut n = cx.root.descendant_for_byte_range(at, at)?;
    loop {
        if n.kind() == "list_lit" {
            let forms = clojure_forms(n);
            let is_let = forms.first().is_some_and(|h| {
                matches!(
                    h.child_by_field_name("name").map(|x| text(x, cx.src)),
                    Some(
                        "let" | "when-let" | "if-let" | "loop" | "when-some" | "if-some"
                    )
                )
            });
            if is_let
                && let Some(v) = forms.get(1)
                && v.kind() == "vec_lit"
            {
                let pairs = clojure_forms(*v);
                for p in pairs.chunks(2).rev() {
                    if p.len() == 2
                        && p[1].end_byte() <= at
                        && p[0]
                            .child_by_field_name("name")
                            .is_some_and(|s| text(s, cx.src) == name)
                    {
                        return Some(p[1]);
                    }
                }
            }
        }
        if is_function(cx, n) {
            return None;
        }
        n = n.parent()?;
    }
}

/// A variable's value at `n` (a use of `name`).
fn variable(cx: &Cx, name: &str, n: Node, site: usize, depth: u8) -> Option<Built> {
    if is_param(cx, name, site) {
        return Some(Built::hole(true));
    }
    if depth < MAX_DEPTH {
        if cx.lang == "clojure"
            && let Some(v) = clojure_let(cx, name, n.start_byte())
        {
            return Some(
                eval(cx, v, site, depth + 1).unwrap_or_else(|| Built::hole(false)),
            );
        }
        // The innermost function binding the name, then the ones around
        // it (a Haskell `where` beside a local function, a closure).
        let before = n.start_byte();
        let mut f = enclosing_function(cx, before);
        while let Some(scope) = f {
            if let Some(b) = assigned_in(cx, scope, name, before, site, depth) {
                return Some(b);
            }
            f = std::iter::successors(scope.parent(), |x| x.parent())
                .find(|x| is_function(cx, *x));
        }
        if let Some(b) = assigned_in(cx, cx.root, name, usize::MAX, site, depth) {
            return Some(b);
        }
    }
    Some(Built::hole(false))
}

/// Whether some variable inside `n` is a parameter in scope at `site`.
fn names_param(cx: &Cx, n: Node, site: usize) -> bool {
    descendants(n, 256).into_iter().any(|x| {
        is_var(cx.lang, x) && is_param(cx, &var_name(cx.lang, text(x, cx.src)), site)
    })
}

/// Literal text with holes for the given child kinds, between `from` and
/// `to` of `n`.
fn with_holes(
    cx: &Cx,
    n: Node,
    from: usize,
    to: usize,
    holes: &[&str],
    site: usize,
) -> Built {
    let mut out = String::new();
    let mut has = false;
    let mut param = false;
    let mut at = from;
    for ch in descendants(n, 4096) {
        if ch.id() == n.id() || !holes.contains(&ch.kind()) {
            continue;
        }
        if ch.start_byte() < at || ch.end_byte() > to {
            continue;
        }
        out.push_str(&String::from_utf8_lossy(&cx.src[at..ch.start_byte()]));
        out.push(HOLE);
        has = true;
        param |= names_param(cx, ch, site)
            || cx.lang == "bash"
                && is_param(cx, &var_name("bash", text(ch, cx.src)), site);
        at = ch.end_byte();
    }
    if at < to {
        out.push_str(&String::from_utf8_lossy(&cx.src[at..to]));
    }
    Built {
        text: out,
        holes: has,
        param,
        call_result: false,
    }
}

/// Join parts, each read as text or a hole.
fn concat<'t>(
    cx: &Cx,
    parts: impl IntoIterator<Item = Node<'t>>,
    site: usize,
    depth: u8,
) -> Built {
    let mut out = Built::default();
    for p in parts {
        let b = eval(cx, p, site, depth)
            .unwrap_or_else(|| Built::hole(names_param(cx, p, site)));
        out = out.join(b);
    }
    out
}

/// A format call's template: its literal text, made dynamic by the
/// arguments filled in.
fn formatted(
    cx: &Cx,
    template: Node,
    rest: &[Node],
    site: usize,
    depth: u8,
) -> Option<Built> {
    let mut b = eval(cx, template, site, depth)?;
    if !rest.is_empty() {
        b.holes = true;
        b.param |= rest.iter().any(|r| names_param(cx, *r, site));
    }
    Some(b)
}

/// The text a node of a language read here evaluates to.
pub(super) fn eval(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    match cx.lang {
        "elixir" => eval_elixir(cx, n, site, depth),
        "erlang" => eval_erlang(cx, n, site, depth),
        "haskell" => eval_haskell(cx, n, site, depth),
        "ocaml" => eval_ocaml(cx, n, site, depth),
        "clojure" => eval_clojure(cx, n, site, depth),
        "r" => eval_r(cx, n, site, depth),
        "julia" => eval_julia(cx, n, site, depth),
        "lua" => eval_lua(cx, n, site, depth),
        "perl" => eval_perl(cx, n, site, depth),
        "zig" => eval_zig(cx, n, site, depth),
        "bash" => shell::eval_bash(cx, n, site, depth),
        "powershell" => shell::eval_powershell(cx, n, site, depth),
        _ => None,
    }
}

/// Text between the first and last child of kinds `open`/`close` (the
/// quotes), with holes.
fn delimited(cx: &Cx, n: Node, holes: &[&str], site: usize) -> Built {
    let mut c = n.walk();
    let kids: Vec<Node> = n.children(&mut c).collect();
    let (from, to) = match (kids.first(), kids.last()) {
        (Some(a), Some(b)) if kids.len() >= 2 && !a.is_named() && !b.is_named() => {
            (a.end_byte(), b.start_byte())
        }
        _ => (n.start_byte(), n.end_byte()),
    };
    with_holes(cx, n, from, to, holes, site)
}

fn eval_elixir(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string" | "charlist" => Some(delimited(cx, n, &["interpolation"], site)),
        "sigil" => {
            let name = named(n).into_iter().find(|c| c.kind() == "sigil_name")?;
            if !matches!(text(name, src), "s" | "S") {
                return None;
            }
            let content: Vec<Node> = named(n)
                .into_iter()
                .filter(|c| !matches!(c.kind(), "sigil_name" | "sigil_modifiers"))
                .collect();
            let (a, b) = (content.first()?, content.last()?);
            Some(with_holes(
                cx,
                n,
                a.start_byte(),
                b.end_byte(),
                &["interpolation"],
                site,
            ))
        }
        "binary_operator" => {
            let (l, op, r) = binary_parts(n, src)?;
            (op == "<>").then(|| concat(cx, [l, r], site, depth))
        }
        "identifier" => variable(cx, text(n, src), n, site, depth),
        // `@sql`: the module attribute's value.
        "unary_operator" => {
            let operand = n.child_by_field_name("operand")?;
            if !text(n, src).starts_with('@') || operand.kind() != "identifier" {
                return None;
            }
            let name = text(operand, src);
            let value = descendants(cx.root, 200_000).into_iter().find_map(|x| {
                if x.kind() != "unary_operator" || !text(x, src).starts_with('@') {
                    return None;
                }
                let op = x.child_by_field_name("operand")?;
                if op.kind() != "call" {
                    return None;
                }
                let t = op.child_by_field_name("target")?;
                if text(t, src) != name {
                    return None;
                }
                named(op)
                    .into_iter()
                    .find(|a| a.kind() == "arguments")
                    .and_then(|a| a.named_child(0))
            });
            match value {
                Some(v) if depth < MAX_DEPTH => eval(cx, v, site, depth + 1),
                _ => Some(Built::hole(false)),
            }
        }
        // `"…" |> String.replace(…)` and other calls: not text, except
        // the string formatting the standard library does.
        "call" => {
            let c = elixir_call(n, src)?;
            match (c.receiver.as_str(), c.callee.as_str()) {
                ("Enum", "join") | ("Enum", "map_join") => Some(Built::hole(
                    c.args.iter().any(|(_, a)| names_param(cx, *a, site)),
                )),
                ("String", "replace") => {
                    let rest: Vec<Node> =
                        c.args.iter().skip(1).map(|(_, a)| *a).collect();
                    formatted(cx, c.args.first()?.1, &rest, site, depth)
                }
                _ => None,
            }
        }
        "block" if n.named_child_count() == 1 => eval(cx, n.named_child(0)?, site, depth),
        _ => None,
    }
}

fn eval_erlang(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string" => Some(Built {
            text: strip_quotes(text(n, src)),
            ..Default::default()
        }),
        // `<<"SELECT …">>`.
        "binary" => {
            let els = named(n);
            Some(concat(
                cx,
                els.iter()
                    .map(|e| e.child_by_field_name("element").unwrap_or(*e)),
                site,
                depth,
            ))
        }
        // An iolist: `["SELECT … ", Id]`.
        "list" => Some(concat(cx, named(n), site, depth)),
        "binary_op_expr" => {
            let l = n.child_by_field_name("lhs")?;
            let r = n.child_by_field_name("rhs")?;
            let (_, op, _) = binary_parts(n, src)?;
            (op == "++").then(|| concat(cx, [l, r], site, depth))
        }
        "paren_expr" => eval(cx, n.named_child(0)?, site, depth),
        "var" => variable(cx, text(n, src), n, site, depth),
        "remote" => {
            let c = erlang_call(n, src)?;
            let args: Vec<Node> = c.args.iter().map(|(_, a)| *a).collect();
            match (c.receiver.as_str(), c.callee.as_str()) {
                ("io_lib", "format") => {
                    formatted(cx, *args.first()?, &args[1..], site, depth)
                }
                ("lists", "flatten" | "concat")
                | ("erlang", "iolist_to_binary" | "list_to_binary")
                | ("unicode", "characters_to_binary" | "characters_to_list") => {
                    eval(cx, *args.first()?, site, depth)
                }
                _ => None,
            }
        }
        "call" => {
            let c = erlang_call(n, src)?;
            let args: Vec<Node> = c.args.iter().map(|(_, a)| *a).collect();
            match c.callee.as_str() {
                "iolist_to_binary" | "list_to_binary" => {
                    eval(cx, *args.first()?, site, depth)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn eval_haskell(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "literal" => eval(cx, n.named_child(0)?, site, depth),
        "string" => Some(Built {
            text: strip_quotes(text(n, src)),
            ..Default::default()
        }),
        "quasiquote" => {
            let body = n.child_by_field_name("body")?;
            Some(Built {
                text: text(body, src).to_string(),
                ..Default::default()
            })
        }
        "parens" => eval(
            cx,
            n.child_by_field_name("expression").or(n.named_child(0))?,
            site,
            depth,
        ),
        "infix" => {
            let l = n.child_by_field_name("left_operand")?;
            let r = n.child_by_field_name("right_operand")?;
            let op = text(n.child_by_field_name("operator")?, src).trim();
            matches!(op, "<>" | "++").then(|| concat(cx, [l, r], site, depth))
        }
        "variable" => variable(cx, text(n, src), n, site, depth),
        // `fromString "…"`, `Query "…"`, `T.pack "…"`.
        "apply" => {
            let c = haskell_call(n, src)?;
            match (c.callee.as_str(), c.args.as_slice()) {
                (
                    "fromString" | "Query" | "pack" | "fromText" | "encodeUtf8",
                    [(_, a)],
                ) => eval(cx, *a, site, depth),
                ("printf" | "format", [(_, t), rest @ ..]) => {
                    let rest: Vec<Node> = rest.iter().map(|(_, a)| *a).collect();
                    formatted(cx, *t, &rest, site, depth)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn eval_ocaml(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string" => Some(Built {
            text: strip_quotes(text(n, src)),
            ..Default::default()
        }),
        "quoted_string" => {
            let c = named(n)
                .into_iter()
                .find(|c| c.kind() == "quoted_string_content");
            Some(Built {
                text: c.map(|c| text(c, src).to_string()).unwrap_or_default(),
                ..Default::default()
            })
        }
        "parenthesized_expression" => eval(cx, n.named_child(0)?, site, depth),
        // `[%string {sql| … %{x} … |sql}]`: ppx_string interpolation.
        "extension" => {
            let id = named(n).into_iter().find(|c| c.kind() == "attribute_id")?;
            if text(id, src) != "string" {
                return None;
            }
            let s = descendants(n, 64)
                .into_iter()
                .find(|c| matches!(c.kind(), "quoted_string" | "string"))?;
            let mut b = eval_ocaml(cx, s, site, depth)?;
            if b.text.contains("%{") {
                let mut out = String::new();
                let mut rest = b.text.as_str();
                while let Some(at) = rest.find("%{") {
                    out.push_str(&rest[..at]);
                    out.push(HOLE);
                    rest = rest[at..].find('}').map_or("", |e| &rest[at + e + 1..]);
                }
                out.push_str(rest);
                b.text = out;
                b.holes = true;
            }
            Some(b)
        }
        "infix_expression" => {
            let l = n.child_by_field_name("left")?;
            let r = n.child_by_field_name("right")?;
            let op = text(n.child_by_field_name("operator")?, src).trim();
            (op == "^").then(|| concat(cx, [l, r], site, depth))
        }
        "value_path" => {
            if named(n).iter().any(|c| c.kind() == "module_path") {
                return Some(Built::hole(false));
            }
            variable(cx, text(n, src), n, site, depth)
        }
        "application_expression" => {
            let c = ocaml_call(n, src)?;
            let args: Vec<Node> = c.args.iter().map(|(_, a)| *a).collect();
            match c.callee.as_str() {
                "sprintf" | "asprintf" => {
                    formatted(cx, *args.first()?, &args[1..], site, depth)
                }
                "concat" if c.receiver == "String" => {
                    Some(Built::hole(args.iter().any(|a| names_param(cx, *a, site))))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn eval_clojure(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "str_lit" => Some(Built {
            text: strip_quotes(text(n, src)),
            ..Default::default()
        }),
        // `["SELECT …" a b]`: the statement and its parameters.
        "vec_lit" => eval(cx, *clojure_forms(n).first()?, site, depth),
        "sym_lit" => {
            let name = n.child_by_field_name("name")?;
            if n.child_by_field_name("namespace").is_some() {
                return Some(Built::hole(false));
            }
            variable(cx, text(name, src), n, site, depth)
        }
        "list_lit" => {
            let c = clojure_call(n, src)?;
            let args: Vec<Node> = c.args.iter().map(|(_, a)| *a).collect();
            // `clojure.core`'s, not `honey.sql/format`.
            if !c.receiver.is_empty() {
                return None;
            }
            match c.callee.as_str() {
                "str" => Some(concat(cx, args, site, depth)),
                "format" => formatted(cx, *args.first()?, &args[1..], site, depth),
                _ => None,
            }
        }
        _ => None,
    }
}

fn eval_r(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string" => {
            let mut b = Built {
                text: strip_quotes(text(n, src)),
                ..Default::default()
            };
            // A glue template's `{x}` is filled at run time.
            let glue = n
                .parent()
                .and_then(|a| a.parent())
                .and_then(|a| a.parent())
                .and_then(|c| r_call(c, src))
                .is_some_and(|c| c.callee.starts_with("glue"));
            if glue && b.text.contains('{') {
                b.holes = true;
            }
            Some(b)
        }
        "parenthesized_expression" => eval(cx, n.named_child(0)?, site, depth),
        "identifier" => variable(cx, text(n, src), n, site, depth),
        "call" => {
            let c = r_call(n, src)?;
            let pos: Vec<Node> = c
                .args
                .iter()
                .filter(|(k, _)| k.is_none())
                .map(|(_, a)| *a)
                .collect();
            match c.callee.as_str() {
                "paste" | "paste0" => Some(concat(cx, pos, site, depth)),
                "sprintf" | "gettextf" => {
                    formatted(cx, *pos.first()?, &pos[1..], site, depth)
                }
                // `{x}` holes are filled at run time.
                "glue" | "glue_sql" | "str_glue" | "glue_data" => {
                    let mut b = eval(cx, *pos.first()?, site, depth)?;
                    if b.text.contains('{') {
                        b.holes = true;
                    }
                    Some(b)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn eval_julia(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string_literal" => {
            let mut b = delimited(cx, n, &["string_interpolation"], site);
            b.text = b.text.trim_matches('"').to_string();
            Some(b)
        }
        "prefixed_string_literal" => {
            let s = text(n, src);
            let q = s.find('"')?;
            Some(Built {
                text: strip_quotes(&s[q..]),
                ..Default::default()
            })
        }
        "parenthesized_expression" => eval(cx, n.named_child(0)?, site, depth),
        "binary_expression" => {
            let (l, op, r) = binary_parts(n, src)?;
            (op == "*").then(|| concat(cx, [l, r], site, depth))
        }
        "identifier" => variable(cx, text(n, src), n, site, depth),
        "call_expression" => {
            let c = julia_call(n, src)?;
            let args: Vec<Node> = c.args.iter().map(|(_, a)| *a).collect();
            match c.callee.as_str() {
                "string" => Some(concat(cx, args, site, depth)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn eval_lua(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string" => {
            let c = named(n).into_iter().find(|c| c.kind() == "string_content");
            Some(Built {
                text: c.map(|c| text(c, src).to_string()).unwrap_or_default(),
                ..Default::default()
            })
        }
        "parenthesized_expression" => eval(cx, n.named_child(0)?, site, depth),
        "binary_expression" => {
            let (l, op, r) = binary_parts(n, src)?;
            (op == "..").then(|| concat(cx, [l, r], site, depth))
        }
        "identifier" => variable(cx, text(n, src), n, site, depth),
        // `string.format("…", x)`, `("…"):format(x)`.
        "function_call" => {
            let c = lua_call(n, src)?;
            let args: Vec<Node> = c.args.iter().map(|(_, a)| *a).collect();
            match (c.receiver.as_str(), c.callee.as_str()) {
                ("string", "format") => {
                    formatted(cx, *args.first()?, &args[1..], site, depth)
                }
                (r, "format") if !r.is_empty() => {
                    let recv = n
                        .child_by_field_name("name")?
                        .child_by_field_name("table")?;
                    formatted(cx, recv, &args, site, depth)
                }
                ("table", "concat") => {
                    Some(Built::hole(args.iter().any(|a| names_param(cx, *a, site))))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A Perl string's text between its delimiters, interpolation as holes.
fn perl_string(cx: &Cx, n: Node, site: usize) -> Built {
    let kids = named(n);
    let open = kids.iter().find(|c| c.kind() == "start_delimiter");
    let close = kids.iter().rfind(|c| c.kind() == "end_delimiter");
    let (from, to) = match (open, close) {
        (Some(a), Some(b)) => (a.end_byte(), b.start_byte()),
        _ => {
            let t = text(n, cx.src);
            let lead = t.find(['"', '\'']).map_or(0, |i| i + 1);
            (
                n.start_byte() + lead,
                n.end_byte().saturating_sub(1).max(n.start_byte() + lead),
            )
        }
    };
    with_holes(cx, n, from, to, &["interpolation"], site)
}

/// The body of the heredoc opened at `at`, its `$name`, `${name}` and
/// `$name->{…}` parts read as holes.
fn perl_heredoc(cx: &Cx, at: usize, site: usize) -> Option<Built> {
    let (from, to, interpolates) = crate::plugins::perl_source::heredoc_text(cx.src, at)?;
    let body = String::from_utf8_lossy(&cx.src[from..to]);
    if !interpolates {
        return Some(Built {
            text: body.into_owned(),
            ..Default::default()
        });
    }
    let mut out = Built::default();
    let mut rest = &*body;
    while let Some(i) = rest.find(['$', '@', '\\']) {
        out.text.push_str(&rest[..i]);
        let (sigil, after) = rest[i..].split_at(1);
        if sigil == "\\" {
            let n = after.chars().next().map_or(0, char::len_utf8);
            out.text.push_str(&after[..n]);
            rest = &after[n..];
            continue;
        }
        let braced = after.starts_with('{');
        let name_from = usize::from(braced);
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
        let mut end = name_from
            + after[name_from..]
                .find(|c| !word(c))
                .unwrap_or(after.len() - name_from);
        let name = after[name_from..end].to_string();
        if !braced && name.is_empty() {
            out.text.push_str(sigil);
            rest = after;
            continue;
        }
        if braced {
            end = after.find('}').map_or(after.len(), |n| n + 1);
        }
        // `$h->{x}[0]`
        loop {
            let tail = &after[end..];
            let open = if tail.starts_with("->{") || tail.starts_with("->[") {
                2
            } else if tail.starts_with('{') || tail.starts_with('[') {
                0
            } else {
                break;
            };
            let close = if tail[open..].starts_with('{') {
                '}'
            } else {
                ']'
            };
            let Some(n) = tail.find(close) else { break };
            end += n + 1;
        }
        out.text.push(HOLE);
        out.holes = true;
        out.param |= is_param(cx, &name, site);
        rest = &after[end..];
    }
    out.text.push_str(rest);
    Some(out)
}

fn eval_perl(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string_single_quoted"
        | "string_double_quoted"
        | "string_q_quoted"
        | "string_qq_quoted"
        | "interpolated_string_literal" => {
            // `<<"SQL"`, which the grammar is given as a string.
            let at = n.start_byte();
            if src[at..].starts_with(b"<<") {
                perl_heredoc(cx, at, site)
            } else {
                Some(perl_string(cx, n, site))
            }
        }
        "binary_expression" => {
            let (l, op, r) = binary_parts(n, src)?;
            (op == ".").then(|| concat(cx, [l, r], site, depth))
        }
        "scalar_variable" => {
            variable(cx, &var_name("perl", text(n, src)), n, site, depth)
        }
        "call_expression_with_args_with_brackets"
        | "call_expression_with_spaced_args" => {
            let f = descendants(n, 8)
                .into_iter()
                .find(|c| c.kind() == "identifier")?;
            let args = n
                .child_by_field_name("args")
                .map(perl_args)
                .unwrap_or_default();
            match text(f, src) {
                "sprintf" => formatted(cx, *args.first()?, &args[1..], site, depth),
                "join" => {
                    Some(Built::hole(args.iter().any(|a| names_param(cx, *a, site))))
                }
                _ => None,
            }
        }
        "hash_access_variable" | "array_access_variable" | "method_invocation" => {
            Some(Built::hole(names_param(cx, n, site)))
        }
        _ => None,
    }
}

fn eval_zig(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let src = cx.src;
    match n.kind() {
        "string" => Some(Built {
            text: strip_quotes(text(n, src)),
            ..Default::default()
        }),
        // `\\SELECT a` lines.
        "multiline_string" => Some(Built {
            text: text(n, src)
                .lines()
                .map(|l| l.trim_start().trim_start_matches("\\\\"))
                .collect::<Vec<_>>()
                .join("\n"),
            ..Default::default()
        }),
        "binary_expression" => {
            let l = n.child_by_field_name("left")?;
            let r = n.child_by_field_name("right")?;
            let (_, op, _) = binary_parts(n, src)?;
            (op == "++").then(|| concat(cx, [l, r], site, depth))
        }
        "parenthesized_expression" => eval(cx, n.named_child(0)?, site, depth),
        "identifier" => variable(cx, text(n, src), n, site, depth),
        _ => None,
    }
}
