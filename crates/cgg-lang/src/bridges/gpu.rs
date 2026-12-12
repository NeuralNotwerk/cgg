//! CUDA and HIP kernel launches. The host never calls a kernel the way
//! the grammar sees a call: `k<<<grid, block>>>(args)` parses as nested
//! comparisons, `hipLaunchKernelGGL(k, …)` and `cudaLaunchKernel((void*)k,
//! …)` pass the kernel as a value, and the driver API loads it by name
//! (`cuModuleGetFunction(&f, module, "k")`). Each is read here as a
//! `channel-call` keyed by the kernel's name (protocol [`PROTOCOL`], space
//! [`SPACE`]); the server side is the `cuda` and `hip` rules' `__global__`
//! entries, keyed by their own name (`NameKey::Function`), so the linker
//! narrows same-named kernels to the copies nearest the launch.
//!
//! A function-like macro whose body launches one of its parameters
//! (`#define LAUNCH(K) hipLaunchKernelGGL(K, …)`) launches the argument
//! each invocation in the same file passes there. A load by name reaches
//! only kernels in the loading file's directory or below
//! ([`LOAD_DETAIL`]).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use cgg_core::facts::ViewRef;
use regex::Regex;

use super::{Source, matching, string_value, word_start};

pub const PROTOCOL: &str = "gpu-launch";
pub const SPACE: &str = "kernel";

/// Launch calls that take the kernel itself, and the argument holding it.
const LAUNCH_APIS: &[(&str, usize)] = &[
    ("cudaLaunch", 0),
    ("cudaLaunchKernel", 0),
    ("cudaLaunchCooperativeKernel", 0),
    ("cudaLaunchKernelEx", 1),
    ("cudaLaunchKernelExC", 1),
    ("hipLaunchKernelGGL", 0),
    ("hipExtLaunchKernelGGL", 0),
    ("hipLaunchKernel", 0),
    ("hipExtLaunchKernel", 0),
    ("hipLaunchCooperativeKernel", 0),
    ("hipLaunchKernelEx", 1),
    ("hipLaunchKernelExC", 1),
];

/// Calls that look a kernel up by its (unmangled or mangled) name in a
/// loaded module or library, and the argument holding the name.
const LOAD_APIS: &[(&str, usize)] = &[
    ("cuModuleGetFunction", 2),
    ("cuLibraryGetKernel", 2),
    ("cudaLibraryGetKernel", 2),
    ("hipModuleGetFunction", 2),
];

/// Marks a key read from a load by name: the module was built from a
/// source beside the loader, so only kernels in the loading file's
/// directory or below answer it (a name compiled at runtime from a string
/// is in no file at all).
pub const LOAD_DETAIL: &str = "\nscope=dir";

/// Wrappers around a kernel name that leave it the kernel
/// (`HIP_KERNEL_NAME(k<T>)`, `HIP_SYMBOL(k)`).
const NAME_WRAPPERS: &[&str] = &["HIP_KERNEL_NAME", "HIP_SYMBOL"];

pub fn applies(language: &str, text: &str) -> bool {
    matches!(language, "c" | "cpp")
        && (text.contains("<<<")
            || text.contains("Launch")
            || text.contains("launch")
            || text.contains("LAUNCH")
            || text.contains("GetFunction")
            || text.contains("GetKernel"))
}

static API: LazyLock<Regex> = LazyLock::new(|| {
    let names: Vec<&str> = LAUNCH_APIS
        .iter()
        .chain(LOAD_APIS)
        .map(|(n, _)| *n)
        .collect();
    Regex::new(&format!(r"\b({})\s*\(", names.join("|"))).unwrap()
});
static DEFINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*#[ \t]*define[ \t]+([A-Za-z_]\w*)\(([^)]*)\)").unwrap()
});

/// One launch read from text: the kernel expression's normalized name
/// and the byte the site starts at.
struct Launch {
    kernel: String,
    at: usize,
    /// Looked up by name in a loaded module (`cuModuleGetFunction`).
    load: bool,
}

/// What a launching macro launches: one of its parameters, or a kernel
/// it names itself.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MacroLaunch {
    Param(usize),
    Kernel { name: String, load: bool },
}

pub(crate) fn collect(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    let mut emit = |kernel: &str, at: usize, load: bool, detail: &str| {
        out.extend(src.call(PROTOCOL, SPACE, kernel, at).map(|mut v| {
            if load {
                v.detail.push_str(LOAD_DETAIL);
            }
            v.detail.push_str(detail);
            v
        }));
    };

    // Function-like macros: what each launches, its body's span, its
    // parameters.
    struct Define<'t> {
        name: &'t str,
        params: Vec<&'t str>,
        span: (usize, usize),
        launches: Vec<MacroLaunch>,
    }
    let mut defines: Vec<Define<'_>> = Vec::new();
    for c in DEFINE.captures_iter(m) {
        let whole = c.get(0).unwrap();
        let end = define_end(m, whole.end());
        let params: Vec<&str> = c
            .get(2)
            .unwrap()
            .as_str()
            .split(',')
            .map(str::trim)
            .collect();
        let mut launched: Vec<MacroLaunch> = launches(&m[whole.end()..end], true)
            .into_iter()
            .map(|l| match params.iter().position(|p| *p == l.kernel) {
                Some(i) => MacroLaunch::Param(i),
                None => MacroLaunch::Kernel {
                    name: l.kernel,
                    load: l.load,
                },
            })
            .collect();
        launched.sort();
        launched.dedup();
        defines.push(Define {
            name: c.get(1).unwrap().as_str(),
            params,
            span: (whole.start(), end),
            launches: launched,
        });
    }
    let spans: Vec<(usize, usize)> = defines.iter().map(|d| d.span).collect();
    let body_of = |at: usize| spans.iter().position(|(s, e)| *s <= at && at < *e);
    // A macro invoking a launching macro launches too (`DISPATCH(...)`
    // around `LAUNCH(k, ...)`): what the inner one launches, its
    // parameters mapped through the invocation's arguments.
    for _ in 0..4 {
        let mut grew = false;
        for i in 0..defines.len() {
            if defines[i].launches.is_empty() {
                continue;
            }
            for (at, args) in invocations(m, defines[i].name) {
                let Some(outer) = body_of(at).filter(|o| *o != i) else {
                    continue;
                };
                let inner = defines[i].launches.clone();
                for l in inner {
                    let add: Vec<MacroLaunch> = match l {
                        MacroLaunch::Kernel { .. } => vec![l],
                        MacroLaunch::Param(slot) => {
                            let arg = args.get(slot).map(|(_, a)| a.trim()).unwrap_or("");
                            match defines[outer].params.iter().position(|p| *p == arg) {
                                Some(j) => vec![MacroLaunch::Param(j)],
                                None => kernel_names(arg)
                                    .into_iter()
                                    .map(|name| MacroLaunch::Kernel { name, load: false })
                                    .collect(),
                            }
                        }
                    };
                    for a in add {
                        if !defines[outer].launches.contains(&a) {
                            defines[outer].launches.push(a);
                            grew = true;
                        }
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }

    // Launches written in code (not in a macro body), a kernel held in a
    // local read back to what was assigned to it, and a launch of the
    // enclosing function's own parameter recorded as a launcher.
    let mut launchers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for l in launches(m, false) {
        if body_of(l.at).is_some() {
            continue;
        }
        if l.load {
            emit(&l.kernel, l.at, true, "");
            continue;
        }
        let func = enclosing_function(m, l.at);
        if let Some((fname, params, _)) = &func
            && let Some(slot) = params.iter().position(|p| *p == l.kernel)
        {
            let slots = launchers.entry(fname.to_string()).or_default();
            if !slots.contains(&slot) {
                slots.push(slot);
            }
            continue;
        }
        let from = func.as_ref().map_or(l.at.saturating_sub(8192), |f| f.2);
        let mut assigned = assigned_kernels(&m[from..l.at], &l.kernel);
        if assigned.is_empty() {
            // A lambda's body: the local may be the enclosing function's.
            let mut wide = l.at.saturating_sub(8192);
            while !m.is_char_boundary(wide) {
                wide += 1;
            }
            assigned = assigned_kernels(&m[wide..l.at], &l.kernel);
        }
        if assigned.is_empty() {
            emit(&l.kernel, l.at, false, "");
        } else {
            for k in assigned {
                emit(&k, l.at, false, "");
            }
        }
    }

    // A launching macro handed by name to another macro
    // (`DISPATCH_BY_DTYPE(t, CALL_K)`) is invoked by it: the kernels it
    // names itself launch there.
    for d in defines.iter().filter(|d| !d.launches.is_empty()) {
        for (at, _) in m.match_indices(d.name) {
            let before = m[..at].trim_end();
            let after = m[at + d.name.len()..].trim_start();
            if !word_start(m, at)
                || body_of(at).is_some()
                || !before.ends_with([',', '('])
                || !after.starts_with([',', ')'])
            {
                continue;
            }
            for l in &d.launches {
                if let MacroLaunch::Kernel { name, load } = l {
                    emit(name, at, *load, "");
                }
            }
        }
    }
    // Invocations of launching macros, in code.
    for d in defines.iter().filter(|d| !d.launches.is_empty()) {
        for (at, args) in invocations(m, d.name) {
            if body_of(at).is_some() {
                continue;
            }
            for l in &d.launches {
                match l {
                    MacroLaunch::Kernel { name, load } => emit(name, at, *load, ""),
                    MacroLaunch::Param(slot) => {
                        for k in args
                            .get(*slot)
                            .map(|(_, a)| kernel_names(a))
                            .unwrap_or_default()
                        {
                            emit(&k, at, false, "");
                        }
                    }
                }
            }
        }
    }

    // Calls of launcher functions (this file's, or any whose name says it
    // launches, for a launcher another file defines). A call handing on
    // the enclosing function's own parameter makes that function a
    // launcher too (`launchPdl(k, …) { launchPdlSlots(k, …); }`), so the
    // calls are read to a fixed point first; then each kernel-shaped
    // argument is keyed `via=<launcher>`, `slot=<i>`, and the linker keeps
    // those a recorded launcher takes there.
    struct LaunchCall<'t> {
        callee: &'t str,
        at: usize,
        args: Vec<(usize, &'t str)>,
        func: Option<(&'t str, Vec<&'t str>, usize)>,
    }
    let mut calls: Vec<LaunchCall<'_>> = Vec::new();
    for c in CALL.captures_iter(m) {
        let name = c.get(1).unwrap();
        let callee = name.as_str();
        if LAUNCH_APIS
            .iter()
            .chain(LOAD_APIS)
            .any(|(n, _)| *n == callee)
            || !word_start(m, name.start())
            || body_of(name.start()).is_some()
            || defines.iter().any(|d| d.name == callee)
            || matches!(
                callee,
                "if" | "for" | "while" | "switch" | "return" | "sizeof"
            )
        {
            continue;
        }
        let open = c.get(0).unwrap().end() - 1;
        let Some(close) = matching(m, open) else {
            continue;
        };
        calls.push(LaunchCall {
            callee,
            at: name.start(),
            args: launch_args(&m[open + 1..close - 1]),
            func: None,
        });
    }
    let is_launcher = |launchers: &BTreeMap<String, Vec<usize>>, callee: &str| {
        launchers.contains_key(callee) || callee.to_ascii_lowercase().contains("launch")
    };
    for _ in 0..4 {
        let mut grew = false;
        for call in calls.iter_mut() {
            if !is_launcher(&launchers, call.callee) {
                continue;
            }
            if call.func.is_none() {
                call.func = enclosing_function(m, call.at);
            }
            let Some((fname, params, _)) = &call.func else {
                continue;
            };
            if *fname == call.callee {
                continue;
            }
            let own = launchers.get(call.callee).cloned();
            for (slot, (_, arg)) in call.args.iter().enumerate().take(4) {
                if own.as_ref().is_some_and(|slots| !slots.contains(&slot)) {
                    continue;
                }
                if let Some(j) = params.iter().position(|p| *p == arg.trim()) {
                    let slots = launchers.entry(fname.to_string()).or_default();
                    if !slots.contains(&j) {
                        slots.push(j);
                        grew = true;
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }
    for call in &calls {
        if !is_launcher(&launchers, call.callee) {
            continue;
        }
        let own = launchers.get(call.callee);
        for (slot, (_, arg)) in call.args.iter().enumerate().take(4) {
            if own.is_some_and(|slots| !slots.contains(&slot)) {
                continue;
            }
            let arg = arg.trim();
            if call
                .func
                .as_ref()
                .is_some_and(|(_, params, _)| params.contains(&arg))
            {
                continue;
            }
            for k in kernel_names(arg) {
                emit(
                    &k,
                    call.at,
                    false,
                    &format!("\nvia={}\nslot={slot}", call.callee),
                );
            }
        }
    }
    for (name, slots) in &launchers {
        for slot in slots {
            out.push(ViewRef {
                kind: LAUNCHER_KIND.into(),
                name: name.clone(),
                site_line: 0,
                site_byte: 0,
                detail: format!("slot={slot}"),
            });
        }
    }
}

/// View ref kind: a function that launches its parameter `slot`
/// (`template <typename K> void launch(K kernel, …) { kernel<<<…>>>(…); }`).
pub const LAUNCHER_KIND: &str = "gpu-launcher";

static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b([A-Za-z_]\w*)\s*\(").unwrap());

/// Invocations `name(…)` in `text`, with their split arguments.
fn invocations<'t>(text: &'t str, name: &str) -> Vec<(usize, Vec<(usize, &'t str)>)> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices(name) {
        if !word_start(text, at)
            || text[at + name.len()..]
                .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let after = &text[at + name.len()..];
        let open = at + name.len() + (after.len() - after.trim_start().len());
        if text.as_bytes().get(open) != Some(&b'(') {
            continue;
        }
        let Some(close) = matching(text, open) else {
            continue;
        };
        out.push((at, launch_args(&text[open + 1..close - 1])));
    }
    out
}

/// The function whose body holds `at`: its name, its parameters' names
/// and where its body opens. Read from text: the nearest `name(params)`
/// whose `)` is followed (past `const`, `noexcept`, `override`, a trailing
/// return type) by a `{` that closes after `at`. Control keywords and
/// preprocessor lines (`#if defined(X)`) are no function.
fn enclosing_function(text: &str, at: usize) -> Option<(&str, Vec<&str>, usize)> {
    let mut window = at.saturating_sub(100_000);
    while !text.is_char_boundary(window) {
        window += 1;
    }
    let b = text.as_bytes();
    let mut best = None;
    for c in HEAD_NAME.captures_iter(&text[window..at]) {
        let name_m = c.get(1).unwrap();
        let name = name_m.as_str();
        if matches!(
            name,
            "if" | "for"
                | "while"
                | "switch"
                | "catch"
                | "return"
                | "sizeof"
                | "defined"
                | "alignof"
                | "decltype"
                | "static_assert"
                | "__launch_bounds__"
        ) {
            continue;
        }
        let start = window + name_m.start();
        let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
        if text[line_start..start].trim_start().starts_with('#') {
            continue;
        }
        let open = window + c.get(0).unwrap().end() - 1;
        let Some(close) = matching(text, open) else {
            continue;
        };
        if close > at {
            continue;
        }
        // Past qualifiers to the body's `{`.
        let mut i = close;
        loop {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            let rest = &text[i..];
            if let Some(q) = ["const", "noexcept", "override", "final", "mutable"]
                .iter()
                .find(|q| {
                    rest.starts_with(**q)
                        && !rest[q.len()..]
                            .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })
            {
                i += q.len();
                continue;
            }
            if rest.starts_with("->") {
                // A trailing return type, up to the body.
                match rest.find(['{', ';']) {
                    Some(j) if rest.as_bytes()[j] == b'{' => i += j,
                    _ => break,
                }
            }
            break;
        }
        if b.get(i) != Some(&b'{') || i >= at {
            continue;
        }
        if matching(text, i).is_some_and(|end| end > at) {
            best = Some((name, &text[open + 1..close - 1], i));
        }
    }
    let (name, params, open) = best?;
    let names = launch_args(params)
        .into_iter()
        .filter_map(|(_, p)| {
            let p = p.split('=').next().unwrap_or(p).trim();
            let last = p
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .find(|t| !t.is_empty())?;
            is_identifier(last).then_some(last)
        })
        .collect();
    Some((name, names, open))
}

static HEAD_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Za-z_]\w*)\s*(?:=\s*\[[^\]\n]*\]\s*)?\(").unwrap()
});

/// The kernels assigned to the local `var` in `scope` (`auto kernel =
/// k<T>;`, `kernel = cond ? a : b;`, `void (*kernel)(int) = &k;`), every
/// assignment counted.
fn assigned_kernels(scope: &str, var: &str) -> Vec<String> {
    let Ok(re) = Regex::new(&format!(
        r"\b{}\s*(?:\)\s*\([^;{{}}]*\))?\s*=\s*([^=;][^;]*);",
        regex::escape(var)
    )) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for c in re.captures_iter(scope) {
        for k in kernel_names(c.get(1).unwrap().as_str()) {
            if k != var && !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

/// Split the inside of a launch's argument list at top-level commas,
/// with each piece's offset. Unlike [`super::split_args`], `<` opens a
/// bracket only straight after a name (`k<2, 16>`), never in a comparison
/// (`T <= 64`, `a < b`), and a `>` with no `<` open closes nothing.
fn launch_args(inner: &str) -> Vec<(usize, &str)> {
    let b = inner.as_bytes();
    let mut out = Vec::new();
    let (mut depth, mut angle) = (0i32, 0i32);
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' if i > 0
                && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')
                && !matches!(b.get(i + 1), Some(b'=' | b'<')) =>
            {
                angle += 1;
            }
            b'>' if angle > 0 => angle -= 1,
            b',' if depth <= 0 && angle <= 0 => {
                out.push((start, &inner[start..i]));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < inner.len() && !inner[start..].trim().is_empty() {
        out.push((start, &inner[start..]));
    }
    out
}

/// Where a `#define` starting its body at `from` ends: the first newline
/// not escaped by a trailing `\`.
fn define_end(text: &str, from: usize) -> usize {
    let b = text.as_bytes();
    let mut i = from;
    while i < b.len() {
        if b[i] == b'\n' {
            let mut j = i;
            while j > from && matches!(b[j - 1], b' ' | b'\t' | b'\r') {
                j -= 1;
            }
            if j == from || b[j - 1] != b'\\' {
                return i;
            }
        }
        i += 1;
    }
    b.len()
}

/// Every launch and load in `text`. `in_macro` reads a load's name
/// argument only when it is a literal (a macro parameter is no constant
/// of the file).
fn launches(text: &str, in_macro: bool) -> Vec<Launch> {
    let mut out = Vec::new();
    // `k<<<…>>>(…)`, `ns::k<T><<<…>>>(…)`.
    for (at, _) in text.match_indices("<<<") {
        let b = text.as_bytes();
        if (at > 0 && b[at - 1] == b'<') || b.get(at + 3) == Some(&b'<') {
            continue;
        }
        // The configuration closes before the statement does.
        let rest = &text[at + 3..];
        let Some(close) = rest.find(">>>") else {
            continue;
        };
        if rest[..close].contains([';', '{', '}']) {
            continue;
        }
        if let Some((name, start)) = chevron_kernel(text, at) {
            out.push(Launch {
                kernel: name,
                at: start,
                load: false,
            });
        }
    }
    for c in API.captures_iter(text) {
        let api = c.get(1).unwrap();
        let open = c.get(0).unwrap().end() - 1;
        let Some(close) = matching(text, open) else {
            continue;
        };
        let args = launch_args(&text[open + 1..close - 1]);
        if let Some(&(_, slot)) = LAUNCH_APIS.iter().find(|(n, _)| *n == api.as_str()) {
            for k in args
                .get(slot)
                .map(|(_, a)| kernel_names(a))
                .unwrap_or_default()
            {
                out.push(Launch {
                    kernel: k,
                    at: api.start(),
                    load: false,
                });
            }
        } else if let Some(&(_, slot)) =
            LOAD_APIS.iter().find(|(n, _)| *n == api.as_str())
        {
            let Some((_, arg)) = args.get(slot) else {
                continue;
            };
            let name = if in_macro {
                super::literal(arg)
            } else {
                string_value(arg, text)
            };
            if let Some(k) = name.as_deref().and_then(loaded_name) {
                out.push(Launch {
                    kernel: k,
                    at: api.start(),
                    load: true,
                });
            }
        }
    }
    out.sort_by_key(|l| l.at);
    out
}

/// The kernel written before the `<<<` at `at`: its last name segment,
/// template arguments and `::` qualifiers skipped, and where it starts.
fn chevron_kernel(text: &str, at: usize) -> Option<(String, usize)> {
    let b = text.as_bytes();
    let mut i = at;
    // Whitespace, and a macro body's `\` line continuations.
    let skip_ws = |mut i: usize| {
        while i > 0 && (b[i - 1].is_ascii_whitespace() || b[i - 1] == b'\\') {
            i -= 1;
        }
        i
    };
    i = skip_ws(i);
    // `k<float, 4>`: walk back over the balanced template arguments.
    if i > 0 && b[i - 1] == b'>' {
        let mut depth = 0i32;
        while i > 0 {
            i -= 1;
            match b[i] {
                b'>' => depth += 1,
                b'<' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                b';' | b'{' | b'}' => return None,
                _ => {}
            }
        }
        if depth != 0 {
            return None;
        }
        i = skip_ws(i);
    }
    let end = i;
    while i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') {
        i -= 1;
    }
    let name = &text[i..end];
    if !is_identifier(name) {
        return None;
    }
    // Back over `ns::` qualifiers, so the site starts at the path.
    let mut start = i;
    loop {
        let j = skip_ws(start);
        if j >= 2 && &text[j - 2..j] == "::" {
            let mut k = skip_ws(j - 2);
            let e = k;
            while k > 0 && (b[k - 1].is_ascii_alphanumeric() || b[k - 1] == b'_') {
                k -= 1;
            }
            if k == e {
                start = j - 2;
                break;
            }
            start = k;
        } else {
            break;
        }
    }
    Some((name.to_string(), start))
}

/// The kernel a launch argument names: casts (`(void*)k`,
/// `reinterpret_cast<const void*>(k)`), `&`, parentheses, name wrappers
/// (`HIP_KERNEL_NAME(k<T>)`), template arguments and `::` qualifiers
/// taken off; a conditional (`chain ? fused : plain`) launches either
/// branch. Empty for anything else (a variable is still a name, and
/// simply matches no kernel).
fn kernel_names(arg: &str) -> Vec<String> {
    kernel_names_at(arg, 0)
}

fn kernel_names_at(arg: &str, depth: usize) -> Vec<String> {
    let mut a = arg.trim();
    for _ in 0..8 {
        a = a.trim().trim_start_matches('&').trim();
        if let Some((then, otherwise)) = conditional_branches(a) {
            if depth >= 4 {
                return Vec::new();
            }
            let mut out = kernel_names_at(then, depth + 1);
            out.extend(kernel_names_at(otherwise, depth + 1));
            return out;
        }
        if a.starts_with('(') {
            let Some(close) = matching(a, 0) else {
                return Vec::new();
            };
            if close == a.len() {
                a = &a[1..close - 1];
            } else {
                // A C-style cast: `(const void *)k`.
                a = &a[close..];
            }
            continue;
        }
        let head_end = a
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(a.len());
        let head = &a[..head_end];
        let rest = a[head_end..].trim_start();
        let cast = matches!(
            head,
            "reinterpret_cast" | "static_cast" | "const_cast" | "__builtin_bit_cast"
        );
        if cast && rest.starts_with('<') {
            let Some(gt) = rest.find('(') else {
                return Vec::new();
            };
            let inner = &rest[gt..];
            let Some(close) = matching(inner, 0) else {
                return Vec::new();
            };
            a = &inner[1..close - 1];
            continue;
        }
        if NAME_WRAPPERS.contains(&head) && rest.starts_with('(') {
            let Some(close) = matching(rest, 0) else {
                return Vec::new();
            };
            a = &rest[1..close - 1];
            continue;
        }
        break;
    }
    // `ns::k<float, 4>` → `k`.
    let a = a.split('<').next().unwrap_or("").trim();
    let last = a.rsplit("::").next().unwrap_or("").trim();
    if is_identifier(last)
        && a.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
    {
        vec![last.to_string()]
    } else {
        Vec::new()
    }
}

/// The two branches of a top-level conditional `c ? x : y` (brackets and
/// `::` skipped), or `None`.
fn conditional_branches(a: &str) -> Option<(&str, &str)> {
    let b = a.as_bytes();
    let mut depth = 0i32;
    let mut question = None;
    let mut nested = 0usize;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            // Angles are left alone: template arguments hold no `?`, and a
            // comparison (`T <= 64`) is no bracket.
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if b.get(i + 1) == Some(&b':') => i += 1,
            b'?' if depth == 0 => {
                if question.is_none() {
                    question = Some(i);
                } else {
                    nested += 1;
                }
            }
            b':' if depth == 0 && question.is_some() => {
                if nested == 0 {
                    let q = question?;
                    return Some((&a[q + 1..i], &a[i + 1..]));
                }
                nested -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The kernel a loaded name stands for: an `extern "C"` name as is, a
/// name expression's template arguments dropped, and an Itanium-mangled
/// function (`_Z6kernelPf`, `_ZN2ns6kernelEv`) read back to its name.
fn loaded_name(name: &str) -> Option<String> {
    let n = name.trim();
    if let Some(rest) = n.strip_prefix("_Z") {
        return demangle_name(rest);
    }
    let n = n.split('<').next()?.trim();
    let last = n.rsplit("::").next()?.trim();
    is_identifier(last).then(|| last.to_string())
}

/// The function name of an Itanium mangled name after `_Z`: one
/// `<len><id>`, or the last of an `N…E` nested name.
fn demangle_name(rest: &str) -> Option<String> {
    let (nested, mut s) = match rest.strip_prefix('N') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    // cv-qualifiers of a nested member function.
    if nested {
        s = s.trim_start_matches(['K', 'V', 'r']);
    }
    let mut last = None;
    loop {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            break;
        }
        let len: usize = s[..digits].parse().ok()?;
        let id = s.get(digits..digits + len)?;
        last = Some(id);
        s = &s[digits + len..];
        if !nested {
            break;
        }
        // Template arguments of a component end the readable part.
        if !s.starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
    }
    last.filter(|n| is_identifier(n)).map(str::to_string)
}

fn is_identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(
            s,
            "nullptr" | "NULL" | "void" | "const" | "sizeof" | "return"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<(String, u32)> {
        let src = Source::new(text);
        let mut out = Vec::new();
        collect(&src, &mut out);
        out.iter()
            .filter(|v| v.kind != LAUNCHER_KIND)
            .map(|v| (v.name.clone(), v.site_line))
            .collect()
    }

    #[test]
    fn chevron_launches_name_their_kernel() {
        let k = keys(
            "void run(float* x) {\n  saxpy<<<1, 2>>>(3, x);\n  ns::scale<float, 4> <<<g, b, 0, s>>>(x);\n  if (a<<<b) {}\n}\n",
        );
        assert_eq!(k, vec![("saxpy".into(), 2), ("scale".into(), 3)]);
    }

    #[test]
    fn launch_apis_take_the_kernel_argument() {
        let k = keys(
            "void run() {\n\
             hipLaunchKernelGGL(add, dim3(1), dim3(64), 0, 0, x);\n\
             hipLaunchKernelGGL((topk<NW, 4>), dim3(1), dim3(64), 0, s, x);\n\
             hipLaunchKernelGGL(HIP_KERNEL_NAME(fill<float>), g, b, 0, s, x);\n\
             cudaLaunchCooperativeKernel((void *)reduce, g, b, args);\n\
             cudaLaunchKernel(reinterpret_cast<const void*>(&ns::mul), g, b, args, 0, s);\n\
             cudaLaunchKernelEx(&cfg, gemm<float>, a, b);\n\
             hipLaunchKernelGGL((fused && T <= 64 ? chain_k<2, 16> : plain_k), g, b, 0, s, x);\n\
             }\n\
             hipError_t hipLaunchKernel(const void* function_address, dim3 g);\n",
        );
        let names: Vec<&str> = k.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "add", "topk", "fill", "reduce", "mul", "gemm", "chain_k", "plain_k"
            ]
        );
    }

    #[test]
    fn loads_by_name_read_the_string() {
        let k = keys(
            "static const char* KNAME = \"vec_add\";\nvoid load() {\n\
             cuModuleGetFunction(&f, mod, \"saxpy\");\n\
             hipModuleGetFunction(&f, mod, KNAME);\n\
             cuModuleGetFunction(&f, mod, \"_Z6kernelPf\");\n\
             cuModuleGetFunction(&f, mod, \"_ZN2ns5innerEv\");\n\
             cuModuleGetFunction(&f, mod, name);\n}\n",
        );
        let names: Vec<&str> = k.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["saxpy", "vec_add", "kernel", "inner"]);
    }

    #[test]
    fn a_launching_macro_launches_its_argument() {
        let k = keys(
            "void run() {\n\
             #define LAUNCH(K_, n)                 \\\n\
                 hipLaunchKernelGGL(K_, dim3(n), dim3(64), 0, s, x)\n\
             LAUNCH(rope_kernel, 4);\n\
             LAUNCH((rope_kernel_t<2>), 8);\n\
             }\n",
        );
        assert_eq!(
            k,
            vec![("rope_kernel".into(), 4), ("rope_kernel_t".into(), 5)]
        );
    }

    #[test]
    fn launches_in_file_scope_macros_belong_to_their_invocations() {
        let k = keys(
            "#define CALL_K(T)                 \\\n\
             vllm::reshape_kernel<T>           \\\n\
                 <<<grid, block, 0, stream>>>(x)\n\
             #define DISPATCH(T, F) F(T)\n\
             void run() {\n\
               CALL_K(float);\n\
               DISPATCH(half, CALL_K);\n\
             }\n",
        );
        assert_eq!(
            k,
            vec![("reshape_kernel".into(), 7), ("reshape_kernel".into(), 6)]
        );
    }

    #[test]
    fn a_kernel_held_in_a_local_is_read_back() {
        let k = keys(
            "void run(bool big) {\n\
               auto kernel = small_k<float>;\n\
               if (big) kernel = &big_k<float, 4>;\n\
               kernel<<<g, b, 0, s>>>(x);\n\
               cudaLaunchKernelEx(&cfg, kernel, x);\n\
             }\n",
        );
        let names: Vec<&str> = k.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["small_k", "big_k", "small_k", "big_k"]);
    }

    #[test]
    fn a_launcher_function_and_its_calls() {
        let src = Source::new(
            "template <typename K, typename... A>\n\
             static void my_launch(K kernel, dim3 g, A&&... a) {\n\
               kernel<<<g, 64>>>(a...);\n\
             }\n\
             void run() { my_launch(add_k<float>, g, x); other(add_k, g); }\n",
        );
        let mut out = Vec::new();
        collect(&src, &mut out);
        let launcher: Vec<(&str, &str)> = out
            .iter()
            .filter(|v| v.kind == LAUNCHER_KIND)
            .map(|v| (v.name.as_str(), v.detail.as_str()))
            .collect();
        assert_eq!(launcher, vec![("my_launch", "slot=0")]);
        let via: Vec<(&str, bool)> = out
            .iter()
            .filter(|v| v.kind != LAUNCHER_KIND)
            .map(|v| (v.name.as_str(), v.detail.contains("via=my_launch\nslot=0")))
            .collect();
        // `other` names no launcher and says nothing of launching.
        assert_eq!(via, vec![("add_k", true)]);
    }

    #[test]
    fn forwarding_and_lambda_launchers() {
        let src = Source::new(
            "template <typename K, typename... A>\n\
             static void launchSlots(K kernel, int n, A... a) {\n\
               cudaLaunchKernelEx(&cfg, kernel, a...);\n\
             }\n\
             template <typename K, typename... A>\n\
             static void launchOne(K kernel, A... a) { launchSlots(kernel, 1, a...); }\n\
             void run(bool s) {\n\
               launchOne(one_k<float>, x);\n\
               auto go = [&](auto kernel, int rows) {\n\
                 kernel<<<rows, 64, 0, st>>>(x);\n\
               };\n\
               go(lambda_k<float, 3>, 3);\n\
             }\n",
        );
        let mut out = Vec::new();
        collect(&src, &mut out);
        let mut launcher: Vec<(&str, &str)> = out
            .iter()
            .filter(|v| v.kind == LAUNCHER_KIND)
            .map(|v| (v.name.as_str(), v.detail.as_str()))
            .collect();
        launcher.sort();
        assert_eq!(
            launcher,
            vec![
                ("go", "slot=0"),
                ("launchOne", "slot=0"),
                ("launchSlots", "slot=0")
            ]
        );
        let calls: Vec<&str> = out
            .iter()
            .filter(|v| v.kind != LAUNCHER_KIND)
            .map(|v| v.name.as_str())
            .collect();
        assert_eq!(calls, vec!["one_k", "lambda_k"]);
    }

    #[test]
    fn comments_and_shifts_are_not_launches() {
        assert!(keys("int f(int a) { // k<<<1,1>>>(x);\n return a << 2; }\n").is_empty());
        assert!(keys("int f() { return a <<< b; }\n").is_empty());
    }
}
