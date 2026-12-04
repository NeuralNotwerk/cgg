//! Cloudflare Workers RPC: a service binding (`env.AUTH.verify(t)`) or a
//! Durable Object stub (`env.ROOM.get(id).join(u)`, a variable bound to
//! `env.ROOM.get(…)` / `getByName(…)` / `getAgentByName(env.ROOM, …)`)
//! calls a public method of the class the worker's wrangler config binds
//! that name to: `[[services]] binding = "AUTH" … entrypoint = "Auth"`,
//! `[[durable_objects.bindings]] name = "ROOM" class_name = "Room"`.
//!
//! The collector records each call as `BINDING.method` with `binding=`;
//! [`settle`] (run after extraction, with the tree's wrangler configs)
//! rewrites it to `Class.method`, or drops it when no config of an
//! enclosing directory binds that name to a class. The server side is
//! the `cloudflare-workers-rpc` (and `cloudflare-agents`) entries, keyed
//! `Class.method` (`NameKey::OwnerMember`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use cgg_core::FileFacts;
use cgg_core::facts::ViewRef;
use regex::Regex;

use super::{Source, word_start};
use crate::channels::CALL_KIND;

pub const PROTOCOL: &str = "workers-rpc";

/// Durable Object namespace methods, which make a stub rather than call
/// the object.
const NAMESPACE_METHODS: &[&str] = &[
    "get",
    "getByName",
    "idFromName",
    "idFromString",
    "newUniqueId",
    "jurisdiction",
    "getExisting",
];

pub fn applies(language: &str, text: &str) -> bool {
    matches!(language, "javascript" | "typescript") && text.contains("env.")
}

static DIRECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\benv\s*\.\s*([A-Za-z_]\w*)\s*\.\s*(\w+)\s*\(").unwrap()
});
static STUB_VAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:const|let|var)\s+(\w+)\s*(?::[^=;]+)?=\s*(?:await\s+)?(?:(?:this\s*\.\s*)?env\s*\.\s*(\w+)\s*\.\s*(?:get|getByName|getExisting)\s*\(|getAgentByName\s*(?:<[^>]*>)?\s*\(\s*(?:this\s*\.\s*)?env\s*\.\s*(\w+))",
    )
    .unwrap()
});
static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)\s*\.\s*(\w+)\s*\(").unwrap());

pub(crate) fn collect(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    let mut push = |binding: &str, method: &str, at: usize| {
        if let Some(mut r) = src.call(PROTOCOL, "rpc", &format!("{binding}.{method}"), at)
        {
            r.detail.push_str(&format!("\nbinding={binding}"));
            out.push(r);
        }
    };
    for c in DIRECT.captures_iter(m) {
        if NAMESPACE_METHODS.contains(&&c[2]) {
            // `env.ROOM.get(id).join(u)`: the method after the stub.
            let end = c.get(0).unwrap().end() - 1;
            if let Some(close) = super::matching(m, end) {
                let rest = &m[close..];
                let t = rest.trim_start();
                if let Some(r) = t.strip_prefix('.') {
                    let name: String = r
                        .trim_start()
                        .chars()
                        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                        .collect();
                    let after = r.trim_start()[name.len()..].trim_start();
                    if !name.is_empty() && after.starts_with('(') {
                        push(&c[1], &name, c.get(0).unwrap().start());
                    }
                }
            }
            continue;
        }
        push(&c[1], &c[2], c.get(0).unwrap().start());
    }
    // `(declared at, variable, binding)`: a call goes through the
    // nearest declaration of its variable before it (one file may
    // reuse `stub` for several bindings).
    let mut stubs: Vec<(usize, String, String)> = Vec::new();
    for c in STUB_VAR.captures_iter(m) {
        if let Some(b) = c.get(2).or(c.get(3)) {
            stubs.push((
                c.get(0).unwrap().start(),
                c[1].to_string(),
                b.as_str().to_string(),
            ));
        }
    }
    if stubs.is_empty() {
        return;
    }
    for c in CALL.captures_iter(m) {
        let g = c.get(1).unwrap();
        if !word_start(m, g.start()) {
            continue;
        }
        if let Some((_, _, b)) = stubs
            .iter()
            .rev()
            .find(|(at, var, _)| *at < g.start() && var == &c[1])
        {
            push(b, &c[2], g.start());
        }
    }
}

/// One wrangler config: its directory, worker name, main module and the
/// bindings it declares (`binding → class`, `None` for a service bound
/// to another worker's default entrypoint, named in `services`).
#[derive(Debug, Default, Clone)]
pub struct WranglerConfig {
    pub dir: String,
    pub name: String,
    pub main: String,
    pub classes: BTreeMap<String, String>,
    /// `binding → worker name` of service bindings with no entrypoint.
    pub services: BTreeMap<String, String>,
}

/// Whether a file name is a wrangler config.
pub fn is_config(name: &str) -> bool {
    matches!(name, "wrangler.toml" | "wrangler.json" | "wrangler.jsonc")
}

/// Read a wrangler config (`dir` is its directory, `/`-separated).
pub fn read_config(dir: &str, file_name: &str, text: &str) -> Option<WranglerConfig> {
    let value: serde_json::Value = if file_name.ends_with(".toml") {
        let t: toml::Value = toml::from_str(text).ok()?;
        serde_json::to_value(t).ok()?
    } else {
        serde_json::from_str(&strip_jsonc(text)).ok()?
    };
    let mut cfg = WranglerConfig {
        dir: dir.to_string(),
        name: value["name"].as_str().unwrap_or("").to_string(),
        main: value["main"].as_str().unwrap_or("").to_string(),
        ..Default::default()
    };
    // Top level and every `env.<name>` section.
    let mut sections = vec![&value];
    if let Some(envs) = value["env"].as_object() {
        sections.extend(envs.values());
    }
    for s in sections {
        for d in s["durable_objects"]["bindings"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let (Some(n), Some(c)) = (d["name"].as_str(), d["class_name"].as_str()) {
                cfg.classes.insert(n.to_string(), c.to_string());
            }
        }
        for svc in s["services"].as_array().into_iter().flatten() {
            let Some(b) = svc["binding"].as_str() else {
                continue;
            };
            match svc["entrypoint"].as_str() {
                Some(e) => {
                    cfg.classes.insert(b.to_string(), e.to_string());
                }
                None => {
                    if let Some(w) = svc["service"].as_str() {
                        cfg.services.insert(b.to_string(), w.to_string());
                    }
                }
            }
        }
    }
    Some(cfg)
}

/// JSON with `//` and `/* */` comments and trailing commas removed.
fn strip_jsonc(text: &str) -> String {
    let masked = super::mask_comments(text);
    let b = masked.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let ch = b[i];
        if in_str {
            out.push(ch);
            if ch == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            if ch == b'"' {
                in_str = false;
            }
        } else if ch == b'"' {
            in_str = true;
            out.push(ch);
        } else if ch == b',' {
            let next = masked[i + 1..].trim_start();
            if !(next.starts_with('}') || next.starts_with(']')) {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Rewrite each Workers RPC call of `facts` (`BINDING.method`) to the
/// class the nearest enclosing wrangler config binds (`Class.method`);
/// drop it when none does. `default_class` gives a worker's default
/// export class by worker name, for service bindings without an
/// entrypoint.
pub fn settle(
    facts: &mut [&mut FileFacts],
    configs: &[WranglerConfig],
    default_class: &BTreeMap<String, String>,
) {
    for f in facts.iter_mut() {
        if !f
            .view_refs
            .iter()
            .any(|v| v.kind == CALL_KIND && v.detail.contains("protocol=workers-rpc"))
        {
            continue;
        }
        let path = f.path.to_string_lossy().replace('\\', "/");
        let cfg = configs
            .iter()
            .filter(|c| {
                c.dir.is_empty()
                    || path
                        .strip_prefix(c.dir.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
            .max_by_key(|c| c.dir.len());
        f.view_refs.retain_mut(|v| {
            if v.kind != CALL_KIND || !v.detail.contains("protocol=workers-rpc") {
                return true;
            }
            let Some(binding) = v.detail.lines().find_map(|l| l.strip_prefix("binding="))
            else {
                return false;
            };
            let Some(cfg) = cfg else { return false };
            let class = cfg.classes.get(binding).cloned().or_else(|| {
                cfg.services
                    .get(binding)
                    .and_then(|w| default_class.get(w))
                    .cloned()
            });
            let Some(class) = class else { return false };
            let method = v.name.rsplit('.').next().unwrap_or("").to_string();
            v.name = format!("{class}.{method}");
            true
        });
    }
}

static DEFAULT_CLASS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"export\s+default\s+class\s+(\w+)").unwrap());

/// The class a worker's main module exports by default.
pub fn default_export_class(text: &str) -> Option<String> {
    DEFAULT_CLASS.captures(text).map(|c| c[1].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_and_stubs() {
        let src = Source::new(
            "export default { async fetch(req, env) {\n  await env.AUTH.verify(t);\n  const room = env.ROOM.get(env.ROOM.idFromName('a'));\n  await room.join(u);\n  await env.ROOM.get(id).leave(u);\n  await env.KV.get('k');\n} }\n",
        );
        let mut out = Vec::new();
        collect(&src, &mut out);
        let k: Vec<&str> = out.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(k, vec!["AUTH.verify", "ROOM.leave", "ROOM.join"]);
    }

    #[test]
    fn configs() {
        let c = read_config(
            "/r/w",
            "wrangler.jsonc",
            "{\n // c\n \"name\": \"api\",\n \"durable_objects\": { \"bindings\": [ { \"name\": \"ROOM\", \"class_name\": \"Room\" }, ] },\n \"services\": [ { \"binding\": \"AUTH\", \"service\": \"auth\", \"entrypoint\": \"Auth\" }, { \"binding\": \"MAIL\", \"service\": \"mailer\" } ]\n}\n",
        )
        .unwrap();
        assert_eq!(c.classes.get("ROOM").map(String::as_str), Some("Room"));
        assert_eq!(c.classes.get("AUTH").map(String::as_str), Some("Auth"));
        assert_eq!(c.services.get("MAIL").map(String::as_str), Some("mailer"));
        let t = read_config(
            "/r",
            "wrangler.toml",
            "name = \"x\"\n[[durable_objects.bindings]]\nname = \"C\"\nclass_name = \"Counter\"\n",
        )
        .unwrap();
        assert_eq!(t.classes.get("C").map(String::as_str), Some("Counter"));
    }
}
