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
            env: Vec::new(),
            declares: false,
            in_struct: true,
            expected: std::collections::HashMap::new(),
            literal_heads: Vec::new(),
        };
        if ctx.reference_sites {
            let mut names = std::collections::HashSet::new();
            declared_names(tree.root_node(), source, &mut names);
            w.decl_names = names;
        }
        w.walk(tree.root_node());
        w.type_locals();
        w.settle_literal_heads();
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
    /// The parameters, locals and captures in scope, innermost last, each
    /// with its type expression (`cgg_core::ZigSite`); `None` when that is
    /// not known.
    env: Vec<(String, Option<String>)>,
    /// The next node walked is a direct child of a container or the file.
    declares: bool,
    /// The container whose members are walked is a `struct` or the file.
    in_struct: bool,
    /// Decl literals (`.init(1)`) by node id, with the type their place
    /// gives them.
    expected: std::collections::HashMap<usize, String>,
    /// The `zig_sites` whose receiver starts at a declaration: read once
    /// every declaration of the file is known.
    literal_heads: Vec<usize>,
}

/// A call's receiver as a type expression: read off what is in scope, or
/// starting at a declaration of the file.
enum Recv {
    Read(String),
    Declared(String),
}

/// What an expression starts at.
#[derive(Clone, Copy, PartialEq)]
enum Head {
    Local,
    Declared,
    Other,
}

/// The pointer, optional and slice types that sit before a path: the
/// grammar reads `*mod.T` as the member `T` of `*mod`.
const TYPE_PREFIXES: &[&str] =
    &["nullable_type", "pointer_type", "slice_type", "array_type"];

/// The function of the grammar's `(*List)(u8)`, written `*List(u8)`.
fn unprefixed(mut n: Node) -> Node {
    while TYPE_PREFIXES.contains(&n.kind())
        && let Some(last) = n
            .named_child_count()
            .checked_sub(1)
            .and_then(|i| n.named_child(i as u32))
    {
        n = last;
    }
    n
}

/// `mod.T` of the grammar's `(*mod).T`, for a plain path.
fn plain_path(n: Node, src: &[u8]) -> Option<String> {
    let plain =
        |t: &str| !t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_');
    match n.kind() {
        "identifier" => {
            let t = n.utf8_text(src).ok()?;
            plain(t).then(|| t.to_string())
        }
        "field_expression" => {
            let o = unprefixed(n.child_by_field_name("object")?);
            let m = n.child_by_field_name("member")?.utf8_text(src).ok()?;
            let o = plain_path(o, src)?;
            plain(m).then(|| format!("{o}.{m}"))
        }
        _ => None,
    }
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
    /// The same as a type expression.
    returns: Option<String>,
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
    /// Not one this pass reads.
    Unknown,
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
            "identifier" | "field_expression" => return plain_path(n, src),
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

fn children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    n.children(&mut n.walk()).collect()
}

fn is_orelse(n: Node) -> bool {
    n.child_by_field_name("operator")
        .is_some_and(|o| o.kind() == "orelse")
}

/// `const x = …`, `var x: T = …`: the grammar reads an assignment (`x =
/// …;`) as a declaration without either word.
fn is_declaration(n: Node) -> bool {
    n.children(&mut n.walk())
        .any(|c| matches!(c.kind(), "const" | "var"))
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
                let f = unprefixed(n.child_by_field_name("function")?);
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

    /// Walk `node`, dropping the locals it declared once it ends (a
    /// declaration's and a capture's belong to what is around it).
    fn walk(&mut self, node: Node) {
        if node.child_count() == 0 {
            self.declares = false;
            return;
        }
        let depth = self.env.len();
        self.visit(node);
        if !matches!(
            node.kind(),
            "variable_declaration" | "comptime_statement" | "payload"
        ) {
            self.env.truncate(depth);
        }
    }

    fn visit(&mut self, node: Node) {
        let declares = std::mem::take(&mut self.declares);
        match node.kind() {
            "source_file" => {
                self.walk_members(node);
                return;
            }
            "using_namespace_declaration" if declares => {
                // What the container gains is not read.
                self.declare_value("usingnamespace".to_string(), String::new(), false);
            }
            "container_field" if declares => {
                self.declare_field(node);
            }
            "if_statement" | "if_expression" | "while_statement" | "while_expression"
            | "for_statement" | "for_expression" | "catch_expression" => {
                self.walk_captures(node, None);
                return;
            }
            "switch_expression" => {
                let on = node.named_child(0).and_then(|n| self.expr(n));
                for ch in children(node) {
                    if ch.kind() == "switch_case" {
                        let depth = self.env.len();
                        self.walk_captures(ch, on.as_deref());
                        self.env.truncate(depth);
                    } else {
                        self.walk(ch);
                    }
                }
                return;
            }
            // `else |err|`, `errdefer |err|`: an error.
            "payload" => {
                self.capture(node, &[]);
                return;
            }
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
                        returns: None,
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
                    self.bind_params(node);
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
                    kind: self.picked_member(node),
                    ..Default::default()
                });
                self.containers.push((path, node.start_byte() as u32));
                self.walk_members(node);
                self.containers.pop();
                return;
            }
            // `const addRunArtifact = link.addRunArtifact;` at file level:
            // the name is that declaration of the aliased container, which
            // the resolver follows (`const link = @import("link.zig")`).
            "variable_declaration" => {
                if declares {
                    self.declare_variable(node);
                }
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
                self.expect_declared(node);
                if self.declare_type(node) {
                    return;
                }
                if !is_declaration(node) {
                    // `x = f();` declares nothing.
                    self.walk_children(node);
                    return;
                }
                if self.in_fn() {
                    // `const IO = @import("io.zig").IO;` in a function: an
                    // alias the resolver follows like a file-level one.
                    self.record_alias(node, true);
                    let before = self.pending.len();
                    self.record_local(node);
                    if self.pending.len() == before
                        && let Some((name, _)) = self.name_and_value(node)
                    {
                        self.unknown_local(&name, node.end_byte() as u32);
                    }
                }
                self.walk_children(node);
                if !declares {
                    self.bind_local(node);
                }
                return;
            }
            "call_expression" => {
                let func = node
                    .child_by_field_name("function")
                    .map(unprefixed)
                    .map(|n| {
                        plain_path(n, self.source)
                            .unwrap_or_else(|| self.text(n).to_string())
                    })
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
                    let zig = self.receiver(node);
                    self.site(node, &name, &recv, zig);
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
            "return_expression" => {
                if let Some(v) = node.named_child(0) {
                    if self.reference_sites {
                        self.value(v);
                    }
                    if let Some(t) = self
                        .fn_stack
                        .last()
                        .filter(|_| self.in_fn())
                        .and_then(|&f| self.fns[f].returns.clone())
                    {
                        self.expect(v, &t);
                    }
                }
            }
            "struct_initializer" => {
                if let (Some(t), Some(list)) = (node.named_child(0), node.named_child(1))
                    && let Some(t) = self.type_expr(t)
                {
                    self.expect_fields(list, &t);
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
                    return;
                }
                self.builtin(node, &bi);
                // `@TypeOf(f())` runs nothing.
                if bi == "@TypeOf" {
                    return;
                }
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
                // `struct { fn less(…) … }.less`: its own, in scope inside it.
                if CONTAINERS.contains(&obj.kind()) {
                    if let Some(inside) = obj.child(0) {
                        let name = self.text(m).to_string();
                        let own = Recv::Read(format!("@at:{}", obj.start_byte()));
                        self.site(inside, &name, "", Some(own));
                        self.push_value(inside, name, String::new());
                    }
                    return;
                }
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

    /// `f` of `struct { fn f() … }.f`, empty for any other container.
    fn picked_member(&self, container: Node) -> String {
        let mut inner = container;
        while let Some(up) = inner.parent() {
            match up.kind() {
                "parenthesized_expression" => inner = up,
                "field_expression" => {
                    return up
                        .named_children(&mut up.walk())
                        .last()
                        .filter(|n| n.id() != inner.id() && n.kind() == "identifier")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                }
                _ => break,
            }
        }
        String::new()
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
            self.walk_members(value);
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
            .filter(|t| !t.is_empty())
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
                PendingTy::Unknown => None,
                PendingTy::Known(t) if t.contains('(') => {
                    self.shape_of_local(&t, p.caller, p.at)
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
            // An empty type: the name is bound here, to what is not known.
            self.facts.local_types.push(cgg_core::LocalType {
                var_name: p.var,
                type_name: ty.unwrap_or_default(),
                scope_byte: p.at,
                type_module: String::new(),
            });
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

    /// Walk the members of a container or of the file.
    fn walk_members(&mut self, node: Node) {
        let outer = self.in_struct;
        let this = matches!(node.kind(), "struct_declaration" | "source_file");
        for ch in children(node) {
            self.declares = true;
            self.in_struct = this;
            self.walk(ch);
        }
        self.declares = false;
        self.in_struct = outer;
    }

    /// Walk a statement whose captures (`|x|`) are bound to what it tests,
    /// iterates or, for a `switch` case, switches `on`.
    fn walk_captures(&mut self, node: Node, on: Option<&str>) {
        for ch in children(node) {
            if ch.kind() != "payload" {
                self.walk(ch);
                continue;
            }
            let types: Vec<Option<String>> = match node.kind() {
                "if_statement" | "if_expression" | "while_statement"
                | "while_expression" => vec![
                    node.child_by_field_name("condition")
                        .and_then(|c| self.expr(c)),
                ],
                "for_statement" | "for_expression" => node
                    .named_children(&mut node.walk())
                    .take_while(|c| c.kind() != "payload")
                    .map(|c| self.expr(c))
                    .collect(),
                "switch_case" => vec![self.case_type(node, on)],
                _ => Vec::new(),
            };
            self.capture(ch, &types);
        }
    }

    /// What a `switch` case captures: the field its label names, or the
    /// value itself after `else`. `inline` cases of several labels give one
    /// type each.
    fn case_type(&self, case: Node, on: Option<&str>) -> Option<String> {
        let on = on?;
        let inline = case
            .children(&mut case.walk())
            .any(|c| c.kind() == "inline" || self.text(c) == "inline");
        let labels: Vec<Node> = case
            .named_children(&mut case.walk())
            .take_while(|c| c.kind() != "payload")
            .collect();
        match labels.as_slice() {
            [] if !inline => Some(on.to_string()),
            [one, rest @ ..] if rest.is_empty() || !inline => {
                if one.kind() != "field_expression"
                    || one.child_by_field_name("object").is_some()
                {
                    return None;
                }
                let m = self.text(one.child_by_field_name("member")?);
                Some(format!("{on}.{m}"))
            }
            _ => None,
        }
    }

    /// Bind the names of a payload to `types`, in order.
    fn capture(&mut self, payload: Node, types: &[Option<String>]) {
        let names: Vec<Node> = payload
            .named_children(&mut payload.walk())
            .filter(|n| n.kind() == "identifier")
            .collect();
        for (i, n) in names.into_iter().enumerate() {
            let name = self.text(n).to_string();
            self.unknown_local(&name, payload.end_byte() as u32);
            self.env.push((name, types.get(i).cloned().flatten()));
        }
    }

    /// Record that `name` is bound at `at` to a value `local_types` holds no
    /// type of, so that a same-named local of another block is not read.
    fn unknown_local(&mut self, name: &str, at: u32) {
        if let Some(&caller) = self.fn_stack.last().filter(|_| self.in_fn())
            && name != "_"
        {
            self.pending.push(PendingLocal {
                var: name.to_string(),
                at,
                caller,
                ty: PendingTy::Unknown,
            });
        }
    }

    /// Bind a function's parameters, and note what it returns.
    fn bind_params(&mut self, node: Node) {
        let outer = self.env.len();
        let params: Vec<Node> = node
            .children(&mut node.walk())
            .filter(|c| c.kind() == "parameters")
            .flat_map(|ps| {
                ps.named_children(&mut ps.walk())
                    .filter(|p| p.kind() == "parameter")
                    .collect::<Vec<_>>()
            })
            .collect();
        for p in &params {
            let name = p
                .child_by_field_name("name")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            let ty = p.child_by_field_name("type").and_then(|t| {
                // `self: anytype`: an instance of the container around it.
                if name == "self" && self.text(t) == "anytype" {
                    Some("@This!".to_string())
                } else {
                    self.type_expr(t)
                }
            });
            self.env.push((name, ty));
        }
        let Some(t) = node.child_by_field_name("type") else {
            return;
        };
        let returns = self.type_expr(t);
        if returns.is_none()
            && let Some(head) = peel_type(t, self.source)
            && let Some(at) = self.env.iter().rposition(|(n, _)| *n == head)
        {
            let own = at
                .checked_sub(outer)
                .map(|i| (i as u32, params.len() as u32));
            self.facts
                .zig_param_returns
                .push((node.start_byte() as u32, own));
        }
        if let Some(&f) = self.fn_stack.last() {
            self.fns[f].returns = returns;
        }
    }

    /// `const x: T = …`, `const x = a.b;` in a function, test or block.
    fn bind_local(&mut self, node: Node) {
        let ty = node.child_by_field_name("type");
        let names: Vec<Node> = node
            .named_children(&mut node.walk())
            .filter(|n| n.kind() == "identifier" && Some(n.id()) != ty.map(|t| t.id()))
            .collect();
        let Some(first) = names.first() else {
            return;
        };
        let at = node.end_byte() as u32;
        if self.bind_destructured(node, at) {
            return;
        }
        let name = self.text(*first).to_string();
        let value = self.name_and_value(node).map(|(_, v)| v);
        if let Some(v) = value
            && ty.is_none()
            && self.imports_or_declares(v)
        {
            return;
        }
        let bound = match ty {
            Some(t) => self.type_expr(t),
            None => value.and_then(|v| self.expr(v)),
        };
        self.env.push((name, bound));
    }

    /// `const a, var b: *T = pair();`: each is of its own type, if written.
    fn bind_destructured(&mut self, node: Node, at: u32) -> bool {
        let parts = children(node);
        let end = parts.iter().position(|c| c.kind() == "=");
        let parts = &parts[..end.unwrap_or(parts.len())];
        if !parts.iter().any(|c| c.kind() == ",") {
            return false;
        }
        for part in parts.split(|c| c.kind() == ",") {
            let declared =
                matches!(part.first().map(|c| c.kind()), Some("const" | "var"));
            let Some(name) = part.get(1).filter(|n| declared && n.kind() == "identifier")
            else {
                continue;
            };
            let name = self.text(*name).to_string();
            let ty = part
                .iter()
                .position(|c| c.kind() == ":")
                .and_then(|i| part.get(i + 1))
                .and_then(|t| self.type_expr(*t));
            self.unknown_local(&name, at);
            self.env.push((name, ty));
        }
        true
    }

    /// `@import("x").Y`, `struct { … }`, `@This()`: a name the resolver
    /// follows, in scope in its block.
    fn imports_or_declares(&self, mut v: Node) -> bool {
        while v.kind() == "field_expression" {
            match v.child_by_field_name("object") {
                Some(o) => v = o,
                None => return false,
            }
        }
        CONTAINERS.contains(&v.kind())
            || v.kind() == "builtin_function"
                && v.children(&mut v.walk()).any(|c| {
                    c.kind() == "builtin_identifier"
                        && matches!(self.text(c), "@import" | "@This")
                })
    }

    fn declare_value(&mut self, name: String, expr: String, field: bool) {
        self.facts.zig_values.push(cgg_core::ZigValue {
            container: self.containers.last().map_or(u32::MAX, |(_, s)| *s),
            name,
            field,
            expr,
        });
    }

    /// A field of a container: its type, or, for one without (an enum's
    /// value, a union's empty field), the container itself.
    fn declare_field(&mut self, node: Node) {
        let Some(name) = node
            .child_by_field_name("name")
            .map(|n| self.text(n).to_string())
            .filter(|n| !n.is_empty())
        else {
            return;
        };
        let expr = match node.child_by_field_name("type") {
            Some(t) => {
                let expr = self.type_expr(t);
                if let (Some(e), Some(v)) =
                    (&expr, node.named_child(node.named_child_count() as u32 - 1))
                    && v.id() != t.id()
                {
                    self.expect(v, e);
                }
                expr.unwrap_or_default()
            }
            // `struct { u8, Key }`: a tuple's, which has no name.
            None if self.in_struct => return,
            None => "@This!".to_string(),
        };
        self.declare_value(name, expr, true);
    }

    /// `var log: Log = .{};`, `pub const default = Config{};` in a container
    /// or the file. What names a module or a type otherwise is recorded as
    /// an import (`record_alias`) or by its span.
    fn declare_variable(&mut self, node: Node) {
        let Some(name) = node
            .named_child(0)
            .filter(|n| n.kind() == "identifier")
            .map(|n| self.text(n).to_string())
        else {
            return;
        };
        let value = self.name_and_value(node).map(|(_, v)| v);
        let expr = match (node.child_by_field_name("type"), value) {
            // `= undefined`, `= null` give no value of their own.
            (Some(t), _) => self.type_expr(t),
            (None, Some(v)) if self.imports_or_declares(v) => return,
            (None, v) => v.and_then(|v| self.expr(v)),
        };
        self.declare_value(name, expr.unwrap_or_default(), false);
    }

    /// `const x: T = .init(1)`: the type the value's place gives it.
    fn expect_declared(&mut self, node: Node) {
        let of = match node.child_by_field_name("type") {
            Some(t) => self.type_expr(t),
            // `x.y = .init(1);`
            None if !is_declaration(node) => {
                node.named_child(0).and_then(|l| self.expr(l))
            }
            None => None,
        };
        let last = node
            .named_child_count()
            .checked_sub(1)
            .and_then(|i| node.named_child(i as u32));
        if let (Some(t), Some(v)) = (of, last) {
            self.expect(v, &t);
        }
    }

    /// The value `v` is of type `ty`: note it for the decl literals `v` is
    /// or holds.
    fn expect(&mut self, v: Node, ty: &str) {
        match v.kind() {
            "call_expression" => {
                if v.child_by_field_name("function").is_some_and(|f| {
                    f.kind() == "field_expression"
                        && f.child_by_field_name("object").is_none()
                }) {
                    self.expected.insert(v.id(), ty.to_string());
                }
            }
            "try_expression" | "parenthesized_expression" | "unary_expression" => {
                if let Some(c) = v.named_child(0) {
                    self.expect(c, ty);
                }
            }
            "catch_expression" | "binary_expression"
                if v.kind() == "catch_expression" || is_orelse(v) =>
            {
                for c in [
                    v.named_child(0),
                    v.named_child(v.named_child_count() as u32 - 1),
                ]
                .into_iter()
                .flatten()
                {
                    self.expect(c, ty);
                }
            }
            "if_expression" => {
                let cond = v.child_by_field_name("condition").map(|c| c.id());
                let arms: Vec<Node> = v
                    .named_children(&mut v.walk())
                    .filter(|c| Some(c.id()) != cond)
                    .collect();
                for c in arms {
                    self.expect(c, ty);
                }
            }
            "switch_expression" => {
                let cases: Vec<Node> = v
                    .named_children(&mut v.walk())
                    .filter(|c| c.kind() == "switch_case")
                    .filter_map(|c| {
                        c.named_child(c.named_child_count().checked_sub(1)? as u32)
                    })
                    .collect();
                for c in cases {
                    self.expect(c, ty);
                }
            }
            "anonymous_struct_initializer" => {
                if let Some(list) = v.named_child(0) {
                    self.expect_fields(list, ty);
                }
            }
            _ => {}
        }
    }

    /// `.{ .a = .init(1) }` of type `ty`: `.init` is one of `ty.a`'s, and in
    /// an array's `.{ .init(1) }` one of `ty`'s.
    fn expect_fields(&mut self, list: Node, ty: &str) {
        let fields: Vec<Node> = list.named_children(&mut list.walk()).collect();
        for f in fields {
            if f.kind() != "assignment_expression" {
                // `.{ .{ a, .init(1) } }`: a list of tuples, or of arrays.
                let list = (f.kind() == "anonymous_struct_initializer")
                    .then(|| f.named_child(0))
                    .flatten();
                let mixed = list.is_some_and(|l| {
                    l.named_children(&mut l.walk())
                        .any(|c| !matches!(c.kind(), "assignment_expression" | "comment"))
                });
                if !mixed {
                    self.expect(f, ty);
                }
                continue;
            }
            if let Some(l) = f.child_by_field_name("left")
                && l.child_by_field_name("object").is_none()
                && let Some(m) = l.child_by_field_name("member")
                && let Some(v) = f.child_by_field_name("right")
            {
                let field = format!("{ty}.{}", self.text(m));
                self.expect(v, &field);
            }
        }
    }

    /// The arguments of a builtin: `@call(mode, f, args)` calls `f`,
    /// `@export(&f, …)` and a cast take it as a value, and `@as(T, .init())`
    /// types its operand.
    fn builtin(&mut self, node: Node, name: &str) {
        let args: Vec<Node> = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "arguments")
            .map(|a| a.named_children(&mut a.walk()).collect())
            .unwrap_or_default();
        match (name, args.as_slice()) {
            ("@call", [_, f, ..]) => {
                let local = f.kind() == "identifier"
                    && self.env.iter().any(|(n, _)| n == self.text(*f));
                if let Some(path) = plain_path(*f, self.source).filter(|_| !local) {
                    let (recv, name) = path.rsplit_once('.').unwrap_or(("", &path));
                    let zig = f
                        .child_by_field_name("object")
                        .and_then(|o| self.receiver_of(o));
                    self.site(node, name, recv, zig);
                    self.facts.references.push(RefRecord {
                        name: name.to_string(),
                        receiver_hint: recv.to_string(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                }
            }
            ("@as", [t, v]) => {
                if let Some(t) = self.type_expr(*t) {
                    self.expect(*v, &t);
                }
                if self.reference_sites {
                    self.value(*v);
                }
            }
            ("@TypeOf", _) => {}
            _ if self.reference_sites => {
                for a in args {
                    self.value(a);
                }
            }
            _ => {}
        }
    }

    fn site(&mut self, call: Node, name: &str, written: &str, recv: Option<Recv>) {
        let Some(recv) = recv else {
            return;
        };
        let (recv, declared) = match recv {
            Recv::Read(r) => (r, false),
            Recv::Declared(r) => (r, true),
        };
        if declared {
            self.literal_heads.push(self.facts.zig_sites.len());
        }
        self.facts.zig_sites.push(cgg_core::ZigSite {
            site_byte: call.start_byte() as u32,
            name: name.to_string(),
            written: written.len() as u32,
            recv,
        });
    }

    /// The receiver of a call, as [`cgg_core::ZigSite`] writes it.
    fn receiver(&mut self, call: Node) -> Option<Recv> {
        if let Some(t) = self.expected.remove(&call.id()) {
            return Some(Recv::Read(t));
        }
        let f = unprefixed(call.child_by_field_name("function")?);
        if f.kind() != "field_expression" {
            return None;
        }
        self.receiver_of(f.child_by_field_name("object")?)
    }

    fn receiver_of(&self, obj: Node) -> Option<Recv> {
        let expr = self.expr(obj);
        match self.head_of(obj) {
            Head::Local => Some(Recv::Read(expr.unwrap_or_default())),
            Head::Declared => expr.map(Recv::Declared),
            Head::Other => expr.map(Recv::Read),
        }
    }

    /// A receiver headed by a declaration (`log.info()`, `Color.red.name()`,
    /// `App.create().run()`): recorded unless it is a plain module or type
    /// path, which the resolver follows as written.
    fn settle_literal_heads(&mut self) {
        let values: std::collections::HashSet<&str> = self
            .facts
            .zig_values
            .iter()
            .filter(|v| !v.field)
            .map(|v| v.name.as_str())
            .collect();
        let outside: std::collections::HashSet<&str> = self
            .facts
            .imports
            .iter()
            .filter(|i| {
                i.kind == "import" && matches!(i.path.as_str(), "std" | "builtin")
            })
            .map(|i| i.alias.as_str())
            .collect();
        let mut declared = std::mem::take(&mut self.literal_heads)
            .into_iter()
            .peekable();
        let mut i = 0;
        self.facts.zig_sites.retain(|z| {
            let read = declared.next_if_eq(&i).is_none();
            i += 1;
            let head = z.recv.split(['.', '(', '!']).next().unwrap_or("");
            read || values.contains(head)
                || z.recv.contains(['.', '(']) && !outside.contains(head)
        });
        self.facts.zig_sites.sort_by_key(|z| z.site_byte);
    }

    fn head_of(&self, mut n: Node) -> Head {
        loop {
            let next = match n.kind() {
                "identifier" => {
                    let t = self.text(n);
                    return if self.env.iter().any(|(e, _)| e == t) {
                        Head::Local
                    } else {
                        Head::Declared
                    };
                }
                "field_expression" | "index_expression" => {
                    n.child_by_field_name("object")
                }
                "call_expression" => n.child_by_field_name("function"),
                "unary_expression" => n.child_by_field_name("argument"),
                "binary_expression" => n.child_by_field_name("left"),
                "parenthesized_expression"
                | "null_coercion_expression"
                | "dereference_expression"
                | "try_expression"
                | "catch_expression"
                | "await_expression" => n.named_child(0),
                _ => return Head::Other,
            };
            match next {
                Some(c) => n = c,
                None => return Head::Other,
            }
        }
    }

    /// The type a type annotation names, as an expression of an instance.
    fn type_expr(&self, mut t: Node) -> Option<String> {
        for _ in 0..12 {
            match t.kind() {
                k if TYPE_PREFIXES.contains(&k) => {
                    t = t.named_child(t.named_child_count().checked_sub(1)? as u32)?;
                }
                "error_union_type" => t = t.child_by_field_name("ok")?,
                "parenthesized_expression" => t = t.named_child(0)?,
                k if CONTAINERS.contains(&k) => {
                    return Some(format!("@at:{}!", t.start_byte()));
                }
                "identifier" | "field_expression" | "call_expression"
                | "builtin_function" | "if_expression" => {
                    let e = self.expr(t)?;
                    return Some(if e.ends_with('!') { e } else { e + "!" });
                }
                _ => return None,
            }
        }
        None
    }

    /// The value or type an expression gives ([`cgg_core::ZigSite`]).
    fn expr(&self, n: Node) -> Option<String> {
        let e = self.expr_at(n, 0)?;
        // A chain grows by what its locals were built from.
        (e.len() <= 400).then_some(e)
    }

    fn expr_at(&self, n: Node, depth: u8) -> Option<String> {
        if depth > 40 {
            return None;
        }
        // `@"type"` too, unless it holds what separates an expression.
        let plain = |t: &str| {
            let t = t
                .strip_prefix("@\"")
                .and_then(|t| t.strip_suffix('"'))
                .map_or_else(|| t.to_string(), |t| t.replace(['-', ' ', ':'], "_"));
            !t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_')
        };
        let sub = |c: Option<Node>| self.expr_at(c?, depth + 1);
        match n.kind() {
            "identifier" => {
                let t = self.text(n);
                match self.env.iter().rev().find(|(e, _)| e == t) {
                    Some((_, ty)) => ty.clone(),
                    None => plain(t).then(|| t.to_string()),
                }
            }
            "field_expression" => {
                let m = self.text(n.child_by_field_name("member")?);
                if !plain(m) {
                    return None;
                }
                Some(format!("{}.{m}", sub(n.child_by_field_name("object"))?))
            }
            "index_expression" => sub(n.child_by_field_name("object")),
            k if TYPE_PREFIXES.contains(&k) => {
                sub(n.named_child(n.named_child_count().checked_sub(1)? as u32))
            }
            "parenthesized_expression"
            | "null_coercion_expression"
            | "dereference_expression"
            | "try_expression"
            | "await_expression"
            | "comptime_expression" => sub(n.named_child(0)),
            "catch_expression" => sub(n.named_child(0)),
            "binary_expression" if is_orelse(n) => sub(n.child_by_field_name("left"))
                .or_else(|| sub(n.child_by_field_name("right"))),
            "unary_expression" if n.child(0).is_some_and(|op| self.text(op) == "&") => {
                sub(n.child_by_field_name("argument"))
            }
            "struct_initializer" => self.type_expr(n.named_child(0)?),
            "if_expression" => self.either(n),
            "call_expression" => {
                let of = n.child_by_field_name("function")?;
                let f = unprefixed(of);
                let callee = match f.kind() {
                    // A function held in a local.
                    "identifier" => {
                        let t = self.text(f);
                        if !plain(t) || self.env.iter().any(|(e, _)| e == t) {
                            return None;
                        }
                        t.to_string()
                    }
                    "field_expression" => sub(Some(f))?,
                    _ => return None,
                };
                let mut args = String::new();
                let mut types = false;
                for a in n
                    .named_children(&mut n.walk())
                    .filter(|a| a.id() != of.id() && a.kind() != "comment")
                {
                    if !args.is_empty() || types {
                        args.push(',');
                    }
                    match self.type_argument(a, depth) {
                        Some(t) => {
                            types = true;
                            args.push_str(&t);
                        }
                        None => args.push('_'),
                    }
                }
                Some(if types {
                    format!("{callee}({args})")
                } else {
                    format!("{callee}()")
                })
            }
            "builtin_function" => {
                let name = n
                    .children(&mut n.walk())
                    .find(|c| c.kind() == "builtin_identifier")
                    .map(|b| self.text(b))?;
                let args = n
                    .children(&mut n.walk())
                    .find(|c| c.kind() == "arguments")?;
                match name {
                    "@This" => Some("@This".to_string()),
                    "@as" => self.type_expr(args.named_child(0)?),
                    "@constCast" | "@volatileCast" | "@alignCast" => {
                        sub(args.named_child(0))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `if (c) a else b` where one arm is `null`, `void` or leaves (`return`)
    /// is the other.
    fn either(&self, n: Node) -> Option<String> {
        let cond = n.child_by_field_name("condition").map(|c| c.id());
        let arms: Vec<Node> = n
            .named_children(&mut n.walk())
            .filter(|c| Some(c.id()) != cond && c.kind() != "comment")
            .filter(|c| {
                !matches!(
                    c.kind(),
                    "return_expression" | "break_expression" | "continue_expression"
                ) && self.text(*c) != "void"
            })
            .collect();
        // With a capture there are more: the arm may be what it binds.
        match arms.as_slice() {
            [one] => self.expr_at(*one, 1),
            _ => None,
        }
    }

    /// An argument that names a type (`App`, `mod.App`), as `mod/App`.
    fn type_argument(&self, a: Node, depth: u8) -> Option<String> {
        if !matches!(a.kind(), "identifier" | "field_expression")
            && !TYPE_PREFIXES.contains(&a.kind())
        {
            return None;
        }
        let last = plain_path(a, self.source).or_else(|| peel_type(a, self.source))?;
        if !last
            .rsplit('.')
            .next()?
            .starts_with(|c: char| c.is_ascii_uppercase())
        {
            return None;
        }
        let e = self.expr_at(a, depth + 1)?;
        (!e.contains(['(', '!'])).then(|| e.replace('.', "/"))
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
