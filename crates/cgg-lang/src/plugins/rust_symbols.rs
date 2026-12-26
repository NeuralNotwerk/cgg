//! Symbols a Rust file looks up by a literal name in a library loaded at
//! run time: `lib.get(b"f")` on a `libloading` (or `dlopen`) `Library`,
//! `dlsym(h, c"f".as_ptr())`.
//!
//! The library is what the program calls, though no call names the
//! function. Each lookup is recorded with its symbol
//! ([`cgg_core::SymbolLookup`]) and `cgg_resolve::ffi` ties it to the
//! definitions with C linkage.
//!
//! A `.get("f")` is a lookup only where the receiver is known to be such a
//! library: from its declared type, from the call that made it, or because
//! the call says it wants a function (`get::<fn()>`, a `Symbol<…>` binding).
//! A map's `get` never is. A name that reaches the lookup through a
//! parameter of a function, closure or `macro_rules!` of the same file is
//! read where the literal is written.

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, SymbolLookup};
use tree_sitter::{Node, Tree};

use super::rust_macro::MacroDef;

/// Crates whose `Library` is a loaded library.
const LOADER_CRATES: &[&str] = &["libloading", "dlopen", "dlopen2"];

/// The methods of such a `Library` that look a symbol up.
const LOOKUP_METHODS: &[&str] = &["get", "get_singlethreaded", "symbol", "symbol_cstr"];

/// Types whose first type argument is what a value of them holds.
const WRAPPERS: &[&str] = &[
    "Arc",
    "Box",
    "LazyLock",
    "Lazy",
    "ManuallyDrop",
    "Mutex",
    "MutexGuard",
    "OnceCell",
    "OnceLock",
    "Option",
    "Rc",
    "Ref",
    "RefCell",
    "Result",
    "RwLock",
    "RwLockReadGuard",
];

/// Methods that hand out what their receiver holds.
const KEEPING: &[&str] = &[
    "as_deref",
    "as_ref",
    "as_mut",
    "borrow",
    "clone",
    "context",
    "deref",
    "expect",
    "get",
    "get_or_init",
    "get_or_try_init",
    "lock",
    "map_err",
    "ok",
    "ok_or",
    "ok_or_else",
    "read",
    "unwrap",
    "unwrap_or_else",
    "with_context",
];

/// Methods that hand what their receiver holds to a closure.
const HANDING: &[&str] = &["and_then", "inspect", "map", "with"];

/// Conversions of a symbol's name that keep it.
const NAME_METHODS: &[&str] = &[
    "as_bytes",
    "as_bytes_with_nul",
    "as_c_str",
    "as_ptr",
    "as_ref",
    "as_str",
    "cast",
    "clone",
    "expect",
    "into",
    "to_bytes_with_nul",
    "to_owned",
    "to_string",
    "unwrap",
];

/// Functions of one argument that do.
const NAME_FUNCTIONS: &[&str] = &[
    "CString::new",
    "CStr::from_bytes_with_nul",
    "CStr::from_bytes_with_nul_unchecked",
    "CStr::from_ptr",
    "PCSTR",
    "PCSTR::from_raw",
    "String::from",
];

/// How far a value is followed.
const MAX_DEPTH: u32 = 12;

/// Record the lookups of a file. Costs nothing in one that names no loader.
pub(super) fn record(root: Node, source: &[u8], facts: &mut FileFacts) {
    let names = |what: &str| super::super::externals::memmem(source, what.as_bytes());
    let loader = LOADER_CRATES.iter().any(|c| names(c));
    if !loader && !names("dlsym") && !names("GetProcAddress") {
        return;
    }
    let mut pass = Pass::new(root, source);
    pass.run(root, source);
    facts.symbol_lookups = pass.out;
}

/// What an `extern` block's function `item` declares: the symbol, and the
/// library its block names. `None` in a block that links to no native code
/// (`#[wasm_bindgen]`, or any attribute macro, which rewrites it; a WebAssembly
/// import; C++ by the `cxx` crate).
pub(super) fn foreign_decl(item: Node, source: &[u8]) -> Option<cgg_core::ForeignDecl> {
    let text = |n: Node| {
        source
            .get(n.byte_range())
            .and_then(|t| std::str::from_utf8(t).ok())
            .unwrap_or("")
    };
    let block = item
        .parent()?
        .parent()
        .filter(|b| b.kind() == "foreign_mod_item")?;
    let head = text(block).split('{').next().unwrap_or("");
    let abi = head.split('"').nth(1).unwrap_or("C");
    let c_abi = matches!(
        abi.trim_end_matches("-unwind"),
        "C" | "system"
            | "cdecl"
            | "stdcall"
            | "fastcall"
            | "win64"
            | "sysv64"
            | "aapcs"
            | "efiapi"
    );
    if !c_abi && abi != "Rust" {
        return None;
    }
    let quoted = |t: &str, key: &str| -> Option<String> {
        let rest = t.split(key).nth(1)?.trim_start().strip_prefix('=')?;
        Some(rest.split('"').nth(1)?.to_string())
    };
    let attributes = |n: Node<'_>| {
        let mut out = Vec::new();
        let mut prev = n.prev_named_sibling();
        while let Some(p) = prev {
            match p.kind() {
                "attribute_item" => out.push(text(p).to_string()),
                k if k.contains("comment") => {}
                _ => break,
            }
            prev = p.prev_named_sibling();
        }
        out
    };
    let mut library = String::new();
    for a in attributes(block) {
        let path = a
            .trim_start_matches(['#', '[', ' '])
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
            .next()
            .unwrap_or("");
        let plain = matches!(
            path,
            "link" | "cfg" | "cfg_attr" | "allow" | "warn" | "deny" | "expect" | "doc"
        ) || path.starts_with("clippy::");
        if !plain || a.contains("wasm_import_module") || a.contains("wasm_bindgen") {
            return None;
        }
        if path == "link" {
            library = quoted(&a, "name").unwrap_or_default();
        }
    }
    let renamed = attributes(item)
        .iter()
        .find_map(|a| quoted(a, "link_name"))
        // bindgen's Mach-O names: the symbol itself, with its underscore.
        .map(|s| match s.strip_prefix("\\u{1}") {
            Some(raw) => raw.strip_prefix('_').unwrap_or(raw).to_string(),
            None => s,
        });
    let symbol = match renamed {
        Some(s) => s,
        None => text(item.child_by_field_name("name")?).to_string(),
    };
    Some(cgg_core::ForeignDecl {
        start_byte: item.start_byte() as u32,
        symbol,
        library,
        loaded: false,
        rust_abi: abi == "Rust",
    })
}

/// A tree being read: the file's, or that of a macro's expansion, whose
/// free names are those in scope at the invocation.
#[derive(Clone, Copy)]
struct Frame<'a> {
    src: &'a [u8],
    outer: Option<(&'a Frame<'a>, Node<'a>)>,
}

impl<'a> Frame<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }
}

/// What a name is bound to where it is used.
enum Bound<'a> {
    /// Parameter `usize` (`self` not counted) of a function or closure.
    Param(Node<'a>, usize, Option<Node<'a>>),
    /// A `let`, or a pattern of `if let`/`match`.
    Value(Option<Node<'a>>, Option<Node<'a>>),
}

/// What a symbol's name is.
enum Name {
    Literal(String),
    /// Parameter `usize` of the function or closure starting at this byte.
    Param(usize, usize),
}

/// A function or closure that looks up the name it is handed.
struct Helper {
    name: String,
    method: bool,
    closure: bool,
    param: usize,
}

#[derive(Default)]
struct Pass {
    /// Names of a loader's `Library` type in this file.
    types: HashSet<String>,
    /// Names a loader crate is imported under.
    crates: HashSet<String>,
    symbol_types: HashSet<String>,
    /// Fields and tuple positions, and statics and constants: whether every
    /// declaration of the name in the file holds a library.
    fields: HashMap<String, bool>,
    statics: HashMap<String, bool>,
    /// Functions of the file, by name: whether each returns a library.
    returns: HashMap<String, bool>,
    /// How many functions of the file carry a name.
    functions: HashMap<String, usize>,
    constants: HashMap<String, String>,
    macros: HashMap<String, MacroDef>,
    /// By the byte the function or closure starts at.
    helpers: HashMap<usize, Helper>,
    seen: HashSet<(String, u32)>,
    out: Vec<SymbolLookup>,
}

impl Pass {
    fn new(root: Node, source: &[u8]) -> Self {
        let mut p = Pass {
            crates: LOADER_CRATES.iter().map(|c| c.to_string()).collect(),
            ..Default::default()
        };
        let frame = Frame {
            src: source,
            outer: None,
        };
        let items = descendants(root, &|k| {
            matches!(
                k,
                "use_declaration"
                    | "type_item"
                    | "field_declaration"
                    | "ordered_field_declaration_list"
                    | "static_item"
                    | "const_item"
                    | "function_item"
            )
        });
        for n in items.iter().filter(|n| n.kind() == "use_declaration") {
            p.read_use(frame.text(*n));
        }
        for n in items.iter().filter(|n| n.kind() == "type_item") {
            if let (Some(name), Some(ty)) = (field(*n, "name"), field(*n, "type"))
                && p.is_library_type(ty, &frame)
            {
                p.types.insert(frame.text(name).to_string());
            }
        }
        for n in &items {
            match n.kind() {
                "field_declaration" => {
                    if let (Some(name), Some(ty)) = (field(*n, "name"), field(*n, "type"))
                    {
                        let lib = p.is_library_type(ty, &frame);
                        all(&mut p.fields, frame.text(name), lib);
                    }
                }
                "ordered_field_declaration_list" => {
                    let mut c = n.walk();
                    for (i, ty) in n.children_by_field_name("type", &mut c).enumerate() {
                        let lib = p.is_library_type(ty, &frame);
                        all(&mut p.fields, &i.to_string(), lib);
                    }
                }
                "static_item" | "const_item" => {
                    let Some(name) = field(*n, "name") else {
                        continue;
                    };
                    let name = frame.text(name);
                    let lib =
                        field(*n, "type").is_some_and(|ty| p.is_library_type(ty, &frame));
                    all(&mut p.statics, name, lib);
                    if let Some(v) = field(*n, "value")
                        && let Some(Name::Literal(s)) = p.name_of(v, &frame, 0)
                    {
                        p.constants.insert(name.to_string(), s);
                    }
                }
                "function_item" => {
                    let Some(name) = field(*n, "name") else {
                        continue;
                    };
                    let name = frame.text(name);
                    let lib = field(*n, "return_type")
                        .is_some_and(|ty| p.is_library_type(ty, &frame));
                    all(&mut p.returns, name, lib);
                    *p.functions.entry(name.to_string()).or_default() += 1;
                }
                _ => {}
            }
        }
        if source.windows(12).any(|w| w == b"macro_rules!") {
            p.macros = super::rust::collect_macro_defs(root, source);
        }
        p
    }

    /// `use libloading::{Library, Symbol as Sym}`, `use libloading as ll`.
    fn read_use(&mut self, text: &str) {
        let words: Vec<&str> = text
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '*'))
            .filter(|w| !w.is_empty())
            .collect();
        let Some(at) = words.iter().position(|w| LOADER_CRATES.contains(w)) else {
            return;
        };
        let alias = |i: usize| match words.get(i + 1) {
            Some(&"as") => words.get(i + 2).copied(),
            _ => Some(words[i]),
        };
        if let Some(a) = alias(at) {
            self.crates.insert(a.to_string());
        }
        for (i, w) in words.iter().enumerate().skip(at + 1) {
            if matches!(*w, "Library" | "*")
                && let Some(a) = if *w == "*" { Some("Library") } else { alias(i) }
            {
                self.types.insert(a.to_string());
            }
            if matches!(*w, "Symbol" | "*")
                && let Some(a) = if *w == "*" { Some("Symbol") } else { alias(i) }
            {
                self.symbol_types.insert(a.to_string());
            }
        }
    }

    /// Read every call of the file until no new helper turns up.
    fn run(&mut self, root: Node, source: &[u8]) {
        let frame = Frame {
            src: source,
            outer: None,
        };
        let calls = calls_of(root);
        for _ in 0..4 {
            let before = self.helpers.len();
            for c in &calls {
                self.read(*c, &frame, *c, 0);
            }
            if self.helpers.len() == before {
                break;
            }
        }
        self.out
            .sort_by(|a, b| (a.site_byte, &a.name).cmp(&(b.site_byte, &b.name)));
    }

    /// Read a call or macro invocation; `site` is where the file holds it.
    fn read(&mut self, node: Node, frame: &Frame, site: Node, depth: u32) {
        if node.kind() == "macro_invocation" {
            self.read_macro(node, frame, site, depth);
            return;
        }
        let Some(arg) = self
            .lookup_argument(node, frame)
            .or_else(|| self.helper_argument(node, frame))
        else {
            return;
        };
        match self.name_of(arg, frame, 0) {
            Some(Name::Literal(name)) => {
                let site_byte = site.start_byte() as u32;
                if self.seen.insert((name.clone(), site_byte)) {
                    self.out.push(SymbolLookup {
                        name,
                        site_line: site.start_position().row as u32 + 1,
                        site_byte,
                        ..Default::default()
                    });
                }
            }
            Some(Name::Param(func, param)) => self.add_helper(func, param, site, frame),
            None => {}
        }
    }

    /// The function or closure starting at byte `func` looks up what its
    /// parameter `param` names.
    fn add_helper(&mut self, func: usize, param: usize, site: Node, frame: &Frame) {
        if self.helpers.contains_key(&func) {
            return;
        }
        // The file's own tree: a macro's expansion declares no parameter.
        let mut base = frame;
        while let Some((outer, _)) = base.outer {
            base = outer;
        }
        let mut cur = site.parent();
        while let Some(n) = cur {
            cur = n.parent();
            if n.start_byte() != func
                || !matches!(n.kind(), "function_item" | "closure_expression")
            {
                continue;
            }
            let closure = n.kind() == "closure_expression";
            let name = if closure {
                n.parent()
                    .filter(|l| l.kind() == "let_declaration")
                    .and_then(|l| field(l, "pattern"))
                    .filter(|p| p.kind() == "identifier")
            } else {
                field(n, "name")
            };
            let Some(name) = name else {
                return;
            };
            let name = base.text(name).to_string();
            // Two functions of one name: which one a call means is not
            // known here.
            if !closure && self.functions.get(&name).is_some_and(|n| *n > 1) {
                return;
            }
            let method = field(n, "parameters").is_some_and(|p| {
                p.named_children(&mut p.walk())
                    .any(|c| c.kind() == "self_parameter")
            });
            self.helpers.insert(
                func,
                Helper {
                    name,
                    method,
                    closure,
                    param,
                },
            );
            return;
        }
    }

    /// The argument naming the symbol, when `call` looks one up.
    fn lookup_argument<'a>(&self, call: Node<'a>, frame: &Frame<'a>) -> Option<Node<'a>> {
        let (callee, turbofish) = callee_of(call)?;
        let args = arguments(call);
        if callee.kind() == "field_expression" {
            let method = frame.text(field(callee, "field")?);
            if args.len() != 1 || !LOOKUP_METHODS.contains(&method) {
                return None;
            }
            let wants_function = turbofish.is_some_and(|t| {
                let first = t.named_child(0);
                first.is_some_and(|f| {
                    f.kind() == "function_type" || self.is_symbol_type(f, frame)
                })
            }) || self.bound_to_symbol(call, frame);
            return (wants_function
                || self.is_library(field(callee, "value")?, frame, 0))
            .then(|| args[0]);
        }
        let last = frame.text(callee).rsplit("::").next()?;
        // `RTLD_NEXT` is the definition after this one, in another library.
        (matches!(last, "dlsym" | "GetProcAddress")
            && args.len() == 2
            && !frame.text(args[0]).contains("RTLD_NEXT"))
        .then(|| args[1])
    }

    /// The argument a call of a [`Helper`] hands on as a symbol's name.
    fn helper_argument<'a>(&self, call: Node<'a>, frame: &Frame<'a>) -> Option<Node<'a>> {
        if self.helpers.is_empty() {
            return None;
        }
        let (callee, _) = callee_of(call)?;
        let args = arguments(call);
        let dotted = callee.kind() == "field_expression";
        let name = if dotted {
            frame.text(field(callee, "field")?)
        } else {
            frame.text(callee).rsplit("::").next()?
        };
        // A plain name bound here is a closure; it hides a function.
        let bound = (callee.kind() == "identifier")
            .then(|| binding(name, callee, frame))
            .flatten();
        if let Some((bound, _)) = bound {
            let Bound::Value(Some(v), _) = bound else {
                return None;
            };
            let h = self.helpers.get(&v.start_byte()).filter(|h| h.closure)?;
            return args.get(h.param).copied();
        }
        let h = self
            .helpers
            .values()
            .find(|h| !h.closure && h.name == name && (h.method || !dotted))?;
        // A wrapper named `get`: any map has one too.
        if dotted
            && LOOKUP_METHODS.contains(&name)
            && frame.text(field(callee, "value")?) != "self"
        {
            return None;
        }
        let shift = usize::from(h.method && !dotted);
        args.get(h.param + shift).copied()
    }

    /// `let f: Symbol<unsafe extern "C" fn()> = lib.get(b"f")?;`
    fn bound_to_symbol(&self, call: Node, frame: &Frame) -> bool {
        let mut cur = call.parent();
        while let Some(n) = cur {
            match n.kind() {
                "let_declaration" => {
                    return field(n, "type")
                        .is_some_and(|t| self.is_symbol_type(t, frame));
                }
                "try_expression"
                | "unsafe_block"
                | "block"
                | "expression_statement"
                | "field_expression"
                | "parenthesized_expression" => {}
                // `lib.get(b"f").unwrap()`: the receiver, not an argument.
                "call_expression" => {
                    if !field(n, "function").is_some_and(|f| {
                        f.start_byte() <= call.start_byte()
                            && f.end_byte() >= call.end_byte()
                    }) {
                        return false;
                    }
                }
                _ => return false,
            }
            cur = n.parent();
        }
        false
    }

    fn is_symbol_type(&self, ty: Node, frame: &Frame) -> bool {
        let Some(head) = field(ty, "type").filter(|_| ty.kind() == "generic_type") else {
            return false;
        };
        match frame.text(head).rsplit_once("::") {
            Some((path, last)) => last == "Symbol" && self.in_loader(path),
            None => self.symbol_types.contains(frame.text(head)),
        }
    }

    fn in_loader(&self, path: &str) -> bool {
        let head = path.trim_start_matches("::").split("::").next();
        head.is_some_and(|h| self.crates.contains(h.trim()))
    }

    /// Whether a type is a loader's `Library`, or holds one.
    fn is_library_type(&self, ty: Node, frame: &Frame) -> bool {
        match ty.kind() {
            "type_identifier" => self.types.contains(frame.text(ty)),
            "scoped_type_identifier" => frame
                .text(ty)
                .rsplit_once("::")
                .is_some_and(|(path, last)| last == "Library" && self.in_loader(path)),
            "reference_type" => {
                field(ty, "type").is_some_and(|t| self.is_library_type(t, frame))
            }
            "generic_type" => {
                let head = field(ty, "type").map_or("", |t| frame.text(t));
                let head = head.rsplit("::").next().unwrap_or(head);
                WRAPPERS.contains(&head)
                    && field(ty, "type_arguments").is_some_and(|args| {
                        args.named_children(&mut args.walk())
                            .find(|a| a.kind() != "lifetime")
                            .is_some_and(|a| self.is_library_type(a, frame))
                    })
            }
            _ => false,
        }
    }

    /// Whether an expression is a loaded library, or a wrapper of one.
    fn is_library(&self, e: Node, frame: &Frame, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let next =
            |n: Option<Node>| n.is_some_and(|n| self.is_library(n, frame, depth + 1));
        match e.kind() {
            "reference_expression" => next(field(e, "value")),
            "unary_expression"
            | "parenthesized_expression"
            | "try_expression"
            | "await_expression" => next(e.named_child(0)),
            "unsafe_block" | "block" => {
                next(e.named_child(e.named_child_count().saturating_sub(1) as u32))
            }
            "match_expression" => next(field(e, "value")),
            "field_expression" => field(e, "field")
                .is_some_and(|f| self.fields.get(frame.text(f)) == Some(&true)),
            "identifier" => match binding(frame.text(e), e, frame) {
                Some((Bound::Param(_, _, Some(ty)) | Bound::Value(_, Some(ty)), at)) => {
                    self.is_library_type(ty, at)
                }
                Some((Bound::Param(closure, 0, None), at)) => closure
                    .parent()
                    .and_then(|args| field(args.parent()?, "function"))
                    .filter(|f| {
                        field(*f, "field").is_some_and(|m| HANDING.contains(&at.text(m)))
                    })
                    .and_then(|f| field(f, "value"))
                    .is_some_and(|v| self.is_library(v, at, depth + 1)),
                Some((Bound::Value(Some(v), None), at)) => {
                    self.is_library(v, at, depth + 1)
                }
                Some(_) => false,
                None => self.statics.get(frame.text(e)) == Some(&true),
            },
            "call_expression" => {
                let Some((callee, _)) = callee_of(e) else {
                    return false;
                };
                if callee.kind() == "field_expression" {
                    let method = field(callee, "field").map_or("", |f| frame.text(f));
                    return if KEEPING.contains(&method) {
                        next(field(callee, "value"))
                    } else {
                        self.returns.get(method) == Some(&true)
                    };
                }
                let text = frame.text(callee);
                let Some((path, last)) = text.rsplit_once("::") else {
                    return if matches!(text, "Some" | "Ok") {
                        next(arguments(e).first().copied())
                    } else {
                        self.returns.get(text) == Some(&true)
                    };
                };
                let owner = path.rsplit("::").next().unwrap_or(path);
                if WRAPPERS.contains(&owner) {
                    return next(arguments(e).first().copied());
                }
                match path.rsplit_once("::") {
                    Some((of, "Library")) if self.in_loader(of) => true,
                    None if self.types.contains(path) => true,
                    _ => self.returns.get(last) == Some(&true),
                }
            }
            _ => false,
        }
    }

    /// The symbol an expression names.
    fn name_of(&self, e: Node, frame: &Frame, depth: u32) -> Option<Name> {
        if depth > MAX_DEPTH {
            return None;
        }
        let next = |n: Node| self.name_of(n, frame, depth + 1);
        match e.kind() {
            "string_literal" | "raw_string_literal" => {
                literal(frame.text(e)).and_then(symbol)
            }
            "reference_expression" | "type_cast_expression" => next(field(e, "value")?),
            "try_expression" | "parenthesized_expression" => next(e.named_child(0)?),
            "macro_invocation" => self.name_of_macro(e, frame),
            "call_expression" => {
                let (callee, _) = callee_of(e)?;
                if callee.kind() == "field_expression" {
                    let method = frame.text(field(callee, "field")?);
                    return NAME_METHODS
                        .contains(&method)
                        .then(|| next(field(callee, "value")?))
                        .flatten();
                }
                let path = frame.text(callee);
                NAME_FUNCTIONS
                    .iter()
                    .any(|f| {
                        path.strip_suffix(f)
                            .is_some_and(|p| p.is_empty() || p.ends_with("::"))
                    })
                    .then(|| next(*arguments(e).first()?))
                    .flatten()
            }
            "identifier" => self.name_of_variable(frame.text(e), e, frame, depth),
            _ => None,
        }
    }

    fn name_of_variable(
        &self,
        name: &str,
        at: Node,
        frame: &Frame,
        depth: u32,
    ) -> Option<Name> {
        match binding(name, at, frame) {
            Some((Bound::Param(f, i, _), _)) => Some(Name::Param(f.start_byte(), i)),
            Some((Bound::Value(v, _), at)) => self.name_of(v?, at, depth + 1),
            None => self.constants.get(name).cloned().map(Name::Literal),
        }
    }

    /// `concat!("f", "\0")`, `stringify!(f)`, `s!("f")`,
    /// `format!("{}\0", name)`.
    fn name_of_macro(&self, e: Node, frame: &Frame) -> Option<Name> {
        let name = frame.text(field(e, "macro")?);
        let args = token_tree(e)?;
        let parts: Vec<Node> = args
            .named_children(&mut args.walk())
            .filter(|n| !n.kind().ends_with("comment"))
            .collect();
        match name.rsplit("::").next()? {
            "concat" => {
                let mut whole = String::new();
                for p in parts {
                    whole.push_str(&literal(frame.text(p))?);
                }
                symbol(whole)
            }
            "stringify" => match parts.as_slice() {
                [one] => symbol(frame.text(*one).to_string()),
                _ => None,
            },
            "s" | "cstr" | "c_str" => match parts.as_slice() {
                [one] => symbol(literal(frame.text(*one))?),
                _ => None,
            },
            "format" => {
                let form = literal(frame.text(*parts.first()?))?;
                let hole = form
                    .trim_end_matches('\0')
                    .strip_prefix('{')?
                    .strip_suffix('}')?;
                match (hole, parts.as_slice()) {
                    ("", [_, one]) if one.kind() == "identifier" => {
                        self.name_of_variable(frame.text(*one), e, frame, 0)
                    }
                    ("", [_, one]) => symbol(literal(frame.text(*one))?),
                    (var, [_]) => self.name_of_variable(var, e, frame, 0),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Read what an invocation of a macro of this file expands to, or the
    /// arguments of another file's (`assert!(lib.get(b"f").is_ok())`).
    fn read_macro(&mut self, node: Node, frame: &Frame, site: Node, depth: u32) {
        if depth > 3 {
            return;
        }
        let args = token_tree(node).map_or("", |t| frame.text(t));
        let Some(args) = args.get(1..args.len().saturating_sub(1)) else {
            return;
        };
        let name = field(node, "macro").map_or("", |m| frame.text(m));
        let text = match self.macros.get(name) {
            // An expression, or statements.
            Some(def) => match super::rust_macro::expand(def, args) {
                Some(expanded) => format!("fn expansion() {{ {expanded} }}"),
                None => return,
            },
            None if args.contains('"') && args.contains('(') => {
                format!("fn expansion() {{ arguments({args}) }}")
            }
            None => return,
        };
        let Some(tree) = parse(&text) else {
            return;
        };
        if tree.root_node().has_error() {
            return;
        }
        let inner = Frame {
            src: text.as_bytes(),
            outer: Some((frame, node)),
        };
        for c in calls_of(tree.root_node()) {
            self.read(c, &inner, site, depth + 1);
        }
    }
}

fn parse(text: &str) -> Option<Tree> {
    let mut p = tree_sitter::Parser::new();
    p.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    p.parse(text, None)
}

/// Every declaration of `name` so far holds a library.
fn all(map: &mut HashMap<String, bool>, name: &str, lib: bool) {
    map.entry(name.to_string())
        .and_modify(|v| *v &= lib)
        .or_insert(lib);
}

fn field<'a>(n: Node<'a>, name: &str) -> Option<Node<'a>> {
    n.child_by_field_name(name)
}

/// The nodes below `root` of the kinds asked for, in source order.
fn descendants<'a>(root: Node<'a>, want: &dyn Fn(&str) -> bool) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if want(n.kind()) {
            out.push(n);
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.named_children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

fn calls_of(root: Node) -> Vec<Node> {
    descendants(root, &|k| {
        matches!(k, "call_expression" | "macro_invocation")
    })
}

/// The callee without its type arguments, and those.
fn callee_of(call: Node) -> Option<(Node, Option<Node>)> {
    let f = field(call, "function")?;
    if f.kind() == "generic_function" {
        return Some((field(f, "function")?, field(f, "type_arguments")));
    }
    Some((f, None))
}

fn arguments(call: Node) -> Vec<Node> {
    field(call, "arguments").map_or_else(Vec::new, |a| {
        a.named_children(&mut a.walk())
            .filter(|n| !n.kind().ends_with("comment"))
            .collect()
    })
}

fn token_tree(invocation: Node) -> Option<Node> {
    invocation
        .children(&mut invocation.walk())
        .find(|c| c.kind() == "token_tree")
}

/// The innermost binding of `name` in scope at `at`, and the frame it is
/// written in. `None` when it is no local.
fn binding<'a, 'f>(
    name: &str,
    at: Node<'a>,
    frame: &'f Frame<'a>,
) -> Option<(Bound<'a>, &'f Frame<'a>)> {
    let binds = |pat: Node| {
        !descendants(pat, &|k| {
            k == "identifier" || k == "shorthand_field_identifier"
        })
        .into_iter()
        .all(|n| frame.text(n) != name)
    };
    let mut inner = at;
    let mut cur = at.parent();
    while let Some(n) = cur {
        let found = match n.kind() {
            "block" => {
                let mut c = n.walk();
                n.named_children(&mut c)
                    .take_while(|s| s.start_byte() < inner.start_byte())
                    .filter(|s| s.kind() == "let_declaration")
                    .filter(|s| field(*s, "pattern").is_some_and(binds))
                    .last()
                    .map(|s| Bound::Value(field(s, "value"), field(s, "type")))
            }
            "if_expression" | "while_expression" => field(n, "condition")
                .filter(|c| c.id() != inner.id())
                .and_then(|c| {
                    descendants(c, &|k| k == "let_condition")
                        .into_iter()
                        .rfind(|l| field(*l, "pattern").is_some_and(binds))
                })
                .map(|l| Bound::Value(field(l, "value"), None)),
            "match_arm" if field(n, "pattern").is_some_and(binds) => {
                let scrutinee = n.parent().and_then(|b| b.parent());
                Some(Bound::Value(
                    scrutinee.and_then(|m| field(m, "value")),
                    None,
                ))
            }
            "for_expression" if field(n, "pattern").is_some_and(binds) => {
                Some(Bound::Value(None, None))
            }
            "closure_expression" | "function_item" => {
                field(n, "parameters").and_then(|ps| {
                    ps.named_children(&mut ps.walk())
                        .filter(|p| {
                            !p.kind().ends_with("comment")
                                && !matches!(
                                    p.kind(),
                                    "self_parameter" | "attribute_item"
                                )
                        })
                        .enumerate()
                        .find_map(|(i, p)| {
                            let (pat, ty) = match p.kind() {
                                "parameter" => (field(p, "pattern")?, field(p, "type")),
                                _ => (p, None),
                            };
                            binds(pat).then_some(Bound::Param(n, i, ty))
                        })
                })
            }
            _ => None,
        };
        if let Some(b) = found {
            return Some((b, frame));
        }
        // An item sees no local around it.
        if n.kind() == "function_item" && frame.outer.is_none() {
            return None;
        }
        inner = n;
        cur = n.parent();
    }
    let (outer, node) = frame.outer?;
    binding(name, node, outer)
}

/// The text a string literal of any kind holds; `None` for an escape other
/// than a NUL.
fn literal(text: &str) -> Option<String> {
    let body = text.trim_start_matches(['b', 'c']);
    if let Some(raw) = body.strip_prefix('r') {
        let raw = raw.trim_matches('#');
        return Some(raw.strip_prefix('"')?.strip_suffix('"')?.to_string());
    }
    let body = body.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        let nul = ["\\0", "\\x00", "\\u{0}"]
            .iter()
            .find(|e| rest[i..].starts_with(**e))?;
        out.push('\0');
        rest = &rest[i + nul.len()..];
    }
    out.push_str(rest);
    Some(out)
}

/// A name C can declare, its closing NUL dropped.
fn symbol(text: String) -> Option<Name> {
    let name = text.strip_suffix('\0').unwrap_or(&text);
    let ok = name.chars().enumerate().all(|(i, c)| {
        c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
    });
    (ok && !name.is_empty()).then(|| Name::Literal(name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookups(src: &str) -> Vec<(String, u32)> {
        let tree = parse(src).unwrap();
        assert!(!tree.root_node().has_error(), "{src}");
        let mut facts = FileFacts::new(
            cgg_core::ids::FileId::new(0),
            std::path::PathBuf::from("x.rs"),
            "rust",
        );
        record(tree.root_node(), src.as_bytes(), &mut facts);
        facts
            .symbol_lookups
            .into_iter()
            .map(|l| (l.name, l.site_line))
            .collect()
    }

    fn names(src: &str) -> Vec<String> {
        lookups(src).into_iter().map(|(n, _)| n).collect()
    }

    const USE: &str = "use libloading::{Library, Symbol};\n";

    #[test]
    fn a_lookup_on_a_library_names_its_symbol() {
        for (body, want) in [
            ("fn f(l: &Library) { l.get::<fn()>(b\"a\\0\"); }", "a"),
            (
                "fn f(l: &Library) { let x: T = l.get(b\"a\").unwrap(); }",
                "a",
            ),
            (
                "fn f() { let l = unsafe { Library::new(\"x\") }?; l.get(\"a\"); }",
                "a",
            ),
            (
                "fn f() { let l = libloading::Library::new(\"x\")?; l.get(b\"a\"); }",
                "a",
            ),
            (
                "struct S { l: Option<Arc<Library>> } impl S { fn f(&self) { self.l.as_ref().unwrap().get(b\"a\"); } }",
                "a",
            ),
            (
                "struct S(Library); impl S { fn f(&self) { self.0.get(b\"a\"); } }",
                "a",
            ),
            (
                "static L: OnceLock<Library> = OnceLock::new(); fn f() { L.get().unwrap().get(b\"a\"); }",
                "a",
            ),
            (
                "fn open() -> Result<Library, E> { x() } fn f() { let l = open()?; l.get(b\"a\"); }",
                "a",
            ),
            (
                "fn f(l: X) { let s: Symbol<fn()> = unsafe { l.get(b\"a\") }.unwrap(); }",
                "a",
            ),
            (
                "fn f(l: &Library) { if let Ok(s) = l.get(r\"a\") { s() } }",
                "a",
            ),
            (
                "const N: &[u8] = b\"a\\0\"; fn f(l: &Library) { l.get(N); }",
                "a",
            ),
            (
                "fn f(l: &Library) { let n = CString::new(\"a\").unwrap(); l.get(n.as_bytes_with_nul()); }",
                "a",
            ),
            (
                "fn f() { match Library::new(\"x\") { Ok(l) => { l.get(b\"a\"); } Err(_) => {} } }",
                "a",
            ),
        ] {
            assert_eq!(names(&format!("{USE}{body}")), [want], "{body}");
        }
    }

    #[test]
    fn a_get_on_anything_else_is_no_lookup() {
        for body in [
            "fn f(m: &HashMap<Vec<u8>, u8>) { m.get(b\"a\"); }",
            "fn f(m: &HashMap<String, Library>) { m.get(\"a\"); }",
            "fn f(l: &Library) { let l = HashMap::new(); l.get(b\"a\"); }",
            "fn f(l: &Library) { l.get(b\"a b\"); l.get(n()); l.path(b\"a\"); }",
            "struct A { l: Library } struct B { l: Map } impl B { fn f(&self) { self.l.get(b\"a\"); } }",
            "fn f(m: M, l: Library) { assert!(m.get(\"a\").is_some()); m.map(|l| l.get(b\"a\")); }",
            "fn f(m: M) { let x: &u8 = m.get(b\"a\").unwrap(); }",
        ] {
            assert!(names(&format!("{USE}{body}")).is_empty(), "{body}");
        }
        // The file's own type of the name, in a file that loads nothing.
        assert!(names("struct Library; fn f(l: &Library) { l.get(b\"a\"); }").is_empty());
        assert!(
            names("use crate::books::Library; // not libloading\nfn f(l: &Library) { l.get(b\"a\"); }")
                .is_empty()
        );
    }

    #[test]
    fn a_name_is_read_where_the_literal_is_written() {
        let src = format!(
            "{USE}macro_rules! sym {{ ($l:expr, $n:literal) => {{ *$l.get(concat!($n, \"\\0\").as_bytes())? }}; }}
macro_rules! id {{ ($l:expr, $n:ident) => {{ $l.get(stringify!($n).as_bytes()) }}; }}
fn load<T>(l: &Library, n: &str) -> T {{ *l.get(n.as_bytes()).unwrap() }}
fn twice(l: &Library, n: &str) {{ load(l, n) }}
fn go(l: Library) {{
    let a = T {{ x: sym!(l, \"one\") }};
    id!(l, two);
    load::<fn()>(&l, \"three\");
    twice(&l, \"four\");
    let c = |n: &str| l.get(format!(\"{{n}}\\0\").as_bytes());
    c(\"five\");
}}
struct D {{ l: Library }}
impl D {{ fn sym(&self, n: &[u8]) {{ self.l.get(n) }} fn go(&self) {{ self.sym(b\"six\"); Self::sym(self, b\"seven\"); }} }}
"
        );
        let got = lookups(&src);
        let want = [
            ("one", 7),
            ("two", 8),
            ("three", 9),
            ("four", 10),
            ("five", 12),
            ("six", 15),
            ("seven", 15),
        ];
        let want: Vec<(String, u32)> =
            want.iter().map(|(n, l)| (n.to_string(), *l)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn dlsym_names_its_symbol() {
        assert_eq!(
            names(
                "fn f(h: H) { libc::dlsym(h, c\"a\".as_ptr()); dlsym(h, b\"b\\0\".as_ptr() as *const _); GetProcAddress(h, s!(\"c\")); dlsym(libc::RTLD_NEXT, c\"d\".as_ptr()); }"
            ),
            ["a", "b", "c"]
        );
    }
}
