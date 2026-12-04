//! Wails: a Go struct bound with `wails.Run(&options.App{Bind: []interface{}{app}})`
//! (v2) or `app.Bind(x)` (v1) exposes its exported methods to the
//! frontend, which calls them through generated bindings
//! (`import { Greet } from "../wailsjs/go/main/App"`) that end in
//! `window.go.main.App.Greet(…)`. The key is `package.Struct.Method`.
//!
//! Go side: each bound value's type (`&App{}`, `NewApp()`, a variable
//! assigned either) and package (the file's own, or the qualifier) is a
//! `channel-serve` ref whose `target=` is `Struct.*`: every exported
//! method of that struct, entered as `wails`. Frontend side: every
//! `window.go.pkg.Struct.Method(…)` / `window['go']['pkg']…` call, and
//! calls of names imported from a `wailsjs/go/<pkg>/<Struct>` module.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use cgg_core::facts::{ImportRecord, ViewRef};
use regex::Regex;

use super::{Source, matching, split_args, word_start};

pub const PROTOCOL: &str = "wails";
const SPACE: &str = "method";

pub fn applies(language: &str, text: &str, imports: &[ImportRecord]) -> bool {
    match language {
        "go" => imports
            .iter()
            .any(|i| i.path.starts_with("github.com/wailsapp/wails")),
        "javascript" | "typescript" => {
            text.contains("wailsjs/go/")
                || text.contains("window.go")
                || text.contains("['go']")
        }
        _ => false,
    }
}

pub(crate) fn collect(
    language: &str,
    src: &Source,
    imports: &[ImportRecord],
    out: &mut Vec<ViewRef>,
) {
    if language == "go" {
        go(src, imports, out);
    } else {
        js(src, out);
    }
}

static PACKAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+(\w+)").unwrap());
static BIND_LIST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bBind\s*:\s*\[\]\s*(?:interface\s*\{\s*\}|any)\s*\{").unwrap()
});
static BIND_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*Bind\s*\(").unwrap());
static CONSTRUCTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^&?\s*(?:(\w+)\s*\.\s*)?(?:New(\w+)\s*\(|(\w+)\s*\{)").unwrap()
});

/// The `(package qualifier, type)` a bound expression constructs.
fn type_of(expr: &str, m: &str) -> Option<(Option<String>, String)> {
    let e = expr.trim();
    if let Some(c) = CONSTRUCTED.captures(e) {
        let ty = c.get(2).or(c.get(3))?.as_str().to_string();
        return Some((c.get(1).map(|g| g.as_str().to_string()), ty));
    }
    if !e.chars().all(|c| c.is_alphanumeric() || c == '_') || e.is_empty() {
        return None;
    }
    // A variable: `app := NewApp()`, `app := &App{}`, `var app *App`.
    let assign =
        Regex::new(&format!(r"\b{}\s*:?=\s*([^\n;]+)", regex::escape(e))).ok()?;
    for c in assign.captures_iter(m) {
        if let Some(c2) = CONSTRUCTED.captures(c[1].trim()) {
            let ty = c2.get(2).or(c2.get(3))?.as_str().to_string();
            return Some((c2.get(1).map(|g| g.as_str().to_string()), ty));
        }
    }
    let decl = Regex::new(&format!(
        r"\bvar\s+{}\s+\*?(?:(\w+)\s*\.\s*)?(\w+)",
        regex::escape(e)
    ))
    .ok()?;
    let c = decl.captures(m)?;
    Some((c.get(1).map(|g| g.as_str().to_string()), c[2].to_string()))
}

fn go(src: &Source, imports: &[ImportRecord], out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    let own = PACKAGE
        .captures(m)
        .map(|c| c[1].to_string())
        .unwrap_or_default();
    let mut exprs: Vec<(usize, String)> = Vec::new();
    for b in BIND_LIST.find_iter(m) {
        let open = b.end() - 1;
        let Some(close) = matching(m, open) else {
            continue;
        };
        for (off, a) in split_args(&m[open + 1..close - 1]) {
            exprs.push((open + 1 + off, a.to_string()));
        }
    }
    for b in BIND_CALL.find_iter(m) {
        let open = b.end() - 1;
        let Some(close) = matching(m, open) else {
            continue;
        };
        for (off, a) in split_args(&m[open + 1..close - 1]) {
            exprs.push((open + 1 + off, a.to_string()));
        }
    }
    for (at, e) in exprs {
        let Some((qual, ty)) = type_of(&e, m) else {
            continue;
        };
        // A qualifier names an imported package: its last path segment.
        let pkg = match qual {
            Some(q) => imports
                .iter()
                .find(|i| i.alias == q)
                .map(|i| i.path.rsplit('/').next().unwrap_or(&q).to_string())
                .unwrap_or(q),
            None => own.clone(),
        };
        if pkg.is_empty() {
            continue;
        }
        out.extend(src.serve(
            PROTOCOL,
            SPACE,
            &format!("{pkg}.{ty}.*"),
            at,
            &format!(
                "target={ty}.*\nlang=go\nframework=wails\nkind=ffi\nshape=registrar"
            ),
        ));
    }
}

static WINDOW_GO: LazyLock<Regex> = LazyLock::new(|| {
    let seg = r#"\s*(?:\??\.\s*(\w+)|\[\s*['"](\w+)['"]\s*\])"#;
    Regex::new(&format!(
        r#"\bwindow\s*(?:\??\.\s*go|\[\s*['"]go['"]\s*\]){seg}{seg}{seg}\s*\("#
    ))
    .unwrap()
});
static IMPORT_NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"import\s*\{([^}]*)\}\s*from\s*['"][^'"]*wailsjs/go/(\w+)/(\w+)(?:\.js)?['"]"#,
    )
    .unwrap()
});
static IMPORT_NS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"import\s*\*\s*as\s+(\w+)\s+from\s*['"][^'"]*wailsjs/go/(\w+)/(\w+)(?:\.js)?['"]"#)
        .unwrap()
});
static BARE_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)\s*\(").unwrap());
static NS_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)\s*\.\s*(\w+)\s*\(").unwrap());

fn js(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    for c in WINDOW_GO.captures_iter(m) {
        let seg = |a: usize, b: usize| c.get(a).or(c.get(b)).map(|g| g.as_str());
        let (Some(pkg), Some(ty), Some(method)) = (seg(1, 2), seg(3, 4), seg(5, 6))
        else {
            continue;
        };
        let at = c.get(0).unwrap().start();
        out.extend(src.call(PROTOCOL, SPACE, &format!("{pkg}.{ty}.{method}"), at));
    }
    let mut named: BTreeMap<String, String> = BTreeMap::new();
    for c in IMPORT_NAMED.captures_iter(m) {
        for item in c[1].split(',') {
            let item = item.trim();
            let (orig, local) = match item.split_once(" as ") {
                Some((a, b)) => (a.trim(), b.trim()),
                None => (item, item),
            };
            if !orig.is_empty() {
                named.insert(local.to_string(), format!("{}.{}.{orig}", &c[2], &c[3]));
            }
        }
    }
    let mut spaces: BTreeMap<String, String> = BTreeMap::new();
    for c in IMPORT_NS.captures_iter(m) {
        spaces.insert(c[1].to_string(), format!("{}.{}", &c[2], &c[3]));
    }
    if !named.is_empty() {
        for c in BARE_CALL.captures_iter(m) {
            let g = c.get(1).unwrap();
            if !word_start(m, g.start())
                || m[..g.start()].trim_end().ends_with("function")
            {
                continue;
            }
            if let Some(key) = named.get(&c[1]) {
                out.extend(src.call(PROTOCOL, SPACE, key, g.start()));
            }
        }
    }
    if !spaces.is_empty() {
        for c in NS_CALL.captures_iter(m) {
            let g = c.get(1).unwrap();
            if !word_start(m, g.start()) {
                continue;
            }
            if let Some(head) = spaces.get(&c[1]) {
                out.extend(src.call(
                    PROTOCOL,
                    SPACE,
                    &format!("{head}.{}", &c[2]),
                    g.start(),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_bindings() {
        let src = Source::new(
            "package main\n\nfunc main() {\n\tapp := NewApp()\n\terr := wails.Run(&options.App{\n\t\tBind: []interface{}{\n\t\t\tapp,\n\t\t\t&Store{},\n\t\t},\n\t})\n}\n",
        );
        let mut out = Vec::new();
        go(&src, &[], &mut out);
        let k: Vec<&str> = out.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(k, vec!["main.App.*", "main.Store.*"]);
    }

    #[test]
    fn frontend_calls() {
        let src = Source::new(
            "import { Greet, Save as S } from '../wailsjs/go/main/App';\nimport * as Store from '../wailsjs/go/main/Store';\nexport function a() { Greet('x'); S(); Store.Put(1); window.go.main.App.Ping(); window['go']['main']['App']['Pong'](); }\n",
        );
        let mut out = Vec::new();
        js(&src, &mut out);
        let mut k: Vec<&str> = out.iter().map(|v| v.name.as_str()).collect();
        k.sort();
        assert_eq!(
            k,
            vec![
                "main.App.Greet",
                "main.App.Ping",
                "main.App.Pong",
                "main.App.Save",
                "main.Store.Put"
            ]
        );
    }
}
