//! Foreign-function declarations, for `--externals`.
//!
//! Every record is an [`ExternalUseKind::ForeignDecl`]: `module` is the
//! library as the source names it (a placeholder in angle brackets when
//! it names none), `symbol` the native symbol, and `alias` the name the
//! tree calls it by: the declared callable's simple name, or, for a
//! declaration the plugins record no callable for, the call key
//! (`name`, or `handle.name` for a member of a declared table).
//! `site_byte` is where the declaration starts (its attribute, when it
//! has one). Forms in [`SITE_FORMS`] are calls themselves (Julia
//! `ccall`, R `.Call`, LuaJIT `ffi.C.f`): the exit belongs to the
//! callable holding them.
//!
//! The markers each language is read for live in
//! `cgg_core::stdlib::FOREIGN_DECL_MARKERS`; a file spelling none of its
//! language's markers is not read.

use cgg_core::externals::{ExternalUse, ExternalUseKind};
use cgg_core::stdlib::{FOREIGN_DECL_MARKERS, externals_table};

/// Forms whose record is a call site, not a declaration.
pub const SITE_FORMS: &[&str] = &["ccall", "@ccall", ".Call", "ffi.C"];

/// Byte offsets of each line start.
struct Lines(Vec<usize>);

impl Lines {
    fn new(text: &str) -> Self {
        let mut v = vec![0];
        v.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Lines(v)
    }
    /// 1-based line of `byte`.
    fn line(&self, byte: usize) -> u32 {
        self.0.partition_point(|&s| s <= byte) as u32
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Every start of `pat` in `text` not preceded by an identifier
/// character (so `MyDllImport` is not `DllImport`).
fn word_hits<'a>(text: &'a str, pat: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(pat).map(|(i, _)| i).filter(move |&i| {
        !pat.starts_with(is_ident)
            || text[..i].chars().next_back().is_none_or(|c| !is_ident(c))
    })
}

/// The range inside the bracket that opens at `open` (`(`, `[`, `{`),
/// skipping quoted strings. `None` when it never closes within 64 KiB.
fn balanced(text: &str, open: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let (o, c) = match b.get(open)? {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = open;
    let end = (open + 65536).min(b.len());
    while i < end {
        let ch = b[i];
        if ch == b'"' || ch == b'\'' || ch == b'`' {
            // Skip the string (a `'` may be a Rust lifetime or an
            // apostrophe in a comment: give up on it at the line end).
            let q = ch;
            i += 1;
            while i < end && b[i] != q {
                if b[i] == b'\\' {
                    i += 1;
                } else if b[i] == b'\n' && q == b'\'' {
                    break;
                }
                i += 1;
            }
        } else if ch == o {
            depth += 1;
        } else if ch == c {
            depth -= 1;
            if depth == 0 {
                return Some((open + 1, i));
            }
        }
        i += 1;
    }
    None
}

/// The arguments of a list, split on top-level commas.
fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let (mut depth, mut start, mut i) = (0i32, 0usize, 0usize);
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' | b'`' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b',' if depth <= 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let last = s[start..].trim();
    if !last.is_empty() {
        out.push(last);
    }
    out
}

/// The value of an argument that is one string literal, whatever the
/// quoting (`"x"`, `'x'`, `@"x"`, `r"x"`, `~c"x"`, `"""x"""`, `[[x]]`).
fn str_lit(arg: &str) -> Option<String> {
    let a = arg.trim();
    let a = a
        .strip_prefix("~c")
        .or_else(|| a.strip_prefix('@'))
        .or_else(|| a.strip_prefix('r').filter(|r| r.starts_with('"')))
        .or_else(|| a.strip_prefix('b').filter(|r| r.starts_with('"')))
        .unwrap_or(a);
    for q in ["\"\"\"", "'''", "[[", "\"", "'", "`"] {
        let close = if q == "[[" { "]]" } else { q };
        if let Some(rest) = a.strip_prefix(q)
            && let Some(body) = rest.strip_suffix(close)
            && !body.contains(close)
        {
            return Some(body.to_string());
        }
    }
    None
}

/// The literal a name holds when the file binds it to one string
/// (`const string Lib = "x";`, `const libm = "libm"`, `LIB = 'x'`):
/// `None` when it binds none or several different ones.
fn const_string(text: &str, name: &str) -> Option<String> {
    let name = name.rsplit(['.', ':']).next().unwrap_or(name).trim();
    if name.is_empty() || !name.chars().all(is_ident) {
        return None;
    }
    let mut found: Option<String> = None;
    for i in word_hits(text, name) {
        let after = &text[i + name.len()..];
        if after.starts_with(is_ident) {
            continue;
        }
        // An optional `: Type` annotation, then `=`.
        let rest = after.trim_start();
        let rest = match rest.strip_prefix(':') {
            Some(r) if !r.starts_with(':') => r.split_once('=').map_or("", |(_, v)| v),
            _ => match rest.strip_prefix('=') {
                Some(r) if !r.starts_with('=') && !r.starts_with('>') => r,
                _ => continue,
            },
        };
        let v = rest.trim_start();
        let end = v.find([';', '\n']).unwrap_or(v.len());
        let Some(lit) = str_lit(v[..end].trim().trim_end_matches(',')) else {
            continue;
        };
        match &found {
            Some(f) if *f != lit => return None,
            _ => found = Some(lit),
        }
    }
    found
}

/// A library argument: a literal, or a name the file binds to one.
fn library_arg(text: &str, arg: &str) -> Option<String> {
    // C# `nameof(Kernel32)` is the string `"Kernel32"`.
    if let Some(n) = arg
        .trim()
        .strip_prefix("nameof(")
        .and_then(|r| r.strip_suffix(')'))
    {
        let n = n.rsplit('.').next().unwrap_or(n).trim();
        if !n.is_empty() && n.chars().all(is_ident) {
            return Some(n.to_string());
        }
    }
    str_lit(arg)
        .or_else(|| const_string(text, arg))
        .filter(|s| !s.trim().is_empty())
}

/// The last identifier before the first `(` of `s`.
fn name_before_paren(s: &str) -> Option<&str> {
    let head = &s[..s.find('(')?];
    let head = head.trim_end();
    let start = head
        .char_indices()
        .rev()
        .find(|(_, c)| !is_ident(*c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let n = &head[start..];
    (!n.is_empty() && !n.starts_with(|c: char| c.is_ascii_digit())).then_some(n)
}

/// The functions a block of C declarations declares (`int f(int);
/// double g(void);`), in order. Typedefs, structs, function pointers
/// and preprocessor lines declare none.
fn c_prototypes(decls: &str) -> Vec<String> {
    let mut out = Vec::new();
    let cleaned: String = decls
        .lines()
        .map(|l| {
            let l = l.split("//").next().unwrap_or("");
            if l.trim_start().starts_with('#') {
                ""
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut depth = 0i32;
    let mut stmt = String::new();
    for ch in cleaned.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth -= 1,
            ';' if depth == 0 => {
                let s = std::mem::take(&mut stmt);
                let s = s.trim();
                let first = s.split_whitespace().next().unwrap_or("");
                if !matches!(first, "typedef" | "struct" | "union" | "enum" | "static")
                    && let Some(p) = s.find('(')
                    // `void (*fp)(void)` declares a pointer, not a function.
                    && !s[p + 1..].trim_start().starts_with('*')
                    && let Some(n) = name_before_paren(s)
                    // A type precedes the name.
                    && s[..p].trim_end().len() > n.len()
                    && !matches!(n, "if" | "while" | "for" | "switch" | "return" | "sizeof")
                {
                    out.push(n.to_string());
                }
                continue;
            }
            _ => {}
        }
        if depth == 0 && ch != '}' {
            stmt.push(ch);
        }
    }
    out
}

/// The variable an assignment ending at `at` binds (`const x = ` /
/// `my $x = ` / `local x = ` / `x := `), or `None`.
fn assigned_name(text: &str, at: usize) -> Option<String> {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let head = text[line_start..at].trim_end();
    let head = head.strip_suffix('=').or_else(|| head.strip_suffix(":="))?;
    if head.ends_with(['=', '!', '<', '>']) {
        return None;
    }
    // `final Foo<...> x`, `late final x`, `const { symbols }`.
    let head = head.trim_end();
    if let Some(inner) = head.strip_suffix('}') {
        let open = inner.rfind('{')?;
        return Some(format!("{{{}}}", inner[open + 1..].trim()));
    }
    let n: String = head
        .chars()
        .rev()
        .take_while(|c| is_ident(*c) || *c == '$' || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let n = n.trim_start_matches('$').to_string();
    (!n.is_empty()).then_some(n)
}

struct Out<'a> {
    lines: Lines,
    out: Vec<ExternalUse>,
    text: &'a str,
}

impl Out<'_> {
    fn push(&mut self, byte: usize, module: &str, symbol: &str, alias: &str, form: &str) {
        if symbol.trim().is_empty() && alias.trim().is_empty() {
            return;
        }
        self.out.push(ExternalUse {
            kind: ExternalUseKind::ForeignDecl,
            module: module.trim().to_string(),
            symbol: if symbol.trim().is_empty() {
                alias.trim().to_string()
            } else {
                symbol.trim().to_string()
            },
            alias: alias.trim().to_string(),
            form: form.to_string(),
            site_line: self.lines.line(byte),
            site_byte: byte as u32,
        });
    }
}

/// Every foreign-function declaration of the file.
pub fn foreign_decls(language: &str, src: &[u8]) -> Vec<ExternalUse> {
    let markers = externals_table(FOREIGN_DECL_MARKERS, language);
    if markers.is_empty() {
        return Vec::new();
    }
    if !markers.iter().any(|m| super::memmem(src, m.as_bytes())) {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(src) else {
        return Vec::new();
    };
    let mut o = Out {
        lines: Lines::new(text),
        out: Vec::new(),
        text,
    };
    match language {
        "csharp" | "fsharp" | "powershell" => dotnet(&mut o),
        "java" | "kotlin" | "scala" | "groovy" => jna(&mut o),
        "go" => go_linkname(&mut o),
        "python" => cffi(&mut o),
        "javascript" | "typescript" => js(&mut o),
        "dart" => dart(&mut o),
        "swift" => swift(&mut o),
        "julia" => julia(&mut o),
        "haskell" => haskell(&mut o),
        "ocaml" => ocaml(&mut o),
        "lean" => lean(&mut o),
        "zig" => zig(&mut o),
        "fortran" => fortran(&mut o),
        "erlang" => erlang(&mut o),
        "elixir" => elixir(&mut o),
        "ruby" => ruby(&mut o),
        "php" => php(&mut o),
        "perl" => perl(&mut o),
        "lua" => lua(&mut o),
        "r" => r(&mut o),
        "c" | "cpp" | "objc" => dllimport(&mut o),
        _ => {}
    }
    o.out
}

/// C#/F#/PowerShell `[DllImport("lib", EntryPoint = "f")] static extern
/// T Name(…)` and `[LibraryImport("lib")] static partial T Name(…)`, the
/// attribute over any number of lines. F# writes `[<DllImport(…)>]
/// extern T name(…)`; PowerShell, in an `Add-Type` member definition
/// string.
fn dotnet(o: &mut Out) {
    let text = o.text;
    for attr in ["DllImport", "LibraryImport"] {
        for i in word_hits(text, attr) {
            let after = &text[i + attr.len()..];
            let after_attr = after.strip_prefix("Attribute").unwrap_or(after);
            let open = i + (after.len() - after_attr.len()) + attr.len();
            let skip = after_attr.len() - after_attr.trim_start().len();
            let open = open + skip;
            if text.as_bytes().get(open) != Some(&b'(') {
                continue;
            }
            let Some((a, b)) = balanced(text, open) else {
                continue;
            };
            let args = split_top(&text[a..b]);
            let Some(first) = args.first() else { continue };
            if first.contains('=') && !first.contains("==") {
                continue;
            }
            let lib = library_arg(text, first).unwrap_or_else(|| "<dynamic>".into());
            let entry = args.iter().skip(1).find_map(|x| {
                let (k, v) = x.split_once('=')?;
                (k.trim() == "EntryPoint").then(|| str_lit(v)).flatten()
            });
            // The declaration after the attribute list.
            let tail = &text[b..(b + 1024).min(text.len())];
            let decl_end = tail.find([';', '{', '=']).unwrap_or(tail.len());
            let decl = &tail[..decl_end];
            if !(decl.contains("extern") || decl.contains("partial")) {
                continue;
            }
            // Past the attribute list's own `]`/`>]` and any other
            // attribute lists before the declaration.
            let mut d = decl.trim_start_matches([')', '>', ']']).trim_start();
            while d.starts_with('[') {
                match balanced(d, 0) {
                    Some((_, e)) => d = d[e + 1..].trim_start(),
                    None => break,
                }
            }
            let Some(name) = name_before_paren(d) else {
                continue;
            };
            let start = text[..i].rfind('[').unwrap_or(i);
            o.push(start, &lib, entry.as_deref().unwrap_or(name), name, attr);
        }
    }
}

/// JNA: `Native.load("c", CLib.class)` (Kotlin `CLib::class.java`)
/// makes every method of the interface `CLib` a function of `c`;
/// `alias` names the interface.
fn jna(o: &mut Out) {
    let text = o.text;
    for api in ["Native.load", "Native.loadLibrary"] {
        for i in word_hits(text, api) {
            let open = i + api.len();
            let Some(rest) = text.get(open..) else {
                continue;
            };
            let rest_t = rest.trim_start();
            let open = open + (rest.len() - rest_t.len());
            // Kotlin/Java generics: `Native.load<CLib>(…)`.
            if text.as_bytes().get(open) != Some(&b'(') {
                continue;
            }
            let Some((a, b)) = balanced(text, open) else {
                continue;
            };
            let args = split_top(&text[a..b]);
            if args.len() < 2 {
                continue;
            }
            let lib = library_arg(text, args[0]).unwrap_or_else(|| "<dynamic>".into());
            let iface = args[1]
                .trim()
                .trim_end_matches(".class")
                .trim_end_matches("::class.java")
                .trim_end_matches("::class")
                .rsplit('.')
                .next()
                .unwrap_or("");
            if iface.is_empty() || !iface.chars().all(is_ident) {
                continue;
            }
            o.push(i, &lib, "", iface, "jna-interface");
        }
    }
}

/// Go `//go:linkname local pkg.remote` over a body-less `func local(…)`:
/// the function is the other package's.
fn go_linkname(o: &mut Out) {
    let text = o.text;
    for i in word_hits(text, "//go:linkname") {
        let line_end = text[i..].find('\n').map_or(text.len(), |j| i + j);
        let mut w = text[i..line_end].split_whitespace().skip(1);
        let (Some(local), Some(remote)) = (w.next(), w.next()) else {
            continue;
        };
        // The next declaration must be `func local(…)` with no body.
        let next = text[line_end..]
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("//"));
        let Some(next) = next else { continue };
        let Some(rest) = next.strip_prefix("func ") else {
            continue;
        };
        if !rest.starts_with(&format!("{local}(")) || next.contains('{') {
            continue;
        }
        let Some((pkg, sym)) = remote.rsplit_once('.') else {
            continue;
        };
        // `pkg.(*T).m`: the package is the head before the type.
        let pkg = pkg.split(".(").next().unwrap_or(pkg);
        o.push(i, pkg, sym, local, "go:linkname");
    }
}

/// Python cffi: `ffi.cdef("int f(int);")` declares `f` of the library a
/// handle the file binds to `ffi.dlopen("lib")` loads (`alias` is
/// `handle.f`), or of the extension module `ffi.set_source("_m", …)`
/// builds, imported as `from _m import lib`.
fn cffi(o: &mut Out) {
    let text = o.text;
    let mut names = Vec::new();
    let mut first_at = None;
    for i in word_hits(text, ".cdef(") {
        let open = i + ".cdef".len();
        let Some((a, b)) = balanced(text, open) else {
            continue;
        };
        let args = split_top(&text[a..b]);
        let Some(src) = args.first().and_then(|x| str_lit(x)) else {
            continue;
        };
        first_at.get_or_insert(i);
        for n in c_prototypes(&src) {
            names.push((i, n));
        }
    }
    if names.is_empty() {
        return;
    }
    // Handles: `x = <anything>.dlopen("lib")`, or `from _m import lib`.
    let mut handles: Vec<(String, String)> = Vec::new();
    for i in word_hits(text, ".dlopen(") {
        let open = i + ".dlopen".len();
        let Some((a, b)) = balanced(text, open) else {
            continue;
        };
        let args = split_top(&text[a..b]);
        let lib = match args.first() {
            Some(x) if x.trim() == "None" => "<c-abi>".to_string(),
            Some(x) => library_arg(text, x).unwrap_or_else(|| "<dynamic>".into()),
            None => continue,
        };
        let line_start = text[..i].rfind('\n').map_or(0, |j| j + 1);
        let call_start = text[line_start..i]
            .rfind(|c: char| !(is_ident(c) || c == '.'))
            .map_or(line_start, |j| line_start + j + 1);
        if let Some(h) = assigned_name(text, call_start) {
            handles.push((h, lib));
        }
    }
    for i in word_hits(text, ".set_source(") {
        let open = i + ".set_source".len();
        if let Some((a, b)) = balanced(text, open)
            && let Some(m) = split_top(&text[a..b]).first().and_then(|x| str_lit(x))
        {
            handles.push(("lib".into(), m));
        }
    }
    if handles.is_empty() {
        for (at, n) in &names {
            o.push(*at, "<cffi>", n, n, "cffi.cdef");
        }
        return;
    }
    for (at, n) in &names {
        for (h, lib) in &handles {
            o.push(*at, lib, n, &format!("{h}.{n}"), "cffi.cdef");
        }
    }
}

/// JS/TS: koffi `lib.func("int f(int)")` (or `lib.func("f", "int",
/// […])`) bound to a name, `lib` a `koffi.load("x")`; node-ffi
/// `ffi.Library("x", { f: […] })` and Deno/Bun `dlopen("x", { f: {…} })`
/// symbol tables, called `h.f()` / `h.symbols.f()`.
fn js(o: &mut Out) {
    let text = o.text;
    // koffi handles.
    let mut koffi: Vec<(String, String)> = Vec::new();
    for i in word_hits(text, "koffi.load(") {
        let open = i + "koffi.load".len();
        let Some((a, b)) = balanced(text, open) else {
            continue;
        };
        let lib = match split_top(&text[a..b]).first() {
            Some(x) if x.trim() == "null" => "<c-abi>".to_string(),
            Some(x) => library_arg(text, x).unwrap_or_else(|| "<dynamic>".into()),
            None => "<c-abi>".to_string(),
        };
        if let Some(h) = assigned_name(text, i) {
            koffi.push((h, lib));
        }
    }
    for (h, lib) in &koffi {
        for verb in [".func(", ".cdecl(", ".stdcall(", ".fastcall(", ".thiscall("] {
            let pat = format!("{h}{verb}");
            for i in word_hits(text, &pat) {
                let open = i + pat.len() - 1;
                let Some((a, b)) = balanced(text, open) else {
                    continue;
                };
                let mut args = split_top(&text[a..b]);
                // `lib.func("__stdcall", "f", ret, [args])`: a leading
                // calling convention is not the symbol.
                if args.len() > 1
                    && args.first().and_then(|x| str_lit(x)).is_some_and(|c| {
                        matches!(
                            c.trim(),
                            "__cdecl" | "__stdcall" | "__fastcall" | "__thiscall"
                        )
                    })
                {
                    args.remove(0);
                }
                let Some(first) = args.first().and_then(|x| str_lit(x)) else {
                    continue;
                };
                let sym = if first.contains('(') {
                    name_before_paren(&first).unwrap_or("").to_string()
                } else {
                    first.trim().to_string()
                };
                if sym.is_empty() {
                    continue;
                }
                let alias = assigned_name(text, i).unwrap_or_else(|| sym.clone());
                o.push(i, lib, &sym, &alias, "koffi.func");
            }
        }
    }
    // Symbol tables.
    for (api, member) in [
        ("ffi.Library(", ""),
        ("Deno.dlopen(", "symbols."),
        ("dlopen(", "symbols."),
    ] {
        for i in word_hits(text, api) {
            if api == "dlopen(" && text[..i].ends_with('.') {
                continue;
            }
            let open = i + api.len() - 1;
            let Some((a, b)) = balanced(text, open) else {
                continue;
            };
            let args = split_top(&text[a..b]);
            if args.len() < 2 || !args[1].starts_with('{') {
                continue;
            }
            let lib = match args[0].trim() {
                "null" | "''" | "\"\"" => "<c-abi>".to_string(),
                x => library_arg(text, x).unwrap_or_else(|| "<dynamic>".into()),
            };
            let mut call_start = i;
            if text[..i].ends_with("new ") {
                call_start -= 4;
            }
            let Some(h) = assigned_name(text, call_start) else {
                continue;
            };
            let body_open = a + (args[1].as_ptr() as usize - text[a..].as_ptr() as usize);
            let Some((ka, kb)) = balanced(text, body_open) else {
                continue;
            };
            for entry in split_top(&text[ka..kb]) {
                let Some((k, _)) = entry.split_once(':') else {
                    continue;
                };
                let k = k.trim();
                let k = str_lit(k).unwrap_or_else(|| k.to_string());
                if k.is_empty() || !k.chars().all(|c| is_ident(c) || c == '$') {
                    continue;
                }
                let alias = if let Some(destructured) = h.strip_prefix('{') {
                    // `const { symbols } = Deno.dlopen(…)`.
                    if !destructured.contains("symbols") {
                        continue;
                    }
                    format!("symbols.{k}")
                } else {
                    format!("{h}.{member}{k}")
                };
                o.push(i, &lib, &k, &alias, api.trim_end_matches('('));
            }
        }
    }
}

/// Dart `@Native<T>(symbol: 'f', assetId: 'a') external R f(…);` and
/// `@FfiNative<T>('f') external R f(…);` (asset from `@DefaultAsset`), plus
/// `final f = lib.lookupFunction<…>('sym')` on a `DynamicLibrary.open`
/// handle, called `f(…)`.
fn dart(o: &mut Out) {
    let text = o.text;
    let default_asset = word_hits(text, "@DefaultAsset(").find_map(|i| {
        let (a, b) = balanced(text, i + "@DefaultAsset".len())?;
        str_lit(split_top(&text[a..b]).first()?)
    });
    for marker in ["@Native", "@FfiNative"] {
        for i in word_hits(text, marker) {
            let mut j = i + marker.len();
            if text[j..].starts_with('<') {
                // Skip the type argument.
                let mut depth = 0;
                for (k, c) in text[j..].char_indices() {
                    match c {
                        '<' => depth += 1,
                        '>' => {
                            depth -= 1;
                            if depth == 0 {
                                j += k + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            let (args, after) = if text[j..].starts_with('(') {
                let Some((a, b)) = balanced(text, j) else {
                    continue;
                };
                (split_top(&text[a..b]), b + 1)
            } else {
                (Vec::new(), j)
            };
            let tail = &text[after..(after + 512).min(text.len())];
            let decl = tail.split([';', '{']).next().unwrap_or("");
            if !decl.contains("external ") {
                continue;
            }
            let Some(name) = name_before_paren(decl).or_else(|| {
                // `external int get x;` getters.
                decl.split_whitespace().last()
            }) else {
                continue;
            };
            let named = |key: &str| {
                args.iter().find_map(|x| {
                    let (k, v) = x.split_once(':')?;
                    (k.trim() == key).then(|| str_lit(v)).flatten()
                })
            };
            let sym = named("symbol")
                .or_else(|| {
                    (marker == "@FfiNative")
                        .then(|| args.first().and_then(|x| str_lit(x)))
                        .flatten()
                })
                .unwrap_or_else(|| name.to_string());
            let lib = named("assetId")
                .or_else(|| default_asset.clone())
                .unwrap_or_else(|| "<native-asset>".into());
            o.push(i, &lib, &sym, name, marker.trim_start_matches('@'));
        }
    }
    // Lookups through a `DynamicLibrary` handle.
    let mut handles: Vec<(String, String)> = Vec::new();
    for (api, fixed) in [
        ("DynamicLibrary.open(", None),
        ("DynamicLibrary.process(", Some("<process>")),
        ("DynamicLibrary.executable(", Some("<process>")),
    ] {
        for i in word_hits(text, api) {
            let lib = match fixed {
                Some(f) => f.to_string(),
                None => {
                    let Some((a, b)) = balanced(text, i + api.len() - 1) else {
                        continue;
                    };
                    split_top(&text[a..b])
                        .first()
                        .and_then(|x| library_arg(text, x))
                        .unwrap_or_else(|| "<dynamic>".into())
                }
            };
            if let Some(h) = assigned_name(text, i) {
                handles.push((h, lib));
            }
        }
    }
    for (h, lib) in &handles {
        for verb in [".lookupFunction<", ".lookup<"] {
            let pat = format!("{h}{verb}");
            for i in word_hits(text, &pat) {
                // The string argument after the type arguments.
                let rest = &text[i + pat.len()..(i + pat.len() + 512).min(text.len())];
                let Some(p) = rest.find(">(") else { continue };
                let open = i + pat.len() + p + 1;
                let Some((a, b)) = balanced(text, open) else {
                    continue;
                };
                let Some(sym) = split_top(&text[a..b]).first().and_then(|x| str_lit(x))
                else {
                    continue;
                };
                let Some(alias) = assigned_name(text, i) else {
                    continue;
                };
                o.push(i, lib, &sym, &alias, "lookupFunction");
            }
        }
    }
}

/// A load whose first argument is not the library: PHP `FFI::cdef(decls,
/// "lib")` names it second, read with the declarations on its line.
pub fn settle_loads(out: &mut [ExternalUse]) {
    let libs: Vec<(u32, String)> = out
        .iter()
        .filter(|u| u.kind == ExternalUseKind::ForeignDecl && u.form == "FFI::cdef")
        .map(|u| (u.site_line, u.module.clone()))
        .collect();
    for u in out.iter_mut().filter(|u| {
        u.kind == ExternalUseKind::LibraryLoad && u.form.ends_with("FFI::cdef")
    }) {
        u.module = libs
            .iter()
            .find(|(l, _)| *l == u.site_line)
            .map_or_else(|| "<c-abi>".to_string(), |(_, m)| m.clone());
    }
}

/// Swift `@_silgen_name("sym") func f(…)` and `@_extern(c, "sym") func
/// f(…)` with no body.
fn swift(o: &mut Out) {
    let text = o.text;
    for (marker, lib) in [
        ("@_silgen_name(", "<silgen-name>"),
        ("@_extern(", "<c-abi>"),
    ] {
        for i in word_hits(text, marker) {
            let Some((a, b)) = balanced(text, i + marker.len() - 1) else {
                continue;
            };
            let args = split_top(&text[a..b]);
            if marker == "@_extern(" && args.first().is_none_or(|x| x.trim() != "c") {
                continue;
            }
            let sym = args.iter().find_map(|x| str_lit(x));
            let tail = text[b + 1..(b + 1024).min(text.len())].trim_start();
            let decl_end = tail.find(['{', '\n']).unwrap_or(tail.len());
            // A body makes it an export, not a declaration.
            let decl = &tail[..decl_end];
            let rest = tail[decl_end..].trim_start();
            if rest.starts_with('{') {
                continue;
            }
            let Some(fi) = decl.find("func ") else {
                continue;
            };
            let Some(name) = name_before_paren(&decl[fi..]) else {
                continue;
            };
            let name = name.trim_end_matches('<');
            o.push(
                i,
                lib,
                sym.as_deref().unwrap_or(name),
                name,
                &marker[1..marker.len() - 1],
            );
        }
    }
}

/// Julia `ccall((:f, "lib"), …)`, `ccall(:f, …)`, `@ccall lib.f(…)`: calls.
fn julia(o: &mut Out) {
    let text = o.text;
    let lib_of = |x: &str| -> String {
        let x = x.trim();
        if let Some(l) = str_lit(x) {
            return l;
        }
        const_string(text, x).unwrap_or_else(|| x.to_string())
    };
    for i in word_hits(text, "ccall(") {
        if text[..i].ends_with('@') {
            continue;
        }
        let Some((a, b)) = balanced(text, i + "ccall".len()) else {
            continue;
        };
        let args = split_top(&text[a..b]);
        let Some(target) = args.first() else { continue };
        let (sym, lib) = if let Some(inner) =
            target.strip_prefix('(').and_then(|t| t.strip_suffix(')'))
        {
            let parts = split_top(inner);
            let Some(s) = parts.first() else { continue };
            let lib = parts
                .get(1)
                .map(|l| lib_of(l))
                .unwrap_or_else(|| "<c-abi>".into());
            (s.trim().trim_start_matches(':').to_string(), lib)
        } else if let Some(s) = target.strip_prefix(':') {
            (s.to_string(), "<c-abi>".to_string())
        } else if let Some(s) = str_lit(target) {
            (s, "<c-abi>".to_string())
        } else {
            continue;
        };
        let sym = str_lit(&sym).unwrap_or(sym);
        if sym.is_empty() || !sym.chars().all(is_ident) {
            continue;
        }
        o.push(i, &lib, &sym, "", "ccall");
    }
    for i in word_hits(text, "@ccall ") {
        let rest = text[i + "@ccall ".len()..].trim_start();
        let Some(paren) = rest.find('(') else {
            continue;
        };
        let callee = rest[..paren].trim();
        if callee.contains(char::is_whitespace) || callee.is_empty() {
            continue;
        }
        let (lib, sym) = match callee.rsplit_once('.') {
            Some((l, s)) => (lib_of(l), s),
            None => ("<c-abi>".to_string(), callee),
        };
        if !sym.chars().all(is_ident) {
            continue;
        }
        o.push(i, &lib, sym, "", "@ccall");
    }
}

/// Haskell `foreign import ccall [safety] "[static] [h.h] [&]sym" name ::
/// T` (the entity string optional); `"dynamic"` and `"wrapper"` imports
/// convert function pointers and name no symbol.
fn haskell(o: &mut Out) {
    let text = o.text;
    for i in word_hits(text, "foreign import") {
        let line_start = text[..i].rfind('\n').map_or(0, |j| j + 1);
        if !text[line_start..i].trim().is_empty() {
            continue;
        }
        let rest = &text[i + "foreign import".len()..];
        let Some(dc) = rest.find("::") else { continue };
        let head = &rest[..dc];
        if head.len() > 400 {
            continue;
        }
        let mut words = head.split_whitespace();
        let conv = words.next().unwrap_or("");
        let entity = head.find('"').and_then(|q| {
            let r = &head[q + 1..];
            r.find('"').map(|e| &r[..e])
        });
        let name = head.split_whitespace().last().unwrap_or("");
        if name.is_empty() || name.ends_with('"') {
            continue;
        }
        let mut header = None;
        let mut sym = None;
        if let Some(e) = entity {
            let e = e.trim();
            if e == "dynamic" || e == "wrapper" {
                continue;
            }
            for w in e.split_whitespace() {
                match w {
                    "static" => {}
                    w if w.ends_with(".h") => header = Some(w.to_string()),
                    w => sym = Some(w.trim_start_matches('&').to_string()),
                }
            }
        }
        let lib = header.unwrap_or_else(|| format!("<{conv}>"));
        o.push(
            i,
            &lib,
            sym.as_deref().unwrap_or(name),
            name,
            "foreign-import",
        );
    }
}

/// OCaml `external name : type = "c_stub" ["native_stub"]`.
fn ocaml(o: &mut Out) {
    let text = o.text;
    for i in word_hits(text, "external ") {
        let line_start = text[..i].rfind('\n').map_or(0, |j| j + 1);
        let before = text[line_start..i].trim();
        if !(before.is_empty() || before == "val") {
            continue;
        }
        let rest = &text[i + "external ".len()..];
        let Some(colon) = rest.find(':') else {
            continue;
        };
        let name = rest[..colon]
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')');
        if name.is_empty() || !name.chars().all(|c| is_ident(c) || c == '\'') {
            continue;
        }
        let Some(eq) = rest[colon..].find('=') else {
            continue;
        };
        let stubs = &rest[colon + eq + 1..];
        let Some(sym) = stubs
            .trim_start()
            .strip_prefix('"')
            .and_then(|s| s.split('"').next())
        else {
            continue;
        };
        // `"%compare"`: a compiler primitive, not a C stub.
        if sym.starts_with('%') {
            continue;
        }
        o.push(i, "<c-stubs>", sym, name, "external");
    }
}

/// Lean `@[extern "sym"] opaque|def|constant name …`.
fn lean(o: &mut Out) {
    let text = o.text;
    for i in word_hits(text, "@[extern") {
        let Some((a, b)) = balanced(text, i + 1) else {
            continue;
        };
        let attr = &text[a..b];
        let sym = attr.split('"').nth(1);
        let tail = &text[b + 1..(b + 512).min(text.len())];
        let mut name = None;
        let mut words = tail.split_whitespace();
        while let Some(w) = words.next() {
            if matches!(w, "opaque" | "def" | "constant" | "axiom" | "abbrev") {
                name = words.next();
                break;
            }
        }
        let Some(name) = name else { continue };
        let name = name.trim_end_matches(':');
        o.push(i, "<c-ffi>", sym.unwrap_or(name), name, "extern");
    }
}

/// Zig `[pub] extern ["lib"] fn name(…)`.
fn zig(o: &mut Out) {
    let text = o.text;
    for i in word_hits(text, "extern ") {
        let line_start = text[..i].rfind('\n').map_or(0, |j| j + 1);
        let before = text[line_start..i].trim();
        if !(before.is_empty() || before == "pub") {
            continue;
        }
        let rest = &text[i + "extern ".len()..];
        let (lib, rest) = match rest.trim_start().strip_prefix('"') {
            Some(r) => {
                let Some(e) = r.find('"') else { continue };
                (r[..e].to_string(), &r[e + 1..])
            }
            None => ("<c-abi>".to_string(), rest),
        };
        let Some(f) = rest.trim_start().strip_prefix("fn ") else {
            continue;
        };
        // `fn @"fstat$INODE64"(…)`: a quoted identifier.
        let quoted_name = f
            .trim_start()
            .strip_prefix("@\"")
            .and_then(|r| r.split('"').next());
        let Some(name) = quoted_name.or_else(|| name_before_paren(f)) else {
            continue;
        };
        let at = if before == "pub" {
            line_start + text[line_start..].find("pub").unwrap_or(0)
        } else {
            i
        };
        o.push(at, &lib, name, name, "extern");
    }
}

/// Fortran `bind(c[, name="sym"])` procedures inside an `interface`
/// block: implemented in C. A `bind(c)` procedure with a body is an
/// export, not a foreign declaration.
fn fortran(o: &mut Out) {
    let text = o.text;
    let mut in_interface = false;
    let mut last_proc = String::new();
    let mut at = 0usize;
    for raw in text.split_inclusive('\n') {
        let line_at = at;
        at += raw.len();
        let l = raw
            .split('!')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if l.starts_with("interface") || (l.starts_with("abstract interface")) {
            in_interface = !l.starts_with("abstract");
            continue;
        }
        if l.starts_with("end interface") || l == "endinterface" {
            in_interface = false;
            continue;
        }
        if !in_interface {
            continue;
        }
        let kw = l
            .split(['(', ' '])
            .position(|w| w == "function" || w == "subroutine");
        if let Some(kw) = kw {
            last_proc = l
                .split(['(', ' '])
                .nth(kw + 1)
                .unwrap_or("")
                .trim()
                .to_string();
        } else if l.starts_with("end") {
            last_proc.clear();
        }
        let Some(b) = l.find("bind(c") else { continue };
        // `bind(c)` may sit on a continuation line of the header (or in
        // one `#if` branch of it): the procedure is the last header.
        let name = last_proc.clone();
        if name.is_empty() {
            continue;
        }
        let name = name.as_str();
        let orig = raw.split('!').next().unwrap_or("");
        let lower_b = orig.to_ascii_lowercase().find("bind(c").unwrap_or(b);
        let sym = orig[lower_b..]
            .split(')')
            .next()
            .and_then(|s| s.split_once('='))
            .and_then(|(_, v)| str_lit(v.trim()));
        let indent = raw.len() - raw.trim_start().len();
        o.push(
            line_at + indent,
            "<c-abi>",
            sym.as_deref().unwrap_or(name),
            name,
            "bind(c)",
        );
    }
}

/// The library an Erlang/Elixir `load_nif` call loads: its literal path
/// argument, else the last literal of the clause computing it, else the
/// module itself (`?MODULE`/`__MODULE__`).
fn nif_library(text: &str, module: &str) -> Option<String> {
    let i = word_hits(text, "load_nif(").next()?;
    let (a, b) = balanced(text, i + "load_nif".len())?;
    let args = split_top(&text[a..b]);
    let first = args.first()?;
    if let Some(l) = str_lit(first) {
        return Some(l);
    }
    // The literal inside the argument (`filename:join(Dir, "x_nif")`), or
    // in the lines computing it.
    let clause_start = text[..i]
        .rmatch_indices("\n")
        .take(8)
        .last()
        .map_or(0, |(j, _)| j);
    let scope = &text[clause_start..b];
    let mut lits = Vec::new();
    let mut s = scope;
    while let Some(q) = s.find(['"', '\'']) {
        let qc = s.as_bytes()[q];
        let r = &s[q + 1..];
        let Some(e) = r.find(qc as char) else { break };
        let lit = &r[..e];
        if !lit.is_empty() && !lit.contains(char::is_whitespace) && !lit.contains('~') {
            lits.push(lit.to_string());
        }
        s = &r[e + 1..];
    }
    if let Some(l) = lits
        .into_iter()
        .rev()
        .find(|l| l.contains("nif") || l.contains('/'))
    {
        return Some(l);
    }
    (first.contains("?MODULE") || first.contains("__MODULE__"))
        .then(|| module.to_string())
}

const NIF_STUB_MARKERS: &[&str] = &["nif_error", "nif_library_not_loaded", "not_loaded("];

/// Erlang NIF stubs: a function whose clause body only raises
/// `erlang:nif_error(…)` in a module that loads a NIF library.
fn erlang(o: &mut Out) {
    let text = o.text;
    let module = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("-module("))
        .map(|m| m.trim_end_matches(['.', ')', ' ']).to_string())
        .unwrap_or_default();
    let Some(lib) = nif_library(text, &module) else {
        return;
    };
    let mut at = 0usize;
    let mut clause: Option<(usize, String, String)> = None;
    for raw in text.split_inclusive('\n') {
        let line_at = at;
        at += raw.len();
        let code = raw.split('%').next().unwrap_or("");
        if clause.is_none()
            && raw.starts_with(|c: char| c.is_ascii_lowercase())
            && let Some(name) = name_before_paren(code)
            && code.starts_with(name)
        {
            clause = Some((line_at, name.to_string(), String::new()));
        }
        if let Some((_, _, body)) = clause.as_mut() {
            body.push_str(code);
        }
        if code.trim_end().ends_with('.')
            && let Some((start, name, body)) = clause.take()
            && NIF_STUB_MARKERS.iter().any(|m| body.contains(m))
            && !body.contains("load_nif")
        {
            o.push(start, &lib, &name, &name, "nif-stub");
        }
    }
}

/// Elixir NIF stubs: `def f(…), do: :erlang.nif_error(…)` in a module
/// that loads a NIF (`:erlang.load_nif`, or Rustler's `use Rustler,
/// crate: …`).
fn elixir(o: &mut Out) {
    let text = o.text;
    let module = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("defmodule "))
        .and_then(|m| m.split_whitespace().next())
        .unwrap_or("")
        .to_string();
    let rustler = word_hits(text, "use Rustler").next().map(|i| {
        let line = text[i..].lines().next().unwrap_or("");
        line.split("crate:")
            .nth(1)
            .map(|c| {
                let c = c.split(',').next().unwrap_or("").trim();
                str_lit(c).unwrap_or_else(|| c.trim_start_matches(':').to_string())
            })
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "<rustler>".to_string())
    });
    let Some(lib) = rustler.or_else(|| nif_library(text, &module)) else {
        return;
    };
    let lines: Vec<(usize, &str)> = {
        let mut at = 0usize;
        text.split_inclusive('\n')
            .map(|l| {
                let r = (at, l);
                at += l.len();
                r
            })
            .collect()
    };
    for (k, (line_at, raw)) in lines.iter().enumerate() {
        let t = raw.trim_start();
        let Some(rest) = t.strip_prefix("def ").or_else(|| t.strip_prefix("defp "))
        else {
            continue;
        };
        let indent = raw.len() - t.len();
        let name: String = rest
            .chars()
            .take_while(|c| is_ident(*c) || *c == '?' || *c == '!')
            .collect();
        if name.is_empty() {
            continue;
        }
        // The definition: this line, and its block up to the `end` at its
        // own indentation.
        let mut body = raw.to_string();
        if !raw.contains("do:") {
            for (_, l) in lines.iter().skip(k + 1).take(12) {
                let lt = l.trim_start();
                let li = l.len() - lt.len();
                body.push_str(l);
                if li <= indent && !lt.is_empty() {
                    break;
                }
            }
        }
        if NIF_STUB_MARKERS.iter().any(|m| body.contains(m)) && !body.contains("load_nif")
        {
            o.push(line_at + indent, &lib, &name, &name, "nif-stub");
        }
    }
}

/// Ruby FFI: `attach_function :name, [:cname,] […], :ret` inside a module
/// that `extend FFI::Library`, of the library its last `ffi_lib` names;
/// called `Module.name(…)`.
fn ruby(o: &mut Out) {
    let text = o.text;
    let mut module = String::new();
    let mut lib = String::new();
    let mut at = 0usize;
    for raw in text.split_inclusive('\n') {
        let line_at = at;
        at += raw.len();
        let t = raw.trim();
        if let Some(m) = t
            .strip_prefix("module ")
            .or_else(|| t.strip_prefix("class "))
        {
            module = m
                .split(['<', ';', ' '])
                .next()
                .unwrap_or("")
                .rsplit("::")
                .next()
                .unwrap_or("")
                .to_string();
        } else if let Some(l) = t.strip_prefix("ffi_lib") {
            let first =
                split_top(l.trim().trim_start_matches('(').trim_start_matches('['))
                    .first()
                    .map(|s| s.trim_end_matches([')', ']']).to_string())
                    .unwrap_or_default();
            lib = str_lit(&first).unwrap_or_else(|| {
                // `FFI::Library::LIBC`, `FFI::CURRENT_PROCESS`.
                match first.rsplit("::").next().unwrap_or("") {
                    "LIBC" => "libc".to_string(),
                    "CURRENT_PROCESS" => "<process>".to_string(),
                    _ => "<dynamic>".to_string(),
                }
            });
        } else if let Some(args) = t.strip_prefix("attach_function") {
            let args = args.trim().trim_start_matches('(');
            let parts = split_top(args);
            let sym_of = |x: &str| -> Option<String> {
                let x = x.trim();
                x.strip_prefix(':')
                    .map(str::to_string)
                    .or_else(|| str_lit(x))
                    .filter(|s| s.chars().all(is_ident))
            };
            let Some(name) = parts.first().and_then(|x| sym_of(x)) else {
                continue;
            };
            let cname = parts
                .get(1)
                .and_then(|x| sym_of(x))
                .unwrap_or_else(|| name.clone());
            let alias = if module.is_empty() {
                name.clone()
            } else {
                format!("{module}.{name}")
            };
            let l = if lib.is_empty() {
                "<c-abi>"
            } else {
                lib.as_str()
            };
            let indent = raw.len() - raw.trim_start().len();
            o.push(line_at + indent, l, &cname, &alias, "attach_function");
        }
    }
}

/// PHP `$ffi = FFI::cdef("int f(int);", "lib")`: called `$ffi->f(…)`.
fn php(o: &mut Out) {
    let text = o.text;
    for i in word_hits(text, "FFI::cdef(") {
        let Some((a, b)) = balanced(text, i + "FFI::cdef".len()) else {
            continue;
        };
        let args = split_top(&text[a..b]);
        let Some(decls) = args.first().and_then(|x| str_lit(x)) else {
            continue;
        };
        let lib = args
            .get(1)
            .map(|x| library_arg(text, x).unwrap_or_else(|| "<dynamic>".into()))
            .unwrap_or_else(|| "<c-abi>".into());
        // Unbound (`FFI::cdef(…)->f()`): no call key matches `<cdef>`.
        let h = assigned_name(text, i).unwrap_or_else(|| "<cdef>".to_string());
        let h = h.rsplit("->").next().unwrap_or(&h).to_string();
        for n in c_prototypes(&decls) {
            o.push(i, &lib, &n, &format!("{h}.{n}"), "FFI::cdef");
        }
    }
}

/// Perl FFI::Platypus `$ffi->attach(name => […] => 'ret')` and
/// `$ffi->attach(['cname' => 'name'] => …)`, of the library the last
/// `->lib(…)`/`lib => …` names; called `name(…)`.
fn perl(o: &mut Out) {
    let text = o.text;
    let mut libs: Vec<(usize, String)> = Vec::new();
    for pat in ["->lib(", "lib =>", "lib=>"] {
        for i in word_hits(text, pat) {
            let rest = &text[i + pat.len()..];
            let v = rest.trim_start();
            let end = v.find([')', ',', ';']).unwrap_or(v.len());
            let v = v[..end].trim();
            let lib = if v == "undef" {
                "<process>".to_string()
            } else if let Some(l) = str_lit(v) {
                l
            } else if let Some(f) = v
                .strip_prefix("find_lib_or_die(")
                .or_else(|| v.strip_prefix("find_lib("))
            {
                f.split("=>")
                    .nth(1)
                    .and_then(|x| str_lit(x.trim()))
                    .unwrap_or_else(|| "<dynamic>".into())
            } else {
                "<dynamic>".to_string()
            };
            libs.push((i, lib));
        }
    }
    libs.sort();
    for i in word_hits(text, "->attach(") {
        let Some((a, b)) = balanced(text, i + "->attach".len()) else {
            continue;
        };
        let body = text[a..b].trim_start();
        let (sym, name) = if body.starts_with('[') {
            let Some((ia, ib)) = balanced(body, 0) else {
                continue;
            };
            let parts: Vec<&str> = body[ia..ib]
                .split([','])
                .flat_map(|p| p.split("=>"))
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect();
            let (Some(s), Some(n)) = (
                parts.first().and_then(|x| str_lit(x)),
                parts.get(1).and_then(|x| str_lit(x)),
            ) else {
                continue;
            };
            (s, n)
        } else {
            let first = body
                .split("=>")
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(',');
            let n = str_lit(first).unwrap_or_else(|| first.to_string());
            if n.is_empty() || !n.chars().all(is_ident) {
                continue;
            }
            (n.clone(), n)
        };
        let lib = libs
            .iter()
            .rev()
            .find(|(at, _)| *at < i)
            .map_or("<c-abi>".to_string(), |(_, l)| l.clone());
        let stmt = text[..i].rfind(['\n', ';']).map_or(0, |j| j + 1);
        let start = stmt + (text[stmt..i].len() - text[stmt..i].trim_start().len());
        o.push(start, &lib, &sym, &name, "FFI::Platypus.attach");
    }
}

/// LuaJIT: a call through `ffi.C` (or a local bound to it) is a C
/// function of the process; `ffi.cdef[[…]]` declarations of a handle
/// bound to `ffi.load("lib")` are called `h.f(…)`.
fn lua(o: &mut Out) {
    let text = o.text;
    let mut decls = Vec::new();
    for i in word_hits(text, "ffi.cdef") {
        let rest = &text[i + "ffi.cdef".len()..];
        let r = rest.trim_start().trim_start_matches('(').trim_start();
        let body = if let Some(b) = r.strip_prefix("[[") {
            b.split("]]").next()
        } else if let Some(b) = r.strip_prefix("[=[") {
            b.split("]=]").next()
        } else {
            str_lit(r.split(')').next().unwrap_or(""))
                .map(|_| r)
                .and_then(|x| {
                    let q = x.chars().next()?;
                    x[1..].split(q).next()
                })
        };
        if let Some(b) = body {
            decls.extend(c_prototypes(b).into_iter().map(|n| (i, n)));
        }
    }
    let mut handles: Vec<(String, String)> = Vec::new();
    for i in word_hits(text, "ffi.load(") {
        let Some((a, b)) = balanced(text, i + "ffi.load".len()) else {
            continue;
        };
        let lib = split_top(&text[a..b])
            .first()
            .and_then(|x| library_arg(text, x))
            .unwrap_or_else(|| "<dynamic>".into());
        if let Some(h) = assigned_name(text, i) {
            handles.push((h, lib));
        }
    }
    // `local C = ffi.C`.
    let mut c_names = vec!["ffi.C".to_string()];
    for i in word_hits(text, "ffi.C") {
        let after = &text[i + "ffi.C".len()..];
        if after.starts_with(is_ident) || after.trim_start().starts_with(['.', '[', '('])
        {
            continue;
        }
        if let Some(h) = assigned_name(text, i) {
            c_names.push(h);
        }
    }
    for (at, n) in &decls {
        for (h, lib) in &handles {
            o.push(*at, lib, n, &format!("{h}.{n}"), "ffi.cdef");
        }
    }
    // Calls through `ffi.C`: site records.
    for c in &c_names {
        let pat = format!("{c}.");
        for i in word_hits(text, &pat) {
            if text[..i].ends_with('.') {
                continue;
            }
            let rest = &text[i + pat.len()..];
            let name: String = rest.chars().take_while(|c| is_ident(*c)).collect();
            if name.is_empty()
                || !rest[name.len()..]
                    .trim_start()
                    .starts_with(['(', '"', '\'', '{'])
            {
                continue;
            }
            o.push(i, "<ffi.C>", &name, "", "ffi.C");
        }
    }
}

/// R `.Call("sym", …, PACKAGE = "pkg")`, `.C`, `.External`, `.Fortran`:
/// calls into the package's (or the named package's) compiled code.
fn r(o: &mut Out) {
    let text = o.text;
    for api in [
        ".Call(",
        ".C(",
        ".External(",
        ".External2(",
        ".Fortran(",
        ".Call.graphics(",
    ] {
        for i in text.match_indices(api).map(|(i, _)| i) {
            if text[..i].ends_with(|c: char| is_ident(c) || c == '.') {
                continue;
            }
            let Some((a, b)) = balanced(text, i + api.len() - 1) else {
                continue;
            };
            let args = split_top(&text[a..b]);
            let Some(first) = args.first() else { continue };
            let sym = str_lit(first).unwrap_or_else(|| first.trim().to_string());
            if sym.is_empty() || !sym.chars().all(|c| is_ident(c) || c == '.') {
                continue;
            }
            let lib = args
                .iter()
                .find_map(|x| {
                    let (k, v) = x.split_once('=')?;
                    (k.trim() == "PACKAGE").then(|| str_lit(v)).flatten()
                })
                .unwrap_or_else(|| "<r-native>".into());
            o.push(i, &lib, &sym, "", ".Call");
        }
    }
}

/// C/C++ `__declspec(dllimport) T f(…);` written on the declaration
/// itself (not through a macro): of the library one `#pragma
/// comment(lib, "x")` of the file names, else `<dllimport>`.
fn dllimport(o: &mut Out) {
    let text = o.text;
    let mut pragma_libs: Vec<String> = word_hits(text, "#pragma comment(lib")
        .filter_map(|i| {
            let (a, b) = balanced(text, i + "#pragma comment".len())?;
            str_lit(split_top(&text[a..b]).get(1)?)
        })
        .collect();
    pragma_libs.sort();
    pragma_libs.dedup();
    let lib = if pragma_libs.len() == 1 {
        pragma_libs[0].clone()
    } else {
        "<dllimport>".to_string()
    };
    for i in word_hits(text, "__declspec(dllimport)") {
        let line_start = text[..i].rfind('\n').map_or(0, |j| j + 1);
        // Inside a `#define` (its own line or a `\` continuation).
        if text[line_start..i].trim_start().starts_with('#')
            || text[..line_start]
                .trim_end_matches(['\n', '\r'])
                .ends_with('\\')
        {
            continue;
        }
        let tail = &text[i..(i + 1024).min(text.len())];
        let end = tail.find([';', '{']).unwrap_or(tail.len());
        if !tail[end..].starts_with(';') {
            continue;
        }
        let decl = &tail["__declspec(dllimport)".len()..end];
        let Some(name) = name_before_paren(decl) else {
            continue;
        };
        if matches!(name, "__declspec" | "__stdcall" | "WINAPI" | "__cdecl") {
            continue;
        }
        o.push(
            line_start
                + (text[line_start..i].len() - text[line_start..i].trim_start().len()),
            &lib,
            name,
            name,
            "dllimport",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decls(lang: &str, src: &str) -> Vec<(String, String, String, String)> {
        foreign_decls(lang, src.as_bytes())
            .into_iter()
            .map(|u| (u.module, u.symbol, u.alias, u.form))
            .collect()
    }

    fn t(a: &str, b: &str, c: &str, d: &str) -> (String, String, String, String) {
        (a.into(), b.into(), c.into(), d.into())
    }

    #[test]
    fn csharp_dllimport_multi_line_and_entry_point() {
        let src = "class W {\n  [DllImport(\"user32.dll\")] static extern int MessageBox(int h);\n  [DllImport(Lib,\n     EntryPoint = \"GetTickCount64\", SetLastError = true)]\n  static extern ulong Ticks();\n  const string Lib = \"kernel32.dll\";\n  [LibraryImport(\"libz\", EntryPoint = \"compress\")]\n  private static partial int Compress(byte[] d);\n}\n";
        assert_eq!(
            decls("csharp", src),
            vec![
                t("user32.dll", "MessageBox", "MessageBox", "DllImport"),
                t("kernel32.dll", "GetTickCount64", "Ticks", "DllImport"),
                t("libz", "compress", "Compress", "LibraryImport"),
            ]
        );
    }

    #[test]
    fn c_prototypes_name_functions_only() {
        assert_eq!(
            c_prototypes(
                "typedef int (*cb)(int);\nint add(int a, int b);\nstruct s { int x; };\ndouble *sqrt_p(double);\n#define X 1\nvoid (*fp)(void);\n"
            ),
            vec!["add".to_string(), "sqrt_p".to_string()]
        );
    }

    #[test]
    fn haskell_entity_strings() {
        let src = "foreign import ccall \"math.h sin\" c_sin :: Double -> Double\nforeign import ccall unsafe \"getpid\" getpid :: IO Int\nforeign import ccall \"wrapper\" mk :: X -> IO (FunPtr X)\nforeign import capi \"&free\"\n  p_free :: FunPtr (Ptr a -> IO ())\n";
        assert_eq!(
            decls("haskell", src),
            vec![
                t("math.h", "sin", "c_sin", "foreign-import"),
                t("<ccall>", "getpid", "getpid", "foreign-import"),
                t("<capi>", "free", "p_free", "foreign-import"),
            ]
        );
    }

    #[test]
    fn fortran_bind_c_only_in_interfaces() {
        let src = "module m\n  interface\n    function c_abs(x) bind(c, name=\"abs\") result(r)\n    end function\n  end interface\ncontains\n  subroutine exported() bind(c)\n  end subroutine\nend module\n";
        assert_eq!(
            decls("fortran", src),
            vec![t("<c-abi>", "abs", "c_abs", "bind(c)")]
        );
    }

    #[test]
    fn fortran_bind_c_on_a_continuation_line() {
        let src = "interface\n  function chdir_(path) result(stat) &\n#ifndef _WIN32\n      bind(C, name=\"chdir\")\n#else\n      bind(C, name=\"_chdir\")\n#endif\n  end function\nend interface\n";
        assert_eq!(
            decls("fortran", src),
            vec![
                t("<c-abi>", "chdir", "chdir_", "bind(c)"),
                t("<c-abi>", "_chdir", "chdir_", "bind(c)"),
            ]
        );
    }

    #[test]
    fn ocaml_primitives_are_not_c_stubs() {
        let src = "external compare : 'a -> 'a -> int = \"%compare\"\nexternal getpid : unit -> int = \"unix_getpid\"\n";
        assert_eq!(
            decls("ocaml", src),
            vec![t("<c-stubs>", "unix_getpid", "getpid", "external")]
        );
    }

    #[test]
    fn zig_quoted_names_and_no_strings_or_comments() {
        let src = "pub extern \"c\" fn @\"fstat$INODE64\"(fd: c_int) c_int;\n/// `extern \"c\" fn write(...)` in a comment\nconst s = \\\\extern \"c\" fn foo() void;\n;\n";
        assert_eq!(
            decls("zig", src),
            vec![t("c", "fstat$INODE64", "fstat$INODE64", "extern")]
        );
    }

    #[test]
    fn koffi_calling_convention_is_not_the_symbol() {
        let src = "const lib = koffi.load('user32.dll');\nconst M = lib.func('__stdcall', 'MessageBoxA', 'int', ['void *']);\n";
        let got = foreign_decls("javascript", src.as_bytes());
        assert!(got.iter().any(|u| u.symbol == "MessageBoxA"), "{got:?}");
        assert!(!got.iter().any(|u| u.symbol.contains("stdcall")), "{got:?}");
    }

    #[test]
    fn js_tables_and_koffi() {
        let src = "const lib = koffi.load('user32.dll');\nconst MessageBoxA = lib.func('int __stdcall MessageBoxA(void *h)');\nconst libm = ffi.Library('libm', { 'ceil': ['double', ['double']], floor: ['double', []] });\nconst d = Deno.dlopen(\"libfoo.so\", { add: { parameters: [], result: \"i32\" } });\n";
        assert_eq!(
            decls("javascript", src),
            vec![
                t("user32.dll", "MessageBoxA", "MessageBoxA", "koffi.func"),
                t("libm", "ceil", "libm.ceil", "ffi.Library"),
                t("libm", "floor", "libm.floor", "ffi.Library"),
                t("libfoo.so", "add", "d.symbols.add", "Deno.dlopen"),
            ]
        );
    }
}
