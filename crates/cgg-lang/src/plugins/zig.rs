//! Zig plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct ZigPlugin;

impl LanguagePlugin for ZigPlugin {
    fn id(&self) -> &'static str {
        "zig"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".zig"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_zig::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "zig");
        let mut w = ZigWalker {
            source,
            facts: &mut facts,
            containers: Vec::new(),
            this_aliases: Vec::new(),
            fns: Vec::new(),
            fn_stack: Vec::new(),
            pending: Vec::new(),
            reference_sites: ctx.reference_sites,
            decl_names: std::collections::HashSet::new(),
        };
        if ctx.reference_sites {
            let mut names = std::collections::HashSet::new();
            declared_names(tree.root_node(), source, &mut names);
            w.decl_names = names;
        }
        w.walk(tree.root_node());
        w.type_locals();
        // A build script names the modules its packages are imported as:
        // `b.addModule("pkg", .{ .root_source_file = b.path("src/main.zig") })`
        // makes `@import("pkg")` that file (WS14).
        if path.file_name().is_some_and(|n| n == "build.zig") {
            facts
                .imports
                .extend(super::manifest::zig_build_modules(source));
        }
        facts
    }
}

/// `@import("x").a.b` → `("x", "a.b")`: a path of plain members off an
/// import.
fn import_member(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("@import(")?;
    let close = rest.find(')')?;
    let spec = rest[..close].trim().trim_matches('"');
    let members = rest[close + 1..].strip_prefix('.')?;
    let plain = !spec.is_empty()
        && members.split('.').all(|seg| {
            !seg.is_empty() && seg.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
        });
    plain.then_some((spec, members))
}

struct ZigWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    /// Containers being walked, innermost last: `(path, body start)`,
    /// the path their members are named by (see
    /// [`ZigWalker::member_path`]).
    containers: Vec<(String, u32)>,
    /// `const Self = @This();`: `(container body start, name)`, with
    /// `u32::MAX` for the file.
    this_aliases: Vec<(u32, String)>,
    fns: Vec<ZigFn>,
    /// Functions being walked (indices into `fns`), innermost last.
    fn_stack: Vec<usize>,
    pending: Vec<PendingLocal>,
    /// Record function values (WS26); see `crate::ExtractCtx`.
    reference_sites: bool,
    /// Names declared outside any function (`const std = @import(…)`,
    /// `const Self = @This()`, `pub const x = …`): a value through one of
    /// them names a declaration, never a field.
    decl_names: std::collections::HashSet<String>,
}

/// The names declared at container level (outside any function, test or
/// block): a value through one of them names a declaration of that
/// container — or, through a value, nothing the resolver will bind (a
/// qualified Zig value binds only what the module or container lookup
/// does).
fn declared_names(n: Node, src: &[u8], out: &mut std::collections::HashSet<String>) {
    if matches!(
        n.kind(),
        "function_declaration" | "test_declaration" | "block"
    ) {
        return;
    }
    if n.kind() == "variable_declaration"
        && let Some(id) = n
            .named_children(&mut n.walk())
            .find(|c| c.kind() == "identifier")
        && let Ok(t) = id.utf8_text(src)
    {
        out.insert(t.to_string());
    }
    let mut c = n.walk();
    for ch in n.named_children(&mut c) {
        declared_names(ch, src, out);
    }
}

/// A function of the file, for typing locals from what it returns.
struct ZigFn {
    name: String,
    /// `Pool.init`, or the bare name at file level.
    qualified: String,
    start: u32,
    /// Body start of the container it is declared in; `None` at file
    /// level.
    container: Option<u32>,
    /// Its return type with optionals, pointers and error unions
    /// peeled (`!?*Surface` → `Surface`), when that is a plain name or
    /// path.
    ret: Option<String>,
    /// Its first parameter's name and peeled type (the receiver of a
    /// method call `x.m()`).
    first_param: Option<(String, String)>,
}

/// A local declaration whose type is read once the file is walked.
struct PendingLocal {
    var: String,
    /// End of the declaration: the type holds from there on.
    at: u32,
    /// The function it is declared in (index into `fns`).
    caller: usize,
    ty: PendingTy,
}

enum PendingTy {
    /// Written (`const x: T = …`, `T{ … }`).
    Known(String),
    /// What a call returns (`self.m() orelse return`, `try m()`).
    Call {
        method: String,
        recv: Option<String>,
        /// Its result is no type its receiver's says
        /// ([`returns_its_argument`]).
        opaque: bool,
    },
}

/// Container declaration kinds.
const CONTAINERS: &[&str] = &[
    "struct_declaration",
    "union_declaration",
    "enum_declaration",
    "opaque_declaration",
];

/// `?*const T`, `!T`, `E!*T` → `T` when `T` is a plain name or path
/// (`font.sprite.Canvas`); `None` for anything else (a slice, a generic
/// instantiation, a builtin type).
fn peel_type(mut n: Node, src: &[u8]) -> Option<String> {
    for _ in 0..8 {
        match n.kind() {
            "nullable_type" | "pointer_type" => {
                n = n.named_child(n.named_child_count().checked_sub(1)? as u32)?;
            }
            "error_union_type" => n = n.child_by_field_name("ok")?,
            "identifier" | "field_expression" => {
                let t = n.utf8_text(src).ok()?.trim();
                let plain = t.split('.').all(|seg| {
                    !seg.is_empty()
                        && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
                });
                return plain.then(|| t.to_string());
            }
            _ => return None,
        }
    }
    None
}

/// `gpa.create(App)`, `prng.enum_uniform(Operation)`: a function (not a
/// type function, nor an `init`) handed a type, which its result depends
/// on.
fn returns_its_argument(call: Node, src: &[u8]) -> bool {
    let upper = |t: &str| {
        t.rsplit('.')
            .next()
            .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
    };
    let Some(f) = call.child_by_field_name("function") else {
        return false;
    };
    let name = f
        .utf8_text(src)
        .unwrap_or("")
        .rsplit('.')
        .next()
        .unwrap_or("");
    !upper(name)
        && !name.starts_with("init")
        && call
            .named_children(&mut call.walk())
            .filter(|a| a.id() != f.id())
            .any(|a| peel_type(a, src).is_some_and(|t| upper(&t)))
}

/// The type a call builds, with the arguments dropped: `List(u8)` →
/// `List()`, `m.List(u8).init(x)` → `m.List().init()`, behind the same
/// pointers and optionals [`peel_type`] drops. `None` unless every part is
/// a plain name, or for a function [`returns_its_argument`].
fn call_shape(mut n: Node, src: &[u8]) -> Option<String> {
    for _ in 0..8 {
        match n.kind() {
            "nullable_type" | "pointer_type" => {
                n = n.named_child(n.named_child_count().checked_sub(1)? as u32)?;
            }
            "error_union_type" => n = n.child_by_field_name("ok")?,
            "call_expression" => {
                if returns_its_argument(n, src) {
                    return None;
                }
                let f = n.child_by_field_name("function")?;
                if let Some(path) = peel_type(f, src) {
                    return Some(format!("{path}()"));
                }
                let inner = call_shape(f.child_by_field_name("object")?, src)?;
                let member = f.child_by_field_name("member")?.utf8_text(src).ok()?;
                return Some(format!("{inner}.{member}()"));
            }
            _ => return None,
        }
    }
    None
}

impl<'a> ZigWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "function_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    let first_param = node
                        .children(&mut node.walk())
                        .find(|c| c.kind() == "parameters")
                        .and_then(|ps| {
                            ps.named_children(&mut ps.walk())
                                .find(|p| p.kind() == "parameter")
                        })
                        .and_then(|p| {
                            let n = p.child_by_field_name("name")?;
                            let t =
                                peel_type(p.child_by_field_name("type")?, self.source)?;
                            Some((self.text(n).to_string(), t))
                        });
                    let qualified = self.member_path(&name);
                    self.fns.push(ZigFn {
                        name: name.clone(),
                        qualified: qualified.clone(),
                        start: node.start_byte() as u32,
                        container: self.containers.last().map(|(_, s)| *s),
                        ret: node
                            .child_by_field_name("type")
                            .and_then(|t| peel_type(t, self.source)),
                        first_param,
                    });
                    self.fn_stack.push(self.fns.len() - 1);
                    let (sl, el) = (
                        (node.start_position().row as u32) + 1,
                        (node.end_position().row as u32) + 1,
                    );
                    self.facts.definitions.push(DefRecord {
                        simple_name: name.clone(),
                        qualified_name: qualified,
                        variant: if self.containers.is_empty() {
                            DefVariant::FreeFunction
                        } else {
                            DefVariant::InherentMethod
                        },
                        start_line: sl,
                        end_line: el,
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        signature_hint: super::extract_signature(self.text(node)),
                        visibility: String::new(),
                        attributes: Vec::new(),
                        ..Default::default()
                    });
                    self.type_result(node);
                    self.walk_children(node);
                    self.fn_stack.pop();
                    return;
                }
                self.walk_children(node);
                return;
            }
            k if CONTAINERS.contains(&k) => {
                // A container that is not a named declaration's value
                // (`return struct { … }`): its methods are its own.
                let path = self.member_path("");
                // The type a function returns is the one its name leads to.
                let returned = self.in_fn()
                    && node
                        .parent()
                        .is_some_and(|p| p.kind() == "return_expression");
                self.facts.type_spans.push(cgg_core::TypeSpan {
                    name: if returned {
                        path.clone()
                    } else {
                        String::new()
                    },
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                    ..Default::default()
                });
                self.containers.push((path, node.start_byte() as u32));
                self.walk_children(node);
                self.containers.pop();
                return;
            }
            // `const addRunArtifact = link.addRunArtifact;` at file level:
            // the name is that declaration of the aliased container, which
            // the resolver follows (`const link = @import("link.zig")`).
            "variable_declaration" => {
                if self.reference_sites {
                    // `const h = handler;`, `cb = &Self.f;`: the value.
                    let ty = node.child_by_field_name("type").map(|t| t.id());
                    let named: Vec<Node> =
                        node.named_children(&mut node.walk()).collect();
                    if named.len() >= 2
                        && let Some(v) = named.last().filter(|v| Some(v.id()) != ty)
                    {
                        self.value(*v);
                    }
                }
                if node.parent().is_some_and(|p| p.kind() == "source_file") {
                    self.record_alias(node, false);
                }
                if self.declare_type(node) {
                    return;
                }
                if self.in_fn() {
                    // `const IO = @import("io.zig").IO;` in a function: an
                    // alias the resolver follows like a file-level one.
                    self.record_alias(node, true);
                    self.record_local(node);
                }
                self.walk_children(node);
                return;
            }
            "call_expression" => {
                let func = node
                    .child_by_field_name("function")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if self.reference_sites {
                    // `std.sort.block(T, xs, {}, lessThan)`: arguments.
                    let f = node.child_by_field_name("function").map(|f| f.id());
                    let args: Vec<Node> = node
                        .named_children(&mut node.walk())
                        .filter(|a| Some(a.id()) != f)
                        .collect();
                    for a in args {
                        self.value(a);
                    }
                }
                if !func.is_empty() {
                    // A decl literal (`.init(…)`) names a declaration of
                    // the result type, which the source does not write:
                    // a call through a receiver, not a bare call.
                    let decl_literal = func.starts_with('.');
                    let (name, recv) = if let Some(pos) = func.rfind('.') {
                        (func[pos + 1..].to_string(), func[..pos].to_string())
                    } else {
                        (func, String::new())
                    };
                    self.facts.references.push(RefRecord {
                        name,
                        receiver_hint: recv,
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        dot_call: decl_literal,
                        ..Default::default()
                    });
                }
                self.walk_children(node);
                return;
            }
            "return_expression" if self.reference_sites => {
                if let Some(v) = node.named_child(0) {
                    self.value(v);
                }
            }
            // `.handler = f`, `x.cb = f`: the right-hand side.
            "assignment_expression" if self.reference_sites => {
                if let Some(v) = node.child_by_field_name("right") {
                    self.value(v);
                }
            }
            // `.{ f, g }`: positional elements of an initializer.
            "initializer_list" if self.reference_sites => {
                let items: Vec<Node> = node.named_children(&mut node.walk()).collect();
                for v in items {
                    if v.kind() != "assignment_expression" {
                        self.value(v);
                    }
                }
            }
            "builtin_function" => {
                // @import("std") -> import
                let bi = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "builtin_identifier")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if bi == "@import" {
                    let arg = node
                        .children(&mut node.walk())
                        .find(|c| c.kind() == "arguments")
                        .and_then(|a| {
                            a.children(&mut a.walk()).find(|c| c.kind() == "string")
                        })
                        .map(|n| self.text(n).trim_matches('"').to_string())
                        .unwrap_or_default();
                    if !arg.is_empty() {
                        // `const NAME = @import("x");`: the name it is
                        // bound under in this file.
                        let alias = node
                            .parent()
                            .filter(|p| p.kind() == "variable_declaration")
                            .and_then(|p| {
                                p.children(&mut p.walk())
                                    .find(|c| c.kind() == "identifier")
                                    .map(|n| self.text(n).to_string())
                            })
                            .unwrap_or_default();
                        // Bound in a function, the name is that block's.
                        let scope = if self.in_fn() {
                            super::import_scope(node, &["block"])
                        } else {
                            None
                        };
                        self.facts.imports.push(ImportRecord {
                            scope,
                            kind: "import".into(),
                            path: arg,
                            alias,
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// A function value: a bare name, `&f`, or a member through a type, a
    /// module or `Self` (`Self.f`, `mod.f`, `&std.mem.f`). A member
    /// through a variable (`x.cb`) is a field read and is not recorded.
    fn value(&mut self, n: Node) {
        match n.kind() {
            "identifier" => {
                let name = self.text(n).to_string();
                self.push_value(n, name, String::new());
            }
            "field_expression" => {
                let (Some(obj), Some(m)) = (
                    n.child_by_field_name("object"),
                    n.child_by_field_name("member"),
                ) else {
                    return;
                };
                let recv = self.text(obj).to_string();
                let segs: Vec<&str> = recv.split('.').collect();
                let plain = segs.iter().all(|seg| {
                    !seg.is_empty()
                        && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
                });
                let is_type = |s: &str| s.starts_with(|c: char| c.is_ascii_uppercase());
                // The head a type, `Self`, an import or an alias of one;
                // every later segment a type (`mod.Type.f`). `a.b.c`
                // through a value (`build_config.version_string.ptr`) is a
                // field read.
                // Through an import a lowercase segment is a namespace
                // (`std.debug.print`); what the import does not declare as a
                // function the resolver refuses.
                let import_head = self.imports_alias(segs[0]);
                let declared = (is_type(segs[0]) || self.decl_names.contains(segs[0]))
                    && (import_head || segs[1..].iter().all(|s| is_type(s)));
                if plain && declared {
                    let name = self.text(m).to_string();
                    self.push_value(m, name, recv);
                }
            }
            "unary_expression" if n.child(0).is_some_and(|op| self.text(op) == "&") => {
                if let Some(a) = n.child_by_field_name("argument") {
                    self.value(a);
                }
            }
            _ => {}
        }
    }

    /// `name` is bound by `const name = @import(…)` in this file.
    fn imports_alias(&self, name: &str) -> bool {
        self.facts
            .imports
            .iter()
            .any(|i| i.kind == "import" && i.alias == name)
    }

    fn push_value(&mut self, site: Node, name: String, recv: String) {
        if name.is_empty() || name == "_" {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }

    /// What a function returning a `type` returns (see
    /// [`FileFacts::zig_type_results`]).
    fn type_result(&mut self, node: Node) {
        let Some(f) = self.fn_stack.last().map(|&f| &self.fns[f]) else {
            return;
        };
        if node
            .child_by_field_name("type")
            .is_none_or(|t| self.text(t) != "type")
        {
            return;
        }
        let mut returns = Vec::new();
        let mut stack: Vec<Node> = node.child_by_field_name("body").into_iter().collect();
        while let Some(n) = stack.pop() {
            match n.kind() {
                "return_expression" => returns.push(n.named_child(0)),
                k if CONTAINERS.contains(&k) => {}
                _ => stack.extend(n.named_children(&mut n.walk())),
            }
        }
        let this = format!("{}()", f.name);
        let mut found = Vec::new();
        for r in returns {
            let shape = r.and_then(|v| match v.kind() {
                k if CONTAINERS.contains(&k) => Some(f.qualified.clone()),
                "call_expression" => call_shape(v, self.source),
                _ => peel_type(v, self.source),
            });
            match shape {
                // `return List(T, null);` in `List` itself.
                Some(s) if s == this => {}
                Some(s) => found.push(s),
                None => return,
            }
        }
        if let [one] = found.as_slice() {
            let entry = (f.start, one.clone());
            self.facts.zig_type_results.push(entry);
        }
    }

    /// What `name`, declared here, is called: `Tree.Node.name` in nested
    /// containers. A struct a function returns or declares is named by the
    /// function (`fn List(comptime T: type) type { return struct { fn
    /// append … }; }` declares `List.append`), any other anonymous one
    /// (an empty `name`) by what is around it.
    fn member_path(&self, name: &str) -> String {
        let around = match self.fn_stack.last() {
            Some(&f) if self.in_fn() => self.fns[f].qualified.as_str(),
            _ => self.containers.last().map_or("", |(p, _)| p.as_str()),
        };
        match (around, name) {
            ("", n) => n.to_string(),
            (a, "") => a.to_string(),
            (a, n) => format!("{a}.{n}"),
        }
    }

    /// Directly in a function body (not in a container nested in one).
    fn in_fn(&self) -> bool {
        self.fn_stack.last().is_some_and(|&f| {
            let fs = self.fns[f].start;
            self.containers.last().is_none_or(|(_, cs)| *cs < fs)
        })
    }

    /// The declaration's name and value (`const NAME[: T] = VALUE;`).
    fn name_and_value<'t>(&self, node: Node<'t>) -> Option<(String, Node<'t>)> {
        let mut c = node.walk();
        let named: Vec<Node> = node.named_children(&mut c).collect();
        let name = named.iter().find(|n| n.kind() == "identifier")?;
        let ty = node.child_by_field_name("type").map(|t| t.id());
        let value = named
            .iter()
            .rev()
            .find(|n| n.id() != name.id() && Some(n.id()) != ty)?;
        Some((self.text(*name).to_string(), *value))
    }

    /// `const T = struct { … }` and `const Self = @This();` outside any
    /// function: record the type's span and walk its body as a
    /// container. True when `node` was such a declaration (and walked).
    fn declare_type(&mut self, node: Node) -> bool {
        let in_fn = self.in_fn();
        let Some((name, value)) = self.name_and_value(node) else {
            return false;
        };
        let start = value.start_byte() as u32;
        if CONTAINERS.contains(&value.kind()) {
            let path = self.member_path(&name);
            self.facts.type_spans.push(cgg_core::TypeSpan {
                name: path.clone(),
                start_byte: start,
                end_byte: value.end_byte() as u32,
                ..Default::default()
            });
            self.containers.push((path, start));
            self.walk_children(value);
            self.containers.pop();
            return true;
        }
        // `pub const frame = Functions(@This()).frame;` in a container: a
        // declaration that may name a function, or a type a function
        // builds (`const C = Common(Self);`), WS14b.
        if !in_fn
            && let Some((_, cs)) = self.containers.last()
            && matches!(
                value.kind(),
                "field_expression" | "identifier" | "call_expression"
            )
        {
            let cs = *cs;
            let text = self.text(value).to_string();
            if let Some(t) = self
                .facts
                .type_spans
                .iter_mut()
                .rev()
                .find(|t| t.start_byte == cs)
            {
                t.decls.push((name.clone(), text));
            }
        }
        let is_this = value.kind() == "builtin_function"
            && value
                .children(&mut value.walk())
                .any(|c| c.kind() == "builtin_identifier" && self.text(c) == "@This");
        if is_this && !in_fn {
            let (key, path, span) = match self.containers.last() {
                Some((_, s)) => {
                    let of = self
                        .facts
                        .type_spans
                        .iter()
                        .rev()
                        .find(|t| t.start_byte == *s);
                    let path = match of {
                        Some(t) if !t.name.is_empty() => format!("{}.{name}", t.name),
                        _ => String::new(),
                    };
                    (*s, path, (*s, of.map_or(*s, |t| t.end_byte)))
                }
                None => (u32::MAX, name.clone(), (0, self.source.len() as u32)),
            };
            self.this_aliases.push((key, name));
            if !path.is_empty() {
                self.facts.type_spans.push(cgg_core::TypeSpan {
                    name: path,
                    start_byte: span.0,
                    end_byte: span.1,
                    ..Default::default()
                });
            }
            return true;
        }
        false
    }

    /// A local declaration in a function: its type when it is written
    /// (`const x: ?*T = …`, `T{ … }`) or is what a call of this file
    /// returns (`self.m() orelse return`, `try m()`), resolved once every
    /// function is known (`type_locals`).
    fn record_local(&mut self, node: Node) {
        let Some(&caller) = self.fn_stack.last() else {
            return;
        };
        let at = node.end_byte() as u32;
        let Some(var) = node
            .named_children(&mut node.walk())
            .find(|n| n.kind() == "identifier")
            .map(|n| self.text(n).to_string())
        else {
            return;
        };
        if let Some(t) = node.child_by_field_name("type").and_then(|t| {
            peel_type(t, self.source).or_else(|| call_shape(t, self.source))
        }) {
            self.pending.push(PendingLocal {
                var,
                at,
                caller,
                ty: PendingTy::Known(t),
            });
            return;
        }
        let Some((_, value)) = self.name_and_value(node) else {
            return;
        };
        let mut v = value;
        for _ in 0..4 {
            v = match v.kind() {
                "try_expression" | "null_coercion_expression" | "catch_expression" => {
                    match v.named_child(0) {
                        Some(c) => c,
                        None => return,
                    }
                }
                "binary_expression"
                    if v.child_by_field_name("operator")
                        .is_some_and(|o| o.kind() == "orelse") =>
                {
                    match v.child_by_field_name("left") {
                        Some(c) => c,
                        None => return,
                    }
                }
                _ => break,
            };
        }
        let ty = match v.kind() {
            "struct_initializer" => {
                match v.named_child(0).and_then(|t| {
                    peel_type(t, self.source).or_else(|| call_shape(t, self.source))
                }) {
                    Some(t) => PendingTy::Known(t),
                    None => return,
                }
            }
            "call_expression" => {
                let Some(f) = v.child_by_field_name("function") else {
                    return;
                };
                match f.kind() {
                    "identifier" => PendingTy::Call {
                        method: self.text(f).to_string(),
                        recv: None,
                        opaque: false,
                    },
                    "field_expression" => {
                        let (Some(obj), Some(m)) = (
                            f.child_by_field_name("object"),
                            f.child_by_field_name("member"),
                        ) else {
                            return;
                        };
                        // `Pool.init()`, `mod.Pool.init()`.
                        match peel_type(obj, self.source) {
                            Some(recv) => PendingTy::Call {
                                method: self.text(m).to_string(),
                                recv: Some(recv),
                                opaque: returns_its_argument(v, self.source),
                            },
                            // `List(u8).init()`.
                            None => match call_shape(v, self.source) {
                                Some(t) => PendingTy::Known(t),
                                None => return,
                            },
                        }
                    }
                    _ => return,
                }
            }
            _ => return,
        };
        self.pending.push(PendingLocal {
            var,
            at,
            caller,
            ty,
        });
    }

    /// The container `name` denotes from inside container `within` (its
    /// body start; `None` at file level): an enclosing container by name
    /// or path, or a `@This()` alias of one.
    fn container_named(&self, name: &str, within: Option<u32>) -> Option<u32> {
        if let Some((s, _)) = self
            .this_aliases
            .iter()
            .find(|(s, n)| n == name && (Some(*s) == within || *s == u32::MAX))
        {
            return Some(*s);
        }
        self.facts
            .type_spans
            .iter()
            .find(|t| {
                !t.name.is_empty()
                    && (t.name == name || t.name.rsplit('.').next() == Some(name))
            })
            .map(|t| t.start_byte)
            .filter(|_| {
                self.facts
                    .type_spans
                    .iter()
                    .filter(|t| {
                        !t.name.is_empty()
                            && (t.name == name || t.name.rsplit('.').next() == Some(name))
                    })
                    .count()
                    == 1
            })
    }

    /// A type as written in container `within`, made a path the resolver
    /// can follow from the file: a `@This()` alias is the container's
    /// path (or, at file level, the alias itself, which names the file).
    fn type_from(&self, ty: &str, within: Option<u32>) -> Option<String> {
        let alias = self
            .this_aliases
            .iter()
            .find(|(s, n)| n == ty && (Some(*s) == within || *s == u32::MAX));
        match alias {
            Some((u32::MAX, _)) => Some(ty.to_string()),
            Some((s, _)) => self
                .facts
                .type_spans
                .iter()
                .find(|t| t.start_byte == *s && !t.name.is_empty())
                .map(|t| t.name.clone()),
            None => Some(ty.to_string()),
        }
    }

    /// The type recorded last before `at` for the local `name` of `caller`.
    fn local_type(&self, name: &str, caller: usize, at: u32) -> Option<&str> {
        let start = self.fns.get(caller)?.start;
        self.facts
            .local_types
            .iter()
            .rev()
            .find(|t| t.var_name == name && start <= t.scope_byte && t.scope_byte < at)
            .map(|t| t.type_name.as_str())
    }

    /// A call shape whose first name may be a value: `t0.mul().sq()` with
    /// `t0: Fe` is `Fe.mul().sq()`. `None` for a value of unknown type.
    /// Zig lets no local shadow a declaration, so a name of the file's own
    /// is that declaration.
    fn shape_of_local(&self, shape: &str, caller: usize, at: u32) -> Option<String> {
        let end = shape.find(['.', '(']).unwrap_or(shape.len());
        let (head, rest) = shape.split_at(end);
        if rest.starts_with('(') {
            return Some(shape.to_string());
        }
        if let Some(t) = self.local_type(head, caller, at) {
            return Some(format!("{t}{rest}"));
        }
        let f = self.fns.get(caller)?;
        if let Some((_, t)) = f.first_param.as_ref().filter(|(n, _)| n == head) {
            let t = self.type_from(t, f.container)?;
            return Some(format!("{t}{rest}"));
        }
        let declared = self.facts.imports.iter().any(|i| i.alias == head)
            || self.container_named(head, f.container).is_some();
        declared.then(|| shape.to_string())
    }

    /// Type the pending locals: a written type as is; a call by what the
    /// one function of this file it reaches returns — `m()` a function of
    /// the caller's container or the file, `x.m()` a method of the
    /// caller's container when `x` is the caller's receiver parameter
    /// (typed as that container), `T.m()` a function of container `T`.
    fn type_locals(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for mut p in pending {
            // `t0.sq()` with `t0: Fe` is `Fe.sq()`.
            if let PendingTy::Call {
                method,
                recv: Some(r),
                opaque: false,
            } = &p.ty
                && let Some(t) = self.local_type(r, p.caller, p.at)
            {
                p.ty = if t.contains('(') {
                    PendingTy::Known(format!("{t}.{method}()"))
                } else {
                    PendingTy::Call {
                        method: method.clone(),
                        recv: Some(t.to_string()),
                        opaque: false,
                    }
                };
            }
            let ty = match p.ty {
                PendingTy::Known(t) if t.contains('(') => {
                    match self.shape_of_local(&t, p.caller, p.at) {
                        Some(t) => Some(t),
                        None => continue,
                    }
                }
                PendingTy::Known(t) => {
                    let within = self.fns.get(p.caller).and_then(|f| f.container);
                    self.type_from(&t, within)
                }
                PendingTy::Call { method, recv, .. } => {
                    let caller = p.caller;
                    let here = self.fns.get(caller).and_then(|f| f.container);
                    let target: Vec<Option<u32>> = match &recv {
                        None => vec![here, None],
                        Some(r) => {
                            let receiver_param =
                                self.fns.get(caller).and_then(|f| f.first_param.as_ref());
                            match receiver_param {
                                Some((pn, pt))
                                    if pn == r
                                        && here.is_some()
                                        && self.container_named(pt, here) == here =>
                                {
                                    vec![here]
                                }
                                _ => match self.container_named(r, here) {
                                    // The file's own `@This()` alias: its
                                    // file-level functions.
                                    Some(u32::MAX) => vec![None],
                                    Some(c) => vec![Some(c)],
                                    // Not this file's (`IO.init()` with
                                    // `IO` imported): typed as the call,
                                    // whose declared return type the
                                    // resolver follows.
                                    None => {
                                        self.facts.local_types.push(
                                            cgg_core::LocalType {
                                                var_name: p.var,
                                                type_name: format!("{r}.{method}()"),
                                                scope_byte: p.at,
                                                type_module: String::new(),
                                            },
                                        );
                                        continue;
                                    }
                                },
                            }
                        }
                    };
                    let mut found = None;
                    for c in target {
                        let cands: Vec<&ZigFn> = self
                            .fns
                            .iter()
                            .filter(|f| f.name == method && f.container == c)
                            .collect();
                        if let [one] = cands.as_slice() {
                            found = one
                                .ret
                                .as_deref()
                                .and_then(|t| self.type_from(t, one.container));
                        }
                        if !cands.is_empty() {
                            break;
                        }
                    }
                    found
                }
            };
            if let Some(ty) = ty {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name: p.var,
                    type_name: ty,
                    scope_byte: p.at,
                    type_module: String::new(),
                });
            }
        }
    }

    /// `local`: a declaration in a function, recorded only when it names
    /// a member of an imported file.
    fn record_alias(&mut self, node: Node, local: bool) {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        let Some(name) = children.iter().find(|n| n.kind() == "identifier") else {
            return;
        };
        // `const Bytes = List(u8);`, `const pool = Pool.init();`: what the
        // call builds. In a function only a type; a value is a local.
        if let Some(shape) = children
            .last()
            .filter(|v| v.kind() == "call_expression")
            .and_then(|v| call_shape(*v, self.source))
        {
            let alias = self.text(*name).to_string();
            if !local || alias.starts_with(|c: char| c.is_ascii_uppercase()) {
                self.facts.imports.push(ImportRecord {
                    scope: if local {
                        super::import_scope(node, &["block"])
                    } else {
                        None
                    },
                    kind: "zig-instance".into(),
                    path: shape,
                    alias,
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                });
            }
            return;
        }
        let Some(value) = children.iter().find(|n| n.kind() == "field_expression") else {
            return;
        };
        let path = self.text(*value).trim();
        // `const checksum = @import("vsr/checksum.zig").checksum;`: a
        // member of an imported file, recorded as `<file>#<members>`.
        if let Some((spec, members)) = import_member(path) {
            self.facts.imports.push(ImportRecord {
                scope: if local {
                    super::import_scope(node, &["block"])
                } else {
                    None
                },
                kind: "import-member".into(),
                path: format!("{spec}#{members}"),
                alias: self.text(*name).to_string(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
            return;
        }
        if local {
            return;
        }
        let plain = path.split('.').count() >= 2
            && path.split('.').all(|seg| {
                !seg.is_empty() && seg.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
            });
        if !plain {
            return;
        }
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "alias".into(),
            path: path.to_string(),
            alias: self.text(*name).to_string(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_zig::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        ZigPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.zig"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_with_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_zig::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        ZigPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.zig"),
            &tree,
            src.as_bytes(),
        )
    }

    fn values(f: &FileFacts) -> Vec<(&str, &str)> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect()
    }

    /// WS26: function names passed, stored, returned, address-taken and in
    /// (comptime vtable) initializers are values; a member through a
    /// variable is a field read.
    #[test]
    fn function_values_are_value_references() {
        let f = extract_with_refs(
            "const std = @import(\"std\");\n\
             const mod = @import(\"mod.zig\");\n\
             const Self = @This();\n\
             pub const vt = VTable{ .alloc = alloc, .free = mod.free };\n\
             fn run(xs: []u8, x: anytype) void {\n\
             \x20   std.sort.block(u8, xs, {}, lessThan);\n\
             \x20   var g = &Self.worker;\n\
             \x20   g = other;\n\
             \x20   const v = .{ .vtable = &.{ .alloc = alloc2 } };\n\
             \x20   x.cb = x.field;\n\
             \x20   return done;\n\
             }\n",
        );
        assert_eq!(
            values(&f),
            vec![
                ("alloc", ""),
                ("free", "mod"),
                ("xs", ""),
                ("lessThan", ""),
                ("worker", "Self"),
                ("other", ""),
                ("alloc2", ""),
                ("done", ""),
            ]
        );
        assert!(values(&extract("fn f() void { g(h); }\n")).is_empty());
        // A member through a local (`t.rows`) is a field read and not
        // recorded; through a container-level const or an import it is
        // recorded and bound only by the module or container lookup.
        let f = extract_with_refs(
            "const std = @import(\"std\");\n\
             const build_config = @import(\"build_config.zig\");\n\
             const helpers = struct { fn h() void {} };\n\
             const version = \"1\";\n\
             fn run(t: T) void {\n\
             \x20   g(build_config.version_string.ptr, t.rows, version.len, Action);\n\
             \x20   g(&helpers.h, std.debug.print, build_config.Type.make);\n\
             }\n",
        );
        assert_eq!(
            values(&f),
            vec![
                // Recorded through the import; the resolver binds it only
                // to a function `ptr` the imported file declares.
                ("ptr", "build_config.version_string"),
                // Through a container-level const: recorded, and bound only
                // if that container declares a function `len`.
                ("len", "version"),
                // A capitalized bare name: kept by the prune only when the
                // file defines a function of that name.
                ("Action", ""),
                ("h", "helpers"),
                ("print", "std.debug"),
                ("make", "build_config.Type"),
            ]
        );
    }

    #[test]
    fn functions_extracted() {
        let f = extract(
            "fn add(a: i32, b: i32) i32 { return a + b; }\npub fn main() !void {}\n",
        );
        assert!(f.definitions.iter().any(|d| d.simple_name == "add"));
        assert!(f.definitions.iter().any(|d| d.simple_name == "main"));
    }

    /// FINDINGS R13: `const addRunArtifact = link.addRunArtifact;` is a
    /// file-local alias of another file's function; a value that is not
    /// a plain path is not one.
    #[test]
    fn a_member_alias_is_recorded() {
        let f = extract(
            "const link = @import(\"link.zig\");\n\
             const addRunArtifact = link.addRunArtifact;\n\
             const n = link.items[0];\n",
        );
        let aliases: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "alias")
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(aliases, vec![("link.addRunArtifact", "addRunArtifact")]);
    }

    #[test]
    fn calls_and_imports() {
        let f = extract(
            "const std = @import(\"std\");\nfn f() void { std.debug.print(\"hi\", .{}); add(1,2); }\n",
        );
        assert!(f.imports.iter().any(|i| i.path == "std"));
        assert!(f.references.iter().any(|r| r.name == "add"));
    }

    /// WS14: an import carries the name it is bound to, and a build
    /// script's `addModule` names a module's root file.
    #[test]
    fn import_names_and_build_modules() {
        let f = extract("const posix = @import(\"os/posix.zig\");\n");
        assert!(f.imports.iter().any(|i| i.kind == "import"
            && i.path == "os/posix.zig"
            && i.alias == "posix"));
        let src = "pub fn build(b: *std.Build) void {\n    _ = b.addModule(\"xev\", .{\n        \
                   .root_source_file = b.path(\"src/main.zig\"),\n    });\n}\n";
        let f = extract("pub const checksum = @import(\"vsr/checksum.zig\").checksum;\n");
        assert!(f.imports.iter().any(|i| i.kind == "import-member"
            && i.path == "vsr/checksum.zig#checksum"
            && i.alias == "checksum"));
        let mods = super::super::manifest::zig_build_modules(src.as_bytes());
        assert_eq!(mods.len(), 1);
        assert_eq!(
            (mods[0].alias.as_str(), mods[0].path.as_str()),
            ("xev", "src/main.zig")
        );
    }

    /// WS14b: a local's type is what is written, a struct literal's type,
    /// or what a call of this file returns (`self.m() orelse return`,
    /// `try m()`, `T.init()` through `@This()`), optionals and pointers
    /// peeled. A call this file cannot see the target of is the call.
    #[test]
    fn locals_are_typed_from_returns_and_annotations() {
        let src = "const Surface = @import(\"surface.zig\").Surface;\n\
                   const Pool = @This();\n\
                   pub fn init() Pool { return .{}; }\n\
                   pub const Tree = struct {\n\
                   \x20   const Self = @This();\n\
                   \x20   fn active(self: *Self) ?*Surface { return null; }\n\
                   \x20   fn me(self: *Tree) Self { return self.*; }\n\
                   \x20   fn f(self: *Tree) !void {\n\
                   \x20       const a = self.active() orelse return;\n\
                   \x20       const b = try self.me();\n\
                   \x20       var c: ?*const Surface = null;\n\
                   \x20       const d = Surface{ .id = 1 };\n\
                   \x20       const e = other.thing();\n\
                   \x20       const p = Pool.init();\n\
                   \x20   }\n\
                   };\n";
        let f = extract(src);
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.clone())
        };
        assert_eq!(ty("a").as_deref(), Some("Surface"), "{:?}", f.local_types);
        assert_eq!(ty("b").as_deref(), Some("Tree"), "{:?}", f.local_types);
        assert_eq!(ty("c").as_deref(), Some("Surface"));
        assert_eq!(ty("d").as_deref(), Some("Surface"));
        // Another file's function: typed as the call, whose declared
        // return type the resolver follows.
        assert_eq!(ty("e").as_deref(), Some("other.thing()"));
        assert_eq!(ty("p").as_deref(), Some("Pool"));
        let names: Vec<&str> = f.type_spans.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Pool", "Tree", "Tree.Self"],
            "{:?}",
            f.type_spans
        );
    }

    /// Container members are named by their container's path: nested ones,
    /// the struct a type function returns and one declared in a function
    /// by what is around them. File-level functions stay bare.
    #[test]
    fn members_are_named_by_their_container() {
        let f = extract(
            "fn top() void {}\n\
             const Tree = struct {\n\
             \x20   fn grow() void {}\n\
             \x20   const Node = union(enum) { fn free() void {} };\n\
             \x20   x: struct { fn anon() void {} },\n\
             };\n\
             fn List(comptime T: type) type {\n\
             \x20   return struct {\n\
             \x20       const Self = @This();\n\
             \x20       fn append(self: *Self, v: T) void {}\n\
             \x20       const Iter = struct { fn next() void {} };\n\
             \x20   };\n\
             }\n\
             fn run() void { const S = struct { fn cb() void {} }; S.cb(); }\n\
             test { const H = struct { fn hit() void {} }; H.hit(); }\n",
        );
        let defs: Vec<(&str, bool)> = f
            .definitions
            .iter()
            .map(|d| {
                (
                    d.qualified_name.as_str(),
                    d.variant == DefVariant::InherentMethod,
                )
            })
            .collect();
        assert_eq!(
            defs,
            vec![
                ("top", false),
                ("Tree.grow", true),
                ("Tree.Node.free", true),
                ("Tree.anon", true),
                ("List", false),
                ("List.append", true),
                ("List.Iter.next", true),
                ("run", false),
                ("run.S.cb", true),
                ("H.hit", true),
            ]
        );
    }
}
