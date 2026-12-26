//! Package manifests a plugin reads to learn the name its file is
//! importable under — the same job `rust.rs` does with `Cargo.toml`.
//!
//! The resolver needs to tell an import of a workspace package from an
//! import of a dependency: `import "github.com/google/uuid"` and
//! `require('@tryghost/errors')` name code that is not in the tree, and a
//! call through them must never be name-matched onto a workspace callable
//! that happens to share the method name. Only the manifest says which
//! names are the workspace's own: a Go import path is in the workspace
//! when it lies under a `go.mod` `module` path found in the tree, an npm
//! specifier when it names a `package.json` found in the tree.
//!
//! Every lookup walks up from the file to the nearest manifest, as the
//! toolchains do, and asks the run's [`TreeFiles`] for it: inside a scan
//! root only a manifest the walk admitted is read, above it only those
//! `tree_files::ANCESTOR_MANIFESTS` names, up to the repository's root.
//! Without a gate (a direct `extract` call) no manifest is read.

use std::path::Path;

use crate::TreeFiles;

/// `path` made absolute against the working directory, symlinks kept, so
/// a walk up its directories reaches the same manifests whatever spelling
/// of the analysis root the walker composed it from: from `cd pkg && cgg
/// .` a file is `a.go`, whose relative parents stop at the working
/// directory, while `cgg pkg` and `cgg /abs/pkg` reach above it.
///
/// A `x/..` pair is folded (`/w/other/../inner` is `/w/inner`) when that
/// names the same directory, as the walker folds its roots
/// (`cgg_walk::walk_root`): an unfolded `..` has no name, and stopped the
/// walk from `cgg ../inner` one package early.
pub(crate) fn absolute(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::borrow::Cow;
    use std::path::Component;
    let abs = if path.is_absolute() {
        Cow::Borrowed(path)
    } else {
        match std::path::absolute(path) {
            Ok(a) => Cow::Owned(a),
            Err(_) => return Cow::Borrowed(path),
        }
    };
    if !abs.components().any(|c| c == Component::ParentDir) {
        return abs;
    }
    let folded = fold_parent_dirs(&abs);
    match (std::fs::canonicalize(&folded), std::fs::canonicalize(&abs)) {
        (Ok(a), Ok(b)) if a == b => Cow::Owned(folded),
        _ => abs,
    }
}

/// `path` with every `x/..` pair folded lexically.
fn fold_parent_dirs(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut clean = std::path::PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(clean.components().next_back(), Some(Component::Normal(_))) {
                    clean.pop();
                } else if !matches!(
                    clean.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    clean.push("..");
                }
            }
            other => clean.push(other.as_os_str()),
        }
    }
    clean
}

/// The `module` path of the `go.mod` nearest above `path`, plus every
/// module a `replace` directive in it maps onto a local directory
/// (`replace example.com/lib => ../lib`): such a module is built from
/// source next to this one, not downloaded. Empty when no `go.mod` is
/// found (a GOPATH-era tree).
///
/// Returned together with the import path of the file's own package:
/// the `module` path joined with the file's directory relative to the
/// `go.mod` (`example.com/app` + `internal/jobs`). `None` without a
/// `go.mod` or a `module` directive. One read of the manifest serves
/// both.
pub(crate) fn go_module_info(
    path: &Path,
    tree_files: Option<&TreeFiles>,
) -> (Vec<String>, Option<String>) {
    let Some(tree_files) = tree_files else {
        return (Vec::new(), None);
    };
    let path = &*absolute(path);
    let mut dir = path.parent();
    while let Some(d) = dir {
        let gomod = d.join("go.mod");
        if tree_files.has_manifest(&gomod) {
            let Some(text) = tree_files.manifest(&gomod) else {
                return (Vec::new(), None);
            };
            let package = go_mod_module(&text).map(|module| {
                let rel: Vec<String> = path
                    .parent()
                    .and_then(|p| p.strip_prefix(d).ok())
                    .map(|r| {
                        r.components()
                            .filter_map(|c| match c {
                                std::path::Component::Normal(s) => {
                                    Some(s.to_string_lossy().into_owned())
                                }
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if rel.is_empty() {
                    module
                } else {
                    format!("{module}/{}", rel.join("/"))
                }
            });
            return (parse_go_mod(&text), package);
        }
        dir = d.parent();
    }
    (Vec::new(), None)
}

/// The `name:` of the `pubspec.yaml` nearest above a Dart file, and the
/// directory it sits in — the package's root, whose `lib/` a
/// `package:<name>/…` import names. `None` outside any package.
pub(crate) fn dart_package(
    path: &Path,
    tree_files: Option<&TreeFiles>,
) -> Option<(String, std::path::PathBuf)> {
    let tree_files = tree_files?;
    let walked = path;
    let path = &*absolute(path);
    let mut dir = path.parent();
    while let Some(d) = dir {
        let spec = d.join("pubspec.yaml");
        if tree_files.has_manifest(&spec) {
            let text = tree_files.manifest(&spec)?;
            let name = text.lines().find_map(|l| {
                // Top level only: an indented `name:` belongs to a nested map.
                let rest = l.strip_prefix("name:")?;
                let v = rest.split('#').next().unwrap_or("").trim();
                let v = v.trim_matches(|c| c == '"' || c == '\'');
                (!v.is_empty()).then(|| v.to_string())
            })?;
            // The root in the form the other files' paths are written in:
            // the walked path's ancestor as many levels up, or, above the
            // analysis root where that form has none, the absolute one.
            let up = path
                .parent()
                .map_or(0, |p| p.components().count())
                .saturating_sub(d.components().count());
            let root = walked
                .parent()
                .and_then(|p| p.ancestors().nth(up))
                .filter(|a| up == 0 || !a.as_os_str().is_empty())
                .map_or_else(|| d.to_path_buf(), Path::to_path_buf);
            return Some((name, root));
        }
        dir = d.parent();
    }
    None
}

/// The modules a Zig `build.zig` declares, as `zig-module` import records
/// (`alias` the module name, `path` its root file relative to the build
/// script): each `addModule("<name>", .{ … .root_source_file =
/// b.path("<path>") … })`, and each name a module held by a constant is
/// imported as (`const m = b.createModule(.{ … });`, `x.addImport("<name>",
/// m)`, `.{ .name = "<name>", .module = m }`). A module whose root is computed
/// (not a string literal) is skipped.
pub(crate) fn zig_build_modules(source: &[u8]) -> Vec<cgg_core::ImportRecord> {
    let text = String::from_utf8_lossy(source);
    let mut out = Vec::new();
    let quoted = |s: &str| -> Option<(String, usize)> {
        let s0 = s.trim_start();
        let skipped = s.len() - s0.len();
        let rest = s0.strip_prefix('"')?;
        let end = rest.find('"')?;
        Some((rest[..end].to_string(), skipped + end + 2))
    };
    let record = |name: String, root: String, at: usize| cgg_core::ImportRecord {
        scope: None,
        kind: "zig-module".into(),
        path: root,
        alias: name,
        site_line: text[..at].matches('\n').count() as u32 + 1,
        site_byte: at as u32,
    };
    // The root file an options struct names: up to its closing `})`.
    let root_of = |rest: &str| -> Option<String> {
        let window = &rest[..rest.find("})").unwrap_or(rest.len())];
        let after = &window[window.find(".root_source_file")?..];
        let (root, _) = quoted(&after[after.find(".path(")? + ".path(".len()..])?;
        (!root.is_empty()).then_some(root)
    };
    // `const m = b.` before a call: `m`.
    let held_by = |before: &str| -> Option<String> {
        let line = before.rsplit(['\n', ';', '{']).next()?.trim();
        let line = line.strip_prefix("const ")?;
        let name = line.split(['=', ':']).next()?.trim();
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let made = line.split_once('=')?.1.trim().strip_suffix('.')?;
        (!name.is_empty() && name.chars().all(word) && made.chars().all(word))
            .then(|| name.to_string())
    };
    // The modules constants hold; `None` when two of one name differ.
    let mut held: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    for call in ["addModule(", "createModule("] {
        for (i, _) in text.match_indices(call) {
            let start = i + call.len();
            let mut rest = &text[start..];
            let mut root = None;
            if call == "createModule(" {
                root = root_of(rest);
            } else if let Some((name, used)) = quoted(rest) {
                rest = &rest[used..];
                root = root_of(rest);
                if let Some(root) = root.as_ref().filter(|_| !name.is_empty()) {
                    out.push(record(name, root.clone(), start));
                }
            }
            if let Some(var) = held_by(&text[..i]) {
                held.entry(var)
                    .and_modify(|r| {
                        if *r != root {
                            *r = None;
                        }
                    })
                    .or_insert(root);
            }
        }
    }
    if held.is_empty() {
        return out;
    }
    for (open, between) in [("addImport(", ","), (".name =", ", .module =")] {
        for (i, _) in text.match_indices(open) {
            let start = i + open.len();
            let Some((name, used)) = quoted(&text[start..]) else {
                continue;
            };
            let Some(rest) = text[start + used..].strip_prefix(between) else {
                continue;
            };
            let var = rest.split([')', '}', ',']).next().unwrap_or("").trim();
            if let Some(Some(root)) = held.get(var)
                && !name.is_empty()
            {
                out.push(record(name, root.clone(), start));
            }
        }
    }
    out
}

/// The `module` directive of a `go.mod` body.
fn go_mod_module(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.split("//").next().unwrap_or("").trim();
        let rest = line.strip_prefix("module")?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let m = rest.trim().trim_matches('"');
        (!m.is_empty()).then(|| m.to_string())
    })
}

/// `module` and locally-replaced module paths from a `go.mod` body.
fn parse_go_mod(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_replace_block = false;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if in_replace_block {
            if line == ")" {
                in_replace_block = false;
                continue;
            }
            if let Some(m) = local_replace(line) {
                out.push(m);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("module") {
            let m = rest.trim().trim_matches('"');
            if !m.is_empty() && rest.starts_with(char::is_whitespace) {
                out.push(m.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("replace") {
            let rest = rest.trim();
            if rest == "(" {
                in_replace_block = true;
            } else if let Some(m) = local_replace(rest) {
                out.push(m);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `old [version] => ./dir` → `old`, when the replacement is a local path.
fn local_replace(spec: &str) -> Option<String> {
    let (old, new) = spec.split_once("=>")?;
    let new = new.trim().trim_matches('"');
    let local = new.starts_with("./") || new.starts_with("../") || new.starts_with('/');
    let old = old.split_whitespace().next()?.trim_matches('"');
    (local && !old.is_empty()).then(|| old.to_string())
}

/// What a JS/TS file's manifests say about it.
#[derive(Debug, Default)]
pub(crate) struct JsModuleInfo {
    /// Names the file's code is imported under, besides relative
    /// specifiers:
    ///
    /// * the `name` of the nearest `package.json` that declares one — a
    ///   nameless manifest (`{"type": "module"}` in a sub-directory) makes
    ///   no package, so the walk goes on to the enclosing one;
    /// * the `name` of every `deno.json` / `deno.jsonc` / `jsr.json` above
    ///   the file, and each of their import-map keys that maps into the
    ///   tree (`"@/": "./src/"`) — a Deno workspace imports its members by
    ///   name;
    /// * every `compilerOptions.paths` key of the nearest `tsconfig.json` /
    ///   `jsconfig.json`, following a relative `extends` chain (`"@app/*"`).
    ///
    /// Path-alias keys keep their `*` or trailing `/`; the resolver reads
    /// those as prefixes.
    pub(crate) names: Vec<String>,
    /// The package the file belongs to: the `name` of the nearest
    /// `package.json` / `deno.json` / `jsr.json` that declares one. Unlike
    /// `names` — which also carries every ancestor Deno name and the
    /// tsconfig `paths` keys a file may import through — this is where the
    /// file's own package root is.
    pub(crate) own: Option<String>,
    /// The specifiers that package's `exports` map gives this file
    /// (`@std/assert/instance-of` for `assert/instance_of.ts` under
    /// `"./instance-of": "./instance_of.ts"`).
    pub(crate) exported_as: Vec<String>,
}

pub(crate) fn js_module_manifest(
    path: &Path,
    tree_files: Option<&TreeFiles>,
) -> JsModuleInfo {
    let Some(tree_files) = tree_files else {
        return JsModuleInfo::default();
    };
    let path = &*absolute(path);
    let mut out: Vec<String> = Vec::new();
    let mut own: Option<String> = None;
    let mut exported_as: Vec<String> = Vec::new();
    let mut npm_done = false;
    let mut ts_done = false;
    let mut dir = path.parent();
    while let Some(d) = dir {
        if !npm_done
            && let Some(m) = read_jsonc(&d.join("package.json"), tree_files)
            && let Some(name) = json_name(&m)
        {
            if own.is_none() {
                exported_as = exports_naming(d, &m, &name, path);
                own = Some(name.clone());
            }
            out.push(name);
            npm_done = true;
        }
        for f in ["deno.json", "deno.jsonc", "jsr.json"] {
            let Some(m) = read_jsonc(&d.join(f), tree_files) else {
                continue;
            };
            if let Some(name) = json_name(&m)
                && own.is_none()
            {
                exported_as = exports_naming(d, &m, &name, path);
                own = Some(name);
            }
            out.extend(json_name(&m));
            if let Some(map) = m.get("imports").and_then(|v| v.as_object()) {
                for (k, v) in map {
                    if v.as_str().is_some_and(is_local_target) {
                        out.push(k.clone());
                    }
                }
            }
        }
        if !ts_done {
            for f in ["tsconfig.json", "jsconfig.json"] {
                let p = d.join(f);
                if tree_files.has_manifest(&p) {
                    ts_done = true;
                    let mut reads = MAX_TSCONFIG_READS;
                    tsconfig_paths(&p, tree_files, &mut Vec::new(), &mut reads, &mut out);
                }
            }
        }
        dir = d.parent();
    }
    out.sort();
    out.dedup();
    JsModuleInfo {
        names: out,
        own,
        exported_as,
    }
}

/// The specifiers a manifest's `exports` map gives `file`: `"."` is the
/// package name itself, `"./x"` is `name/x`, a `*` pattern maps the part
/// it matches. A conditional target (`{"import": …, "default": …}`) is
/// read through its first plain path.
fn exports_naming(
    dir: &Path,
    manifest: &serde_json::Value,
    name: &str,
    file: &Path,
) -> Vec<String> {
    fn target(v: &serde_json::Value) -> Option<&str> {
        match v {
            serde_json::Value::String(s) => Some(s.as_str()),
            serde_json::Value::Array(a) => a.iter().find_map(target),
            serde_json::Value::Object(o) => {
                for key in [
                    "import", "module", "default", "deno", "node", "require", "browser",
                ] {
                    if let Some(t) = o.get(key).and_then(target) {
                        return Some(t);
                    }
                }
                o.values().find_map(target)
            }
            _ => None,
        }
    }
    let entries: Vec<(String, &str)> = match manifest.get("exports") {
        Some(serde_json::Value::Object(o)) if o.keys().all(|k| k.starts_with('.')) => o
            .iter()
            .filter_map(|(k, v)| target(v).map(|t| (k.clone(), t)))
            .collect(),
        Some(other) => target(other)
            .map(|t| vec![(".".to_string(), t)])
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let file = normalize_path(file);
    let mut out = Vec::new();
    // An entry point inside a build directory (`"main": "dist/index.js"`,
    // `"types": "./build/server.d.ts"`, an `exports` target under `dist/`)
    // names no file of the tree: the source it is built from is the file
    // the specifier stands for (`src/server.ts`, `server.ts`).
    let mut roots: Vec<&str> = entries
        .iter()
        .filter(|(k, _)| k == ".")
        .map(|(_, t)| *t)
        .collect();
    if roots.is_empty() {
        for key in ["source", "types", "typings", "module", "main"] {
            if let Some(t) = manifest.get(key).and_then(|v| v.as_str()) {
                roots.push(t);
            }
        }
    }
    for (key, t) in entries
        .iter()
        .filter(|(k, _)| !k.contains('*'))
        .map(|(k, t)| (k.as_str(), *t))
        .chain(roots.iter().map(|t| (".", *t)))
    {
        if built_source_names(dir, t, &file) {
            out.push(if key == "." {
                name.to_string()
            } else {
                format!("{name}/{}", key.trim_start_matches("./"))
            });
        }
    }
    for (key, t) in entries {
        if !is_local_target(t) {
            continue;
        }
        let spec_of = |sub: &str| {
            if sub == "." {
                name.to_string()
            } else {
                format!("{name}/{}", sub.trim_start_matches("./"))
            }
        };
        match (key.split_once('*'), t.split_once('*')) {
            (Some((kp, ks)), Some((tp, ts))) => {
                let (tp, ts) = (normalize_path(&dir.join(tp)), ts);
                let f = file.to_string_lossy();
                let base = tp.to_string_lossy();
                if let Some(mid) = f
                    .strip_prefix(base.as_ref())
                    .and_then(|r| r.strip_suffix(ts))
                {
                    out.push(spec_of(&format!("{kp}{mid}{ks}")));
                }
            }
            _ => {
                if normalize_path(&dir.join(t)) == file {
                    out.push(spec_of(&key));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Directories a package's build writes its output to.
const BUILD_DIRS: &[&str] = &["dist", "build", "lib", "out", "esm", "cjs", "types"];

/// Whether `file` is the source of the build output `target` (a manifest
/// entry relative to `dir`): `target` lies under one or two build
/// directories (`dist/`, `dist/esm/`), and `file`, extension aside, is
/// the same path below `dir` or below `dir/src`.
fn built_source_names(dir: &Path, target: &str, file: &Path) -> bool {
    let mut rest = target.trim_start_matches("./");
    let mut stripped = 0;
    while stripped < 2
        && let Some((head, tail)) = rest.split_once('/')
        && BUILD_DIRS.contains(&head)
    {
        rest = tail;
        stripped += 1;
    }
    if stripped == 0 || rest.is_empty() || rest.contains('*') {
        return false;
    }
    let stem = [".d.ts", ".d.mts", ".d.cts", ".js", ".mjs", ".cjs", ".jsx"]
        .iter()
        .find_map(|e| rest.strip_suffix(e))
        .unwrap_or(rest);
    let Some(file_stem) = file
        .to_str()
        .and_then(|f| f.rsplit_once('.'))
        .map(|(s, _)| Path::new(s).to_path_buf())
    else {
        return false;
    };
    [dir.join("src").join(stem), dir.join(stem)]
        .iter()
        .any(|c| normalize_path(c) == file_stem)
}

/// `.` and `..` resolved without touching the filesystem.
fn normalize_path(p: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if matches!(
                    out.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Most config files one lookup reads: `extends` may be a list, so the
/// depth bound alone lets a few files name each other without end.
const MAX_TSCONFIG_READS: u8 = 64;

/// Longest `extends` chain followed from a tsconfig.
const MAX_TSCONFIG_DEPTH: usize = 4;

/// `compilerOptions.paths` keys of one tsconfig and its relative
/// `extends` chain; `chain` holds the configs being read, so one that
/// extends itself, directly or not, ends there. Only the `paths` keys are
/// taken, and only to match import specifiers against.
fn tsconfig_paths(
    p: &Path,
    tree_files: &TreeFiles,
    chain: &mut Vec<std::path::PathBuf>,
    reads: &mut u8,
    out: &mut Vec<String>,
) {
    let at = normalize_path(p);
    if chain.len() > MAX_TSCONFIG_DEPTH || *reads == 0 || chain.contains(&at) {
        return;
    }
    *reads -= 1;
    let Some(cfg) = tree_files.extended_config(p).and_then(|t| parse_jsonc(&t)) else {
        return;
    };
    if let Some(paths) = cfg
        .get("compilerOptions")
        .and_then(|c| c.get("paths"))
        .and_then(|v| v.as_object())
    {
        out.extend(paths.keys().cloned());
    }
    let parents: Vec<&str> = match cfg.get("extends") {
        Some(serde_json::Value::String(s)) => vec![s.as_str()],
        Some(serde_json::Value::Array(a)) => {
            a.iter().filter_map(|v| v.as_str()).collect()
        }
        _ => Vec::new(),
    };
    chain.push(at);
    for parent in parents.into_iter().filter(|e| is_local_target(e)) {
        if let Some(base) = p.parent() {
            // `"extends": "./tsconfig.base"` names `tsconfig.base.json`.
            let named = base.join(parent);
            let json = named.extension().is_some_and(|e| e == "json");
            let next = if json || tree_files.contains(&named) {
                named
            } else {
                let mut with_ext = named.into_os_string();
                with_ext.push(".json");
                with_ext.into()
            };
            tsconfig_paths(&next, tree_files, chain, reads, out);
        }
    }
    chain.pop();
}

fn is_local_target(s: &str) -> bool {
    s.starts_with("./") || s.starts_with("../") || s == "." || s == ".."
}

fn json_name(m: &serde_json::Value) -> Option<String> {
    m.get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

/// A JSON manifest, tolerating the comments and trailing commas that
/// `tsconfig.json` and `deno.jsonc` allow.
fn read_jsonc(p: &Path, tree_files: &TreeFiles) -> Option<serde_json::Value> {
    parse_jsonc(&tree_files.manifest(p)?)
}

fn parse_jsonc(text: &str) -> Option<serde_json::Value> {
    serde_json::from_str(text)
        .ok()
        .or_else(|| serde_json::from_str(&strip_jsonc(text)).ok())
}

/// Remove `//` and `/* */` comments outside strings, then any comma that
/// only precedes a closing `}` or `]`.
fn strip_jsonc(text: &str) -> String {
    // One string-aware scan; `keep` decides each byte outside a string.
    fn scan(b: &[u8], mut keep: impl FnMut(&[u8], usize) -> Option<usize>) -> Vec<u8> {
        let mut out = Vec::with_capacity(b.len());
        let (mut i, mut in_str) = (0, false);
        while i < b.len() {
            let c = b[i];
            if in_str {
                out.push(c);
                if c == b'\\' && i + 1 < b.len() {
                    out.push(b[i + 1]);
                    i += 2;
                    continue;
                }
                in_str = c != b'"';
                i += 1;
                continue;
            }
            match keep(b, i) {
                // Skip to this index, dropping what lies between.
                Some(next) => i = next,
                None => {
                    in_str = c == b'"';
                    out.push(c);
                    i += 1;
                }
            }
        }
        out
    }
    let no_comments = scan(text.as_bytes(), |b, i| match (b[i], b.get(i + 1)) {
        (b'/', Some(b'/')) => Some(
            b[i..]
                .iter()
                .position(|&x| x == b'\n')
                .map_or(b.len(), |p| i + p),
        ),
        (b'/', Some(b'*')) => Some(
            b[i + 2..]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(b.len(), |p| i + 2 + p + 2),
        ),
        _ => None,
    });
    let no_trailing = scan(&no_comments, |b, i| {
        let next = b[i + 1..].iter().find(|x| !x.is_ascii_whitespace());
        (b[i] == b',' && matches!(next, Some(b'}') | Some(b']'))).then_some(i + 1)
    });
    String::from_utf8(no_trailing).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_mod_module_and_local_replaces() {
        let text = "module example.com/app // the app\n\ngo 1.21\n\n\
            require github.com/google/uuid v1.6.0\n\
            replace example.com/lib => ../lib\n\
            replace github.com/x/y v1.0.0 => github.com/fork/y v1.0.1\n\
            replace (\n\
            \texample.com/tools v0.1.0 => ./tools\n\
            \tgithub.com/a/b => github.com/c/b v2.0.0\n\
            )\n";
        assert_eq!(
            parse_go_mod(text),
            vec![
                "example.com/app".to_string(),
                "example.com/lib".to_string(),
                "example.com/tools".to_string(),
            ]
        );
    }

    /// The import path of a Go file's own package: the `module` path and
    /// the file's directory below the `go.mod` (FINDINGS A5). The module
    /// root package is the module path itself.
    #[test]
    fn go_package_import_path_from_the_nearest_go_mod() {
        let tmp = std::env::temp_dir()
            .join(format!("__cgg_manifest_gopkg_{}", std::process::id()));
        let sub = tmp.join("internal").join("jobs");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            tmp.join("go.mod"),
            "// header\nmodule example.com/app\n\nreplace example.com/lib => ../lib\n",
        )
        .unwrap();
        let files = TreeFiles::new([tmp.join("go.mod")], std::slice::from_ref(&tmp));
        let (mods, deep) = go_module_info(&sub.join("jobs.go"), Some(&files));
        let (_, root) = go_module_info(&tmp.join("main.go"), Some(&files));
        // No gate, no read.
        assert_eq!(
            go_module_info(&tmp.join("main.go"), None),
            (Vec::new(), None)
        );
        std::fs::remove_dir_all(&tmp).ok();
        assert_eq!(
            mods,
            vec!["example.com/app".to_string(), "example.com/lib".to_string()]
        );
        assert_eq!(deep.as_deref(), Some("example.com/app/internal/jobs"));
        assert_eq!(root.as_deref(), Some("example.com/app"));
    }

    #[test]
    fn go_mod_quoted_module_and_no_false_prefix() {
        assert_eq!(
            parse_go_mod("module \"a.b/c\"\n"),
            vec!["a.b/c".to_string()]
        );
        // `modules` is not the `module` directive.
        assert!(parse_go_mod("modules x\n").is_empty());
    }

    #[test]
    fn js_names_from_package_deno_and_tsconfig() {
        let tmp = std::env::temp_dir()
            .join(format!("__cgg_manifest_js_{}", std::process::id()));
        let sub = tmp.join("pkg").join("src");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            tmp.join("pkg/package.json"),
            r#"{"name": "@acme/core", "author": {"name": "x"}}"#,
        )
        .unwrap();
        // A nameless nested manifest does not end the walk.
        std::fs::write(sub.join("package.json"), r#"{"type": "module"}"#).unwrap();
        std::fs::write(
            tmp.join("deno.json"),
            r#"{"name": "@std/assert", "imports": {"@/": "./src/", "fmt": "jsr:@std/fmt"}}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join("pkg/tsconfig.json"),
            "{\n  // aliases\n  \"extends\": \"./tsconfig.base\",\n  \"compilerOptions\": {\"paths\": {\"@userActions/*\": [\"./src/libs/actions/*\"],}},\n}\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("pkg/tsconfig.base.json"),
            r#"{"compilerOptions": {"paths": {"@shared/*": ["../shared/*"]}}}"#,
        )
        .unwrap();
        let walked = [
            "pkg/package.json",
            "pkg/src/package.json",
            "deno.json",
            "pkg/tsconfig.json",
            "pkg/tsconfig.base.json",
        ]
        .map(|f| tmp.join(f));
        let files = TreeFiles::new(walked, std::slice::from_ref(&tmp));
        let info = js_module_manifest(&sub.join("index.ts"), Some(&files));
        let (names, own) = (info.names, info.own);
        // The file's own package: the nearest manifest that names one.
        assert_eq!(own.as_deref(), Some("@acme/core"));
        std::fs::remove_dir_all(&tmp).ok();
        for want in [
            "@acme/core",
            "@std/assert",
            "@/",
            "@userActions/*",
            "@shared/*",
        ] {
            assert!(
                names.iter().any(|n| n == want),
                "{want} missing from {names:?}"
            );
        }
        assert!(
            !names.iter().any(|n| n == "fmt"),
            "a remote import is not local"
        );
    }

    /// A cycle of `extends` ends at its first repeat, and lists that fan
    /// out end at a fixed number of reads.
    #[test]
    fn tsconfig_extends_cycles_and_fan_out_are_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let (a, b) = (root.join("a.json"), root.join("b.json"));
        let config = |extends: &str, key: &str| {
            format!(
                "{{\"extends\":{extends},\"compilerOptions\":{{\"paths\":{{\"{key}\":[]}}}}}}"
            )
        };
        std::fs::write(&b, config("\"./a.json\"", "@b/*")).unwrap();
        let files = TreeFiles::new([a.clone(), b.clone()], std::slice::from_ref(&root));
        let read = || {
            let (mut reads, mut out) = (MAX_TSCONFIG_READS, Vec::new());
            tsconfig_paths(&a, &files, &mut Vec::new(), &mut reads, &mut out);
            (MAX_TSCONFIG_READS - reads, out)
        };
        std::fs::write(&a, config("\"./b\"", "@a/*")).unwrap();
        assert_eq!(read(), (2, vec!["@a/*".to_string(), "@b/*".to_string()]));
        let list = vec!["\"./b.json\""; 200].join(",");
        std::fs::write(&a, config(&format!("[{list}]"), "@a/*")).unwrap();
        assert_eq!(read().0, MAX_TSCONFIG_READS);
    }

    #[test]
    fn jsonc_comments_and_trailing_commas() {
        let v: serde_json::Value = serde_json::from_str(&strip_jsonc(
            "{\"a\": \"x // not a comment\", /* c */ \"b\": [1, 2,], // tail\n}",
        ))
        .unwrap();
        assert_eq!(v["a"], "x // not a comment");
        assert_eq!(v["b"].as_array().unwrap().len(), 2);
    }
}
