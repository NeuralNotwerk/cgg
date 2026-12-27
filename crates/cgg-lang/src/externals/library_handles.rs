//! Calls into a library loaded at run time (`--externals` only).
//!
//! A handle bound to a library load (`lib = ctypes.CDLL("libfoo.so")`,
//! `h = dlopen("libm.so.6", …)`, `dll := syscall.NewLazyDLL("user32.dll")`)
//! is that library, so a call through it is the library's function:
//!
//! - a member call on a handle whose members are the library's functions
//!   (`lib.foo_init()`, `ctypes.windll.user32.MessageBoxW()`, a JNA
//!   interface, a PHP `FFI` object, LuaJIT `ffi.load`/`ffi.C`, Deno's
//!   `lib.symbols.f()`): `cgg_core::stdlib::LIBRARY_HANDLE_MEMBER_SYMBOLS`;
//! - a lookup of a symbol by a literal name (`dlsym(h, "cos")`,
//!   `GetProcAddress(h, "f")`, `lib.get(b"f")`, `dll.NewProc("f")`):
//!   `LIBRARY_SYMBOL_LOOKUPS`;
//! - a call through the function pointer such a lookup returned, bound to
//!   a name (`cosine(2.0)`, `proc.Call()`, `f.invokeInt(…)`), wrapped by
//!   an adapter (`Marshal.GetDelegateForFunctionPointer`), or handed to a
//!   caller (`syscall.SyscallN(proc.Addr())`): `LIBRARY_SYMBOL_INVOKERS`,
//!   `LIBRARY_SYMBOL_ADAPTERS`, `LIBRARY_SYMBOL_CALLERS`.
//!
//! Each is recorded as an [`ExternalUseKind::HandleCall`] at the call. A
//! name is followed only through the bindings its innermost scope makes,
//! every one of them agreeing; a parameter or declaration of the name in a
//! function between the use and the binding stops it. The library is the
//! load's literal argument, `<self>` for the running process's own symbols
//! (`PROCESS_SYMBOL_HANDLES`, `ctypes.CDLL(None)`), or empty when the load
//! names none (reported as `<dynamic>`). A lookup through a free function
//! (`dlsym`, `GetProcAddress`) on a handle that is not traced is still a
//! native call of a named symbol, so it is recorded with no library; a
//! receiver lookup (`x.get(b"f")`) counts only on a traced handle.

use std::collections::HashMap;

use cgg_core::externals::{ExternalUse, ExternalUseKind};
use cgg_core::stdlib::{
    LIBRARY_HANDLE_MEMBER_SYMBOLS, LIBRARY_HANDLE_OWN_MEMBERS, LIBRARY_LOAD_NO_HANDLE,
    LIBRARY_SYMBOL_ADAPTERS, LIBRARY_SYMBOL_CALLERS, LIBRARY_SYMBOL_INVOKERS,
    LIBRARY_SYMBOL_LOOKUPS, PROCESS_SYMBOL_HANDLES, PY_CTYPES_LOADER_ATTRS,
    externals_table,
};
use tree_sitter::{Node, Tree};

use super::{callee, is_call, literal_text, memmem, unify};

/// The library of the process's own symbols.
const SELF_LIBRARY: &str = "<self>";

/// What a value is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    /// A handle on a library; `members` when its members are the
    /// library's functions.
    Handle { lib: String, members: bool },
    /// A symbol of a library, callable.
    Symbol { lib: String, sym: String },
}

/// One binding of a name.
struct Binding<'t> {
    value: Node<'t>,
    /// The statement.
    start: usize,
    end: usize,
    /// Where it is visible, and whether order matters there.
    scope: (usize, usize),
    ordered: bool,
}

/// Separators unified, generic arguments and whitespace dropped:
/// `lib.get::<T>` → `lib.get`.
fn clean_callee(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    let u = unify(&out);
    let u = u.replace("..", ".");
    u.trim_end_matches(['.', '!', '?']).to_string()
}

/// Whether `written` (unified) ends with `entry` on whole segments.
fn ends_with_entry(written: &str, entry: &str) -> bool {
    let e = unify(entry);
    written == e
        || (written.ends_with(&e) && written[..written.len() - e.len()].ends_with('.'))
}

fn is_function_like(k: &str) -> bool {
    (k.contains("function")
        || k.contains("method")
        || k.contains("lambda")
        || k.contains("closure")
        || k.contains("subroutine")
        || matches!(
            k,
            "constructor_declaration"
                | "init_declaration"
                | "func_literal"
                | "singleton_method"
        ))
        && ![
            "call",
            "invocation",
            "type",
            "signature",
            "declarator",
            "parameter",
            "reference",
            "pointer",
            "name",
            "index",
            "spec",
            "modifier",
            "selector",
            "arguments",
        ]
        .iter()
        .any(|x| k.contains(x))
}

fn is_class_like(k: &str) -> bool {
    (k.contains("class")
        || k.contains("interface")
        || k.contains("object_declaration")
        || k == "companion_object"
        || k == "impl_item"
        || k.contains("struct"))
        && !k.contains("body")
        && !k.contains("call")
        && !k.contains("expression")
}

/// Wrappers a value is read through: parentheses, casts, `await`, `try`,
/// `?`, `!!`, `as`, an `unsafe { … }` block holding only it.
fn is_wrapper(k: &str) -> bool {
    k.contains("parenthesized")
        || k.contains("cast")
        || k.contains("await")
        || k == "try_expression"
        || k == "as_expression"
        || k == "non_null_expression"
        || k == "postfix_expression"
        || k == "unsafe_block"
        || k == "type_assertion"
        || k == "expression_statement"
}

/// Languages where assigning a name inside a function declares a local.
const ASSIGNMENT_DECLARES: &[&str] = &["python", "ruby", "r", "julia", "php", "elixir"];

/// Languages where `a: T` in a binding's target is a type annotation.
const COLON_ANNOTATES: &[&str] = &[
    "python",
    "typescript",
    "javascript",
    "kotlin",
    "swift",
    "rust",
    "zig",
    "scala",
];

/// The name a binding's target region names: `lib`, `self._lib`,
/// `$this->ffi`, `@h`, `dll` of `dll, err :=`.
fn target_name(raw: &str, lang: &str) -> Option<String> {
    let mut s = raw.trim();
    s = s.trim_end_matches(|c: char| c.is_whitespace() || "=:<-!?+|&".contains(c));
    let owned;
    if COLON_ANNOTATES.contains(&lang) {
        // `x: T`, never `a::b`.
        let b = s.as_bytes();
        let mut cut = None;
        let mut i = 0;
        while i < b.len() {
            if b[i] == b':' {
                if b.get(i + 1) == Some(&b':') {
                    i += 2;
                    continue;
                }
                cut = Some(i);
                break;
            }
            i += 1;
        }
        if let Some(c) = cut {
            owned = s[..c].trim_end().to_string();
            s = &owned;
        }
    }
    let s = s.trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
    let s = if s.contains(',') {
        if !matches!(lang, "go" | "python" | "lua" | "julia" | "ruby" | "perl") {
            return None;
        }
        s.split(',').next()?.trim()
    } else {
        s
    };
    // The trailing path: identifiers joined by `.`, `->`, `::`, with a
    // leading `$`/`@` sigil.
    let chars: Vec<char> = s.chars().collect();
    let mut i = chars.len();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    loop {
        let end = i;
        while i > 0 && ident(chars[i - 1]) {
            i -= 1;
        }
        if i == end {
            return None;
        }
        while i > 0 && matches!(chars[i - 1], '$' | '@') {
            i -= 1;
        }
        if i >= 1 && chars[i - 1] == '.' {
            i -= 1;
            continue;
        }
        if i >= 2 && (chars[i - 2..i] == ['-', '>'] || chars[i - 2..i] == [':', ':']) {
            i -= 2;
            continue;
        }
        break;
    }
    let t: String = chars[i..].iter().collect();
    let t = unify(&t);
    if t.is_empty()
        || t.starts_with(|c: char| c.is_ascii_digit())
        || matches!(
            t.as_str(),
            "let"
                | "var"
                | "val"
                | "const"
                | "local"
                | "my"
                | "our"
                | "auto"
                | "mut"
                | "final"
                | "static"
                | "def"
        )
    {
        return None;
    }
    Some(t)
}

/// A string literal's text, `None` for anything else. Byte strings lose a
/// trailing NUL (`b"f\0"`), Julia/Ruby symbols their colon.
fn literal(n: Node, src: &[u8]) -> Option<String> {
    let n = if n.kind() == "literal" {
        n.named_child(0).unwrap_or(n)
    } else {
        n
    };
    let k = n.kind();
    // C/C++ `"a" "b"` across lines: the pieces joined.
    if k == "concatenated_string" {
        let mut c = n.walk();
        let mut out = String::new();
        for p in n.named_children(&mut c) {
            out.push_str(&literal(p, src)?);
        }
        return (!out.is_empty()).then_some(out);
    }
    let t = std::str::from_utf8(&src[n.byte_range()]).ok()?;
    // C/C++ encoding prefixes: `L"…"`, `u"…"`, `U"…"`, `u8"…"`.
    let t = ["u8", "L", "u", "U"]
        .iter()
        .find_map(|p| t.strip_prefix(p).filter(|r| r.starts_with('"')))
        .unwrap_or(t);
    if k == "quote_expression"
        || k == "simple_symbol"
        || (k == "symbol" && t.starts_with(':'))
    {
        let s = t.trim_start_matches(':');
        return (!s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .then(|| s.to_string());
    }
    let is_str =
        (k.contains("string") || k.contains("char_literal") || k == "raw_string")
            && !k.contains("content")
            && !k.contains("interpolat")
            && !k.contains("template");
    if !is_str {
        return None;
    }
    if t.contains("${") || t.contains("#{") || t.contains("\\(") {
        return None;
    }
    let s = literal_text(t);
    let s = s.trim_end_matches("\\0").trim_end_matches("\\x00");
    (!s.is_empty()).then(|| s.to_string())
}

/// The function a koffi prototype names: `int __stdcall MessageBoxA(…)` is
/// `MessageBoxA`; a bare name is itself.
fn prototype_name(s: &str) -> Option<String> {
    let head = match s.find('(') {
        Some(i) => &s[..i],
        None => s,
    };
    let name = head
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .find(|w| !w.is_empty())?;
    (name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit()))
    .then(|| name.to_string())
}

const CALLING_CONVENTIONS: &[&str] =
    &["__cdecl", "__stdcall", "__fastcall", "__thiscall"];

/// The arguments of a call, comments and keyword wrappers skipped.
fn args_of<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let a = n
        .child_by_field_name("arguments")
        .or_else(|| n.child_by_field_name("args"))
        .or_else(|| {
            let mut c = n.walk();
            let found = n.named_children(&mut c).find(|ch| {
                matches!(
                    ch.kind(),
                    "argument_list" | "arguments" | "value_arguments" | "call_suffix"
                )
            });
            // Swift and Kotlin: `call_suffix (value_arguments …)`.
            found.map(|f| {
                if f.kind() == "call_suffix" {
                    let mut c2 = f.walk();
                    f.named_children(&mut c2)
                        .find(|x| x.kind() == "value_arguments")
                        .unwrap_or(f)
                } else {
                    f
                }
            })
        });
    let Some(a) = a else {
        // Zig: the arguments are the call's own children after the callee.
        if n.kind() == "call_expression"
            && let Some(f) = n.child_by_field_name("function")
        {
            let mut c = n.walk();
            return n
                .named_children(&mut c)
                .filter(|ch| ch.id() != f.id() && !ch.kind().contains("comment"))
                .collect();
        }
        // Haskell `dlsym h "f"`: the applied arguments.
        if n.kind() == "apply" {
            let mut out = Vec::new();
            let mut cur = n;
            while cur.kind() == "apply" {
                if let Some(arg) = cur.child_by_field_name("argument") {
                    out.push(arg);
                }
                match cur.child_by_field_name("function") {
                    Some(f) => cur = f,
                    None => break,
                }
            }
            out.reverse();
            return out;
        }
        return Vec::new();
    };
    let mut c = a.walk();
    a.named_children(&mut c)
        .filter(|ch| {
            let k = ch.kind();
            !k.contains("comment")
                && !k.contains("type_arguments")
                && !k.contains("comma")
        })
        .map(|ch| {
            let mut x = ch;
            // `argument`, `value_argument`, Swift `value_argument` with a
            // label: the expression inside.
            for _ in 0..2 {
                if matches!(
                    x.kind(),
                    "argument" | "value_argument" | "expression_statement"
                ) {
                    let mut c2 = x.walk();
                    x = x.named_children(&mut c2).last().unwrap_or(x);
                }
            }
            x
        })
        .collect()
}

/// A call's receiver (when written through one) and its method or
/// function name node.
fn call_parts<'t>(n: Node<'t>) -> Option<(Option<Node<'t>>, Node<'t>)> {
    if let Some(name) = n
        .child_by_field_name("name")
        .or_else(|| n.child_by_field_name("method"))
        && let Some(obj) = n
            .child_by_field_name("object")
            .or_else(|| n.child_by_field_name("receiver"))
            .or_else(|| n.child_by_field_name("scope"))
    {
        return Some((Some(obj), name));
    }
    let f = if n.kind() == "apply" {
        let mut cur = n;
        while cur.kind() == "apply" {
            cur = cur.child_by_field_name("function")?;
        }
        cur
    } else {
        callee(n)?
    };
    // `lib.get::<T>(…)`, `lib.lookupFunction<A, B>(…)`.
    let f = if matches!(
        f.kind(),
        "generic_function" | "instantiation_expression" | "template_function"
    ) {
        f.child_by_field_name("function").unwrap_or(f)
    } else {
        f
    };
    let k = f.kind();
    let member = k.contains("member")
        || k.contains("attribute")
        || k.contains("field_expression")
        || k.contains("selector")
        || k.contains("navigation")
        || k.contains("dot_index")
        || k.contains("method_index")
        || k == "scoped_identifier"
        || k == "qualified_identifier"
        || k == "field_access";
    if !member {
        return Some((None, f));
    }
    let obj = [
        "object",
        "operand",
        "value",
        "table",
        "expression",
        "receiver",
        "path",
        "scope",
    ]
    .iter()
    .find_map(|x| f.child_by_field_name(x))
    .or_else(|| f.named_child(0))?;
    let mut c = f.walk();
    let name = ["field", "property", "attribute", "name", "method", "suffix"]
        .iter()
        .find_map(|x| f.child_by_field_name(x))
        .or_else(|| f.named_children(&mut c).last())?;
    if name.id() == obj.id() {
        return Some((None, f));
    }
    // Kotlin `navigation_suffix (simple_identifier)`.
    let name = if name.kind().contains("suffix") {
        let mut c2 = name.walk();
        name.named_children(&mut c2).last().unwrap_or(name)
    } else {
        name
    };
    Some((Some(obj), name))
}

/// Unwrap parentheses, casts and the like.
fn unwrap(mut n: Node) -> Node {
    for _ in 0..8 {
        let k = n.kind();
        // Zig `x orelse y`, `x catch y`: the value is `x`'s.
        if k == "binary_expression"
            && let (Some(l), Some(r)) = (
                n.child_by_field_name("left"),
                n.child_by_field_name("right"),
            )
            && n.children(&mut n.walk()).any(|c| {
                !c.is_named()
                    && matches!(c.kind(), "orelse" | "catch")
                    && c.start_byte() >= l.end_byte()
                    && c.end_byte() <= r.start_byte()
            })
        {
            n = l;
            continue;
        }
        // Rust `unsafe { Library::new(…) }`: the block's value is its one
        // expression.
        if k == "block"
            && n.named_child_count() == 1
            && n.parent().is_some_and(|p| p.kind() == "unsafe_block")
        {
            let Some(inner) = n.named_child(0) else { break };
            n = inner;
            continue;
        }
        if is_wrapper(k) || k == "pointer_expression" && n.child_count() == 2 {
            let mut c = n.walk();
            let Some(inner) = n
                .child_by_field_name("value")
                .or_else(|| n.child_by_field_name("expression"))
                .or_else(|| n.child_by_field_name("argument"))
                .or_else(|| n.named_children(&mut c).last())
            else {
                break;
            };
            n = inner;
        } else {
            break;
        }
    }
    n
}

struct Ctx<'t, 'a> {
    lang: &'a str,
    src: &'t [u8],
    /// Library loads by the first byte of their call.
    loads: HashMap<usize, &'a ExternalUse>,
    members_loads: Vec<String>,
    own_members: &'static [&'static str],
    lookups: &'static [cgg_core::stdlib::SymbolLookup],
    invokers: &'static [&'static str],
    adapters: &'static [&'static str],
    callers: &'static [&'static str],
    process: &'static [&'static str],
    bindings: HashMap<String, Vec<Binding<'t>>>,
    memo: HashMap<(usize, usize), Option<Value>>,
    luajit: bool,
    kinds: Kinds,
    /// What each function asked about declares, by node id.
    declared: HashMap<usize, Declared<'t>>,
    /// The handle the last lookup read, as written (empty for a library
    /// named by a literal).
    last_handle: String,
    /// A name bound to several libraries (one for each platform) is still
    /// a library, though not one of them.
    any_library: bool,
}

/// A call into a library, and whether it goes through what an earlier
/// lookup returned.
pub(super) struct LibraryCall {
    pub(super) call: ExternalUse,
    pub(super) through: bool,
}

impl<'t> Ctx<'t, '_> {
    fn text(&self, n: Node) -> &'t str {
        std::str::from_utf8(&self.src[n.byte_range()]).unwrap_or("")
    }

    /// The value of an expression, if it is a handle or a symbol.
    fn value(&mut self, n: Node<'t>, depth: u32) -> Option<Value> {
        if depth > 8 {
            return None;
        }
        let n = unwrap(n);
        let key = (n.start_byte(), n.end_byte());
        if let Some(v) = self.memo.get(&key) {
            return v.clone();
        }
        self.memo.insert(key, None);
        let v = self.value_uncached(n, depth);
        self.memo.insert(key, v.clone());
        v
    }

    fn value_uncached(&mut self, n: Node<'t>, depth: u32) -> Option<Value> {
        let k = n.kind();
        let text = self.text(n);
        if text.len() > 300 {
            return None;
        }
        let u = clean_callee(text);
        // The process's own symbols: `ffi.C`, `RTLD_DEFAULT`, a call of
        // `DynamicLibrary.process()`.
        let bare = clean_callee(text.split('(').next().unwrap_or(""));
        if self.process.iter().any(|p| {
            let p = unify(p);
            (u == p || (bare == p && text.trim_end().ends_with(')')))
                && (p != "ffi.C" || self.luajit)
        }) {
            return Some(Value::Handle {
                lib: SELF_LIBRARY.into(),
                members: self.lang == "lua",
            });
        }
        if is_call(k) || k == "apply" {
            // `Library::new(p).unwrap()`, `lib.get(b"f").expect("…")`.
            if let Some((Some(r), m)) = call_parts(n)
                && matches!(
                    self.text(m),
                    "unwrap" | "expect" | "unwrap_unchecked" | "into_raw"
                )
                && matches!(self.lang, "rust")
            {
                return self.value(r, depth + 1);
            }
            if let Some(u) = self.loads.get(&n.start_byte()).copied()
                && self.call_is_load(n, u)
            {
                return self.load_value(n, u);
            }
            if let Some(v) = self.lookup_value(n, depth) {
                return Some(v);
            }
            // An adapter of a symbol (`GetDelegateForFunctionPointer(p)`).
            let w = clean_callee(self.callee_text(n));
            if self.adapters.iter().any(|a| ends_with_entry(&w, a))
                && let Some(first) = args_of(n).first().copied()
                && let Some(v @ Value::Symbol { .. }) = self.value(first, depth + 1)
            {
                return Some(v);
            }
            return None;
        }
        // `h["f"]` (Ruby `Fiddle::Handle#[]`, Python `lib["f"]`).
        if matches!(k, "element_reference" | "subscript" | "index_expression")
            && matches!(self.lang, "ruby" | "python")
        {
            let mut c = n.walk();
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            let obj = n
                .child_by_field_name("object")
                .or_else(|| n.child_by_field_name("value"))
                .or_else(|| kids.first().copied())?;
            let idx = kids.iter().copied().find(|x| x.id() != obj.id())?;
            let sym = literal(idx, self.src)?;
            if let Some(Value::Handle { lib, .. }) = self.value(obj, depth + 1) {
                return Some(Value::Symbol { lib, sym });
            }
            return None;
        }
        // `ctypes.windll.user32`, `cdll.msvcrt`.
        if self.lang == "python" {
            let segs: Vec<&str> = u.split('.').collect();
            if segs.len() >= 2 {
                let (loader, dll) = (segs[segs.len() - 2], segs[segs.len() - 1]);
                if PY_CTYPES_LOADER_ATTRS.contains(&loader)
                    && !dll.starts_with("LoadLibrary")
                    && !dll.starts_with('_')
                    && dll.chars().all(|c| c.is_alphanumeric() || c == '_')
                {
                    return Some(Value::Handle {
                        lib: dll.to_string(),
                        members: true,
                    });
                }
            }
        }
        // A name or member path bound to one.
        if !u.is_empty()
            && u.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '@'))
        {
            return self.resolve(&u, n, depth);
        }
        None
    }

    /// The callee of a call, as written before its arguments.
    fn callee_text(&self, n: Node<'t>) -> &'t str {
        let args = n
            .child_by_field_name("arguments")
            .or_else(|| n.child_by_field_name("args"));
        match args {
            Some(a) if a.start_byte() > n.start_byte() => {
                std::str::from_utf8(&self.src[n.start_byte()..a.start_byte()])
                    .unwrap_or("")
            }
            _ => match call_parts(n) {
                Some((_, name)) => {
                    std::str::from_utf8(&self.src[n.start_byte()..name.end_byte()])
                        .unwrap_or("")
                }
                None => "",
            },
        }
    }

    /// Whether `n` is the load call `u` names (not a chained call around
    /// it starting at the same byte).
    fn call_is_load(&self, n: Node<'t>, u: &ExternalUse) -> bool {
        let w = clean_callee(self.callee_text(n));
        ends_with_entry(&w, &u.form) || w.ends_with(&unify(&u.form))
    }

    fn load_value(&self, n: Node<'t>, u: &ExternalUse) -> Option<Value> {
        if LIBRARY_LOAD_NO_HANDLE
            .iter()
            .any(|x| unify(x) == unify(&u.form))
        {
            return None;
        }
        let members = self.members_loads.iter().any(|m| *m == unify(&u.form));
        let args = args_of(n);
        let lib = if self.lang == "php" && u.form.ends_with("cdef") {
            // `FFI::cdef($code, "libc.so.6")`: no library is the process.
            match args.get(1) {
                Some(a) => literal(*a, self.src).unwrap_or_default(),
                None => SELF_LIBRARY.into(),
            }
        } else if self.lang == "php" {
            // `FFI::load("x.h")` names a header, `FFI::scope("s")` a
            // preloaded scope: neither is the library.
            String::new()
        } else if let Some(l) = args.first().and_then(|a| literal(*a, self.src)) {
            l
        } else if !u.module.is_empty() {
            u.module.clone()
        } else if args.first().is_some_and(|a| {
            matches!(
                self.text(*a).trim(),
                "None" | "null" | "nil" | "NULL" | "nullptr" | "C_NULL"
            )
        }) {
            SELF_LIBRARY.into()
        } else {
            String::new()
        };
        Some(Value::Handle { lib, members })
    }

    /// A symbol lookup by a literal name.
    fn lookup_value(&mut self, n: Node<'t>, depth: u32) -> Option<Value> {
        let (recv, name) = call_parts(n)?;
        let name_text = self.text(name);
        let w = clean_callee(self.callee_text(n));
        let args = args_of(n);
        for &(entry, handle, sym_at) in self.lookups {
            let hit = if handle == 0 {
                recv.is_some() && clean_callee(name_text) == unify(entry)
            } else {
                ends_with_entry(&w, entry)
            };
            if !hit {
                continue;
            }
            let Some(mut sym) = usize::from(sym_at)
                .checked_sub(1)
                .and_then(|i| args.get(i))
                .and_then(|a| literal(*a, self.src))
            else {
                continue;
            };
            if matches!(self.lang, "javascript" | "typescript") {
                if CALLING_CONVENTIONS.contains(&sym.as_str()) {
                    let Some(next) = args
                        .get(usize::from(sym_at))
                        .and_then(|a| literal(*a, self.src))
                    else {
                        continue;
                    };
                    sym = next;
                }
                let Some(p) = prototype_name(&sym) else {
                    continue;
                };
                sym = p;
            }
            if !sym
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '@' | '.'))
            {
                continue;
            }
            let handle_text = match handle {
                0 => recv.map(|r| self.text(r).to_string()).unwrap_or_default(),
                h if h > 0 => args
                    .get(usize::from(h as u8) - 1)
                    .map(|a| self.text(*a).to_string())
                    .unwrap_or_else(|| "?".into()),
                _ => String::new(),
            };
            let lib = if handle == 0 {
                match recv.and_then(|r| self.value(r, depth + 1)) {
                    Some(Value::Handle {
                        lib,
                        members: false,
                    }) => lib,
                    // Another entry may still name the call
                    // (`getFunction` on a handle, `Function.getFunction`).
                    _ => continue,
                }
            } else if handle < 0 {
                let at = usize::from(handle.unsigned_abs()) - 1;
                literal(*args.get(at)?, self.src)?
            } else {
                let at = usize::from(handle as u8) - 1;
                let h = args.get(at).copied();
                match h {
                    Some(h) if literal(h, self.src).is_some() => literal(h, self.src)?,
                    Some(h) => match self.value(h, depth + 1) {
                        Some(Value::Handle { lib, .. }) => lib,
                        _ if entry == "getattr" => return None,
                        _ => String::new(),
                    },
                    None if entry == "getNativeSymbolInfo" => String::new(),
                    None => return None,
                }
            };
            self.last_handle = handle_text;
            return Some(Value::Symbol { lib, sym });
        }
        None
    }

    /// The value `name` holds at `at`.
    fn resolve(&mut self, name: &str, at: Node<'t>, depth: u32) -> Option<Value> {
        let pos = at.start_byte();
        let cands: Vec<usize> = {
            let bs = self.bindings.get(name)?;
            let visible: Vec<usize> = (0..bs.len())
                .filter(|&i| {
                    let b = &bs[i];
                    b.scope.0 <= pos
                        && pos < b.scope.1
                        && !(b.start <= pos && pos < b.end)
                })
                .collect();
            let inner = visible
                .iter()
                .map(|&i| bs[i].scope.1 - bs[i].scope.0)
                .min()?;
            visible
                .into_iter()
                .filter(|&i| bs[i].scope.1 - bs[i].scope.0 == inner)
                .collect()
        };
        // A parameter or declaration of the name in a function between the
        // use and the bindings' scope shadows them.
        let scope = self.bindings[name][cands[0]].scope;
        let mut cur = at.parent();
        while let Some(p) = cur {
            if p.start_byte() <= scope.0 && p.end_byte() >= scope.1 {
                break;
            }
            if is_function_like(p.kind())
                && declares(
                    (&mut self.kinds, &mut self.declared),
                    p,
                    self.src,
                    name,
                    &self.bindings[name],
                )
            {
                return None;
            }
            cur = p.parent();
        }
        let mut agreed: Option<Value> = None;
        let mut any_before = false;
        for i in cands {
            let (value, ordered, end) = {
                let b = &self.bindings[name][i];
                (b.value, b.ordered, b.end)
            };
            if !ordered || end <= pos {
                any_before = true;
            }
            let vt = self.text(value).trim();
            if matches!(
                vt,
                "None" | "null" | "nil" | "NULL" | "nullptr" | "0" | "undefined"
            ) {
                continue;
            }
            let v = self.value(value, depth + 1)?;
            match (&mut agreed, v) {
                (None, v) => agreed = Some(v),
                (Some(a), v) if *a == v => {}
                (
                    Some(Value::Handle { lib, members }),
                    Value::Handle { members: m, .. },
                ) if self.any_library && *members == m => lib.clear(),
                (Some(Value::Symbol { lib, sym }), Value::Symbol { sym: s, .. })
                    if self.any_library && *sym == s =>
                {
                    lib.clear()
                }
                _ => return None,
            }
        }
        if !any_before {
            return None;
        }
        agreed
    }
}

/// What a node's kind says, worked out once for each kind of the grammar: the
/// tests compare text, and a large file has millions of nodes.
#[derive(Default)]
struct Kinds(Vec<u8>);

const FUNCTION: u8 = 1;
const CLASS: u8 = 2;
const CALL: u8 = 4;
/// A kind [`binding_parts`] may read.
const BINDING: u8 = 8;
const IDENTIFIER: u8 = 16;
const KNOWN: u8 = 128;

impl Kinds {
    fn of(&mut self, n: Node) -> u8 {
        let id = usize::from(n.kind_id());
        if let Some(&v) = self.0.get(id)
            && v != 0
        {
            return v;
        }
        let k = n.kind();
        let binds = is_declaration(k)
            || k.contains("assignment")
            || matches!(k, "binary_expression" | "binary_operator");
        let names =
            k.contains("identifier") || matches!(k, "variable_name" | "name" | "scalar");
        let mut v = KNOWN;
        for (is, bit) in [
            (is_function_like(k), FUNCTION),
            (is_class_like(k), CLASS),
            (is_call(k), CALL),
            (binds, BINDING),
            (names, IDENTIFIER),
        ] {
            if is {
                v |= bit;
            }
        }
        // The kind of a syntax error has the largest id.
        if id < 4096 {
            if self.0.len() <= id {
                self.0.resize(id + 1, 0);
            }
            self.0[id] = v;
        }
        v
    }
}

/// Where a function binds names itself: parameters and declarations, by name
/// without its sigil. Read once for each function, since a long one is asked
/// about for every assignment in it.
#[derive(Default)]
struct Declared<'a> {
    /// Too long to read: any name may be its own.
    unread: bool,
    names: HashMap<&'a str, Vec<(usize, usize)>>,
}

fn read_declared<'a>(kinds: &mut Kinds, f: Node, src: &'a [u8]) -> Declared<'a> {
    let mut out = Declared::default();
    let mut cursor = f.walk();
    let mut stack = vec![(f, f.parent())];
    let mut seen = 0u32;
    while let Some((n, parent)) = stack.pop() {
        seen += 1;
        if seen > 20_000 {
            out.unread = true;
            return out;
        }
        let k = kinds.of(n);
        if k & IDENTIFIER != 0
            && let Ok(t) = std::str::from_utf8(&src[n.byte_range()])
            && let Some(p) = parent
        {
            let pk = p.kind();
            if pk.contains("parameter")
                || pk.contains("declarator")
                || pk.contains("declaration")
            {
                out.names
                    .entry(t.trim_start_matches(['$', '@']))
                    .or_default()
                    .push((n.start_byte(), n.end_byte()));
            }
        }
        if n.id() != f.id() && k & FUNCTION != 0 {
            // A nested function's own parameters are not `f`'s.
            continue;
        }
        cursor.reset(n);
        if cursor.goto_first_child() {
            loop {
                stack.push((cursor.node(), Some(n)));
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }
    out
}

/// Whether function `f` binds `name` itself (a parameter, or a
/// declaration other than one of `bindings`).
fn declares<'a>(
    (kinds, known): (&mut Kinds, &mut HashMap<usize, Declared<'a>>),
    f: Node,
    src: &'a [u8],
    name: &str,
    bindings: &[Binding],
) -> bool {
    if name.contains('.') {
        return false;
    }
    let d = known
        .entry(f.id())
        .or_insert_with(|| read_declared(kinds, f, src));
    d.unread
        || d.names
            .get(name.trim_start_matches(['$', '@']))
            .is_some_and(|at| {
                at.iter().any(|&(start, end)| {
                    !bindings.iter().any(|b| b.start <= start && end <= b.end)
                })
            })
}

/// The kinds that declare a name with its value.
fn is_declaration(k: &str) -> bool {
    matches!(
        k,
        "variable_declarator"
            | "init_declarator"
            | "short_var_declaration"
            | "var_spec"
            | "const_spec"
            | "let_declaration"
            | "static_item"
            | "const_item"
            | "property_declaration"
            | "initialized_variable_definition"
            | "static_final_declaration"
            | "variable_declaration"
            | "local_variable_declaration"
            | "val_definition"
            | "var_definition"
            | "bind"
    )
}

/// A binding node's target region and value.
fn binding_parts<'t>(
    n: Node<'t>,
    parent: Option<Node<'t>>,
    lang: &str,
    src: &[u8],
) -> Option<(String, Node<'t>, bool)> {
    let k = n.kind();
    let decl_kind = is_declaration(k);
    let perl_assign = lang == "perl"
        && k == "binary_expression"
        && n.children(&mut n.walk())
            .any(|c| !c.is_named() && c.kind() == "=");
    let assign_kind = perl_assign
        || (k.contains("assignment")
            && !k.contains("augmented")
            && !k.contains("compound")
            && !k.contains("operator")
            && !k.contains("pattern"))
        || (lang == "r"
            && k == "binary_operator"
            && n.child_by_field_name("operator").is_some_and(|o| {
                matches!(
                    std::str::from_utf8(&src[o.byte_range()]).unwrap_or(""),
                    "<-" | "=" | "<<-"
                )
            }));
    if !decl_kind && !assign_kind {
        return None;
    }
    if lang == "zig" && k == "variable_declaration" {
        // `const lib = …;`
    } else if k == "variable_declaration" && lang != "lua" {
        return None;
    }
    let mut value = ["value", "right", "rhs", "init", "initializer", "expression"]
        .iter()
        .find_map(|f| n.child_by_field_name(f));
    if value.is_none() {
        let mut c = n.walk();
        value = n.named_children(&mut c).last();
    }
    let mut value = value?;
    for _ in 0..3 {
        if matches!(
            value.kind(),
            "expression_list" | "equals_value_clause" | "variable_initializer"
        ) {
            value = value.named_child(0)?;
        } else {
            break;
        }
    }
    if value.start_byte() <= n.start_byte() {
        return None;
    }
    let raw = std::str::from_utf8(&src[n.start_byte()..value.start_byte()]).ok()?;
    if raw.len() > 200 {
        return None;
    }
    // C-family declarators (`(*fp)(double)`, `*h`): the name inside.
    let target = if k == "init_declarator" {
        let mut d = n.child_by_field_name("declarator")?;
        for _ in 0..8 {
            match d.child_by_field_name("declarator").or_else(|| {
                (d.kind() == "parenthesized_declarator")
                    .then(|| d.named_child(0))
                    .flatten()
            }) {
                Some(x) => d = x,
                None => break,
            }
        }
        let t = std::str::from_utf8(&src[d.byte_range()]).ok()?;
        target_name(t, lang)?
    } else {
        target_name(raw, lang)?
    };
    let decl = decl_kind
        || parent.is_some_and(|p| {
            matches!(
                p.kind(),
                "variable_declaration" | "local_variable_declaration"
            )
        });
    Some((target, value, decl))
}

/// Calls into libraries loaded at run time, through their handles.
pub(super) fn extract(
    language: &str,
    tree: &Tree,
    src: &[u8],
    uses: &[ExternalUse],
) -> Vec<ExternalUse> {
    let found = library_calls(language, tree, src, uses, false);
    found.into_iter().map(|c| c.call).collect()
}

/// [`extract`], each call with how it got its symbol.
pub(super) fn library_calls(
    language: &str,
    tree: &Tree,
    src: &[u8],
    uses: &[ExternalUse],
    any_library: bool,
) -> Vec<LibraryCall> {
    let lookups: &'static [cgg_core::stdlib::SymbolLookup] = LIBRARY_SYMBOL_LOOKUPS
        .iter()
        .find(|(l, _)| *l == language)
        .map_or(&[], |(_, v)| v);
    let process = externals_table(PROCESS_SYMBOL_HANDLES, language);
    let loads: HashMap<usize, &ExternalUse> = uses
        .iter()
        .filter(|u| u.kind == ExternalUseKind::LibraryLoad)
        .map(|u| (u.site_byte as usize, u))
        .collect();
    // Free-function lookups (`dlsym`) and process handles need no load in
    // the file; everything else does.
    // `getattr(h, "f")` needs a load of its own file to mean anything.
    let free_lookup = lookups.iter().any(|(e, h, _)| {
        *h != 0 && *e != "getattr" && {
            let tail = unify(e);
            let tail = tail.rsplit('.').next().unwrap_or("");
            memmem(src, tail.as_bytes())
        }
    });
    let windll = language == "python"
        && PY_CTYPES_LOADER_ATTRS
            .iter()
            .any(|a| memmem(src, a.as_bytes()));
    let luajit = language == "lua"
        && (memmem(src, b"require(\"ffi\")")
            || memmem(src, b"require('ffi')")
            || memmem(src, b"require \"ffi\"")
            || memmem(src, b"require 'ffi'"));
    // The whole form as written (`DynamicLibrary.process`), never its last
    // word alone (`process` is everywhere).
    let self_handle = process
        .iter()
        .any(|p| p.len() > 4 && memmem(src, p.as_bytes()));
    if loads.is_empty() && !free_lookup && !windll && !luajit && !self_handle {
        return Vec::new();
    }
    let mut ctx = Ctx {
        lang: language,
        src,
        loads,
        members_loads: externals_table(LIBRARY_HANDLE_MEMBER_SYMBOLS, language)
            .iter()
            .map(|e| unify(e))
            .collect(),
        own_members: externals_table(LIBRARY_HANDLE_OWN_MEMBERS, language),
        lookups,
        invokers: externals_table(LIBRARY_SYMBOL_INVOKERS, language),
        adapters: externals_table(LIBRARY_SYMBOL_ADAPTERS, language),
        callers: externals_table(LIBRARY_SYMBOL_CALLERS, language),
        process,
        bindings: HashMap::new(),
        memo: HashMap::new(),
        luajit,
        kinds: Kinds::default(),
        declared: HashMap::new(),
        last_handle: String::new(),
        any_library,
    };
    // One walk: every binding, and every call.
    let root = tree.root_node();
    let mut calls: Vec<Node> = Vec::new();
    let mut cursor = tree.walk();
    let mut done = false;
    // Of each open node: itself, and the function and the type around it.
    // Asking a node for its parent searches down from the root.
    type Open<'t> = Option<Node<'t>>;
    let mut around: Vec<(Open, Open, Open)> = vec![(None, None, None)];
    while !done {
        let n = cursor.node();
        let k = ctx.kinds.of(n);
        let (parent, func, class) = around.last().copied().unwrap_or_default();
        if cursor.goto_first_child() {
            around.push((
                Some(n),
                if k & FUNCTION != 0 { Some(n) } else { func },
                if k & CLASS != 0 { Some(n) } else { class },
            ));
        } else {
            loop {
                if cursor.goto_next_sibling() {
                    break;
                }
                around.pop();
                if !cursor.goto_parent() {
                    done = true;
                    break;
                }
            }
        }
        if k & CALL != 0 {
            calls.push(n);
        }
        if k & BINDING == 0 {
            continue;
        }
        let Some((target, value, decl)) = binding_parts(n, parent, language, src) else {
            continue;
        };
        let member = target.contains('.') || target.starts_with('@');
        let whole = (root.start_byte(), root.end_byte());
        let (scope, ordered) = if member {
            (
                class.map_or(whole, |c| (c.start_byte(), c.end_byte())),
                false,
            )
        } else if let Some(f) = func {
            let local = decl
                || ASSIGNMENT_DECLARES.contains(&language)
                || declares((&mut ctx.kinds, &mut ctx.declared), f, src, &target, &[]);
            if local {
                ((f.start_byte(), f.end_byte()), true)
            } else {
                (whole, false)
            }
        } else {
            (
                class.map_or(whole, |c| (c.start_byte(), c.end_byte())),
                false,
            )
        };
        // A field of a type is also reachable as `Type.FIELD`.
        let owner = (func.is_none() && !member)
            .then(|| class.and_then(type_name))
            .flatten()
            .and_then(|nm| std::str::from_utf8(&src[nm.byte_range()]).ok());
        let mk = |scope| Binding {
            value,
            start: n.start_byte(),
            end: n.end_byte(),
            scope,
            ordered,
        };
        if let Some(o) = owner {
            let t = format!("{o}.{target}");
            ctx.bindings.entry(t).or_default().push(mk(whole));
        }
        ctx.bindings.entry(target).or_default().push(mk(scope));
    }
    let mut out = Vec::new();
    for n in calls {
        if let Some((sym, lib, alias, through)) = handle_call(&mut ctx, n) {
            let form = clean_callee(ctx.callee_text(n));
            let call = ExternalUse {
                kind: ExternalUseKind::HandleCall,
                module: lib,
                symbol: sym,
                alias,
                form,
                site_line: n.start_position().row as u32 + 1,
                site_byte: n.start_byte() as u32,
            };
            out.push(LibraryCall { call, through });
        }
    }
    out
}

/// The library symbol a call reaches through a handle: `(symbol,
/// library, handle as written, whether an earlier lookup found it)`.
fn handle_call<'t>(
    ctx: &mut Ctx<'t, '_>,
    n: Node<'t>,
) -> Option<(String, String, String, bool)> {
    // A lookup is itself the exit.
    if let Some(Value::Symbol { lib, sym }) = ctx.lookup_value(n, 0) {
        let alias = std::mem::take(&mut ctx.last_handle);
        return Some((sym, lib, alias, false));
    }
    let (recv, name) = call_parts(n)?;
    let name_text = ctx.text(name).trim().to_string();
    let w = clean_callee(ctx.callee_text(n));
    // A caller of a symbol handed as its first argument.
    if ctx.callers.iter().any(|c| ends_with_entry(&w, c))
        && let Some(first) = args_of(n).first().copied()
    {
        let first = unwrap(first);
        // Go `proc.Addr()`.
        let target = if is_call(first.kind())
            && let Some((Some(r), m)) = call_parts(first)
            && ctx.text(m) == "Addr"
        {
            r
        } else {
            first
        };
        if let Some(Value::Symbol { lib, sym }) = ctx.value(target, 0) {
            return Some((sym, lib, ctx.text(target).to_string(), true));
        }
        return None;
    }
    match recv {
        Some(r) => {
            let rt = unwrap(r);
            // A symbol's own invoker (`proc.Call()`).
            if ctx.invokers.contains(&name_text.as_str())
                && let Some(Value::Symbol { lib, sym }) = ctx.value(rt, 0)
            {
                return Some((sym, lib, ctx.text(rt).to_string(), true));
            }
            // Deno: `lib.symbols.f()`.
            let (handle_node, deno) = if matches!(ctx.lang, "javascript" | "typescript")
                && let Some((Some(inner), m)) = member_parts(rt)
                && ctx.text(m) == "symbols"
            {
                (inner, true)
            } else {
                (rt, false)
            };
            let Value::Handle { lib, members } = ctx.value(handle_node, 0)? else {
                return None;
            };
            if !members && !deno {
                return None;
            }
            let sym = name_text.trim_start_matches(['$', '@']).to_string();
            if sym.is_empty()
                || !sym.chars().all(|c| c.is_alphanumeric() || c == '_')
                || (ctx.lang == "python" && sym.starts_with('_'))
                || ctx.own_members.contains(&sym.as_str())
            {
                return None;
            }
            Some((sym, lib, ctx.text(handle_node).to_string(), false))
        }
        None => {
            // A bare call through a symbol (`cosine(2.0)`, `(*fp)(x)`).
            let f = unwrap(name);
            let t = ctx.text(f).trim();
            if t.is_empty()
                || !t
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
            {
                return None;
            }
            if let Some(Value::Symbol { lib, sym }) = ctx.value(f, 0) {
                return Some((sym, lib, t.to_string(), true));
            }
            None
        }
    }
}

/// The name of the type holding a field: its own, or for a Kotlin
/// `companion object` (no name of its own) the class around it.
fn type_name(c: Node) -> Option<Node> {
    let mut cur = Some(c);
    while let Some(x) = cur {
        if is_class_like(x.kind()) {
            let named = x.child_by_field_name("name").or_else(|| {
                let mut w = x.walk();
                x.named_children(&mut w).find(|k| {
                    matches!(
                        k.kind(),
                        "type_identifier" | "identifier" | "simple_identifier"
                    )
                })
            });
            if named.is_some() {
                return named;
            }
            if x.kind() != "companion_object" {
                return None;
            }
        }
        cur = x.parent();
    }
    None
}

/// A member expression's object and member.
fn member_parts(n: Node) -> Option<(Option<Node>, Node)> {
    let k = n.kind();
    if !(k.contains("member") || k.contains("attribute") || k.contains("field")) {
        return None;
    }
    let obj = n
        .child_by_field_name("object")
        .or_else(|| n.child_by_field_name("value"))?;
    let m = n
        .child_by_field_name("property")
        .or_else(|| n.child_by_field_name("attribute"))
        .or_else(|| n.child_by_field_name("field"))?;
    Some((Some(obj), m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_read_every_binding_shape() {
        assert_eq!(target_name("lib =", "python").as_deref(), Some("lib"));
        assert_eq!(
            target_name("self._lib =", "python").as_deref(),
            Some("self._lib")
        );
        assert_eq!(target_name("lib: CDLL =", "python").as_deref(), Some("lib"));
        assert_eq!(target_name("void *h =", "c").as_deref(), Some("h"));
        assert_eq!(target_name("dll, err :=", "go").as_deref(), Some("dll"));
        assert_eq!(
            target_name("let mut lib: Library =", "rust").as_deref(),
            Some("lib")
        );
        assert_eq!(
            target_name("$this->ffi =", "php").as_deref(),
            Some("$this.ffi")
        );
        assert_eq!(target_name("my $h =", "perl").as_deref(), Some("$h"));
        assert_eq!(
            target_name("const lib: any =", "typescript").as_deref(),
            Some("lib")
        );
        assert_eq!(target_name("h <-", "r").as_deref(), Some("h"));
        assert_eq!(target_name("let =", "rust"), None);
    }

    #[test]
    fn prototypes_name_their_function() {
        assert_eq!(
            prototype_name("int __stdcall MessageBoxA(void *h, str t)").as_deref(),
            Some("MessageBoxA")
        );
        assert_eq!(prototype_name("printf").as_deref(), Some("printf"));
        assert_eq!(clean_callee("lib.get::<T>"), "lib.get");
    }
}
