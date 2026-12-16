//! Serverless Framework CLI plugins (issue #19), read in two halves:
//!
//! - a plugin class's hook map, `this.hooks = { 'before:deploy:deploy':
//!   this.check.bind(this), 'deploy:finalize': this.done }` written in its
//!   constructor, recorded as [`HOOK_KIND`] view refs (`name` the method,
//!   `detail` `key=<hook>` and `class=<Class>` lines). A hook written as
//!   an arrow or function is not recorded: its body is already part of the
//!   constructor, whose calls the resolver binds;
//! - the manifests that select plugin modules ([`manifest_modules`]): the
//!   Serverless repository's own `Plugins.json` (`{"plugins": ["./x.js"]}`)
//!   and a service's `serverless.yml` `plugins:` list (a path, or a name
//!   looked up under `localPath`, default `.serverless_plugins`).
//!
//! `cgg_resolve::frameworks::serverless_plugins` turns them into a
//! `serverless-plugin` entry on each selected module's plugin constructor
//! and a dispatch edge from that constructor to each hook method.

use cgg_core::{FileFacts, ViewRef};
use tree_sitter::{Node, Tree};

/// View ref kind of one hook map entry.
pub const HOOK_KIND: &str = "sls-hook";

/// Whether `src` is worth walking: it writes a hook map.
pub fn applies(src: &[u8]) -> bool {
    src.windows(10).any(|w| w == b"this.hooks")
}

/// Record the hook maps the file's plugin constructors write.
pub fn collect(tree: &Tree, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.kind() == "assignment_expression" {
            hook_map(n, src, &mut out);
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    out.sort_by_key(|v| (v.site_byte, v.site_line));
    facts.view_refs.extend(out);
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}

/// `this.hooks = { … }` inside a class's `constructor`.
fn hook_map(assign: Node, src: &[u8], out: &mut Vec<ViewRef>) {
    let (Some(left), Some(right)) = (
        assign.child_by_field_name("left"),
        assign.child_by_field_name("right"),
    ) else {
        return;
    };
    if text(left, src).replace(char::is_whitespace, "") != "this.hooks"
        || right.kind() != "object"
    {
        return;
    }
    let Some(class) = constructor_class(assign, src) else {
        return;
    };
    let mut c = right.walk();
    for pair in right.named_children(&mut c).filter(|p| p.kind() == "pair") {
        let (Some(key), Some(value)) = (
            pair.child_by_field_name("key"),
            pair.child_by_field_name("value"),
        ) else {
            continue;
        };
        let key = match key.kind() {
            "string" => {
                let t = text(key, src);
                t.get(1..t.len().saturating_sub(1))
                    .unwrap_or("")
                    .to_string()
            }
            "property_identifier" => text(key, src).to_string(),
            _ => continue,
        };
        let Some(method) = this_method(value, src) else {
            continue;
        };
        out.push(ViewRef {
            kind: HOOK_KIND.to_string(),
            name: method,
            site_line: value.start_position().row as u32 + 1,
            site_byte: value.start_byte() as u32,
            detail: format!("key={key}\nclass={class}"),
        });
    }
}

/// The method a hook value names: `this.m`, or `this.m.bind(this)`.
fn this_method(value: Node, src: &[u8]) -> Option<String> {
    let member = match value.kind() {
        "member_expression" => value,
        "call_expression" => {
            let f = value.child_by_field_name("function")?;
            if f.kind() != "member_expression"
                || f.child_by_field_name("property").map(|p| text(p, src)) != Some("bind")
            {
                return None;
            }
            f.child_by_field_name("object")?
        }
        _ => return None,
    };
    if member.kind() != "member_expression"
        || member.child_by_field_name("object").map(|o| o.kind()) != Some("this")
    {
        return None;
    }
    let p = member.child_by_field_name("property")?;
    (p.kind() == "property_identifier").then(|| text(p, src).to_string())
}

/// The class whose `constructor` holds `node`.
fn constructor_class(node: Node, src: &[u8]) -> Option<String> {
    let mut cur = node.parent()?;
    loop {
        if cur.kind() == "method_definition" {
            let name = cur.child_by_field_name("name").map(|n| text(n, src))?;
            if name != "constructor" {
                return None;
            }
            let body = cur.parent()?;
            let class = body.parent()?;
            if !matches!(class.kind(), "class_declaration" | "class") {
                return None;
            }
            return class
                .child_by_field_name("name")
                .map(|n| text(n, src).to_string());
        }
        if matches!(
            cur.kind(),
            "function_declaration"
                | "function_expression"
                | "arrow_function"
                | "class_body"
        ) {
            return None;
        }
        cur = cur.parent()?;
    }
}

/// Whether `path` may be a plugin manifest: a `Plugins.json`, or a
/// `serverless.yml`/`serverless.yaml`.
pub fn is_manifest(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "Plugins.json" || name == "serverless.yml" || name == "serverless.yaml"
}

/// The module paths a manifest selects, `/`-joined to its directory and
/// without the `.js`/`index.js` the loader would add (the resolver tries
/// those). Names that only a package registry could supply (a bare name
/// with no local file) come back too; nothing in the tree matches them.
pub fn manifest_modules(path: &str, bytes: &[u8]) -> Vec<String> {
    let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or(path);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Vec::new();
    };
    if name == "Plugins.json" {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
            return Vec::new();
        };
        return v
            .get("plugins")
            .and_then(|p| p.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str())
                    .map(|s| join(dir, s))
                    .collect()
            })
            .unwrap_or_default();
    }
    let (names, local) = yaml_plugins(text);
    let local = local.unwrap_or_else(|| ".serverless_plugins".to_string());
    names
        .into_iter()
        .map(|n| {
            if n.starts_with("./") || n.starts_with("../") || n.starts_with('/') {
                join(dir, &n)
            } else {
                join(&join(dir, &local), &n)
            }
        })
        .collect()
}

/// A `serverless.yml`'s top-level `plugins:`: either a list, or a map
/// holding `modules:` (a list) and `localPath:`.
fn yaml_plugins(text: &str) -> (Vec<String>, Option<String>) {
    let unquote = |s: &str| {
        let s = s.split(" #").next().unwrap_or(s).trim();
        s.trim_matches(['"', '\'']).to_string()
    };
    let mut names = Vec::new();
    let mut local = None;
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        if l.trim_end() != "plugins:" {
            // An inline list: `plugins: [a, b]`.
            if let Some(rest) = l.strip_prefix("plugins:") {
                let rest = rest.trim();
                if let Some(inner) =
                    rest.strip_prefix('[').and_then(|r| r.strip_suffix(']'))
                {
                    names.extend(inner.split(',').map(unquote).filter(|s| !s.is_empty()));
                }
            }
            continue;
        }
        while let Some(next) = lines.peek() {
            if next.trim().is_empty() || next.trim_start().starts_with('#') {
                lines.next();
                continue;
            }
            if !next.starts_with([' ', '\t', '-']) {
                break;
            }
            let item = lines.next().unwrap_or_default().trim();
            if let Some(v) = item.strip_prefix("- ") {
                names.push(unquote(v));
            } else if let Some(v) = item.strip_prefix("localPath:") {
                local = Some(unquote(v));
            }
        }
    }
    (names, local)
}

/// `dir` joined with a relative `rel`, `.` and `..` folded.
fn join(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if rel.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            // Out of the directory the path started in is kept as `..`:
            // from a root given as `.` (`dir` empty) a `../x` is not the
            // tree's `x`, as it is not from `/abs/root` either.
            ".." => match parts.last() {
                Some(&p) if !p.is_empty() && p != ".." => {
                    parts.pop();
                }
                _ if !(dir.starts_with('/') || rel.starts_with('/')) => {
                    parts.retain(|p| !p.is_empty());
                    parts.push("..");
                }
                _ => {}
            },
            s => parts.push(s),
        }
    }
    let lead = if dir.starts_with('/') || rel.starts_with('/') {
        "/"
    } else {
        ""
    };
    format!(
        "{lead}{}",
        parts
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `..` that leaves the directory the path started in stays: from
    /// a root given as `.` it is not the tree's own `x`.
    #[test]
    fn join_keeps_a_climb_out_of_the_start() {
        assert_eq!(join("", "../x"), "../x");
        assert_eq!(join("a", "../../x"), "../x");
        assert_eq!(join("a/b", "../x"), "a/x");
        assert_eq!(join("/r/a", "../x"), "/r/x");
        assert_eq!(join("proj", "./plugins/p"), "proj/plugins/p");
    }

    #[test]
    fn plugins_json_paths_are_relative_to_it() {
        let m = manifest_modules(
            "/r/lib/plugins/Plugins.json",
            br#"{"plugins": ["./deploy/deploy.js", "./aws/info/index.js"]}"#,
        );
        assert_eq!(
            m,
            vec![
                "/r/lib/plugins/deploy/deploy.js",
                "/r/lib/plugins/aws/info/index.js"
            ]
        );
    }

    #[test]
    fn serverless_yml_lists_and_local_path() {
        let m = manifest_modules(
            "/r/svc/serverless.yml",
            b"service: x\nplugins:\n  - ./plugins/mine\n  - serverless-offline\nprovider:\n  name: aws\n",
        );
        assert_eq!(
            m,
            vec![
                "/r/svc/plugins/mine",
                "/r/svc/.serverless_plugins/serverless-offline"
            ]
        );
        let m = manifest_modules(
            "/r/serverless.yml",
            b"plugins:\n  localPath: './custom'\n  modules:\n    - a\n",
        );
        assert_eq!(m, vec!["/r/custom/a"]);
    }
}
