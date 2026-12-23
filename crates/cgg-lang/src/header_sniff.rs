//! Reading the text of a `.h` file for C++ (see `detect::header_verdict`).
//!
//! The input has had its comments and literals removed. [`code_lines`]
//! drops the preprocessor's own lines and says which code only a C++
//! compiler sees (`#ifdef __cplusplus`); [`declares_cpp`] reads what is
//! left as declarations and answers whether one of them is not C: a struct
//! with a member function, a reference parameter, an operator.

/// One line of a header: a directive the scanners follow, or code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Line<'a> {
    Code(&'a str),
    /// A line of a macro's replacement list.
    Macro(&'a str),
    Include(&'a str),
    If,
    Else,
    Endif,
}

/// What one branch of a conditional says about the language reading it.
#[derive(Clone, Copy, PartialEq)]
enum Reader {
    /// Only a C++ compiler reads the branch.
    Cpp,
    /// Only nvcc or hipcc reads it. They compile C++, but a helper written
    /// for them (`ggml.h`'s one template) leaves a C header a C one.
    Gpu,
    /// Only a C compiler reads it.
    C,
    Either,
}

/// How far into a header C also reads its C++ part counts. A wrapper below
/// a long C API (a `namespace` of `using`s) does not make the API C++.
const GUARDED_BYTES: usize = 8192;

/// The lines of a header a C compiler reads, or all of them when a C
/// compiler reads no code in it, and then the code `#ifdef __cplusplus`
/// guards within the first [`GUARDED_BYTES`]. `None` when the header refuses a C one
/// (`#ifndef __cplusplus` / `#error`).
pub(crate) fn code_lines(stripped: &str) -> Option<(Vec<Line<'_>>, Vec<&str>)> {
    let mut out = Vec::new();
    let mut c_code = false;
    // Per open conditional: who reads the current branch, and whether the
    // other branch is read by exactly the others.
    let mut conds: Vec<(Reader, bool)> = Vec::new();
    let mut continued = false;
    for raw in stripped.lines() {
        let t = raw.trim();
        let read_by = |by| conds.iter().any(|(r, _)| *r == by);
        let gpu = read_by(Reader::Gpu);
        let cpp_only = gpu || read_by(Reader::Cpp);
        // Lines only C++ reads are dropped at the end, if at all.
        let mut push = |l| out.push((l, cpp_only, gpu));
        let was_continued = continued;
        continued = t.ends_with('\\') && (was_continued || t.starts_with('#'));
        if t.is_empty() {
            continue;
        }
        if was_continued {
            push(Line::Macro(t));
            continue;
        }
        let Some(directive) = t.strip_prefix('#') else {
            c_code |= !cpp_only;
            push(Line::Code(t));
            continue;
        };
        let directive = directive.trim_start();
        let word_end = directive
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(directive.len());
        let (word, rest) = directive.split_at(word_end);
        match word {
            "if" | "ifdef" | "ifndef" => {
                conds.push(branch_reader(word, rest));
                out.push((Line::If, false, false));
            }
            "elif" | "elifdef" | "elifndef" => {
                if let Some(top) = conds.last_mut() {
                    let next = branch_reader(word.trim_start_matches("el"), rest);
                    *top = match (*top, next) {
                        // `#ifdef __cplusplus` / `#elif X`: C from here on.
                        ((Reader::Cpp, true), (Reader::Either, _)) => (Reader::C, false),
                        ((Reader::C, true), (Reader::Either, _)) => (Reader::Cpp, false),
                        (_, (r, _)) => (r, false),
                    };
                }
                out.push((Line::Else, false, false));
            }
            "else" => {
                if let Some(top) = conds.last_mut() {
                    *top = match *top {
                        (Reader::Cpp, true) => (Reader::C, false),
                        (Reader::C, true) => (Reader::Cpp, false),
                        _ => (Reader::Either, false),
                    };
                }
                out.push((Line::Else, false, false));
            }
            "endif" => {
                conds.pop();
                out.push((Line::Endif, false, false));
            }
            "error" if conds.last() == Some(&(Reader::C, true)) => return None,
            "include" => push(Line::Include(t)),
            "define" => push(Line::Macro(rest)),
            _ => {}
        }
    }
    let guarded = out
        .iter()
        .filter_map(|(l, cpp_only, gpu)| match l {
            Line::Code(t) if *cpp_only && !gpu => Some(*t),
            _ => None,
        })
        .take_while(|t| t.as_ptr() as usize - stripped.as_ptr() as usize <= GUARDED_BYTES)
        .collect();
    let read = out
        .into_iter()
        .filter(|(_, cpp_only, _)| !(c_code && *cpp_only))
        .map(|(l, _, _)| l)
        .collect();
    Some((read, guarded))
}

/// Who reads the branch a condition opens, and whether the condition is
/// about nothing else.
fn branch_reader(word: &str, cond: &str) -> (Reader, bool) {
    let c: String = cond.chars().filter(|c| !c.is_whitespace()).collect();
    if !c.contains("__cplusplus") {
        // nvcc and hipcc read C++.
        let gpu = matches!(
            c.replace("defined", "").trim_matches(['(', ')']),
            "__CUDACC__" | "__HIPCC__" | "__HIP__"
        );
        return match word {
            "if" | "ifdef" if gpu => (Reader::Gpu, false),
            _ => (Reader::Either, false),
        };
    }
    match word {
        "ifdef" => return (Reader::Cpp, true),
        "ifndef" => return (Reader::C, true),
        _ => {}
    }
    let bare = c.replace("defined", "").replace(['(', ')'], "");
    match bare.as_str() {
        "__cplusplus" => (Reader::Cpp, true),
        "!__cplusplus" => (Reader::C, true),
        // One of several alternatives: a C compiler may take it too.
        _ if bare.contains("||") => (Reader::Either, false),
        _ if bare.contains("!__cplusplus") => (Reader::C, false),
        _ => (Reader::Cpp, false),
    }
}

/// What an open `{` holds.
#[derive(Clone)]
struct Scope<'a> {
    kind: ScopeKind,
    /// Tokens of the statement being read in it.
    stmt: Vec<&'a str>,
}

#[derive(Clone)]
enum ScopeKind {
    /// Declarations: the file, an `extern "C"` block.
    Outer,
    /// A struct, union or class body, with its name when it has one, and
    /// whether a member no C struct has was read in it. That counts once
    /// the body closes, so a brace left open by a conditional cannot turn
    /// the rest of a C header into members.
    Record { name: String, cpp: bool },
    /// A function body, an enumerator list or an initializer.
    Opaque,
}

/// Whether the code declares something C has no form for. Conditional
/// branches are read as alternatives: each starts from the braces open
/// where the first one did.
pub(crate) fn declares_cpp(lines: &[Line<'_>]) -> bool {
    let outer = || Scope {
        kind: ScopeKind::Outer,
        stmt: Vec::new(),
    };
    let mut scopes = vec![outer()];
    let mut saved: Vec<Vec<Scope<'_>>> = Vec::new();
    for line in lines {
        let code = match line {
            Line::Code(t) => t,
            Line::Include(_) | Line::Macro(_) => continue,
            Line::If => {
                saved.push(scopes.clone());
                continue;
            }
            Line::Else => {
                if let Some(s) = saved.last() {
                    scopes.clone_from(s);
                }
                continue;
            }
            Line::Endif => {
                saved.pop();
                continue;
            }
        };
        for tok in tokens(code) {
            let Some(top) = scopes.last_mut() else {
                scopes.push(outer());
                continue;
            };
            match tok {
                "{" => {
                    // A brace inside parentheses is an argument.
                    let kind = if open_parens(&top.stmt) > 0 {
                        ScopeKind::Opaque
                    } else {
                        match &mut top.kind {
                            ScopeKind::Opaque => ScopeKind::Opaque,
                            k => match opened(&top.stmt) {
                                Opened::Cpp => return true,
                                Opened::Record(name) => {
                                    ScopeKind::Record { name, cpp: false }
                                }
                                Opened::Linkage => ScopeKind::Outer,
                                Opened::Other => {
                                    match k {
                                        ScopeKind::Record { name, cpp } => {
                                            *cpp |= is_cpp_member(&top.stmt, name, true);
                                        }
                                        _ if is_cpp_declaration(&top.stmt) => {
                                            return true;
                                        }
                                        _ => {}
                                    }
                                    ScopeKind::Opaque
                                }
                            },
                        }
                    };
                    let body = !matches!(kind, ScopeKind::Record { .. })
                        && top.stmt.last().is_some_and(|t| *t == ")");
                    if body && open_parens(&top.stmt) == 0 {
                        // A function's body ends its declaration.
                        top.stmt.clear();
                    }
                    scopes.push(Scope {
                        kind,
                        stmt: Vec::new(),
                    });
                }
                "}" => {
                    if let ScopeKind::Record { cpp: true, .. } = top.kind {
                        return true;
                    }
                    if scopes.len() > 1 {
                        scopes.pop();
                        // `struct S { … } x;` goes on after the brace.
                        if let Some(up) = scopes.last_mut()
                            && !up.stmt.is_empty()
                        {
                            up.stmt.push("}");
                        }
                    }
                }
                ";" if open_parens(&top.stmt) == 0 => {
                    match &mut top.kind {
                        ScopeKind::Record { name, cpp } => {
                            *cpp |= is_cpp_member(&top.stmt, name, false);
                        }
                        ScopeKind::Outer if is_cpp_declaration(&top.stmt) => return true,
                        _ => {}
                    }
                    top.stmt.clear();
                }
                _ => {
                    if matches!(top.kind, ScopeKind::Opaque) {
                        continue;
                    }
                    if tok == ":"
                        && let ScopeKind::Record { cpp, .. } = &mut top.kind
                        && let [kw] = top.stmt.as_slice()
                        && matches!(*kw, "public" | "private" | "protected")
                    {
                        *cpp = true;
                        top.stmt.clear();
                        continue;
                    }
                    // Nothing read below needs more of a statement.
                    if top.stmt.len() < 512 {
                        top.stmt.push(tok);
                    }
                }
            }
        }
    }
    false
}

/// Words, numbers included, and single punctuation characters (`::` is
/// one token).
fn tokens(line: &str) -> impl Iterator<Item = &str> {
    let mut rest = line;
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        let first = rest.chars().next()?;
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let end = if word(first) {
            rest.find(|c: char| !word(c)).unwrap_or(rest.len())
        } else if rest.starts_with("::") {
            2
        } else {
            first.len_utf8()
        };
        let (tok, tail) = rest.split_at(end);
        rest = tail;
        Some(tok)
    })
}

fn is_name(tok: &str) -> bool {
    tok.starts_with(|c: char| c.is_alphabetic() || c == '_')
}

/// A macro or compiler attribute by its spelling: `ALIGNED`,
/// `__attribute__`, `_Alignas`, `alignas`.
fn is_annotation(tok: &str) -> bool {
    is_name(tok)
        && (tok.starts_with('_')
            || matches!(tok, "alignas" | "sizeof" | "typeof" | "static_assert")
            || !tok.contains(|c: char| c.is_ascii_lowercase()))
}

fn open_parens(stmt: &[&str]) -> usize {
    stmt.iter().fold(0usize, |d, t| match *t {
        "(" | "[" => d + 1,
        ")" | "]" => d.saturating_sub(1),
        _ => d,
    })
}

enum Opened {
    /// A record body, named or not.
    Record(String),
    /// A record with a base clause, or one written `class`.
    Cpp,
    /// `extern "C" {`: the literal is gone from the text.
    Linkage,
    Other,
}

/// What the `{` after `head` opens.
fn opened(head: &[&str]) -> Opened {
    if matches!(head, [e] if *e == "extern") {
        return Opened::Linkage;
    }
    if head.iter().any(|t| *t == "=" || *t == "enum") {
        return Opened::Other;
    }
    let Some(kw) = head
        .iter()
        .position(|t| matches!(*t, "struct" | "union" | "class"))
    else {
        return Opened::Other;
    };
    let is_class = head[kw] == "class";
    let mut depth = 0usize;
    let mut name = String::new();
    for (i, t) in head.iter().enumerate().skip(kw + 1) {
        match *t {
            "(" => {
                // `struct S f(int x) {` is a function returning one.
                if depth == 0 && !is_annotation(head[i - 1]) {
                    return Opened::Other;
                }
                depth += 1;
            }
            ")" => depth = depth.saturating_sub(1),
            "*" if depth == 0 => return Opened::Other,
            ":" if depth == 0 => return Opened::Cpp,
            t if depth == 0 && is_name(t) && (name.is_empty() || !is_annotation(t)) => {
                name = t.to_string();
            }
            _ => {}
        }
    }
    if is_class && !name.is_empty() {
        return Opened::Cpp;
    }
    Opened::Record(name)
}

/// Whether a statement of a record body (`body` when a `{` follows it) is
/// one no C struct holds.
fn is_cpp_member(stmt: &[&str], record: &str, body: bool) -> bool {
    let Some(first) = stmt.first() else {
        return false;
    };
    let second_is_name = stmt.get(1).is_some_and(|t| is_name(t));
    match *first {
        "static" | "friend" | "explicit" | "mutable" | "inline" | "typedef"
        | "virtual" | "using"
            if second_is_name =>
        {
            return true;
        }
        "~" => return true,
        "struct" | "union" | "enum" | "class" if stmt.contains(&"}") => {
            return false;
        }
        _ => {}
    }
    if has_operator_name(stmt) {
        return true;
    }
    match declarator(stmt) {
        Some(d) if !record.is_empty() && d.name == record && d.before == 0 => {
            body || d.takes_params
        }
        Some(d) => d.before > 0 && !is_annotation(d.name) && (body || d.takes_params),
        None => false,
    }
}

/// Whether a file-scope declaration is not C.
fn is_cpp_declaration(stmt: &[&str]) -> bool {
    if let [kw, name] = stmt
        && *kw == "class"
        && is_name(name)
    {
        return true;
    }
    if has_operator_name(stmt) {
        return true;
    }
    declarator(stmt).is_some_and(|d| {
        d.before > 0 && !is_annotation(d.name) && d.takes_params && d.cpp_params
    })
}

/// `operator==(`, `operator[](`, `operator()(`: the keyword, the symbol
/// and a parameter list. `operator` alone is an ordinary C name.
fn has_operator_name(stmt: &[&str]) -> bool {
    stmt.iter().enumerate().any(|(i, t)| {
        if *t != "operator" {
            return false;
        }
        let rest = &stmt[i + 1..];
        let symbol = match rest {
            [a, b, ..] if *a == "(" && *b == ")" => 2,
            [a, b, ..] if *a == "[" && *b == "]" => 2,
            _ => rest
                .iter()
                .take_while(|t| t.len() == 1 && "+-*/%^&|~!=<>,".contains(*t))
                .count(),
        };
        symbol > 0
            && rest.get(symbol).is_some_and(|t| *t == "(")
            && rest.get(symbol + 1).is_none_or(|t| *t != "*")
    })
}

struct Declarator<'a> {
    name: &'a str,
    /// Type words written before the name.
    before: usize,
    /// The list reads as parameters: empty, `void`, or a type and a name.
    takes_params: bool,
    /// One is a reference or has a default value.
    cpp_params: bool,
}

/// The function a statement declares: `type name(params)` with only
/// qualifiers after it. A function pointer, a bit-field, an array and an
/// annotated field are none.
fn declarator<'a>(stmt: &[&'a str]) -> Option<Declarator<'a>> {
    let mut depth = 0usize;
    let mut open = None;
    for (i, t) in stmt.iter().enumerate() {
        match *t {
            "(" if depth == 0 && i > 0 && is_name(stmt[i - 1]) => {
                // `__attribute__((x)) int f(…)`: go on to the name.
                let lead = is_annotation(stmt[i - 1])
                    && stmt[i..]
                        .iter()
                        .position(|t| *t == ")")
                        .is_some_and(|e| stmt[i + e + 1..].contains(&"("));
                if !lead {
                    open = Some(i);
                    break;
                }
                depth += 1;
            }
            "(" | "[" => depth += 1,
            ")" | "]" => depth = depth.saturating_sub(1),
            "=" | ":" | "," | "}" if depth == 0 => return None,
            _ => {}
        }
    }
    let open = open?;
    let mut depth = 0usize;
    let close = open
        + stmt[open..].iter().position(|t| {
            match *t {
                "(" | "[" => depth += 1,
                ")" | "]" => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0
        })?;
    // `void (*f)(int)`, `int (*p)[3]`, `LIST_ENTRY(x) link`.
    let tail = &stmt[close + 1..];
    let qualifier = |t: &str| {
        matches!(t, "const" | "noexcept" | "override" | "final" | "&") || is_annotation(t)
    };
    if tail.first().is_some_and(|t| *t == "=") {
        // `= 0`, `= default`, `= delete`.
        if !matches!(tail, [_, v] if matches!(*v, "0" | "default" | "delete")) {
            return None;
        }
    } else if tail.first().is_some_and(|t| *t != ":" && !qualifier(t)) {
        return None;
    }
    let params = &stmt[open + 1..close];
    let (takes_params, cpp_params) = read_params(params);
    Some(Declarator {
        name: stmt[open - 1],
        before: stmt[..open - 1]
            .iter()
            .filter(|t| is_name(t) && !matches!(**t, "return" | "goto" | "else"))
            .count(),
        takes_params,
        cpp_params,
    })
}

/// Whether a parenthesised list is parameters, and whether one is C++'s.
fn read_params(params: &[&str]) -> (bool, bool) {
    if params.is_empty() {
        return (true, false);
    }
    let builtin = |t: &str| {
        matches!(
            t,
            "void"
                | "char"
                | "short"
                | "int"
                | "long"
                | "float"
                | "double"
                | "bool"
                | "signed"
                | "unsigned"
                | "const"
                | "struct"
        )
    };
    let mut depth = 0usize;
    let mut typed = false;
    let mut cpp = false;
    let mut start = 0;
    for i in 0..=params.len() {
        let t = params.get(i).copied();
        match t {
            Some("(" | "[" | "<") => depth += 1,
            Some(")" | "]" | ">") => depth = depth.saturating_sub(1),
            _ => {}
        }
        if t.is_some() && !(t == Some(",") && depth == 0) {
            continue;
        }
        let one = &params[start..i];
        start = i + 1;
        let default = one.iter().position(|t| *t == "=");
        let decl = &one[..default.unwrap_or(one.len())];
        let is_typed = decl.iter().any(|t| builtin(t))
            || decl.windows(2).any(|w| is_name(w[0]) && is_name(w[1]))
            || decl
                .iter()
                .position(|t| *t == "*" || *t == "&")
                .is_some_and(|p| {
                    p > 0
                        && decl[p + 1..]
                            .iter()
                            .all(|t| is_name(t) || *t == "*" || *t == "&")
                });
        typed |= is_typed;
        // `const T &x`, `T &x`, `T &`: the reference ends the type.
        let by_ref = decl.iter().rposition(|t| *t == "&").is_some_and(|p| {
            p > 0
                && (is_name(decl[p - 1]) || matches!(decl[p - 1], ">" | "&" | "*"))
                && matches!(&decl[p + 1..], [] | [_])
                && decl[p + 1..].iter().all(|t| is_name(t))
        });
        cpp |= by_ref || (default.is_some() && is_typed);
    }
    (typed, cpp)
}
