//! Which framework a JS/TS router variable belongs to: `app` of `const app
//! = express()`, `h` of `const h = new Hono()`, `r` of `(r: Router) =>`.
//!
//! The routers share their verbs (`x.get("/p", f)`), so a file using two of
//! them says whose route a registration is only through its receiver. Each
//! variable built from, or typed by, a module of
//! `rules::JS_ROUTER_MODULES` is one [`JS_ROUTER_KIND`] view ref; the reader
//! matches it to the binding a registration is written through.

use std::collections::HashMap;
use std::sync::LazyLock;

use cgg_core::FileFacts;
use cgg_core::facts::ViewRef;
use cgg_core::frameworks::rules::js_router_of;
use regex::Regex;

/// `ViewRef::kind` of a router variable: `name` the variable, `site_byte`
/// its name in the declaration, `detail` the id of the rule whose router it
/// is, and a second line `param` where it is a parameter.
pub const JS_ROUTER_KIND: &str = "js-router";

/// `x = new Hono<E>()`, `x: T = require("fastify")()`, `x = app.basePath(…)`.
static BUILT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)(?:^|[\s;{(,])([\w$]+)\s*(?::[^=;(){}\n]+)?=\s*(?:await\s+)?(?:new\s+)?(?:require\(\s*['"]([^'"]+)['"]\s*\)\s*[.(]|([\w$]+)\s*[.(<])"#,
    )
    .unwrap()
});
/// `(app: Express`, `, r?: express.Router`, `const app: Koa`.
static TYPED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\b(?:const|let|var)\s+|[(,]\s*)([\w$]+)\s*\??\s*:\s*([\w$]+)").unwrap()
});

/// Record the router variables of a JS/TS file that imports a router.
pub fn collect(src: &[u8], facts: &mut FileFacts) {
    let mut bound: HashMap<String, &'static str> = HashMap::new();
    let mut any = false;
    for i in &facts.imports {
        let Some(id) = js_router_of(&i.path) else {
            continue;
        };
        any = true;
        for a in i.alias.split(',') {
            let local = a.rsplit(" as ").next().unwrap_or(a).trim();
            if !local.is_empty() {
                bound.insert(local.to_string(), id);
            }
        }
    }
    if !any {
        return;
    }
    let Ok(whole) = std::str::from_utf8(src) else {
        return;
    };
    let mut out = Vec::new();
    let mut push = |name: regex::Match<'_>, id: &str, param: bool| {
        out.push(ViewRef {
            kind: JS_ROUTER_KIND.into(),
            name: name.as_str().to_string(),
            site_line: 0,
            site_byte: name.start() as u32,
            detail: format!("{id}{}", if param { "\nparam" } else { "" }),
        });
    };
    if facts.language == "typescript" {
        for c in TYPED.captures_iter(whole) {
            if let Some(id) = bound.get(&c[3]) {
                push(c.get(2).expect("name"), id, c[1].starts_with(['(', ',']));
            }
        }
    }
    for c in BUILT.captures_iter(whole) {
        let id = match (c.get(2), c.get(3)) {
            (Some(module), _) => js_router_of(module.as_str()),
            (_, Some(head)) => bound.get(head.as_str()).copied(),
            _ => None,
        };
        let Some(id) = id else { continue };
        let name = c.get(1).expect("name");
        // `const api = app.basePath("/api")` is `app`'s framework's too.
        bound.entry(name.as_str().to_string()).or_insert(id);
        push(name, id, false);
    }
    for r in out {
        if !facts.view_refs.contains(&r) {
            facts.view_refs.push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ImportRecord;

    #[test]
    fn a_router_variable_is_its_modules() {
        let import = |path: &str, alias: &str| ImportRecord {
            path: path.into(),
            alias: alias.into(),
            kind: "from-import".into(),
            scope: None,
            site_line: 1,
            site_byte: 0,
        };
        let mut f = FileFacts {
            language: "typescript".into(),
            imports: vec![
                import("express", "default as express, Router as R"),
                import("npm:hono@4", "Hono"),
                import("./own", "make"),
            ],
            ..Default::default()
        };
        collect(
            b"const a = express();\nconst b: R = R();\nconst h = new Hono<E>();\n\
              const v1 = h.basePath('/v1');\nconst f = require('fastify')({});\n\
              const m = make();\nfunction g(x: Hono, y?: R) {}\nif (a == h) {}\n",
            &mut f,
        );
        let mut got: Vec<(String, String)> = f
            .view_refs
            .iter()
            .map(|v| (v.name.clone(), v.detail.replace('\n', " ")))
            .collect();
        got.sort();
        got.dedup();
        let want: Vec<(String, String)> = [
            ("a", "express"),
            ("b", "express"),
            ("f", "fastify"),
            ("h", "hono"),
            ("v1", "hono"),
            ("x", "hono param"),
            ("y", "express param"),
        ]
        .iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect();
        assert_eq!(got, want);
    }
}
