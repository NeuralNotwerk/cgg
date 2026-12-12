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

pub(crate) fn collect(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    // Macro bodies first: a launch of a parameter is the macro's, not a
    // kernel named like the parameter.
    let mut macros: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut bodies: Vec<(usize, usize)> = Vec::new();
    for c in DEFINE.captures_iter(m) {
        let whole = c.get(0).unwrap();
        let end = define_end(m, whole.end());
        bodies.push((whole.start(), end));
        let params: Vec<&str> = c[2].split(',').map(str::trim).collect();
        let body = &m[whole.end()..end];
        let mut launched: Vec<usize> = launches(body, true)
            .into_iter()
            .filter_map(|l| params.iter().position(|p| *p == l.kernel))
            .collect();
        launched.sort_unstable();
        launched.dedup();
        if !launched.is_empty() {
            macros.insert(c[1].to_string(), launched);
        }
    }
    let in_body = |at: usize| bodies.iter().any(|(s, e)| *s <= at && at < *e);
    let param_of_body = |at: usize, name: &str| {
        bodies.iter().any(|(s, e)| {
            *s <= at
                && at < *e
                && DEFINE
                    .captures(&m[*s..*e])
                    .is_some_and(|c| c[2].split(',').any(|p| p.trim() == name))
        })
    };
    for l in launches(m, false) {
        if param_of_body(l.at, &l.kernel) {
            continue;
        }
        out.extend(src.call(PROTOCOL, SPACE, &l.kernel, l.at).map(|mut v| {
            if l.load {
                v.detail.push_str(LOAD_DETAIL);
            }
            v
        }));
    }
    // Invocations of the launching macros.
    for (name, slots) in &macros {
        for (at, _) in m.match_indices(name.as_str()) {
            if !word_start(m, at) || in_body(at) {
                continue;
            }
            let after = &m[at + name.len()..];
            let open = at + name.len() + (after.len() - after.trim_start().len());
            if m.as_bytes().get(open) != Some(&b'(') {
                continue;
            }
            let Some(close) = matching(m, open) else {
                continue;
            };
            let args = launch_args(&m[open + 1..close - 1]);
            for &slot in slots {
                for k in args
                    .get(slot)
                    .map(|(_, a)| kernel_names(a))
                    .unwrap_or_default()
                {
                    out.extend(src.call(PROTOCOL, SPACE, &k, at));
                }
            }
        }
    }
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
    let skip_ws = |mut i: usize| {
        while i > 0 && b[i - 1].is_ascii_whitespace() {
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
        out.iter().map(|v| (v.name.clone(), v.site_line)).collect()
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
    fn comments_and_shifts_are_not_launches() {
        assert!(keys("int f(int a) { // k<<<1,1>>>(x);\n return a << 2; }\n").is_empty());
        assert!(keys("int f() { return a <<< b; }\n").is_empty());
    }
}
