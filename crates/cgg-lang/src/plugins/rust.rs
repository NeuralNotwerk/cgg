//! Rust plugin.
//!
//! Two-phase AST pass over a `tree-sitter-rust` tree:
//!
//! * **Definitions** — `function_item` (plus its `async` / `unsafe` /
//!   `pub` flavors), inherent-`impl` methods, trait-`impl` methods,
//!   trait-default methods, free functions inside `mod` blocks, and
//!   named closures (`let foo = |x| { ... };`).
//! * **References** — every `call_expression` whose callee is an
//!   identifier, a path (`a::b::c()`), or a method (`recv.method()`).
//! * **Imports** — `use_declaration` records, flattened into one entry
//!   per imported path with optional alias.
//!
//! Qualified names are assembled from a scope stack seeded with
//! `"crate"`: each `mod_item` pushes its identifier; each `impl_item`
//! pushes the implemented type (prefixed with `"<trait> for "` for
//! trait impls so the path stays unique). A leaf `function_item` is
//! then emitted as `crate::mod_a::mod_b::Type::method` or
//! `crate::mod_a::free_fn` as appropriate.

use std::path::Path;

use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use tree_sitter::{Node, Tree, TreeCursor};

use crate::LanguagePlugin;

#[derive(Debug)]
pub struct RustPlugin;

impl LanguagePlugin for RustPlugin {
    fn id(&self) -> &'static str {
        "rust"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".rs"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            value_refs: true,
            attributes: true,
            exports: true,
            impls: true,
            test_defs: true,
            unreachable: true,
            visibility: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "rust");
        let (crate_root, module_segments) = rust_module_path(path, ctx.tree_files());
        // Record the crate root as a synthetic import so downstream
        // consumers (cross-file resolver, re-export chain builder)
        // know which crate this file belongs to, even when the file
        // has no callable definitions of its own (e.g., a lib.rs
        // that only re-exports).
        facts.imports.push(ImportRecord {
            scope: None,
            kind: "crate-root".into(),
            path: crate_root.clone(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
        });
        // A dependency renamed in Cargo.toml (`common = { package =
        // "nkb-common" }`) is written `common::f()` in source; recorded as
        // `use nkb_common as common` so the resolver sees the real crate.
        for (alias, package) in cargo_dependency_renames(path, ctx.tree_files()) {
            facts.imports.push(ImportRecord {
                scope: None,
                kind: "use".into(),
                path: package,
                alias,
                site_line: 1,
                site_byte: 0,
            });
        }
        // The crate's dependency tables, so the resolver can keep a call
        // inside the crate's dependency closure.
        facts.manifest_deps = cargo_manifest_deps(path, ctx.tree_files());
        facts.module_path = Some(
            std::iter::once(crate_root.as_str())
                .chain(module_segments.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("::"),
        );
        let mut scope: Vec<ScopeSegment> = vec![ScopeSegment::Crate(crate_root)];
        for seg in module_segments {
            scope.push(ScopeSegment::Mod(seg));
        }
        let mut walker = Walker {
            source,
            facts: &mut facts,
            scope,
            struct_fields: std::collections::HashMap::new(),
            bases: Vec::new(),
            // Most files define no macro; skip the extra tree walk.
            macros: if mentions_macro_rules(source) {
                collect_macro_defs(tree.root_node(), source)
            } else {
                std::collections::HashMap::new()
            },
            expanding: false,
            parser: None,
            cfg_test: 0,
            impl_generics: Vec::new(),
            trait_owners: Vec::new(),
            inline_module: None,
            ctx: *ctx,
        };
        walker.walk(tree.root_node());
        // Post-pass: emit synthetic LocalTypes of the form
        // `self.<field>` -> `<FieldType>` for each method in an impl
        // block, so the type propagator + cross-file resolver can map
        // `self.store.foo()` to `ChunkStore::foo()` etc.
        let struct_fields = std::mem::take(&mut walker.struct_fields);
        emit_self_field_local_types(&mut facts, &struct_fields);
        anchor_inline_child_paths(&mut facts);
        super::rust_outside::record(tree.root_node(), source, &mut facts);
        super::rust_symbols::record(tree.root_node(), source, &mut facts);
        facts
            .classes
            .extend(rust_type_links(tree.root_node(), source));

        // Handler factories count only under a registrar verb.
        facts.handler_factories.retain(|h| {
            let verb = h.record.context.rsplit(['.', ':']).next().unwrap_or("");
            !verb.is_empty() && ctx.is_registrar_verb(verb.trim())
        });
        // Without reference sites, only values handed to a registrar
        // verb (`add_systems(Update, (a, b))`) are recorded: the framework
        // matcher reads them as it reads a bare argument; a file calling
        // no registrar verb is not walked again.
        if ctx.reference_sites
            || facts.references.iter().any(|r| {
                r.receiver_hint != cgg_core::VALUE_REF_HINT
                    && ctx.is_registrar_verb(&r.name)
            })
        {
            // A method-call receiver is data far more often than a
            // function (`contexts.filter(…)` over a diesel table, imported
            // by name or by glob): only a free function this file defines
            // is read there.
            let in_scope: std::collections::HashSet<String> = facts
                .definitions
                .iter()
                .filter(|d| d.variant == DefVariant::FreeFunction)
                .map(|d| d.simple_name.clone())
                .collect();
            let registrar_only = !ctx.reference_sites;
            let keep = |context: &str| {
                !registrar_only || {
                    let verb = context.rsplit(['.', ':']).next().unwrap_or(context);
                    !context.is_empty() && ctx.is_registrar_verb(verb.trim())
                }
            };
            value_positions(
                tree.root_node(),
                source,
                &in_scope,
                &keep,
                &mut facts.references,
            );
        }
        if ctx.deadcode_signals {
            facts.unreachable =
                super::cfg::unreachable_after_terminator(tree, &super::cfg::RUST);
        }
        // `pub use` is Rust's export surface: a re-exported name is part
        // of the crate's public API even though nothing inside the crate
        // calls it by that path.
        facts.exports = facts
            .imports
            .iter()
            .filter(|i| i.kind == "pub-use")
            .map(|i| {
                let name = if i.alias.is_empty() {
                    i.path.rsplit("::").next().unwrap_or(&i.path).to_string()
                } else {
                    i.alias.clone()
                };
                cgg_core::ExportRecord {
                    name,
                    kind: "pub-use".into(),
                    target: i.path.clone(),
                }
            })
            .filter(|e| !e.name.is_empty() && e.name != "*")
            .collect();
        facts
    }
}

/// Function values written outside a call's argument list, recorded as
/// [`RefRecord::value_ref`] sites (only under
/// [`crate::ExtractCtx::reference_sites`]): tuple and array elements
/// (`add_systems(Update, (a, b))`), struct-expression field values
/// (`Entry { render: settings::render_x }`), `let`/`const`/`static`
/// initialisers, `return` values, the bare receiver of a method call
/// (`sys.run_if(cond)`, Bevy's system combinators) when the file defines
/// a free function of that name, and the elements of
/// `vec![…]`. A cast (`f as fn()`) or a borrow (`&f`) is read through.
/// Direct call arguments keep their own legacy record (`refs_from_args`).
/// Locals, parameters and names no callable carries are pruned by
/// `cgg_resolve::value_refs::prune`.
fn value_positions(
    root: Node,
    source: &[u8],
    receiver_names: &std::collections::HashSet<String>,
    keep: &dyn Fn(&str) -> bool,
    out: &mut Vec<RefRecord>,
) {
    fn peel(mut n: Node) -> Node {
        loop {
            match n.kind() {
                "type_cast_expression" => match n.child_by_field_name("value") {
                    Some(v) => n = v,
                    None => return n,
                },
                "reference_expression" | "parenthesized_expression" => {
                    match n.named_child(0) {
                        Some(v) => n = v,
                        None => return n,
                    }
                }
                _ => return n,
            }
        }
    }
    fn push(
        n: Node,
        source: &[u8],
        keep: &dyn Fn(&str) -> bool,
        out: &mut Vec<RefRecord>,
    ) {
        let n = peel(n);
        if !matches!(n.kind(), "identifier" | "scoped_identifier") {
            return;
        }
        let Ok(text) = n.utf8_text(source) else {
            return;
        };
        let (receiver, name) = match text.rfind("::") {
            Some(i) => (&text[..i], &text[i + 2..]),
            None => ("", text),
        };
        // Functions are snake_case; a capitalised name is a unit struct,
        // a constant or an enum variant.
        if !name.starts_with(|c: char| c.is_lowercase() || c == '_') {
            return;
        }
        // `<T as Trait>::f` and generic paths are left to the call reader.
        if receiver.contains(['<', '>', ' ']) {
            return;
        }
        let (context, route) = enclosing_argument_call(n, source)
            .map(|call| {
                let ctx = call
                    .child_by_field_name("function")
                    .and_then(|f| f.utf8_text(source).ok())
                    .unwrap_or_default()
                    .to_string();
                (ctx, super::registrar::route_of(call, source))
            })
            .unwrap_or_default();
        if !keep(&context) {
            return;
        }
        // Outside any function (`static ENTRIES: &[E] = &[E { render:
        // settings::render_x }]`) there is no caller to hang an edge on
        // and no local to shadow the name: the site is recorded the way a
        // top-level argument value always has been (`VALUE_REF_HINT`), so
        // the dead-code pass credits the name from module level.
        let mut up = n.parent();
        let in_function = loop {
            match up {
                Some(p) if matches!(p.kind(), "function_item" | "closure_expression") => {
                    break true;
                }
                Some(p) => up = p.parent(),
                None => break false,
            }
        };
        let (receiver_hint, path_receiver) = if in_function {
            (receiver.to_string(), !receiver.is_empty())
        } else {
            (cgg_core::VALUE_REF_HINT.to_string(), false)
        };
        out.push(RefRecord {
            name: name.to_string(),
            context,
            route,
            path_receiver,
            receiver_hint,
            site_line: n.start_position().row as u32 + 1,
            site_byte: n.start_byte() as u32,
            value_ref: in_function,
            ..Default::default()
        });
    }
    /// The call whose argument the value sits in, climbing only through
    /// the shapes that keep it the same argument: a tuple or array
    /// element (`add_systems(Update, (a, b))`), a cast, borrow or
    /// parentheses, and a method call's receiver (`a.run_if(c)`,
    /// `(a, b).chain()`). Gives the value the registrar context
    /// `refs_from_args` gives a bare argument.
    fn enclosing_argument_call<'t>(n: Node<'t>, _source: &[u8]) -> Option<Node<'t>> {
        let mut cur = n;
        loop {
            let parent = cur.parent()?;
            match parent.kind() {
                "tuple_expression"
                | "array_expression"
                | "parenthesized_expression"
                | "reference_expression"
                | "type_cast_expression" => {}
                "field_expression"
                    if parent
                        .child_by_field_name("value")
                        .is_some_and(|v| v == cur) => {}
                "call_expression"
                    if parent
                        .child_by_field_name("function")
                        .is_some_and(|f| f == cur) => {}
                "arguments" => {
                    return parent.parent().filter(|c| c.kind() == "call_expression");
                }
                _ => return None,
            }
            cur = parent;
        }
    }
    /// The `key = f` / `key = a::f` / `key = f(…)` values of an
    /// attribute's argument token trees, recorded as module-level value
    /// sites (`VALUE_REF_HINT`). A macro (`include_str!`), a capitalised
    /// last segment (a constant or variant) and a string are not read.
    fn attribute_values(
        node: Node,
        source: &[u8],
        keep: &dyn Fn(&str) -> bool,
        out: &mut Vec<RefRecord>,
    ) {
        if !keep("") {
            return;
        }
        let mut trees = vec![node];
        while let Some(n) = trees.pop() {
            let mut cur = n.walk();
            let kids: Vec<Node> = n.children(&mut cur).collect();
            for k in &kids {
                if k.named_child_count() > 0 || k.kind() == "token_tree" {
                    trees.push(*k);
                }
            }
            if n.kind() != "token_tree" {
                continue;
            }
            let text = |k: &Node| k.utf8_text(source).unwrap_or("");
            let mut i = 0;
            while i + 2 < kids.len() {
                if !(kids[i].kind() == "identifier" && text(&kids[i + 1]) == "=") {
                    i += 1;
                    continue;
                }
                // The path after `=`: identifiers joined by `::`.
                let mut j = i + 2;
                let mut last: Option<Node> = None;
                while j < kids.len() && kids[j].kind() == "identifier" {
                    last = Some(kids[j]);
                    if kids.get(j + 1).is_some_and(|c| text(c) == "::") {
                        j += 2;
                    } else {
                        j += 1;
                        break;
                    }
                }
                let ends = kids.get(j).is_none_or(|nx| {
                    matches!(text(nx), "," | ")" | "]")
                        || (nx.kind() == "token_tree" && text(nx).starts_with('('))
                });
                if let Some(last) = last.filter(|_| ends) {
                    let name = text(&last);
                    if name.starts_with(|c: char| c.is_lowercase() || c == '_')
                        && !matches!(name, "true" | "false" | "self" | "crate" | "super")
                    {
                        out.push(RefRecord {
                            name: name.to_string(),
                            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                            site_line: last.start_position().row as u32 + 1,
                            site_byte: last.start_byte() as u32,
                            ..Default::default()
                        });
                    }
                }
                i = j.max(i + 1);
            }
        }
    }
    let mut found = Vec::new();
    let out_final = out;
    let out = &mut found;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let mut cur = node.walk();
        for k in node.children(&mut cur) {
            stack.push(k);
        }
        match node.kind() {
            "tuple_expression" | "array_expression" => {
                let mut cur = node.walk();
                for k in node.named_children(&mut cur) {
                    push(k, source, keep, out);
                }
            }
            "field_initializer" | "let_declaration" | "const_item" | "static_item" => {
                if let Some(v) = node.child_by_field_name("value") {
                    push(v, source, keep, out);
                }
            }
            "return_expression" => {
                if let Some(v) = node.named_child(0) {
                    push(v, source, keep, out);
                }
            }
            "call_expression" => {
                if let Some(recv) = node
                    .child_by_field_name("function")
                    .filter(|f| f.kind() == "field_expression")
                    .and_then(|f| f.child_by_field_name("value"))
                    .filter(|v| {
                        v.kind() == "identifier"
                            && v.utf8_text(source)
                                .is_ok_and(|t| receiver_names.contains(t))
                    })
                {
                    push(recv, source, keep, out);
                }
            }
            // `#[arg(value_parser = parse_x)]`, `#[arg(default_value_t =
            // default_x())]`: a derive macro calls the function the
            // attribute names. Module-level values, like any site outside
            // a function body.
            "attribute_item" | "inner_attribute_item" => {
                attribute_values(node, source, keep, out);
            }
            "macro_invocation" => {
                let is_vec = node
                    .child_by_field_name("macro")
                    .and_then(|m| m.utf8_text(source).ok())
                    .is_some_and(|m| m == "vec" || m.ends_with("::vec"));
                if !is_vec {
                    continue;
                }
                let mut cur = node.walk();
                let Some(tt) = node
                    .named_children(&mut cur)
                    .find(|c| c.kind() == "token_tree")
                else {
                    continue;
                };
                let mut cur = tt.walk();
                let kids: Vec<Node> = tt.children(&mut cur).collect();
                for (i, k) in kids.iter().enumerate() {
                    if k.kind() == "identifier"
                        && i > 0
                        && matches!(kids[i - 1].kind(), "[" | "(" | ",")
                        && kids
                            .get(i + 1)
                            .is_some_and(|nx| matches!(nx.kind(), "]" | ")" | ","))
                    {
                        push(*k, source, keep, out);
                    }
                }
            }
            _ => {}
        }
    }
    // Source order, like every other reference the walker records.
    found.sort_by_key(|r| r.site_byte);
    out_final.extend(found);
}

/// Compute `(crate_root, [module_segment, ...])` for a Rust source file.
///
/// Walks up to find a `Cargo.toml`. The path from the crate's `src/`
/// directory down to the file becomes the module segments:
///
/// * `src/lib.rs` / `src/main.rs`       -> no module segments.
/// * `src/foo.rs`                       -> `foo`.
/// * `src/foo/mod.rs`                   -> `foo`.
/// * `src/foo/bar.rs`                   -> `foo::bar`.
/// * `src/bin/name.rs`                  -> `` (binary roots; no segments).
/// * `tests/name.rs`                    -> `tests::name`.
/// * `tests/dir/main.rs`, `tests/dir/mod.rs` -> `tests::dir`.
/// * `tests/dir/name.rs`                -> `tests::dir::name`.
/// * `benches/name.rs`, `examples/name.rs` -> `` (own roots; no segments).
fn rust_module_path(
    path: &Path,
    tree_files: Option<&crate::TreeFiles>,
) -> (String, Vec<String>) {
    let path = &*super::manifest::absolute(path);
    let (crate_root, crate_dir) = match crate_dir_for(path, tree_files) {
        Some((name, dir)) => (name.replace('-', "_"), dir),
        None => return ("crate".to_string(), Vec::new()),
    };

    // Relative path from the crate root to the file.
    let rel = match path.strip_prefix(&crate_dir) {
        Ok(p) => p.to_path_buf(),
        Err(_) => return (crate_root, Vec::new()),
    };

    let components: Vec<String> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
        .collect();

    // Drop the leading `src` or `tests`/`benches`/etc. container.
    let segs: Vec<String> = match components.first().map(|s| s.as_str()) {
        Some("src") => components[1..].to_vec(),
        Some("tests") => {
            // Each integration test file is its own compilation unit,
            // but (unlike benches/examples) it still lives in the same
            // workspace target graph as the library and is a common
            // place for a helper to share a name with something in
            // `src/` (`run`, `fixture`, `write`, …). Leaving these
            // unqualified at the bare crate root made `by_qn.insert`
            // last-write-wins onto whichever definition was walked
            // last, producing false edges from `src/` into test-file
            // helpers. Qualify under `<crate>::tests::` instead:
            //   `tests/<name>.rs`         -> tests::<name>
            //   `tests/<dir>/main.rs`     -> tests::<dir>  (cargo's own
            //                                convention: a directory
            //                                target's entry point)
            //   `tests/<dir>/mod.rs`      -> tests::<dir>  (shared by the
            //                                targets that declare it)
            //   `tests/<dir>/<name>.rs`   -> tests::<dir>::<name>
            let rest = &components[1..];
            if rest.is_empty() {
                return (crate_root, Vec::new());
            }
            let mut mods: Vec<String> = vec!["tests".to_string()];
            let (last, dirs) = rest.split_last().expect("not empty");
            mods.extend(dirs.iter().cloned());
            let own_dir = matches!(last.as_str(), "main.rs" | "mod.rs");
            if dirs.is_empty() || !own_dir {
                mods.extend(
                    std::path::Path::new(last)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string),
                );
            }
            return (crate_root, mods);
        }
        Some("benches") | Some("examples") => {
            // Each bench/example is its own compilation unit — treat
            // them as separate roots with no shared module path.
            return (crate_root, Vec::new());
        }
        _ => components,
    };

    if segs.is_empty() {
        return (crate_root, Vec::new());
    }

    // `lib.rs` and `main.rs` sit at the crate root.
    let last = segs.last().map(|s| s.as_str()).unwrap_or("");
    if segs.len() == 1 && matches!(last, "lib.rs" | "main.rs") {
        return (crate_root, Vec::new());
    }

    // `bin/<name>.rs` / `bin/<name>/main.rs` — binary target. Strip
    // the `bin` segment; the bin is its own crate-root-equivalent.
    if segs.first().map(|s| s.as_str()) == Some("bin") {
        return (crate_root, Vec::new());
    }

    // Drop the file extension on the last segment.
    let mut mods: Vec<String> = segs.iter().take(segs.len() - 1).cloned().collect();
    let last = segs.last().unwrap();
    if last == "mod.rs" {
        // `foo/mod.rs` -> [foo] (mods already contains ["foo"])
    } else if let Some(stem) = std::path::Path::new(last)
        .file_stem()
        .and_then(|s| s.to_str())
    {
        mods.push(stem.to_string());
    }
    (crate_root, mods)
}

/// Walk up to find the enclosing `Cargo.toml` and return (crate name, crate root dir).
///
/// `path` must be absolute ([`super::manifest::absolute`]), so that the
/// walk reaches the same manifest under every spelling of the root. Only
/// a `Cargo.toml` that `tree_files` admits is seen.
fn crate_dir_for(
    path: &Path,
    tree_files: Option<&crate::TreeFiles>,
) -> Option<(String, std::path::PathBuf)> {
    let tree_files = tree_files?;
    let mut dir = path.parent();
    while let Some(d) = dir {
        let cargo = d.join("Cargo.toml");
        if tree_files.has_manifest(&cargo) {
            if let Some(text) = tree_files.manifest(&cargo)
                && let Some(name) = extract_package_name(&text)
            {
                return Some((name, d.to_path_buf()));
            }
            return None;
        }
        dir = d.parent();
    }
    None
}

/// `(alias, package)` for every dependency of the file's crate that is
/// renamed (`alias = { package = "real-name", … }`, the table form
/// `[dependencies.alias]` + `package = …`, and `alias = { workspace = true
/// }` against a rename in the workspace root's `[workspace.dependencies]`).
/// Package names are returned as crate roots (`-` -> `_`).
fn cargo_dependency_renames(
    path: &Path,
    tree_files: Option<&crate::TreeFiles>,
) -> Vec<(String, String)> {
    let Some(tree_files) = tree_files else {
        return Vec::new();
    };
    let path = &*super::manifest::absolute(path);
    let Some((_, crate_dir)) = crate_dir_for(path, Some(tree_files)) else {
        return Vec::new();
    };
    let Some(text) = tree_files.manifest(&crate_dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    let (mut renames, inherited) = parse_dependency_renames(&text, false);
    // `[lib] name = "app_lib"`: the binary in the same package calls its
    // own library as `app_lib::run()`.
    if let Some(lib) = section_value(&text, "lib", "name")
        && let Some(pkg) = extract_package_name(&text)
    {
        let (lib, pkg) = (lib.replace('-', "_"), pkg.replace('-', "_"));
        if lib != pkg {
            renames.push((lib, pkg));
        }
    }
    if !inherited.is_empty() {
        // Nearest ancestor manifest that declares `[workspace]`.
        let mut dir = crate_dir.parent();
        while let Some(d) = dir {
            if let Some(root) = tree_files.manifest(&d.join("Cargo.toml"))
                && root.lines().any(|l| l.trim() == "[workspace]")
            {
                let (ws, _) = parse_dependency_renames(&root, true);
                renames.extend(ws.into_iter().filter(|(a, _)| inherited.contains(a)));
                break;
            }
            dir = d.parent();
        }
    }
    renames.sort();
    renames.dedup();
    renames
}

/// The dependency tables of the file's crate (`Cargo.toml`), by package
/// name (a rename's `package`, a `{ workspace = true }` entry's package
/// from the workspace root's `[workspace.dependencies]`), the packages its
/// workspace redirects (`[patch.…]`, `[replace]`, in the crate's own
/// manifest or the workspace root's), and the kind of target the file is
/// compiled into. `None` when the file is in no crate whose manifest
/// names its package.
fn cargo_manifest_deps(
    path: &Path,
    tree_files: Option<&crate::TreeFiles>,
) -> Option<cgg_core::ManifestDeps> {
    let tree_files = tree_files?;
    let (_, crate_dir) = crate_dir_for(path, Some(tree_files))?;
    let text = tree_files.manifest(&crate_dir.join("Cargo.toml"))?;
    let mut entries = parse_dependency_tables(&text, false);
    // The workspace root: the crate's own manifest when it declares
    // `[workspace]` (a detached workspace), else the nearest ancestor
    // that does. Its renamed entries give an inherited entry its
    // package, and its patches are the workspace's.
    let is_root = |t: &str| t.lines().any(|l| l.trim() == "[workspace]");
    let mut ws_packages: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let root = if is_root(&text) {
        Some(text.clone())
    } else {
        let mut dir = crate_dir.parent();
        let mut found = None;
        while let Some(d) = dir {
            if let Some(root) = tree_files.manifest(&d.join("Cargo.toml"))
                && is_root(&root)
            {
                found = Some(root);
                break;
            }
            dir = d.parent();
        }
        if let Some(root) = &found {
            entries.extend(
                parse_dependency_tables(root, false)
                    .into_iter()
                    .filter(|e| e.kind == DepKind::Patch),
            );
        }
        found
    };
    if let Some(root) = &root
        && entries.iter().any(|e| e.inherited)
    {
        for e in parse_dependency_tables(root, true) {
            if let Some(pkg) = e.package {
                ws_packages.insert(e.key, pkg);
            }
        }
    }
    let mut deps = cgg_core::ManifestDeps::default();
    for e in entries {
        let package = e
            .package
            .or_else(|| {
                e.inherited
                    .then(|| ws_packages.get(&e.key).cloned())
                    .flatten()
            })
            .unwrap_or(e.key);
        // A `[replace]` key names a version too: `"foo:0.1.0"`.
        let package = package
            .split(':')
            .next()
            .unwrap_or_default()
            .trim()
            .replace('-', "_");
        if package.is_empty() {
            continue;
        }
        let list = match e.kind {
            DepKind::Normal => &mut deps.normal,
            DepKind::Dev => &mut deps.dev,
            DepKind::Build => &mut deps.build,
            DepKind::Patch => &mut deps.patched,
        };
        if !list.contains(&package) {
            list.push(package);
        }
    }
    for list in [
        &mut deps.normal,
        &mut deps.dev,
        &mut deps.build,
        &mut deps.patched,
    ] {
        list.sort();
    }
    deps.target = cargo_target_of(path, &crate_dir, &text);
    Some(deps)
}

/// Which target of its package a file is compiled into: a test, bench or
/// example (`tests/`, `benches/`, `examples/`, or a `[[test]]`,
/// `[[bench]]` or `[[example]]` `path`), the build script (`build.rs`,
/// or the `[package] build` path), or the library and binaries.
fn cargo_target_of(
    path: &Path,
    crate_dir: &Path,
    manifest: &str,
) -> cgg_core::ManifestTarget {
    use cgg_core::ManifestTarget;
    let Ok(rel) = path.strip_prefix(crate_dir) else {
        return ManifestTarget::Lib;
    };
    let rel_text: String = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/");
    let norm = |p: &str| p.trim().trim_start_matches("./").replace('\\', "/");
    if let Some(build) = section_value(manifest, "package", "build")
        && norm(&build) == rel_text
    {
        return ManifestTarget::Build;
    }
    if rel_text == "build.rs" {
        return ManifestTarget::Build;
    }
    if matches!(
        rel_text.split('/').next(),
        Some("tests" | "benches" | "examples")
    ) {
        return ManifestTarget::Dev;
    }
    // `[[test]] path = "…"` and its kin.
    let mut in_dev_target = false;
    for line in manifest.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if t.starts_with('[') {
            in_dev_target = matches!(t, "[[test]]" | "[[bench]]" | "[[example]]");
            continue;
        }
        if in_dev_target
            && let Some((k, v)) = t.split_once('=')
            && k.trim() == "path"
            && let Some(v) = v.trim().strip_prefix('"')
            && let Some(end) = v.find('"')
            && norm(&v[..end]) == rel_text
        {
            return ManifestTarget::Dev;
        }
    }
    ManifestTarget::Lib
}

/// Which dependency table an entry is declared in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DepKind {
    Normal,
    Dev,
    Build,
    /// `[patch.<registry>]` or `[replace]`: not a dependency, a package
    /// the workspace builds from this source wherever its dependency
    /// graph reaches it.
    Patch,
}

/// One dependency entry of a manifest (see [`parse_dependency_tables`]).
#[derive(Clone, Debug, PartialEq, Eq)]
struct DepEntry {
    /// The key it is declared under, `-` kept.
    key: String,
    /// `package = "…"`, when the key renames the package.
    package: Option<String>,
    /// `{ workspace = true }` / `key.workspace = true`.
    inherited: bool,
    kind: DepKind,
}

/// Every entry of a manifest's dependency tables: `[dependencies]`,
/// `[dev-dependencies]`, `[build-dependencies]` (and their `_` spellings),
/// the same under `[target.'cfg(…)'.…]`, inline (`a = "1"`,
/// `a = { … }`), dotted (`a.workspace = true`, `a.package = "b"`) and
/// table form (`[dependencies.a]`), plus the packages `[patch.<registry>]`
/// (`[patch.<registry>.a]`) and `[replace]` redirect. `workspace` reads
/// `[workspace.dependencies]` instead. Read line by line, as the rest of
/// the manifest reading here is: a line that is no entry is skipped, and
/// a stray key read as an entry only widens what is reachable.
fn parse_dependency_tables(text: &str, workspace: bool) -> Vec<DepEntry> {
    let kind_of = |h: &str| -> Option<DepKind> {
        if workspace {
            return (h == "workspace.dependencies").then_some(DepKind::Normal);
        }
        if h.starts_with("workspace.") {
            return None;
        }
        if h.ends_with("dev-dependencies") || h.ends_with("dev_dependencies") {
            Some(DepKind::Dev)
        } else if h.ends_with("build-dependencies") || h.ends_with("build_dependencies") {
            Some(DepKind::Build)
        } else if h.ends_with("dependencies") {
            Some(DepKind::Normal)
        } else {
            None
        }
    };
    let unquote = |v: &str| -> Option<String> {
        let v = v.trim().strip_prefix('"')?;
        Some(v[..v.find('"')?].to_string())
    };
    // `key = "value"` inside an inline table, at a word boundary.
    let inline_value = |spec: &str, key: &str| -> Option<String> {
        spec.match_indices(key).find_map(|(i, _)| {
            let before_ok = spec[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            let rest = spec[i + key.len()..].trim_start().strip_prefix('=')?;
            before_ok.then(|| unquote(rest)).flatten()
        })
    };
    let inline_true = |spec: &str, key: &str| -> bool {
        spec.match_indices(key).any(|(i, _)| {
            let before_ok = spec[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            before_ok
                && spec[i + key.len()..]
                    .trim_start()
                    .strip_prefix('=')
                    .is_some_and(|r| r.trim_start().starts_with("true"))
        })
    };
    let mut out: Vec<DepEntry> = Vec::new();
    // The table we are in: a dependency table's kind, or the entry a
    // `[dependencies.a]` header opened.
    let mut table: Option<DepKind> = None;
    let mut entry: Option<usize> = None;
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        if let Some(h) = t.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            let h = h.trim();
            table = None;
            entry = None;
            if h.starts_with('[') {
                continue;
            }
            if !workspace && h == "replace" {
                table = Some(DepKind::Patch);
                continue;
            }
            // `patch.<registry>` and `patch.<registry>.<package>`; the
            // registry may be a quoted URL holding dots.
            if !workspace && let Some(rest) = h.strip_prefix("patch.") {
                let after = match rest.strip_prefix('"') {
                    Some(q) => q.find('"').map_or("", |e| &q[e + 1..]),
                    None => rest.split_once('.').map_or("", |(_, b)| b),
                };
                let key = after
                    .trim()
                    .trim_start_matches('.')
                    .trim()
                    .trim_matches('"');
                if key.is_empty() {
                    table = Some(DepKind::Patch);
                } else {
                    out.push(DepEntry {
                        key: key.to_string(),
                        package: None,
                        inherited: false,
                        kind: DepKind::Patch,
                    });
                    entry = Some(out.len() - 1);
                }
                continue;
            }
            if let Some(kind) = kind_of(h) {
                table = Some(kind);
            } else if let Some((tab, key)) = h.rsplit_once('.')
                && let Some(kind) = kind_of(tab.trim())
            {
                out.push(DepEntry {
                    key: key.trim().trim_matches('"').to_string(),
                    package: None,
                    inherited: false,
                    kind,
                });
                entry = Some(out.len() - 1);
            }
            continue;
        }
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if let Some(i) = entry {
            match k {
                "package" => out[i].package = unquote(v),
                "workspace" => out[i].inherited = v.trim().starts_with("true"),
                _ => {}
            }
            continue;
        }
        let Some(kind) = table else {
            continue;
        };
        // `"a" = …`, `a = …`, `a.sub = …`.
        let (key, sub) = if let Some(q) = k.strip_prefix('"') {
            let end = q.find('"').unwrap_or(q.len());
            let rest = q[end..].trim_start_matches('"').trim();
            (q[..end].to_string(), rest.strip_prefix('.').map(str::trim))
        } else {
            match k.split_once('.') {
                Some((a, b)) => (a.trim().to_string(), Some(b.trim())),
                None => (k.to_string(), None),
            }
        };
        if key.is_empty() {
            continue;
        }
        let i = match out.iter().position(|e| e.key == key && e.kind == kind) {
            Some(i) => i,
            None => {
                out.push(DepEntry {
                    key,
                    package: None,
                    inherited: false,
                    kind,
                });
                out.len() - 1
            }
        };
        match sub {
            Some("package") => out[i].package = unquote(v),
            Some("workspace") => out[i].inherited = v.trim().starts_with("true"),
            Some(_) => {}
            None => {
                if let Some(pkg) = inline_value(v, "package") {
                    out[i].package = Some(pkg);
                } else if inline_true(v, "workspace") {
                    out[i].inherited = true;
                }
            }
        }
    }
    out
}

/// `key = "value"` inside `[section]`.
fn section_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if let Some(h) = t.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            inside = h.trim() == section;
            continue;
        }
        if inside
            && let Some((k, v)) = t.split_once('=')
            && k.trim() == key
        {
            let v = v.trim().strip_prefix('"')?;
            return Some(v[..v.find('"')?].to_string());
        }
    }
    None
}

/// Renames declared in one manifest's dependency tables, plus the aliases
/// that inherit their spec from the workspace (`{ workspace = true }`).
/// `workspace` selects `[workspace.dependencies]` instead of the crate's
/// own tables.
fn parse_dependency_renames(
    text: &str,
    workspace: bool,
) -> (Vec<(String, String)>, Vec<String>) {
    // `key = "value"`, at any occurrence of `key` followed by `=`
    // (`path = "../package-x"` must not hide a later `package = "…"`).
    let quoted = |v: &str, key: &str| -> Option<String> {
        v.match_indices(key).find_map(|(i, _)| {
            let before_ok = v[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
            let rest = v[i + key.len()..]
                .trim_start()
                .strip_prefix('=')?
                .trim_start();
            let rest = rest.strip_prefix('"')?;
            before_ok.then(|| rest[..rest.find('"').unwrap_or(rest.len())].to_string())
        })
    };
    let is_dep_table = |h: &str| {
        if workspace {
            h == "workspace.dependencies"
        } else {
            h.ends_with("dependencies") && !h.starts_with("workspace.")
        }
    };
    let (mut out, mut inherited) = (Vec::new(), Vec::new());
    let mut section = String::new();
    // `[dependencies.alias]`: the alias whose table we are in.
    let mut table_alias: Option<String> = None;
    for line in text.lines() {
        let t = line.split('#').next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        if let Some(h) = t.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            let h = h.trim();
            table_alias = None;
            section.clear();
            if let Some((tab, alias)) = h.rsplit_once('.')
                && is_dep_table(tab)
            {
                table_alias = Some(alias.trim_matches('"').to_string());
            } else {
                section = h.to_string();
            }
            continue;
        }
        if let Some(alias) = &table_alias {
            if t.starts_with("package")
                && let Some(pkg) = quoted(t, "package")
            {
                out.push((alias.replace('-', "_"), pkg.replace('-', "_")));
            }
            continue;
        }
        if !is_dep_table(&section) {
            continue;
        }
        let Some((alias, spec)) = t.split_once('=') else {
            continue;
        };
        let alias = alias.trim().trim_matches('"').replace('-', "_");
        if let Some(pkg) = quoted(spec, "package") {
            let pkg = pkg.replace('-', "_");
            if pkg != alias {
                out.push((alias, pkg));
            }
        } else if spec.contains("workspace") && spec.contains("true") {
            inherited.push(alias);
        }
    }
    (out, inherited)
}

/// Best-effort extraction of `name = "…"` from a `[package]` section.
/// No full TOML parse to keep the plugin's dependency footprint small.
fn extract_package_name(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("name") {
            let rest = rest.trim_start_matches([' ', '\t']);
            if let Some(rest) = rest.strip_prefix('=') {
                let value = rest.trim();
                if let Some(stripped) =
                    value.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                {
                    return Some(stripped.to_string());
                }
            }
        }
    }
    None
}

/// A scope-stack entry tagged by origin. Joined into qualified names
/// via `::`; the tag lets us classify a leaf function correctly
/// (inherent method vs trait method vs free function).
#[derive(Clone, Debug)]
enum ScopeSegment {
    Crate(String),
    Mod(String),
    InherentImpl(String),
    TraitImpl(String),
    Trait(String),
}

impl ScopeSegment {
    fn display(&self) -> &str {
        match self {
            ScopeSegment::Crate(s)
            | ScopeSegment::Mod(s)
            | ScopeSegment::InherentImpl(s)
            | ScopeSegment::TraitImpl(s)
            | ScopeSegment::Trait(s) => s.as_str(),
        }
    }
}

/// In-progress walker owning a scope stack.
struct Walker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<ScopeSegment>,
    /// Per-file map of struct definitions to their fields. Populated by
    /// the `struct_item` visit case; consumed in the post-pass that
    /// emits `self.<field>` LocalTypes for methods.
    struct_fields: std::collections::HashMap<String, Vec<(String, String)>>,
    /// Trait being implemented by each enclosing `impl Trait for Type`,
    /// innermost last. Recorded on every method inside so framework
    /// base-type rules (`actix` `Handler`/`StreamHandler`, tower
    /// `Service`) can match — the trait name is already parsed for the
    /// scope segment; this is the same string kept where a rule can see
    /// it. An inherent `impl Type` pushes an empty entry so the depth
    /// always mirrors the scope stack.
    bases: Vec<Vec<String>>,
    /// This file's own `macro_rules!` definitions that the expander can
    /// handle, by name. Only same-file definitions are expanded: a macro
    /// defined in the tree is code cgg can read, while `env!`/`concat!`/
    /// crates.io macros are not, and are never expanded by accident.
    macros: std::collections::HashMap<String, super::rust_macro::MacroDef>,
    /// Set inside an expansion, so an expansion never expands again.
    expanding: bool,
    /// One parser for every expansion in the file, made on first use.
    parser: Option<tree_sitter::Parser>,
    /// Depth of enclosing `#[cfg(test)]` containers (`mod`, `impl`,
    /// `trait`, or a file-level `#![cfg(test)]`): everything inside is
    /// compiled only for tests.
    cfg_test: u32,
    /// The generic parameters (with bounds and `where` clause) of each
    /// enclosing `impl`, innermost last, parallel to `bases`
    /// ([`cgg_core::DefRecord::impl_generics`]).
    impl_generics: Vec<String>,
    /// The client types each enclosing trait's attribute generates
    /// (`#[zbus::proxy]`: `{Trait}Proxy`), innermost last.
    trait_owners: Vec<Vec<String>>,
    /// The innermost inline module being walked, as an index into
    /// [`FileFacts::inline_modules`]; `None` at the file's own level.
    inline_module: Option<usize>,
    /// The run's extraction switches: which calls register a handler.
    ctx: crate::ExtractCtx<'a>,
}

/// Registrar verbs maps, iterators and clients have too (`v.iter().any(…)`):
/// through a receiver they register only on a route builder
/// ([`on_route_builder`]).
const ROUTER_VERBS: &[&str] = &[
    "get",
    "post",
    "put",
    "delete",
    "patch",
    "head",
    "options",
    "any",
    "all",
    "route",
    "nest",
    "service",
    "default_service",
    "to",
    "goal",
    "handle",
];

/// The closure an argument hands over: itself, or the value of a block
/// written to clone its captures (`post({ let s = s.clone(); move || … })`).
fn handed_closure<'t>(arg: Node<'t>) -> Option<Node<'t>> {
    match arg.kind() {
        "closure_expression" => Some(arg),
        "block" => arg
            .named_child(arg.named_child_count().checked_sub(1)? as u32)
            .filter(|n| n.kind() == "closure_expression"),
        _ => None,
    }
}

/// Whether some rule entering handlers through `verb` has its crate named
/// in the file (`use axum::…`, `tide::new()`). Closures are minted only
/// there: elsewhere the verb is another library's. A rule that shows no
/// entry nodes (Bevy's systems) mints none, because that would only move
/// the closure's calls off the function that writes it.
fn registers_in_file(verb: &str, source: &[u8]) -> bool {
    let text = std::str::from_utf8(source).unwrap_or("");
    cgg_core::frameworks::rules::SPECS
        .iter()
        .filter(|r| r.language == "rust" && r.node && r.registrars.contains(&verb))
        .flat_map(|r| r.detect)
        .any(|krate| {
            text.match_indices(krate).any(|(at, _)| {
                text[at + krate.len()..].starts_with("::")
                    && !text[..at]
                        .ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':')
            })
        })
}

/// Whether a method callee (`x.get`) is chained on a call that builds a
/// route: a path builder (`app.at("/x")`, `web::resource("/x")`) or a
/// route verb that is itself bare, a path or so chained
/// (`get(list).post`, `web::get().to`).
fn on_route_builder(callee: Node, source: &[u8]) -> bool {
    let mut callee = callee;
    loop {
        let Some(call) = callee
            .child_by_field_name("value")
            .filter(|v| v.kind() == "call_expression")
        else {
            return false;
        };
        let Some(inner) = call.child_by_field_name("function") else {
            return false;
        };
        let name = inner
            .child_by_field_name(if inner.kind() == "field_expression" {
                "field"
            } else {
                "name"
            })
            .unwrap_or(inner)
            .utf8_text(source)
            .unwrap_or("");
        if super::registrar::PATH_BUILDER_VERBS.contains(&name) {
            return true;
        }
        if !ROUTER_VERBS.contains(&name) {
            return false;
        }
        if inner.kind() != "field_expression" {
            return true;
        }
        callee = inner;
    }
}

/// A callee as written, less the arguments of the calls it is chained on
/// (`app.at("/x").get(|r| …).put` is `app.at().get().put`): a chain of
/// closures is no name.
fn compact_callee(callee: Node, source: &[u8]) -> String {
    let mut names: Vec<&str> = Vec::new();
    let mut cur = callee;
    loop {
        if cur.kind() == "call_expression" {
            let Some(f) = cur.child_by_field_name("function") else {
                break;
            };
            names.push("()");
            cur = f;
        } else if cur.kind() == "field_expression"
            && let Some(value) = cur.child_by_field_name("value")
            && let Some(field) = cur.child_by_field_name("field")
        {
            names.push(field.utf8_text(source).unwrap_or(""));
            names.push(".");
            cur = value;
        } else {
            names.push(cur.utf8_text(source).unwrap_or(""));
            break;
        }
    }
    names
        .iter()
        .rev()
        .flat_map(|n| n.split_whitespace())
        .collect()
}

/// A `use` path written in the inline module `inline` (its path below the
/// file's module), as the file's own module would write it: `super::x` in
/// `mod tests` is `self::x`, `self::x` is `self::tests::x`. A path under no
/// relative keyword is the same everywhere.
fn file_relative_use_path(path: &str, inline: &str) -> String {
    let mut up: Vec<&str> = inline.split("::").collect();
    let mut rest = path;
    let mut relative = false;
    if let Some(r) = rest.strip_prefix("self::") {
        relative = true;
        rest = r;
    } else if rest == "self" {
        relative = true;
        rest = "";
    }
    while !up.is_empty() {
        if let Some(r) = rest.strip_prefix("super::") {
            rest = r;
        } else if rest == "super" {
            rest = "";
        } else {
            break;
        }
        relative = true;
        up.pop();
    }
    if !relative {
        return path.to_string();
    }
    // Climbed out of the file: what is left is relative to its module.
    if up.is_empty() && (rest == "super" || rest.starts_with("super::")) {
        return rest.to_string();
    }
    std::iter::once("self")
        .chain(up)
        .chain((!rest.is_empty()).then_some(rest))
        .collect::<Vec<_>>()
        .join("::")
}

/// `mod m { mod child { … } use child::f; }`: a `use` path headed by a
/// module its own inline module declares, written from the file's module
/// (`self::m::child::f`). The same at file level is the resolver's to read.
fn anchor_inline_child_paths(facts: &mut FileFacts) {
    if facts.inline_modules.is_empty() {
        return;
    }
    let children: std::collections::HashSet<String> = facts
        .imports
        .iter()
        .filter(|i| {
            i.path
                .strip_prefix("self::")
                .is_some_and(|p| p.rsplit("::").next() == Some(i.alias.as_str()))
        })
        .map(|i| i.path.clone())
        .collect();
    let modules = &facts.inline_modules;
    for imp in &mut facts.imports {
        if !matches!(imp.kind.as_str(), "use" | "pub-use") {
            continue;
        }
        let Some(m) = modules
            .iter()
            .rev()
            .find(|m| m.start_byte <= imp.site_byte && imp.site_byte < m.end_byte)
        else {
            continue;
        };
        let head = imp.path.split("::").next().unwrap_or("");
        if children.contains(&format!("self::{}::{head}", m.path)) {
            imp.path = format!("self::{}::{}", m.path, imp.path);
        }
    }
}

impl<'a> Walker<'a> {
    /// The inline module being walked, and the span an import directly in
    /// it is scoped to.
    fn inline_scope(&self) -> Option<&cgg_core::InlineModule> {
        self.inline_module.map(|i| &self.facts.inline_modules[i])
    }

    fn text(&self, node: Node) -> &str {
        node.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        let kind = node.kind();

        match kind {
            // `#[serde(default = "default_hops")]` names a function that
            // serde calls; recorded as a mention (never an edge) and the
            // attribute is then walked exactly as before.
            "attribute_item" | "inner_attribute_item" => {
                // `#![cfg(test)]` at the top of a file: the whole file is
                // compiled only for tests (a `mod tests;` declared under
                // `#[cfg(test)]` elsewhere usually says it this way too).
                if kind == "inner_attribute_item"
                    && node.parent().is_some_and(|p| p.kind() == "source_file")
                    && is_cfg_test_attr(self.text(node))
                {
                    self.cfg_test += 1;
                }
                self.record_attr_mentions(node);
            }
            // `mod foo { ... }` / `mod foo;`
            "mod_item" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // A declared module is in scope by name wherever its file
                // lives (`#[path = "../scripts/x.rs"] mod perf;`), so a call
                // through it is never a call into an external crate.
                let within = self
                    .inline_scope()
                    .map(|m| (m.path.clone(), (m.start_byte, m.end_byte)));
                let below = match &within {
                    Some((p, _)) => format!("{p}::{name}"),
                    None => name.clone(),
                };
                if !name.is_empty() && !self.expanding {
                    self.facts.imports.push(ImportRecord {
                        scope: within.as_ref().map(|(_, span)| *span),
                        kind: "use".into(),
                        path: format!("self::{below}"),
                        alias: name.clone(),
                        site_line: node.start_position().row as u32 + 1,
                        site_byte: node.start_byte() as u32,
                    });
                }
                if !name.is_empty() {
                    self.scope.push(ScopeSegment::Mod(name));
                }
                // `#[rtic::app] mod app { … }`: a module attribute that
                // decides whose its functions' attributes are.
                if !self.expanding && node.child_by_field_name("body").is_some() {
                    let attrs: Vec<String> = collect_attributes(node, self.source)
                        .into_iter()
                        .filter(|a| {
                            cgg_core::frameworks::rules::is_any_module_gate_attribute(
                                "rust", a,
                            )
                        })
                        .collect();
                    if !attrs.is_empty() {
                        self.facts.attributed_containers.push(
                            cgg_core::AttributedContainer {
                                start_byte: node.start_byte() as u32,
                                end_byte: node.end_byte() as u32,
                                attributes: attrs,
                                owner: String::new(),
                            },
                        );
                    }
                }
                let test_only = is_cfg_test_container(node, self.source);
                self.cfg_test += u32::from(test_only);
                let outer = self.inline_module;
                if let Some(body) = node.child_by_field_name("body")
                    && !below.is_empty()
                    && !self.expanding
                {
                    self.inline_module = Some(self.facts.inline_modules.len());
                    self.facts.inline_modules.push(cgg_core::InlineModule {
                        start_byte: body.start_byte() as u32,
                        end_byte: body.end_byte() as u32,
                        path: below,
                    });
                }
                self.walk_children(node);
                self.inline_module = outer;
                self.cfg_test -= u32::from(test_only);
                if !self
                    .scope
                    .last()
                    .is_none_or(|s| matches!(s, ScopeSegment::Crate(_)))
                {
                    self.scope.pop();
                }
                return;
            }

            // `impl Type { ... }` or `impl Trait for Type { ... }`
            "impl_item" => {
                let type_name = node
                    .child_by_field_name("type")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_else(|| "<unknown>".into());
                let trait_name = node
                    .child_by_field_name("trait")
                    .map(|n| self.text(n).to_string());
                let segment = match &trait_name {
                    Some(t) => ScopeSegment::TraitImpl(format!("<{type_name} as {t}>")),
                    None => ScopeSegment::InherentImpl(type_name.clone()),
                };
                self.scope.push(segment);
                // `#[pymethods] impl`, `#[Object] impl`: the attribute on
                // the block is what exposes its members to a framework.
                let attrs = collect_attributes(node, self.source);
                if !attrs.is_empty() && !self.expanding {
                    self.facts.attributed_containers.push(
                        cgg_core::AttributedContainer {
                            start_byte: node.start_byte() as u32,
                            end_byte: node.end_byte() as u32,
                            attributes: attrs,
                            owner: String::new(),
                        },
                    );
                }
                // Stored as written, generics included — the matcher
                // strips `<…>` itself, and the full form is what a
                // reader of the audit log needs to see.
                self.bases.push(trait_name.clone().into_iter().collect());
                self.impl_generics.push(self.generic_source(node));
                let test_only = is_cfg_test_container(node, self.source);
                self.cfg_test += u32::from(test_only);
                self.walk_children(node);
                self.cfg_test -= u32::from(test_only);
                self.impl_generics.pop();
                self.bases.pop();
                self.scope.pop();
                return;
            }

            // `trait T { fn default_m() { ... } }`
            "trait_item" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let pushed = !name.is_empty();
                let owners: Vec<String> = if pushed {
                    let mentions = |c: &str| {
                        std::str::from_utf8(self.source).is_ok_and(|t| t.contains(c))
                    };
                    collect_attributes(node, self.source)
                        .iter()
                        .flat_map(|a| {
                            cgg_core::rust_types::proxy_owner_names(&name, a, &mentions)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                self.trait_owners.push(owners);
                if pushed {
                    self.scope.push(ScopeSegment::Trait(name));
                    if !self.expanding {
                        self.facts
                            .rust_trait_spans
                            .push((node.start_byte() as u32, node.end_byte() as u32));
                    }
                }
                let test_only = is_cfg_test_container(node, self.source);
                self.cfg_test += u32::from(test_only);
                self.walk_children(node);
                self.cfg_test -= u32::from(test_only);
                if pushed {
                    self.scope.pop();
                }
                self.trait_owners.pop();
                return;
            }

            // `fn foo(...) { ... }`
            "function_item" => {
                let recorded = self.facts.definitions.len();
                self.record_function(node, /* is_trait_default */ false);
                super::record_local_function(self.facts, recorded, node, false);
                self.walk_children(node);
                return;
            }

            // `fn foo(...);` — trait method signatures without bodies
            // appear inside trait_item as function_signature_item.
            "function_signature_item" => {
                let recorded = self.facts.definitions.len();
                self.record_function(node, /* sig only */ false);
                if self.facts.definitions.len() > recorded
                    && let Some(decl) =
                        super::rust_symbols::foreign_decl(node, self.source)
                {
                    self.facts.foreign_decls.push(decl);
                }
                // A trait method without a default body is a declaration
                // its impls provide; an `extern` block's is not.
                let in_trait = matches!(self.scope.last(), Some(ScopeSegment::Trait(_)));
                super::attrs::mark_abstract_from(
                    &mut self.facts.definitions,
                    recorded,
                    in_trait,
                );
                // No body to descend into.
                return;
            }

            // `macro_rules! name { ... }` — define a macro as a callable.
            "macro_definition" => {
                self.record_macro(node);
                // Don't walk into macro body (token trees aren't useful).
                return;
            }

            // `struct Foo { a: A, b: B }` — record field names+types so
            // the post-pass can emit `self.a` / `self.b` LocalTypes for
            // methods in `impl Foo`. Tuple structs (`struct Foo(A, B);`)
            // and unit structs are intentionally skipped — they have no
            // named field receivers.
            "struct_item" => {
                self.record_struct_fields(node);
                self.walk_children(node);
                return;
            }
            // `enum Span { Status(Status), Run { opts: Opts } }`: each
            // variant's payload types, so a pattern binding one is typed.
            "enum_item" => {
                self.record_variant_payloads(node);
                self.walk_children(node);
                return;
            }

            // `name!(args)` — macro invocation is a call site, and so is
            // anything called *inside* its arguments.
            "macro_invocation" => {
                if let Some(r) = self.ref_from_macro_invocation(node) {
                    self.facts.references.push(r);
                }
                // An item-position invocation of a macro defined in this
                // file is expanded: what it generates becomes callables,
                // and its calls are attributed to them.
                if self.expand_item_macro(node) {
                    return;
                }
                if is_item_position(node) {
                    self.mentions_from_item_macro(node);
                }
                self.refs_from_token_tree(node);
                self.walk_children(node);
                return;
            }

            // `extern crate rocket;`
            "extern_crate_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let name = self.text(name).to_string();
                    if name != "self" {
                        self.facts.rust_extern_crates.push(name);
                    }
                }
                return;
            }

            // `use a::b::c;`, `use a::b::c as d;`
            "use_declaration" => {
                self.record_use(node);
                // Still walk children for completeness.
                self.walk_children(node);
                return;
            }

            // `let foo = |x| { ... };` -> named closure.
            // `let x = Foo::new(...)` -> infer type Foo for x.
            "let_declaration" => {
                if let Some(rec) = self.named_closure(node) {
                    self.facts.definitions.push(rec);
                }
                let typed_before = self.facts.local_types.len();
                let ty = node.child_by_field_name("type");
                let value = node.child_by_field_name("value");
                if let Some(p) = node.child_by_field_name("pattern") {
                    self.infer_let_type(node, p, ty, value);
                    self.bind_tuple(node, p, ty, value);
                    self.bind_std_variant(p);
                    self.bind_annotated_unwrap(node, p, ty);
                    if let Some(v) = node.child_by_field_name("value")
                        && self.facts.local_types.len() == typed_before
                    {
                        self.bind_unwrapped(p, v);
                        // `let c = self.cache.as_mut().unwrap();`, unless
                        // the `let` was typed some other way.
                        if self.facts.local_types.len() == typed_before {
                            self.bind_unwrap_call(p, v);
                        }
                        // `let inner = self.as_inner();`, `let c =
                        // conn.session()?.cursor();`: what the methods
                        // are declared to return, settled once every
                        // file's definitions are known.
                        if self.facts.local_types.len() == typed_before {
                            self.bind_method_call(node, p, v, None);
                        }
                    }
                }
                self.walk_children(node);
                return;
            }
            // `if let Some(m) = meter`, `while let Ok(x) = r`,
            // `if let (Some(m), false) = (meter, done)`.
            "let_condition" => {
                if let Some(p) = node.child_by_field_name("pattern") {
                    self.bind_std_variant(p);
                    if let Some(v) = node.child_by_field_name("value") {
                        self.bind_unwrapped(p, v);
                    }
                }
                self.walk_children(node);
                return;
            }
            // `match c { Component::Prefix(p) => p.kind(), .. }`.
            "match_pattern" => {
                if let Some(p) = node.named_child(0) {
                    self.bind_std_variant(p);
                    // `match self.cache.as_ref() { Some(c) => … }`: the
                    // arm's pattern unwraps the scrutinee, as an `if let`
                    // does its value. A guard (`Some(c) if …`) is the
                    // pattern's sibling, never the pattern.
                    let scrutinee = node
                        .parent()
                        .and_then(|arm| arm.parent())
                        .and_then(|block| block.parent())
                        .filter(|m| m.kind() == "match_expression")
                        .and_then(|m| m.child_by_field_name("value"));
                    if let Some(v) = scrutinee {
                        self.bind_unwrapped(p, v);
                    }
                }
                self.walk_children(node);
                return;
            }

            // Anonymous closure / async block. We only treat these as
            // standalone callables when they're being *spawned* — i.e.,
            // passed as the argument to `tokio::spawn`, `std::thread::spawn`,
            // `rayon::spawn`, `*::spawn_blocking`, `*::spawn_local`.
            // Tight callbacks like `.map(|x| x + 1)` stay inline.
            //
            // For a spawned closure we (a) emit a DefRecord so the body's
            // calls attribute to it (smallest-enclosing-byte-range), and
            // (b) emit a synthetic RefRecord at the spawn call site so the
            // graph carries an `enclosing_fn -> closure` edge. The reader
            // sees the disjoint subgraph plus an explicit "this is where
            // it gets spawned" pointer.
            "closure_expression" | "async_block" => {
                if let Some(spawn_call) = self.spawn_call_for(node) {
                    self.emit_spawned_closure(node, spawn_call);
                }
                self.walk_children(node);
                return;
            }

            // References.
            "call_expression" => {
                if let Some(r) = self.ref_from_call(node) {
                    self.facts.references.push(r);
                }
                self.refs_from_args(node);
                self.mint_handlers(node);
                self.walk_children(node);
                return;
            }

            _ => {}
        }

        self.walk_children(node);
    }

    fn walk_children(&mut self, node: Node) {
        let mut cursor: TreeCursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                self.walk(cursor.node());
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn record_function(&mut self, node: Node, _sig_only: bool) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }

        let visibility = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "visibility_modifier")
            .map(|c| self.text(c).to_string())
            .unwrap_or_default();

        // Detect async and unsafe markers for the signature hint.
        let mut is_async = false;
        {
            let mut c = node.walk();
            for child in node.children(&mut c) {
                match child.kind() {
                    "async" => is_async = true,
                    "function_modifiers" => {
                        let mut mc = child.walk();
                        for m in child.children(&mut mc) {
                            if m.kind() == "async" {
                                is_async = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // Classify variant from scope context.
        let variant = if is_async {
            DefVariant::AsyncFunction
        } else {
            match self.scope.last() {
                Some(ScopeSegment::TraitImpl(_)) => DefVariant::TraitMethod,
                Some(ScopeSegment::InherentImpl(_)) => DefVariant::InherentMethod,
                Some(ScopeSegment::Trait(_)) => DefVariant::TraitDefaultMethod,
                _ => DefVariant::FreeFunction,
            }
        };

        // A trait item carries no visibility of its own: its effective
        // visibility is the trait's, and for `impl Trait for T` the
        // trait may be declared in another file entirely. So an absent
        // token here means "inherited", not "private" — reporting a
        // method of a `pub trait` as private would tell a dead-code
        // reader that no out-of-tree caller can exist, which for a
        // library crate's own API is false. A declaration inside a
        // `pub trait` is public — the trait is the enclosing node, so that
        // much is read; a restricted or private trait, and every impl
        // side (whose trait may be declared anywhere), stay `Unknown` and
        // claim nothing.
        let vis = match self.scope.last() {
            Some(ScopeSegment::Trait(_)) if visibility.is_empty() => {
                if self.enclosing_trait_is_pub(node) {
                    cgg_core::Vis::Public
                } else {
                    cgg_core::Vis::Unknown
                }
            }
            Some(ScopeSegment::TraitImpl(_)) if visibility.is_empty() => {
                cgg_core::Vis::Unknown
            }
            _ => rust_vis(&visibility),
        };

        let qn = qualified_name(&self.scope, &simple);
        let (sl, el) = line_range(node);
        // A `where` clause belongs to the signature (`fn f<B>(b: &mut B)
        // where B: Backend`); the shared reader stops at its first `:`.
        let mut wc = node.walk();
        let has_where = node.children(&mut wc).any(|c| c.kind() == "where_clause");
        let signature = match node.child_by_field_name("body") {
            Some(body) if has_where => std::str::from_utf8(
                self.source
                    .get(node.start_byte()..body.start_byte())
                    .unwrap_or_default(),
            )
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches(',')
            .to_string(),
            _ => super::extract_signature(self.text(node)),
        };

        let (attributes, decl_start) = collect_attributes_with_start(node, self.source);

        // `extern "C"` is a modifier *inside* `function_item`, so
        // `collect_attributes` (which reads preceding siblings) can
        // never see it. Without this, `pub extern "C" fn` without an
        // explicit `#[no_mangle]` is invisible to the FFI classifier.
        let mut attributes = attributes;
        if self.text(node).contains("extern \"C\"") {
            attributes.push("extern:C".to_string());
        }
        if matches!(self.scope.last(), Some(ScopeSegment::Trait(_)))
            && let Some(owners) = self.trait_owners.last()
        {
            attributes.extend(
                owners
                    .iter()
                    .map(|o| format!("{}{o}", cgg_core::GENERATED_OWNER_ATTR)),
            );
        }
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: signature,
            vis,
            test_role: rust_test_role(&attributes).or_else(|| {
                (self.cfg_test > 0 || attributes.iter().any(|a| is_cfg_test_attr(a)))
                    .then_some(cgg_core::TestRole::Support)
            }),
            visibility,
            attributes,
            decl_start,
            base_types: self.bases.last().cloned().unwrap_or_default(),
            // Only a method of the block: an item nested in a method body
            // cannot name the block's generic parameters.
            impl_generics: match self.scope.last() {
                Some(ScopeSegment::InherentImpl(_) | ScopeSegment::TraitImpl(_)) => {
                    self.impl_generics.last().cloned().unwrap_or_default()
                }
                _ => String::new(),
            },
            ..Default::default()
        });
    }

    /// An item's generic parameter list and `where` clause as one
    /// comma-separated source (`B: Backend, T, T: Store`), for
    /// [`rust_generic_bounds`]. Empty when it has neither.
    fn generic_source(&self, node: Node) -> String {
        let mut src = String::new();
        if let Some(tp) = node.child_by_field_name("type_parameters") {
            let t = self.text(tp);
            src.push_str(
                t.strip_prefix('<')
                    .and_then(|t| t.strip_suffix('>'))
                    .unwrap_or(t),
            );
        }
        for child in node.named_children(&mut node.walk()) {
            if child.kind() == "where_clause" {
                if !src.is_empty() {
                    src.push(',');
                }
                src.push_str(self.text(child).trim_start_matches("where"));
            }
        }
        src.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Detect `let NAME = |..| {..};` and treat the binding as a
    /// named closure definition.
    ///
    /// `node` is the declaration `pat` is written in, with the type and the
    /// initializer that `pat` alone takes ([`Self::bind_tuple`]).
    fn infer_let_type(
        &mut self,
        node: Node,
        pat: Node,
        ty: Option<Node>,
        value: Option<Node>,
    ) {
        // Infer the type of `let x = Foo::new(...)` / `Foo::builder()` from
        // the initializer's syntax alone (Issue 5): a `Type::assoc_fn()`
        // call (checked against `assoc_fn`'s return type by the resolver),
        // a `let x: T` annotation, or an unqualified struct literal. More
        // forms were once refused because a file-wide last-write-wins map
        // spread one function's local onto another's; locals are looked
        // up where they are in scope now.
        if pat.kind() != "identifier" {
            return;
        }
        let var_name = self.text(pat).to_string();
        if var_name.is_empty() {
            return;
        }
        // `let x: T = ..` states the type. Since locals are looked up where
        // they are in scope (a later binding of the name hides this one),
        // the written type is the local's, whatever the initializer.
        if let Some(ty) = ty.and_then(|t| self.written_local_type(t)) {
            self.facts.local_types.push(cgg_core::LocalType {
                var_name,
                type_name: ty,
                scope_byte: node.start_byte() as u32,
                type_module: String::new(),
            });
            return;
        }
        let Some(val) = value else {
            return;
        };
        // `let x = Type { .. }` builds a `Type`. Only an unqualified name:
        // `a::B { .. }` may be an enum variant, whose type is `a`.
        if val.kind() == "struct_expression"
            && let Some(name) = val.child_by_field_name("name")
        {
            let ty = match name.kind() {
                "type_identifier" => Some(name),
                "generic_type" => name
                    .child_by_field_name("type")
                    .filter(|t| t.kind() == "type_identifier"),
                _ => None,
            }
            .map(|t| self.text(t).to_string())
            .filter(|t| t != "Self");
            if let Some(ty) = ty {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name: ty,
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
            }
            return;
        }
        // Check if value is a call_expression with a path that starts with a type
        // `let b = B;`, `let b = t::B;`: a unit struct's value, where the tree
        // has a type of the name (`type_hints` knows).
        if matches!(val.kind(), "identifier" | "scoped_identifier") {
            let path = self.text(val);
            let last = path.rsplit("::").next().unwrap_or(path);
            if last.starts_with(|c: char| c.is_ascii_uppercase())
                && (last.len() == 1 || last.contains(|c: char| c.is_ascii_lowercase()))
                && path
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
            {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name: format!(
                        "{}Call:{}:{}{path}",
                        cgg_core::ARG_VAR_PREFIX,
                        val.start_byte(),
                        cgg_core::RUST_UNIT_BASE
                    ),
                    scope_byte: node.end_byte() as u32,
                    type_module: String::new(),
                });
            }
            return;
        }
        let call = if val.kind() == "call_expression" {
            Some(val)
        } else if val.kind() == "try_expression" || val.kind() == "await_expression" {
            // `Foo::new()?`, `Foo::new().await` or `Foo::new(..).await?`
            let mut cur = val;
            while matches!(cur.kind(), "try_expression" | "await_expression")
                && let Some(inner) = cur.child(0)
            {
                cur = inner;
            }
            Some(cur).filter(|c| c.kind() == "call_expression")
        } else {
            None
        };
        let Some(call) = call else { return };
        let func = call.child_by_field_name("function");
        let Some(func) = func else { return };
        // Look for `Foo::new`, `Foo::builder`, `Foo::default`, `Foo::from`
        if func.kind() == "scoped_identifier" || func.kind() == "field_expression" {
            let text = self.text(func);
            if let Some((type_part, wrapper_name, assoc_fn)) = ctor_type_of(text) {
                let (type_part, wrapper_name, assoc_fn) =
                    (type_part.as_str(), wrapper_name.as_str(), assoc_fn.as_str());
                // `FormatBuilder::new().build()`: a chain headed by a
                // builder ends in the type it builds, which this syntax
                // does not name. (`Client::builder()...build()` is headed
                // by the product and still types as it.)
                // Only a chain that ends in the finishing call: builder
                // steps (`TarballBuilder::new().add_file(..)`) return the
                // builder itself.
                // The last method that is not `unwrap`/`expect`/`ok`
                // (`FormatBuilder::new().build().unwrap()` finishes too).
                let mut last = func;
                let mut method = self.text_field(last);
                while matches!(
                    method,
                    Some("unwrap" | "expect" | "ok" | "unwrap_or_default")
                ) && let Some(call) = last.child_by_field_name("value")
                    && call.kind() == "call_expression"
                    && let Some(f) = call.child_by_field_name("function")
                    && f.kind() == "field_expression"
                {
                    last = f;
                    method = self.text_field(last);
                }
                let finishes = method.is_some_and(|m| {
                    matches!(m, "build" | "finish" | "done" | "create" | "try_build")
                        || m.starts_with("build_")
                });
                if func.kind() == "field_expression"
                    && wrapper_name.ends_with("Builder")
                    && finishes
                {
                    return;
                }
                // `let b = Handler::builder(..);` binds the builder, not a
                // `Handler` (only a `…builder()…build()` chain is one).
                if func.kind() == "scoped_identifier" && assoc_fn == "builder" {
                    return;
                }
                {
                    // `Arc::new(<inner>)` / `Rc::from(<inner>)` etc. forward every
                    // method call to <inner> via Deref, so typing the local as the
                    // wrapper hides <inner>'s own methods from step 4's owner
                    // lookup and the call site is screened as stdlib. See through
                    // it when <inner>'s own constructor syntax names a type.
                    if matches!(assoc_fn, "new" | "from")
                        && is_deref_transparent_wrapper(wrapper_name)
                    {
                        let locked = is_lock_wrapper(wrapper_name);
                        if let Some((inner_type, inner_locked, inner_fn)) =
                            self.inner_wrapped_type(call, 3)
                        {
                            let scope_byte = node.start_byte() as u32;
                            if locked || inner_locked {
                                let guard = format!("{var_name}{GUARD_SUFFIX}");
                                self.push_assoc_local(&guard, scope_byte, &inner_fn);
                                self.facts.local_types.push(cgg_core::LocalType {
                                    var_name: guard,
                                    type_name: inner_type.clone(),
                                    scope_byte,
                                    type_module: String::new(),
                                });
                            }
                            self.push_assoc_local(&var_name, scope_byte, &inner_fn);
                            self.facts.local_types.push(cgg_core::LocalType {
                                var_name,
                                type_name: inner_type,
                                scope_byte,
                                type_module: String::new(),
                            });
                        }
                        // <inner> isn't a `Type::assoc_fn()` call we can read.
                        // Typing the local as the wrapper (`Arc`) turned a
                        // duck-resolvable lowercase receiver into a std type
                        // with no methods of interest — the site was lost
                        // to the tool's own typing. Leave it untyped.
                        return;
                    } else if assoc_fn == "clone"
                        && is_deref_transparent_wrapper(wrapper_name)
                    {
                        // `Arc::clone(&x)` / `Rc::clone(&x)` — same value as `x`,
                        // so it carries `x`'s already-known type, if any.
                        if let Some(arg_name) = self.first_call_arg_ident(call) {
                            if let Some(known) = self.known_local_type(&arg_name, node) {
                                self.facts.local_types.push(cgg_core::LocalType {
                                    var_name,
                                    type_name: known,
                                    scope_byte: node.start_byte() as u32,
                                    type_module: String::new(),
                                });
                            }
                        }
                        return;
                    }
                    // `Type::f(..)` is read as constructing a `Type`; a
                    // method chain after it (`Type::f(..).g()`) is not
                    // checked, as before. The resolver confirms a plain
                    // path call against `f`'s declared return type.
                    if func.kind() == "scoped_identifier" {
                        self.push_assoc_local(
                            &var_name,
                            node.start_byte() as u32,
                            assoc_fn,
                        );
                    }
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name,
                        type_name: type_part.to_string(),
                        scope_byte: node.start_byte() as u32,
                        type_module: String::new(),
                    });
                    return;
                }
            }
        }
        // `let c = x.clone();` — method-call form. `x.clone` is a
        // `field_expression` whose text has no `::`, so it never reaches the
        // branch above. Same rule: `c` carries `x`'s already-known type.
        if func.kind() == "field_expression" {
            let field = func.child_by_field_name("field");
            let recv = func.child_by_field_name("value");
            if let (Some(field), Some(recv)) = (field, recv) {
                if self.text(field) == "clone" && recv.kind() == "identifier" {
                    let recv_name = self.text(recv).to_string();
                    if let Some(known) = self.known_local_type(&recv_name, node) {
                        self.facts.local_types.push(cgg_core::LocalType {
                            var_name,
                            type_name: known,
                            scope_byte: node.start_byte() as u32,
                            type_module: String::new(),
                        });
                    }
                }
            }
        }
    }

    /// The type a `let x: T` annotation gives `x`, for method lookup:
    /// references and smart pointers or locks seen through (`&mut
    /// Arc<Mutex<Store>>` is a `Store`), type arguments kept otherwise
    /// (`Data<Ctx>`). `None` for what names no type: `_`, a tuple, an
    /// array, `impl`/`dyn` bounds, a primitive.
    fn written_local_type(&self, ty: Node) -> Option<String> {
        let mut t = ty;
        for _ in 0..4 {
            match t.kind() {
                "reference_type" => t = t.child_by_field_name("type")?,
                "generic_type" => {
                    let head = t.child_by_field_name("type")?;
                    let head_text = self.text(head);
                    let last = head_text.rsplit("::").next().unwrap_or(head_text);
                    if !cgg_core::rust_types::SMART_POINTERS_AND_LOCKS.contains(&last) {
                        break;
                    }
                    let args = t.child_by_field_name("type_arguments")?;
                    let mut cur = args.walk();
                    t = args.named_children(&mut cur).next()?;
                }
                _ => break,
            }
        }
        if !matches!(
            t.kind(),
            "type_identifier" | "scoped_type_identifier" | "generic_type"
        ) {
            return None;
        }
        let text = self
            .text(t)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let head = text.split('<').next().unwrap_or(&text);
        let last = head.rsplit("::").next().unwrap_or(head);
        last.starts_with(char::is_uppercase).then_some(text)
    }

    /// The `field` (method name) of a `field_expression`.
    fn text_field(&self, node: Node) -> Option<&str> {
        node.child_by_field_name("field").map(|f| self.text(f))
    }

    /// Peel `?`, `.await`, `.unwrap()`, `.expect(..)` off an expression so a
    /// call wrapped in one of these can still be read. Loops so chained forms
    /// (`foo()?.unwrap()`, rare but cheap to handle) unwrap fully.
    fn peel_result_wrapper<'b>(&self, node: Node<'b>) -> Node<'b> {
        let mut cur = node;
        loop {
            match cur.kind() {
                "try_expression" | "await_expression" => {
                    if let Some(inner) = cur.child(0) {
                        cur = inner;
                        continue;
                    }
                }
                "call_expression" => {
                    if let Some(func) = cur.child_by_field_name("function") {
                        if func.kind() == "field_expression" {
                            let field_name = func
                                .child_by_field_name("field")
                                .map(|f| self.text(f))
                                .unwrap_or("");
                            if matches!(field_name, "unwrap" | "expect") {
                                if let Some(recv) = func.child_by_field_name("value") {
                                    cur = recv;
                                    continue;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            break;
        }
        cur
    }

    /// `call` is `W::new(..)` / `W::from(..)`; read the type named by its
    /// first argument's own `Type::assoc_fn()` constructor syntax, if any.
    /// Wrappers nest (`Arc::new(Mutex::new(Store::new()))`) — up to
    /// `depth` of them are seen through. A path-qualified inner
    /// (`nkb_rules::Scheduler::new`) keeps its path, so the resolver can
    /// match it in full rather than by bare owner name.
    /// The bool is whether a lock (`Mutex`/`RwLock`/`RefCell`) was among
    /// the wrappers seen through.
    fn inner_wrapped_type(
        &self,
        call: Node,
        depth: u8,
    ) -> Option<(String, bool, String)> {
        let args = call.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let first_arg = args.named_children(&mut cursor).next()?;
        let inner = self.peel_result_wrapper(first_arg);
        if inner.kind() != "call_expression" {
            return None;
        }
        let func = inner.child_by_field_name("function")?;
        if func.kind() != "scoped_identifier" && func.kind() != "field_expression" {
            return None;
        }
        let (type_part, last, assoc_fn) = ctor_type_of(self.text(func))?;
        if is_deref_transparent_wrapper(&last) {
            if depth == 0 || !matches!(assoc_fn.as_str(), "new" | "from") {
                return None;
            }
            return self
                .inner_wrapped_type(inner, depth - 1)
                .map(|(t, locked, f)| (t, locked || is_lock_wrapper(&last), f));
        }
        // Only a plain path call names an associated function whose
        // return type can be checked; a chain's last method is not `f`.
        let assoc_fn = if func.kind() == "scoped_identifier" {
            assoc_fn
        } else {
            String::new()
        };
        Some((type_part, false, assoc_fn))
    }

    /// Record that the local `var_name` was typed from `Type::assoc_fn(..)`
    /// (see [`cgg_core::AssocCallLocal`]). Nothing for an empty name.
    fn push_assoc_local(&mut self, var_name: &str, scope_byte: u32, assoc_fn: &str) {
        if assoc_fn.is_empty() {
            return;
        }
        self.facts.assoc_call_locals.push(cgg_core::AssocCallLocal {
            var_name: var_name.to_string(),
            scope_byte,
            assoc_fn: assoc_fn.to_string(),
        });
    }

    /// `call` is `W::clone(<arg>)`; read `<arg>`'s bare identifier name, so
    /// the caller can look up whether that identifier already has a known
    /// local type (`Arc::clone(&x)` — the argument is `&x`).
    fn first_call_arg_ident(&self, call: Node) -> Option<String> {
        let args = call.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let first_arg = args.named_children(&mut cursor).next()?;
        let ident = match first_arg.kind() {
            "identifier" => first_arg,
            "reference_expression" => first_arg
                .named_child(0)
                .filter(|c| c.kind() == "identifier")?,
            _ => return None,
        };
        Some(self.text(ident).to_string())
    }

    /// Find `name`'s most recently recorded `LocalType`, bounded to the
    /// function/closure enclosing `site` — a plain backward scan of
    /// `self.facts.local_types` without that bound would happily match a
    /// same-named local in an unrelated function elsewhere in the file.
    /// `Some(m)` / `Ok(m)` matched against a variable (`meter`,
    /// `meter.as_ref()`, `&meter`, `self.meter`), positionally through a
    /// tuple pattern over a tuple: `m` is what that variable's `Option` /
    /// `Result` holds. Recorded as a [`cgg_core::LocalType`] whose type is
    /// [`cgg_core::ARG_VAR_PREFIX`]`Some:meter`, which type propagation
    /// replaces by the variable's declared type unwrapped (or drops).
    fn bind_unwrapped(&mut self, pattern: Node, value: Node) {
        if pattern.kind() == "tuple_pattern" && value.kind() == "tuple_expression" {
            let mut pc = pattern.walk();
            let ps: Vec<Node> = pattern.named_children(&mut pc).collect();
            let mut vc = value.walk();
            let vs: Vec<Node> = value
                .named_children(&mut vc)
                .filter(|n| !n.kind().contains("comment"))
                .collect();
            if ps.len() == vs.len() {
                for (p, v) in ps.into_iter().zip(vs) {
                    self.bind_unwrapped(p, v);
                }
            }
            return;
        }
        if pattern.kind() != "tuple_struct_pattern" {
            return;
        }
        let Some(ctor) = pattern.child_by_field_name("type") else {
            return;
        };
        let wrapper = self.text(ctor).to_string();
        if !matches!(wrapper.as_str(), "Some" | "Ok") {
            return;
        }
        let mut c = pattern.walk();
        let inner: Vec<Node> = pattern
            .named_children(&mut c)
            .filter(|n| n.id() != ctor.id())
            .collect();
        let [bound] = inner.as_slice() else { return };
        // `mut m`, `ref m`, `ref mut m`: the grammar's first named child
        // of a `mut_pattern` is its `mutable_specifier`, not the name.
        let mut bound = *bound;
        while matches!(bound.kind(), "mut_pattern" | "ref_pattern") {
            let mut w = bound.walk();
            let Some(next) = bound
                .named_children(&mut w)
                .find(|n| n.kind() != "mutable_specifier")
            else {
                return;
            };
            bound = next;
        }
        if bound.kind() != "identifier" {
            return;
        }
        // The variable the value is: `x`, `&x`, `x.as_ref()`, `self.x`.
        let mut v = value;
        if v.kind() == "reference_expression"
            && let Some(inner) = v.child_by_field_name("value")
        {
            v = inner;
        }
        if v.kind() == "call_expression"
            && v.child_by_field_name("arguments")
                .is_some_and(|a| a.named_child_count() == 0)
            && let Some(f) = v.child_by_field_name("function")
            && f.kind() == "field_expression"
            && f.child_by_field_name("field").is_some_and(|m| {
                matches!(
                    self.text(m),
                    "as_ref" | "as_mut" | "as_deref" | "as_deref_mut" | "clone" | "take"
                )
            })
            && let Some(recv) = f.child_by_field_name("value")
        {
            v = recv;
        }
        let src = match v.kind() {
            "identifier" => self.text(v).to_string(),
            "field_expression"
                if v.child_by_field_name("value")
                    .is_some_and(|b| b.kind() == "self") =>
            {
                self.text(v).split_whitespace().collect()
            }
            _ => return,
        };
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: self.text(bound).to_string(),
            type_name: format!("{}{wrapper}:{src}", cgg_core::ARG_VAR_PREFIX),
            scope_byte: bound.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// `let c = x.unwrap();`, `let c = self.cache.as_mut().expect("…");`:
    /// `c` is what the variable's `Option` (or `Result`) holds, recorded
    /// as [`cgg_core::ARG_VAR_PREFIX`]`Unwrap:src` for type propagation to
    /// settle, as [`Self::bind_unwrapped`] records a pattern's binding.
    fn bind_unwrap_call(&mut self, pattern: Node, value: Node) {
        let mut bound = pattern;
        if bound.kind() == "mut_pattern"
            && let Some(n) = bound.named_child(0)
        {
            bound = n;
        }
        if bound.kind() != "identifier" {
            return;
        }
        let Some(src) = self.unwrapped_source(value) else {
            return;
        };
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: self.text(bound).to_string(),
            type_name: format!("{}Unwrap:{src}", cgg_core::ARG_VAR_PREFIX),
            scope_byte: bound.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// `let Some(x): Option<T> = … else`, `let Ok(x): Result<T, E> = …`:
    /// `x` is a `T`.
    fn bind_annotated_unwrap(&mut self, decl: Node, pattern: Node, ty: Option<Node>) {
        let Some(ty) = ty.filter(|t| t.kind() == "generic_type") else {
            return;
        };
        if pattern.kind() != "tuple_struct_pattern" {
            return;
        }
        let head = |n: Node, field: &str| {
            let text = self.text(n.child_by_field_name(field)?);
            text.rsplit("::").next().map(str::to_string)
        };
        match (
            head(pattern, "type").as_deref(),
            head(ty, "type").as_deref(),
        ) {
            (Some("Some"), Some("Option")) | (Some("Ok"), Some("Result")) => {}
            _ => return,
        }
        let mut bound = pattern.named_child((pattern.named_child_count() as u32) - 1);
        while let Some(b) = bound.filter(|b| b.kind() == "mut_pattern") {
            bound = b.named_child((b.named_child_count() as u32).saturating_sub(1));
        }
        let inner = ty
            .child_by_field_name("type_arguments")
            .and_then(|a| a.named_child(0))
            .and_then(|t| self.written_local_type(t));
        if let (Some(b), Some(type_name)) =
            (bound.filter(|b| b.kind() == "identifier"), inner)
        {
            let var_name = self.text(b).to_string();
            let scope_byte = decl.start_byte() as u32;
            self.facts
                .rust_pattern_locals
                .push((var_name.clone(), scope_byte));
            self.facts.local_types.push(cgg_core::LocalType {
                var_name,
                type_name,
                scope_byte,
                type_module: String::new(),
            });
        }
    }

    /// `let (a, b) = …`: each name of a tuple pattern as the `let` of its
    /// own that it stands for, from the element of a tuple type or a tuple
    /// expression, or from the tuple a method chain yields.
    fn bind_tuple(
        &mut self,
        decl: Node,
        pattern: Node,
        ty: Option<Node>,
        value: Option<Node>,
    ) {
        if pattern.kind() != "tuple_pattern" {
            return;
        }
        fn elements<'t>(n: Node<'t>) -> Vec<Node<'t>> {
            n.named_children(&mut n.walk())
                .filter(|c| !c.kind().contains("comment"))
                .collect()
        }
        // `_` is no named node: the elements are what the commas part.
        let mut names: Vec<Option<Node>> = vec![None];
        for c in pattern.children(&mut pattern.walk()) {
            match c.kind() {
                "," => names.push(None),
                // `(a, ..)`: the positions after it are not known.
                "remaining_field_pattern" => break,
                _ if c.is_named() => {
                    if let Some(last) = names.last_mut() {
                        *last = Some(c);
                    }
                }
                _ => {}
            }
        }
        let types = ty.filter(|t| t.kind() == "tuple_type").map(elements);
        let values = value
            .filter(|v| v.kind() == "tuple_expression")
            .map(elements);
        for (i, name) in names.into_iter().enumerate() {
            let Some(mut name) = name else { continue };
            if name.kind() == "mut_pattern"
                && let Some(n) = elements(name).pop()
            {
                name = n;
            }
            let ty = types.as_ref().and_then(|t| t.get(i)).copied();
            let element = values.as_ref().and_then(|v| v.get(i)).copied();
            if name.kind() == "tuple_pattern" {
                self.bind_tuple(decl, name, ty, element);
                continue;
            }
            let before = self.facts.local_types.len();
            self.infer_let_type(decl, name, ty, element);
            // Typed where it is in scope, and nowhere else in the file.
            let typed = self.facts.local_types[before..]
                .iter()
                .map(|lt| (lt.var_name.clone(), lt.scope_byte));
            self.facts.rust_pattern_locals.extend(typed);
            if self.facts.local_types.len() > before {
                continue;
            }
            match (element, value) {
                (Some(v), _) => {
                    self.bind_unwrap_call(name, v);
                    if self.facts.local_types.len() == before {
                        self.bind_method_call(decl, name, v, None);
                    }
                }
                (None, Some(v)) if values.is_none() => {
                    self.bind_method_call(decl, name, v, Some(i));
                }
                _ => {}
            }
        }
    }

    /// `let inner = self.as_inner();`, `let c = conn.session()?.cursor();`:
    /// a method chain over `self`, `self.<field>` or a plain variable,
    /// recorded as [`cgg_core::ARG_VAR_PREFIX`]`Call:<value byte>:<base>|<step>|…` for
    /// `type_hints::settle_rust_method_call_locals` to type from what each
    /// method is declared to return. A step is a method name, `?` (a try),
    /// `!` (`unwrap`, `expect`, `unwrap_or_default`) or `.await`. Anything
    /// else in the chain (a field read past `self.<field>`, an index, a
    /// free call) leaves the local unrecorded, as before.
    /// With `element`, `pattern` binds that element of the tuple the chain
    /// yields: a last step `#<element>`.
    fn bind_method_call(
        &mut self,
        decl: Node,
        pattern: Node,
        value: Node,
        element: Option<usize>,
    ) {
        let mut bound = pattern;
        if bound.kind() == "mut_pattern"
            && let Some(n) = bound.named_child(0)
        {
            bound = n;
        }
        if bound.kind() != "identifier" {
            return;
        }
        let mut steps: Vec<String> = Vec::new();
        let mut cur = value;
        let base = loop {
            match cur.kind() {
                "parenthesized_expression" | "reference_expression" => {
                    let Some(inner) = (if cur.kind() == "reference_expression" {
                        cur.child_by_field_name("value")
                    } else {
                        cur.named_child(0)
                    }) else {
                        return;
                    };
                    cur = inner;
                }
                "try_expression" => {
                    steps.push("?".into());
                    let Some(inner) = cur.named_child(0) else {
                        return;
                    };
                    cur = inner;
                }
                "await_expression" => {
                    steps.push(".await".into());
                    let Some(inner) = cur.named_child(0) else {
                        return;
                    };
                    cur = inner;
                }
                "call_expression" => {
                    let Some(mut f) = cur.child_by_field_name("function") else {
                        return;
                    };
                    // `x.m::<T>()`
                    if f.kind() == "generic_function"
                        && let Some(inner) = f.child_by_field_name("function")
                    {
                        f = inner;
                    }
                    // `let (a, b) = pair();`, `t::pair()`, `A::two()`.
                    if element.is_some()
                        && matches!(f.kind(), "identifier" | "scoped_identifier")
                        && self
                            .text(f)
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
                    {
                        break format!("{}{}", cgg_core::RUST_FN_BASE, self.text(f));
                    }
                    if f.kind() != "field_expression" {
                        return;
                    }
                    let (Some(field), Some(recv)) = (
                        f.child_by_field_name("field"),
                        f.child_by_field_name("value"),
                    ) else {
                        return;
                    };
                    let method = self.text(field).to_string();
                    let nargs = cur
                        .child_by_field_name("arguments")
                        .map_or(0, |a| a.named_child_count());
                    let unwraps = match method.as_str() {
                        "unwrap" | "unwrap_or_default" => nargs == 0,
                        "expect" => nargs == 1,
                        _ => false,
                    };
                    if unwraps {
                        steps.push("!".into());
                    } else if method
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        steps.push(method);
                    } else {
                        return;
                    }
                    cur = recv;
                }
                "self" => break "self".to_string(),
                "identifier" => break self.text(cur).to_string(),
                "field_expression"
                    if cur
                        .child_by_field_name("value")
                        .is_some_and(|b| b.kind() == "self")
                        && cur
                            .child_by_field_name("field")
                            .is_some_and(|f| f.kind() == "field_identifier") =>
                {
                    break self.text(cur).split_whitespace().collect();
                }
                _ => return,
            }
        };
        steps.reverse();
        // Only a chain holding a method call: `let c = x.unwrap();` is
        // [`Self::bind_unwrap_call`]'s, `let y = x;` names no call.
        if !base.starts_with(cgg_core::RUST_FN_BASE)
            && !steps
                .iter()
                .any(|s| !matches!(s.as_str(), "?" | "!" | ".await"))
        {
            return;
        }
        steps.extend(element.map(|i| format!("#{i}")));
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: self.text(bound).to_string(),
            // The binding is in scope after the declaration; the chain is
            // read where its value starts (`let r = r.finish();` reads the
            // earlier `r`).
            type_name: format!(
                "{}Call:{}:{base}|{}",
                cgg_core::ARG_VAR_PREFIX,
                value.start_byte(),
                steps.join("|")
            ),
            scope_byte: decl.end_byte() as u32,
            type_module: String::new(),
        });
    }

    /// The variable or `self.<field>` an `.unwrap()` / `.expect(..)` call
    /// takes its value out of, seen through one `as_ref`, `as_mut`,
    /// `as_deref`, `as_deref_mut`, `clone` or `take`: `self.cache` for
    /// `self.cache.as_mut().unwrap()`. `.await` and `?` are not seen
    /// through (they unwrap something else).
    fn unwrapped_source(&self, value: Node) -> Option<String> {
        if value.kind() != "call_expression" {
            return None;
        }
        let f = value.child_by_field_name("function")?;
        if f.kind() != "field_expression" {
            return None;
        }
        let method = self.text(f.child_by_field_name("field")?);
        let args = value.child_by_field_name("arguments")?;
        let arity_ok = match method {
            "unwrap" => args.named_child_count() == 0,
            "expect" => args.named_child_count() == 1,
            _ => false,
        };
        if !arity_ok {
            return None;
        }
        let mut v = f.child_by_field_name("value")?;
        if v.kind() == "call_expression"
            && v.child_by_field_name("arguments")
                .is_some_and(|a| a.named_child_count() == 0)
            && let Some(g) = v.child_by_field_name("function")
            && g.kind() == "field_expression"
            && g.child_by_field_name("field").is_some_and(|m| {
                matches!(
                    self.text(m),
                    "as_ref" | "as_mut" | "as_deref" | "as_deref_mut" | "clone" | "take"
                )
            })
            && let Some(recv) = g.child_by_field_name("value")
        {
            v = recv;
        }
        match v.kind() {
            "identifier" => Some(self.text(v).to_string()),
            "field_expression"
                if v.child_by_field_name("value")
                    .is_some_and(|b| b.kind() == "self") =>
            {
                Some(self.text(v).split_whitespace().collect())
            }
            _ => None,
        }
    }

    /// `Component::Prefix(p)`, `IpAddr::V4(a)`, `Entry::Occupied(e)`: a
    /// variant of a standard-library enum whose payload is one fixed std
    /// type ([`cgg_core::rust_types::STD_VARIANT_PAYLOADS`]) binds its single identifier to that
    /// type. Without it `p.kind()` had no receiver type and fanned out by
    /// name to every project method called `kind`. The enum must be
    /// written through a std path or imported from one; a bare variant
    /// (`use Component::*`) could be a project enum's and is left alone.
    fn bind_std_variant(&mut self, pattern: Node) {
        if matches!(pattern.kind(), "or_pattern" | "tuple_pattern") {
            let mut c = pattern.walk();
            let parts: Vec<Node> = pattern.named_children(&mut c).collect();
            for part in parts {
                self.bind_std_variant(part);
            }
            return;
        }
        // `&Span::Status(st)`: the reference changes nothing the
        // binding's type is read from.
        if pattern.kind() == "reference_pattern" {
            if let Some(inner) = pattern.named_child(0) {
                self.bind_std_variant(inner);
            }
            return;
        }
        // `Cmd::Run { opts }`: std enums have no struct variants.
        if pattern.kind() == "struct_pattern" {
            self.bind_workspace_variant(pattern);
            return;
        }
        if pattern.kind() != "tuple_struct_pattern" {
            return;
        }
        let Some(ctor) = pattern.child_by_field_name("type") else {
            return;
        };
        let written: String = self.text(ctor).split_whitespace().collect();
        let Some((enum_path, variant)) = written.rsplit_once("::") else {
            return;
        };
        let Some(canonical) = self.std_path_of(enum_path, pattern.start_byte() as u32)
        else {
            self.bind_workspace_variant(pattern);
            return;
        };
        let Some(&(_, _, payload)) = cgg_core::rust_types::STD_VARIANT_PAYLOADS
            .iter()
            .find(|(e, v, _)| *e == canonical && *v == variant)
        else {
            return;
        };
        let mut c = pattern.walk();
        let inner: Vec<Node> = pattern
            .named_children(&mut c)
            .filter(|n| n.id() != ctor.id() && n.kind() != "mutable_specifier")
            .collect();
        let [bound] = inner.as_slice() else {
            return;
        };
        // `mut`, `ref` and `ref mut` wrap the identifier; grammar order is
        // `ref` then `mut`, and either may nest.
        let mut bound = *bound;
        while matches!(bound.kind(), "mut_pattern" | "ref_pattern") {
            let mut w = bound.walk();
            let Some(next) = bound
                .named_children(&mut w)
                .find(|n| n.kind() != "mutable_specifier")
            else {
                return;
            };
            bound = next;
        }
        if bound.kind() != "identifier" {
            return;
        }
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: self.text(bound).to_string(),
            type_name: payload.to_string(),
            scope_byte: bound.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// `Span::Status(st)`, `Cmd::Run { opts }`, `Self::Run { opts: o }`: a
    /// variant of an enum written through its name (`Enum::Variant`, any
    /// path before it, or `Self` inside the enum's own `impl`) binds each
    /// identifier it destructures to the payload type the variant declares
    /// there, by position or by field name. Recorded as
    /// [`cgg_core::ARG_VAR_PREFIX`]`Variant:Enum::Variant#field` for
    /// `type_hints::settle_rust_variant_bindings`, which reads the payloads
    /// every file of the run declares. A bare variant (`Status(st)` after
    /// `use Span::*`) could as well be a tuple struct, and is left alone.
    fn bind_workspace_variant(&mut self, pattern: Node) {
        let Some(ctor) = pattern.child_by_field_name("type") else {
            return;
        };
        let written: String = self.text(ctor).split_whitespace().collect();
        let mut segs: Vec<&str> = written.split("::").collect();
        if segs.len() < 2 {
            return;
        }
        let variant = segs.pop().unwrap_or_default().to_string();
        let enum_seg = segs.pop().unwrap_or_default();
        let enum_name = if enum_seg == "Self" {
            match self.self_type_name() {
                Some(t) => t,
                None => return,
            }
        } else {
            enum_seg.split('<').next().unwrap_or(enum_seg).to_string()
        };
        let upper = |s: &str| s.starts_with(|c: char| c.is_ascii_uppercase());
        if !upper(&enum_name) || !upper(&variant) {
            return;
        }
        let owner = format!("{enum_name}::{variant}");
        // `mut x`, `ref x`, `ref mut x` -> the identifier `x`.
        fn peel(mut n: Node<'_>) -> Option<Node<'_>> {
            while matches!(n.kind(), "mut_pattern" | "ref_pattern") {
                let mut w = n.walk();
                n = n
                    .named_children(&mut w)
                    .find(|c| c.kind() != "mutable_specifier")?;
            }
            (n.kind() == "identifier").then_some(n)
        }
        let mut bindings: Vec<(Node, String)> = Vec::new();
        let mut c = pattern.walk();
        match pattern.kind() {
            "tuple_struct_pattern" => {
                // Positions count commas, so `_` (an anonymous node)
                // holds its place; `..` makes the ones after it unknown.
                let (mut pos, mut open) = (0usize, false);
                for part in pattern.children(&mut c) {
                    match part.kind() {
                        "(" => open = true,
                        "," => pos += 1,
                        ")" | "remaining_field_pattern" => break,
                        _ if open && part.is_named() => {
                            if let Some(id) = peel(part) {
                                bindings.push((id, pos.to_string()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "struct_pattern" => {
                for fp in pattern.named_children(&mut c) {
                    if fp.kind() != "field_pattern" {
                        continue;
                    }
                    let Some(name) = fp.child_by_field_name("name") else {
                        continue;
                    };
                    let field = self.text(name).to_string();
                    // `opts: o` binds `o`; shorthand `opts` (or `ref
                    // opts`, `mut opts`) binds the field's own name.
                    let bound = match fp.child_by_field_name("pattern") {
                        Some(p) => peel(p),
                        None => Some(name),
                    };
                    if let Some(id) = bound
                        && matches!(
                            id.kind(),
                            "identifier" | "shorthand_field_identifier"
                        )
                    {
                        bindings.push((id, field));
                    }
                }
            }
            _ => return,
        }
        for (id, field) in bindings {
            self.facts.local_types.push(cgg_core::LocalType {
                var_name: self.text(id).to_string(),
                type_name: format!("{}Variant:{owner}#{field}", cgg_core::ARG_VAR_PREFIX),
                scope_byte: id.start_byte() as u32,
                type_module: String::new(),
            });
        }
    }

    /// The type the innermost `impl` being walked is for (`Span` in `impl
    /// Span` or `impl Display for Span`), generics dropped.
    fn self_type_name(&self) -> Option<String> {
        self.scope.iter().rev().find_map(|s| {
            let t = match s {
                ScopeSegment::InherentImpl(t) => t.as_str(),
                ScopeSegment::TraitImpl(t) => {
                    t.trim_start_matches('<').split(" as ").next().unwrap_or(t)
                }
                _ => return None,
            };
            let t = t.split('<').next().unwrap_or(t).trim();
            let t = t.rsplit("::").next().unwrap_or(t);
            (!t.is_empty()).then(|| t.to_string())
        })
    }

    /// Record each variant's payload of `enum Name { … }` as a
    /// [`cgg_core::FieldType`] owned by `Name::Variant`: a tuple variant's
    /// types by position (`0`, `1`, …), a struct variant's by field name.
    /// A payload typed by one of the enum's own type parameters names no
    /// type, and is skipped.
    fn record_variant_payloads(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let enum_name = self.text(name).to_string();
        let params: Vec<String> = node
            .child_by_field_name("type_parameters")
            .map(|tp| {
                rust_generic_bounds(
                    self.text(tp).trim_start_matches('<').trim_end_matches('>'),
                )
                .into_iter()
                .map(|(p, _)| p)
                .collect()
            })
            .unwrap_or_default();
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        let variants: Vec<Node> = body
            .named_children(&mut c)
            .filter(|v| v.kind() == "enum_variant")
            .collect();
        for v in variants {
            let Some(vname) = v.child_by_field_name("name") else {
                continue;
            };
            let Some(payload) = v.child_by_field_name("body") else {
                continue;
            };
            let owner = format!("{enum_name}::{}", self.text(vname));
            let mut fields: Vec<(String, String)> = Vec::new();
            let mut pc = payload.walk();
            match payload.kind() {
                "ordered_field_declaration_list" => {
                    for (i, t) in
                        payload.children_by_field_name("type", &mut pc).enumerate()
                    {
                        fields.push((i.to_string(), self.text(t).to_string()));
                    }
                }
                "field_declaration_list" => {
                    for fd in payload.named_children(&mut pc) {
                        if fd.kind() != "field_declaration" {
                            continue;
                        }
                        if let (Some(f), Some(t)) = (
                            fd.child_by_field_name("name"),
                            fd.child_by_field_name("type"),
                        ) {
                            fields.push((
                                self.text(f).to_string(),
                                self.text(t).to_string(),
                            ));
                        }
                    }
                }
                _ => continue,
            }
            for (field, raw) in fields {
                let ty = simplify_rust_type(&raw);
                let generic = params.iter().any(|p| {
                    ty == *p || ty.split("::").next().is_some_and(|h| h == p.as_str())
                });
                if ty.is_empty() || generic {
                    continue;
                }
                self.facts.field_types.push(cgg_core::FieldType {
                    owner: owner.clone(),
                    field,
                    type_name: ty,
                });
            }
        }
    }

    /// The `std::` path a written type path names, through this file's
    /// `use` declarations for its first segment (`Component` after `use
    /// std::path::Component`, `path::Component` after `use std::path`).
    /// `core::` and `alloc::` read as `std::`. `None` when the path does
    /// not lead into the standard library, or when the imports that name
    /// its head and are visible at `site_byte` disagree (`use
    /// proj::Component` at one place and `use std::path::Component` at
    /// another): only an unambiguous visible head is typed.
    fn std_path_of(&self, written: &str, site_byte: u32) -> Option<String> {
        let written = written.trim_start_matches("::");
        let (head, rest) = match written.split_once("::") {
            Some((head, rest)) => (head, Some(rest)),
            None => (written, None),
        };
        let full = if matches!(head, "std" | "core" | "alloc") {
            written.to_string()
        } else {
            // An import is evidence only where it is in scope at the site
            // (`ImportRecord::scope`): a `use` inside another function's
            // block cannot name this one.
            let applies = |imp: &cgg_core::ImportRecord| imp.visible_at(site_byte);
            let mut paths: Vec<&str> = self
                .facts
                .imports
                .iter()
                .filter(|imp| applies(imp))
                .filter_map(|imp| {
                    let local = if imp.alias.is_empty() {
                        imp.path.rsplit("::").next().unwrap_or(&imp.path)
                    } else {
                        imp.alias.as_str()
                    };
                    (local == head).then_some(imp.path.trim_start_matches("::"))
                })
                .collect();
            paths.sort_unstable();
            paths.dedup();
            let [imported] = paths.as_slice() else {
                return None;
            };
            match rest {
                Some(rest) => format!("{imported}::{rest}"),
                None => (*imported).to_string(),
            }
        };
        let (root, tail) = full.split_once("::")?;
        matches!(root, "std" | "core" | "alloc").then(|| format!("std::{tail}"))
    }

    fn known_local_type(&self, name: &str, site: Node) -> Option<String> {
        let bounds = enclosing_fn_range(site);
        self.facts
            .local_types
            .iter()
            .rev()
            .find(|lt| {
                lt.var_name == name
                    && !lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX)
                    && (lt.scope_byte as usize) < site.start_byte()
                    && bounds.is_none_or(|(s, e)| {
                        (lt.scope_byte as usize) >= s && (lt.scope_byte as usize) < e
                    })
            })
            .map(|lt| lt.type_name.clone())
    }

    fn named_closure(&mut self, node: Node) -> Option<DefRecord> {
        let pattern = node.child_by_field_name("pattern")?;
        if pattern.kind() != "identifier" {
            return None;
        }
        let value = node.child_by_field_name("value")?;
        if value.kind() != "closure_expression" {
            return None;
        }
        let simple = self.text(pattern).to_string();
        if simple.is_empty() {
            return None;
        }
        let qn = qualified_name(&self.scope, &simple);
        let (sl, el) = line_range(node);
        Some(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::NamedClosure,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis: cgg_core::Vis::Private,
            attributes: Vec::new(),
            ..Default::default()
        })
    }

    /// Walk up from a closure / async-block node looking for the
    /// enclosing `spawn`-style call. Returns the `call_expression` node
    /// if the parent chain is `closure -> arguments -> call_expression`
    /// and the called function's last `::`-segment is `spawn`,
    /// `spawn_blocking`, or `spawn_local`. Stops at any enclosing
    /// function/closure boundary so we don't traverse out of scope.
    fn spawn_call_for<'b>(&self, node: Node<'b>) -> Option<Node<'b>> {
        let mut cur = node.parent()?;
        loop {
            match cur.kind() {
                "arguments" => {
                    let call = cur.parent()?;
                    if call.kind() != "call_expression" {
                        return None;
                    }
                    let fn_node = call.child_by_field_name("function")?;
                    let text = self.text(fn_node);
                    let last = text.rsplit("::").next().unwrap_or(text);
                    if matches!(last, "spawn" | "spawn_blocking" | "spawn_local") {
                        return Some(call);
                    }
                    return None;
                }
                // Stop at any enclosing callable boundary — a closure
                // that's nested two levels deep inside another closure
                // isn't "spawned" by the outer call.
                "function_item"
                | "function_signature_item"
                | "closure_expression"
                | "async_block" => return None,
                _ => cur = cur.parent()?,
            }
        }
    }

    /// The qualified name of a closure minted as `simple`, nested under the
    /// enclosing function: the Walker's scope stack tracks modules, impls
    /// and traits but not functions, so this finds the smallest
    /// function-like definition already recorded around it. Falls back to
    /// the module-scope path when there is none.
    fn closure_qualified_name(&self, node: Node, simple: &str) -> String {
        let closure_byte = node.start_byte() as u32;
        let enclosing = self
            .facts
            .definitions
            .iter()
            .filter(|d| {
                d.start_byte <= closure_byte
                    && closure_byte < d.end_byte
                    && matches!(
                        d.variant,
                        DefVariant::FreeFunction
                            | DefVariant::AsyncFunction
                            | DefVariant::InherentMethod
                            | DefVariant::TraitMethod
                            | DefVariant::TraitDefaultMethod
                            | DefVariant::StaticMethod
                            | DefVariant::NamedClosure
                    )
            })
            .min_by_key(|d| d.end_byte - d.start_byte)
            .map(|d| d.qualified_name.as_str());
        match enclosing {
            Some(parent) => format!("{parent}::{simple}"),
            None => qualified_name(&self.scope, simple),
        }
    }

    /// A route handler written in place (`.route("/x", get(|| async { … }))`,
    /// `app.at("/x").get(|req| async move { … })`): the framework calls it,
    /// so it becomes a `handler_at_<line>` callable its rule enters. Every
    /// other closure's calls stay its enclosing function's.
    fn mint_handlers(&mut self, call: Node) {
        if self.expanding {
            return;
        }
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let closures: Vec<Node> = args
            .named_children(&mut cursor)
            .filter_map(handed_closure)
            .collect();
        if closures.is_empty() {
            return;
        }
        let Some(callee) = call.child_by_field_name("function") else {
            return;
        };
        let context = compact_callee(callee, self.source);
        let verb = super::registrar::last_segment(&context);
        if !self.ctx.is_user_registrar(&context)
            && !(self.ctx.is_registrar_verb(verb)
                && registers_in_file(verb, self.source)
                && (callee.kind() != "field_expression"
                    || !ROUTER_VERBS.contains(&verb)
                    || on_route_builder(callee, self.source)))
        {
            return;
        }
        let route = super::registrar::route_of(call, self.source);
        for closure in closures {
            let line = (closure.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            self.facts.definitions.push(DefRecord {
                simple_name: simple.clone(),
                qualified_name: self.closure_qualified_name(closure, &simple),
                variant: DefVariant::NamedClosure,
                start_line: line,
                end_line: (closure.end_position().row as u32) + 1,
                start_byte: closure.start_byte() as u32,
                end_byte: closure.end_byte() as u32,
                signature_hint: String::new(),
                visibility: String::new(),
                vis: cgg_core::Vis::Private,
                attributes: vec!["synthetic".into()],
                test_role: (self.cfg_test > 0).then_some(cgg_core::TestRole::Support),
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.clone(),
                route: route.clone(),
                name_arg: super::registrar::name_arg_of(call, self.source),
                ..Default::default()
            });
        }
    }

    /// Emit (a) a DefRecord for an anonymous closure/async-block so
    /// calls inside its body attribute to it, and (b) a synthetic
    /// RefRecord at the spawn call site so the graph carries an
    /// `enclosing_fn -> closure` edge once intra-file resolution runs.
    fn emit_spawned_closure(&mut self, node: Node, spawn_call: Node) {
        let line = (node.start_position().row as u32) + 1;
        // `closure_at_42` for `|args| body`, `async_at_42` for
        // `async move { ... }`. The line number makes the simple name
        // unique within the file, which is what intra-file resolution
        // matches on.
        let simple = if node.kind() == "async_block" {
            format!("async_at_{line}")
        } else {
            format!("closure_at_{line}")
        };
        let qn = self.closure_qualified_name(node, &simple);
        let end_line = (node.end_position().row as u32) + 1;
        let start_byte = node.start_byte() as u32;
        let end_byte = node.end_byte() as u32;
        self.facts.definitions.push(DefRecord {
            simple_name: simple.clone(),
            qualified_name: qn,
            variant: DefVariant::NamedClosure,
            start_line: line,
            end_line,
            start_byte,
            end_byte,
            signature_hint: String::new(),
            visibility: String::new(),
            vis: cgg_core::Vis::Private,
            // Tag it so downstream consumers can spot the synthetic
            // origin if they want to (audit log, custom filters).
            attributes: vec!["spawned".into()],
            ..Default::default()
        });

        // Synthetic "spawn" call edge: place the RefRecord at the spawn
        // call's start byte so it attributes to the enclosing function
        // (not to the closure body itself).
        let spawn_line = (spawn_call.start_position().row as u32) + 1;
        self.facts.references.push(RefRecord {
            property_read: false,
            name: simple,
            receiver_hint: String::new(),
            site_line: spawn_line,
            site_byte: spawn_call.start_byte() as u32,
            ..Default::default()
        });
    }

    fn record_macro(&mut self, node: Node) {
        // macro_definition has a child `identifier` (the macro name)
        // after the `macro_rules!` keyword.
        let name = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "identifier")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let qn = qualified_name(&self.scope, &name);
        let (sl, el) = line_range(node);
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis: cgg_core::Vis::Private,
            attributes: vec!["macro".to_string()],
            ..Default::default()
        });
    }

    /// Extract call sites from inside a macro's argument tokens.
    ///
    /// tree-sitter parses macro arguments as an unstructured
    /// `token_tree`, so a genuine call like `writeln!(out, "{}",
    /// xml_escape(s))` contains no `call_expression` node and is
    /// invisible to the ordinary walker. Every function used only from
    /// inside `format!`, `writeln!`, `vec!` or `assert_eq!` therefore
    /// looked unreferenced — measured on cgg's own source, that was the
    /// single largest false-positive class in the dead-code report.
    ///
    /// In token soup a call is an identifier immediately followed by a
    /// parenthesised group, so that is what this matches. It is a
    /// deliberate over-approximation: an extra edge can only mark
    /// something as used, which is the safe direction.
    fn refs_from_token_tree(&mut self, node: Node) {
        // Each group carries whether it is a call's argument list — a
        // group directly after an identifier (`map(…)`), not the macro's
        // own top-level arguments, where a bare identifier is nearly
        // always a variable (`format!("{}", name)`).
        let mut stack = vec![(node, false)];
        while let Some((n, call_args)) = stack.pop() {
            let mut cur = n.walk();
            let kids: Vec<Node> = n.children(&mut cur).collect();
            for (i, k) in kids.iter().enumerate() {
                if k.kind() == "token_tree" {
                    let after_ident = i > 0 && kids[i - 1].kind() == "identifier";
                    stack.push((*k, after_ident));
                }
                if k.kind() != "identifier" && k.kind() != "scoped_identifier" {
                    continue;
                }
                // A function passed as a value inside a macro's arguments
                // — `format!("{}", x.map(iso_day))`. Outside a macro this
                // is a value reference; inside one the token tree gives no
                // expression to bind, so it is recorded as a mention: the
                // dead-code report's reason to doubt, never an edge.
                if call_args
                    && i > 0
                    && matches!(kids[i - 1].kind(), "(" | ",")
                    && kids
                        .get(i + 1)
                        .is_some_and(|nx| matches!(nx.kind(), ")" | ","))
                {
                    let name = self.text(*k).to_string();
                    if name.starts_with(|c: char| c.is_lowercase() || c == '_') {
                        self.facts.name_mentions.push(cgg_core::NameMention {
                            name,
                            via: "macro-arg".into(),
                            site_line: k.start_position().row as u32 + 1,
                            site_byte: k.start_byte() as u32,
                        });
                    }
                    continue;
                }
                // `foo (` — the next token must open a group.
                let Some(next) = kids.get(i + 1) else {
                    continue;
                };
                if next.kind() != "token_tree" || !self.text(*next).starts_with('(') {
                    continue;
                }
                // `foo!(...)` is a nested macro, already handled above.
                let full_text = self.text(*k).to_string();
                if full_text.ends_with('!') {
                    continue;
                }
                let name = full_text
                    .rsplit("::")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if name.is_empty() || is_rust_noise_macro(&name) {
                    continue;
                }
                // Skip obvious type constructors and enum variants: an
                // uppercase leading letter with no `::` path is far more
                // likely `Some(x)` or `Ok(v)` than a function call.
                if name.starts_with(char::is_uppercase) {
                    continue;
                }
                // Recover the receiver a token tree's flat lexing otherwise
                // discards, mirroring `ref_from_call`. Two shapes matter:
                // `recv . method (` — `.` and both identifiers are plain
                // token-tree siblings — and `A :: B :: f (` — tree-sitter
                // does NOT fold this into one `scoped_identifier` node
                // inside a token tree (verified: `A::new` lexes as three
                // flat siblings `identifier "A"`, `"::"`, `identifier
                // "new"`), so it is walked back segment by segment. The
                // `k.kind() == "scoped_identifier"` branch below is kept
                // for defensiveness in case some macro shape ever yields
                // one, mirroring `ref_from_call`'s handling of that node.
                //
                // The dot case is itself path-headed as often as not —
                // `TrustKind::Network.untrusted_input()`,
                // `OutputFormat::Mermaid.default_extension()` — so the
                // identifier immediately before `.` is only the LAST
                // segment of the receiver. Stopping there (as a first cut
                // did) handed the resolver `Network` instead of
                // `TrustKind::Network`; it cannot find that owner and the
                // edge is lost outright — worse than the pre-c3 bare name,
                // which at least fanned out and sometimes got lucky.
                // `path_back_from` is shared by both the dot and the `::`
                // branches so a path before `.` is walked exactly like a
                // path before a direct `::`-call.
                let receiver_hint = if k.kind() == "scoped_identifier" {
                    match full_text.rfind("::") {
                        Some(idx) => full_text[..idx].to_string(),
                        None => String::new(),
                    }
                } else if i >= 2
                    && kids[i - 1].kind() == "."
                    && kids[i - 2].kind() == "self"
                {
                    // `self . method (` — `self` lexes as its own kind, and
                    // dropping it made the call read as a bare `method()`.
                    "self".to_string()
                } else if i >= 2
                    && kids[i - 1].kind() == "."
                    && kids[i - 2].kind() == "identifier"
                {
                    // `self . signal . notified (` inside `select!`/`info!`:
                    // the receiver is the whole `.`-chain, not its last
                    // field — `signal` alone names no binding at all, and
                    // `self.signal` is what the self-field types answer.
                    // Only a chain rooted at `self`: `h.how` has no such
                    // answer, and its last field (`how`) is what the
                    // name-shape heuristics already resolve.
                    let chain = dotted_path_back_from(&kids, i - 2, self.source);
                    if chain.starts_with("self.") {
                        chain
                    } else {
                        path_back_from(&kids, i - 2, self.source)
                    }
                } else if i >= 2 && kids[i - 1].kind() == "::" {
                    path_back_from(&kids, i - 2, self.source)
                } else {
                    String::new()
                };
                // A receiver is only ever an identifier path here — never
                // a type argument list. Turbofish leaks through when the
                // walked-back token immediately before `::`/`.` is a
                // generic-argument delimiter rather than a path segment
                // (`Snapshot::<()>::load(..)`: the token before the final
                // `::` is `>`, not an identifier), which `path_back_from`
                // otherwise still stringifies verbatim. A receiver like
                // that resolves nowhere and is worse than none, so it is
                // dropped back to bare — exactly base's behaviour — rather
                // than emitted and left to mislead the resolver.
                let receiver_hint =
                    if receiver_hint.contains('<') || receiver_hint.contains('>') {
                        String::new()
                    } else {
                        receiver_hint
                    };
                let dot_call =
                    receiver_hint.is_empty() && i > 0 && kids[i - 1].kind() == ".";
                self.facts.references.push(RefRecord {
                    property_read: false,
                    name,
                    site_line: k.start_position().row as u32 + 1,
                    site_byte: k.start_byte() as u32,
                    receiver_hint,
                    // The receiver above — when non-empty — was inferred
                    // from raw token adjacency (a type alias, a file-wide
                    // `var_types` guess), which can be wrong in ways a
                    // normal expression's receiver cannot. Lets the
                    // resolver retry name-only, once, if the qualified
                    // lookup fails outright.
                    from_macro_arg: true,
                    // `… ) . build (`: a method call whose receiver did not
                    // survive token-tree reconstruction.
                    dot_call,
                    arity: None,
                    ..Default::default()
                });
            }
        }
    }

    /// Expand `node` (a `macro_invocation`) in place when it sits where
    /// items go and names a `macro_rules!` of this file whose arms the
    /// expander handles. The expansion is extracted with the current
    /// module scope, then folded back into the file:
    ///
    /// * every generated definition is tagged `macro:<name>`: reachable by
    ///   path and owner but not by name alone, never rooted as an implicit
    ///   trait impl, and reported dead at no more than medium;
    /// * spans are remapped into disjoint slices of the invocation, so a
    ///   call inside a generated fn is attributed to that fn and the
    ///   `(file, start_byte)` keys stay unique;
    /// * lines all point at the invocation, the code a reader can open.
    ///
    /// Returns `false` — and changes nothing — whenever the expansion
    /// cannot be produced or parsed, or there is no room in the span.
    fn expand_item_macro(&mut self, node: Node) -> bool {
        if self.expanding || self.macros.is_empty() {
            return false;
        }
        if !is_item_position(node) {
            return false;
        }
        let Some(name_node) = node.child_by_field_name("macro") else {
            return false;
        };
        let Some(def) = self.macros.get(self.text(name_node)) else {
            return false;
        };
        let Some(args) = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "token_tree")
            .map(|t| self.text(t))
            .filter(|t| t.len() >= 2)
        else {
            return false;
        };
        let Some(expanded) = super::rust_macro::expand(def, &args[1..args.len() - 1])
        else {
            return false;
        };
        if self.parser.is_none() {
            let mut p = tree_sitter::Parser::new();
            if p.set_language(&tree_sitter_rust::LANGUAGE.into()).is_err() {
                return false;
            }
            self.parser = Some(p);
        }
        let Some(tree) = self.parser.as_mut().and_then(|p| p.parse(&expanded, None))
        else {
            return false;
        };
        if tree.root_node().has_error() {
            return false;
        }
        let mut sub = FileFacts::new(self.facts.file, self.facts.path.clone(), "rust");
        let mut sub_fields = std::collections::HashMap::new();
        {
            let mut w = Walker {
                source: expanded.as_bytes(),
                facts: &mut sub,
                scope: self.scope.clone(),
                struct_fields: std::collections::HashMap::new(),
                bases: self.bases.clone(),
                macros: std::collections::HashMap::new(),
                expanding: true,
                parser: None,
                cfg_test: self.cfg_test,
                impl_generics: self.impl_generics.clone(),
                trait_owners: self.trait_owners.clone(),
                // An index into the file's list, which `sub` does not hold;
                // the imports it would scope are not kept either.
                inline_module: None,
                ctx: self.ctx,
            };
            w.walk(tree.root_node());
            std::mem::swap(&mut sub_fields, &mut w.struct_fields);
        }
        let (s, e) = (node.start_byte() as u32, node.end_byte() as u32);
        let line = node.start_position().row as u32 + 1;
        let n = sub.definitions.len() as u32;
        // Slot 0 (the invocation's first byte) belongs to no generated
        // definition, so a call outside every one keeps the caller it had.
        let k = (e - s).saturating_sub(1).checked_div(n).unwrap_or(1);
        if n > 0 && k == 0 {
            return false;
        }
        let orig: Vec<(u32, u32)> = sub
            .definitions
            .iter()
            .map(|d| (d.start_byte, d.end_byte))
            .collect();
        let slot = |i: u32| {
            let a = s + 1 + i * k;
            (a, if i + 1 == n { e } else { a + k })
        };
        // The innermost generated definition containing an expansion byte.
        let owner_of = |b: u32| {
            orig.iter()
                .enumerate()
                .filter(|(_, (a, z))| *a <= b && b < *z)
                .min_by_key(|(_, (a, z))| z - a)
                .map(|(i, _)| i as u32)
        };
        let remap = |b: u32| owner_of(b).map_or(s, |i| slot(i).0);
        let macro_name = self.text(name_node).to_string();
        for (i, mut d) in std::mem::take(&mut sub.definitions).into_iter().enumerate() {
            let (a, z) = slot(i as u32);
            d.start_byte = a;
            d.end_byte = z;
            d.start_line = line;
            d.end_line = line;
            d.attributes.push(format!("macro:{macro_name}"));
            self.facts.definitions.push(d);
        }
        for mut r in std::mem::take(&mut sub.references) {
            r.site_byte = remap(r.site_byte);
            r.site_line = line;
            self.facts.references.push(r);
        }
        for mut lt in std::mem::take(&mut sub.local_types) {
            lt.scope_byte = remap(lt.scope_byte);
            self.facts.local_types.push(lt);
        }
        for mut al in std::mem::take(&mut sub.assoc_call_locals) {
            al.scope_byte = remap(al.scope_byte);
            self.facts.assoc_call_locals.push(al);
        }
        for (k, v) in sub_fields {
            self.struct_fields.entry(k).or_insert(v);
        }
        true
    }

    /// Whether the `trait_item` declaring `node` (a trait member) is
    /// declared plain `pub` — not `pub(crate)` or another restriction.
    fn enclosing_trait_is_pub(&self, node: Node) -> bool {
        let Some(tr) = node
            .parent()
            .and_then(|p| p.parent())
            .filter(|t| t.kind() == "trait_item")
        else {
            return false;
        };
        tr.children(&mut tr.walk())
            .find(|c| c.kind() == "visibility_modifier")
            .is_some_and(|v| self.text(v).trim() == "pub")
    }

    /// Names an item-position macro invocation passes in its arguments,
    /// recorded as mentions (never edges). Outside any function there are
    /// no local variables, so a lowercase identifier there names an item:
    /// `make_error! { Io(IoErr): has_source, api_error }` hands
    /// `has_source` and `api_error` to the macro, which calls them from
    /// code cgg does not expand (a repetition arm, or a macro defined in
    /// another crate). A name followed by an argument list is a call, and
    /// [`Self::refs_from_token_tree`] records it as one.
    fn mentions_from_item_macro(&mut self, node: Node) {
        let Some(tt) = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "token_tree")
        else {
            return;
        };
        let mut stack = vec![tt];
        while let Some(n) = stack.pop() {
            let kids: Vec<Node> = n.children(&mut n.walk()).collect();
            for (i, k) in kids.iter().enumerate() {
                if k.kind() == "token_tree" {
                    stack.push(*k);
                    continue;
                }
                if k.kind() != "identifier" {
                    continue;
                }
                let prev = i.checked_sub(1).map(|j| kids[j].kind());
                let next = kids.get(i + 1);
                // A field (`x.y`), a macro variable (`$x`), a macro call
                // (`m!`) or a call (`f(..)`) is not a bare name.
                if matches!(prev, Some("." | "$"))
                    || next.is_some_and(|nx| {
                        nx.kind() == "!"
                            || (nx.kind() == "token_tree"
                                && self.text(*nx).starts_with('('))
                    })
                {
                    continue;
                }
                let name = self.text(*k);
                if name.starts_with(|c: char| c.is_lowercase() || c == '_') && name != "_"
                {
                    self.facts.name_mentions.push(cgg_core::NameMention {
                        name: name.to_string(),
                        via: "macro-arg".into(),
                        site_line: k.start_position().row as u32 + 1,
                        site_byte: k.start_byte() as u32,
                    });
                }
            }
        }
    }

    fn ref_from_macro_invocation(&self, node: Node) -> Option<RefRecord> {
        // macro_invocation: first child is the macro name (identifier or scoped_identifier)
        let macro_node = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "identifier" || c.kind() == "scoped_identifier")?;
        let name = self.text(macro_node).to_string();
        // Strip trailing ! if present (shouldn't be in the identifier, but defensive)
        let name = name.trim_end_matches('!').to_string();
        if name.is_empty() {
            return None;
        }
        // Filter common stdlib / logging / serde / anyhow macros that
        // are pure noise in a call graph — they expand to formatters,
        // panicking handlers, or value constructors, not user-defined
        // functions. Keeping them inflates the `external` bucket and
        // drowns out genuine unresolved calls in audit output.
        if is_rust_noise_macro(&name) {
            return None;
        }
        Some(RefRecord {
            property_read: false,
            name,
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            receiver_hint: String::new(),
            macro_call: true,
            ..Default::default()
        })
    }

    fn record_use(&mut self, node: Node) {
        // Parse the tree-sitter AST of the use declaration properly
        // so we can split `use a::b::{X, Y as Z};` into per-item
        // import records, and track `pub use` re-exports.
        let text = self.text(node);
        let is_pub = text.trim_start().starts_with("pub");
        let start_line = (node.start_position().row as u32) + 1;
        let start_byte = node.start_byte() as u32;

        // The argument of `use_declaration` is always a single
        // `use_clause`-ish subtree. Rather than re-implementing the
        // grammar, strip the prose (`use`, optional `pub`, trailing
        // `;`) and parse the payload string.
        // The grammar's `argument` field is the clause after `use`, past
        // any visibility: stripping a literal `pub` left `pub(crate) use
        // a::B;` recorded as the path `(crate) use a::B`.
        let payload = match node.child_by_field_name("argument") {
            Some(arg) => self.text(arg).trim(),
            None => text
                .trim()
                .trim_start_matches("pub")
                .trim()
                .trim_start_matches("use")
                .trim()
                .trim_end_matches(';')
                .trim(),
        };
        let kind = if is_pub { "pub-use" } else { "use" };
        // A `use` inside a block (a function body, a closure's or any
        // nested block) names things in that block only, one in an inline
        // module's body (`mod m { use … }`) in that module only.
        let scope = {
            let mut cur = node.parent();
            loop {
                match cur {
                    Some(n) if n.kind() == "block" => {
                        break Some((n.start_byte() as u32, n.end_byte() as u32));
                    }
                    Some(n) if matches!(n.kind(), "declaration_list" | "source_file") => {
                        break self.inline_scope().map(|m| (m.start_byte, m.end_byte));
                    }
                    Some(n) => cur = n.parent(),
                    None => break None,
                }
            }
        };
        let inline = self.inline_scope().map(|m| m.path.clone());
        for (path, alias) in expand_use_payload(payload) {
            let path = match &inline {
                Some(m) => file_relative_use_path(&path, m),
                None => path,
            };
            self.facts.imports.push(ImportRecord {
                scope,
                kind: kind.into(),
                path,
                alias,
                site_line: start_line,
                site_byte: start_byte,
            });
        }
    }

    /// Record a `struct Foo { … }` definition's named fields into
    /// `self.struct_fields`. Tuple/unit structs produce no entries.
    fn record_struct_fields(&mut self, node: Node) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let struct_name = self.text(name_node).to_string();
        if struct_name.is_empty() {
            return;
        }
        // The body is a `field_declaration_list` containing
        // `field_declaration` nodes. tree-sitter-rust exposes it as the
        // `body` field on `struct_item`.
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        if body.kind() != "field_declaration_list" {
            return;
        }
        // The struct's own type parameters. A field typed `V` names no
        // owner anywhere; when `V` carries exactly one real trait bound
        // (`struct Memory<V: VectorIndex>`, or a `where` clause) the bound
        // is the type its methods dispatch through, otherwise the field
        // is left untyped so its call sites keep their written receiver.
        let mut generics: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        let mut generic_src = String::new();
        if let Some(tp) = node.child_by_field_name("type_parameters") {
            let t = self.text(tp);
            generic_src.push_str(
                t.strip_prefix('<')
                    .and_then(|t| t.strip_suffix('>'))
                    .unwrap_or(t),
            );
        }
        for child in node.named_children(&mut node.walk()) {
            if child.kind() == "where_clause" {
                generic_src.push(',');
                generic_src.push_str(self.text(child).trim_start_matches("where"));
            }
        }
        for (param, bound) in rust_generic_bounds(&generic_src) {
            let slot = generics.entry(param).or_insert(None);
            if bound.is_some() {
                *slot = bound;
            }
        }
        // Every parameter in order, lifetimes included, as an impl's
        // type arguments name them positionally (`impl<'a, B: Backend>
        // S<'a, B>`).
        let params_in_order: Vec<String> = node
            .child_by_field_name("type_parameters")
            .map(|tp| {
                let t = self.text(tp);
                let inner = t
                    .strip_prefix('<')
                    .and_then(|t| t.strip_suffix('>'))
                    .unwrap_or(t);
                split_type_args(inner)
                    .into_iter()
                    .map(|p| {
                        p.split([':', '='])
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches("const ")
                            .trim()
                            .to_string()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut fields: Vec<(String, String)> = Vec::new();
        for child in body.named_children(&mut body.walk()) {
            if child.kind() != "field_declaration" {
                continue;
            }
            let Some(fname) = child.child_by_field_name("name") else {
                continue;
            };
            let Some(ftype) = child.child_by_field_name("type") else {
                continue;
            };
            let fname_s = self.text(fname).to_string();
            // Normalise the type: strip leading `&`, `&mut `, lifetimes,
            // and unwrap one level of `Arc<…>` / `Box<…>` / `Rc<…>` /
            // `Option<…>` / `Vec<…>` so the resolver sees a bare
            // nominal type to look up. This is a heuristic — anything
            // we can't simplify is left as-is and falls back to no-op.
            let raw = self.text(ftype);
            let mut ftype_s = simplify_rust_type(raw);
            if let Some(bound) = generics.get(&ftype_s) {
                let Some(bound) = bound else {
                    // `struct S<B> { backend: B }`: no bound here, but
                    // an `impl<B: Backend> S<B>` may give one; the
                    // emitter reads it per method.
                    if let Some(i) = params_in_order.iter().position(|p| *p == ftype_s)
                        && !fname_s.is_empty()
                    {
                        let mark = format!("{STRUCT_PARAM_MARK}{i}");
                        if ["Mutex<", "RwLock<", "RefCell<"]
                            .iter()
                            .any(|w| raw.contains(w))
                        {
                            fields
                                .push((format!("{fname_s}{GUARD_SUFFIX}"), mark.clone()));
                        }
                        fields.push((fname_s, mark));
                    }
                    continue;
                };
                ftype_s = bound.clone();
            }
            // `Backend::Ticks`: an associated type of a type parameter names
            // no type cgg can look up.
            if ftype_s.contains("::")
                && ftype_s
                    .split("::")
                    .next()
                    .is_some_and(|head| generics.contains_key(head))
            {
                continue;
            }
            if !fname_s.is_empty() && !ftype_s.is_empty() {
                // `Arc<Mutex<Store>>`: `self.x.lock()` hands back the
                // `Store` through its guard.
                let guarded = ["Mutex<", "RwLock<", "RefCell<"]
                    .iter()
                    .any(|w| raw.contains(w));
                if guarded {
                    fields.push((format!("{fname_s}{GUARD_SUFFIX}"), ftype_s.clone()));
                }
                // `cache: Option<Cache>`: what a borrow or adapter of the
                // field reaches (`if let Some(c) = &self.cache`), under
                // its own key; the field itself stays `Option`.
                if let Some(payload) = option_payload(raw) {
                    let mut ty = simplify_rust_type(payload);
                    let bound = generics.get(&ty).cloned();
                    if let Some(bound) = bound {
                        ty = bound.unwrap_or_default();
                    }
                    let generic_assoc = ty.split("::").next().is_some_and(|head| {
                        ty.contains("::") && generics.contains_key(head)
                    });
                    if !ty.is_empty() && !generic_assoc {
                        fields.push((
                            format!("{fname_s}{}", cgg_core::OPTION_PAYLOAD_SUFFIX),
                            ty,
                        ));
                    }
                }
                fields.push((fname_s, ftype_s));
            }
        }
        if !fields.is_empty() {
            self.struct_fields.insert(struct_name, fields);
        }
    }

    fn ref_from_call(&mut self, node: Node) -> Option<RefRecord> {
        let mut callee = node.child_by_field_name("function")?;
        // A turbofish callee — `f::<T>(…)`, `x.parse::<u32>()`,
        // `a::b::<T>(…)` — is a `generic_function` wrapping the callee
        // proper. Unwrap it and record the call exactly as the
        // un-turbofished form; falling through to `_ => None` dropped
        // the call with no reference and no unresolved record, so the
        // callee read as never-referenced with nothing in the audit.
        if callee.kind() == "generic_function" {
            callee = callee.child_by_field_name("function")?;
        }
        // Skip enum-variant constructors that look like calls but aren't
        // function calls in any useful graph-edge sense: `Ok(x)`,
        // `Err(e)`, `Some(v)`. Filtering here (rather than in
        // classify_external) keeps them out of `external_calls` too,
        // declutter audits.
        if callee.kind() == "identifier" {
            let n = self.text(callee);
            if matches!(n, "Ok" | "Err" | "Some") {
                return None;
            }
        }
        let path_receiver = callee.kind() == "scoped_identifier";
        let (name, receiver_hint) = match callee.kind() {
            "identifier" => (self.text(callee).to_string(), String::new()),
            "field_expression" => {
                // recv.method
                let field = callee.child_by_field_name("field")?;
                let recv = callee
                    .child_by_field_name("value")
                    .map(|n| self.receiver_text(n))
                    .unwrap_or_default();
                (self.text(field).to_string(), recv)
            }
            "scoped_identifier" => {
                // `a::b::c`
                let name = self.text(callee).to_string();
                // Last segment is the simple name; remainder is receiver path.
                let (receiver, simple) = match name.rfind("::") {
                    Some(idx) => (name[..idx].to_string(), name[idx + 2..].to_string()),
                    None => (String::new(), name.clone()),
                };
                (simple, receiver)
            }
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        let start_line = (node.start_position().row as u32) + 1;
        let arg_type = node
            .child_by_field_name("arguments")
            .and_then(|args| {
                let mut cur = args.walk();
                let mut it = args.named_children(&mut cur).filter(|c| {
                    c.kind() != "line_comment" && c.kind() != "block_comment"
                });
                let only = it.next()?;
                it.next().is_none().then_some(only)
            })
            .and_then(|arg| {
                self.literal_arg_type(arg)
                    .or_else(|| self.variable_arg(arg))
            });
        Some(RefRecord {
            property_read: false,
            name,
            path_receiver: path_receiver && !receiver_hint.is_empty(),
            receiver_hint,
            site_line: start_line,
            site_byte: node.start_byte() as u32,
            arg_type,
            ..Default::default()
        })
    }

    /// The type an argument expression's own syntax states, for
    /// [`RefRecord::arg_type`]: a literal, a `format!`, a `.to_string()`.
    /// `None` for anything whose type needs inference.
    fn literal_arg_type(&self, arg: Node) -> Option<String> {
        let text = self.text(arg);
        let ty = match arg.kind() {
            "string_literal" | "raw_string_literal" => {
                if text.starts_with('b') {
                    "&[u8]"
                } else if text.starts_with('c') {
                    return None;
                } else {
                    "&str"
                }
            }
            "char_literal" => {
                if text.starts_with('b') {
                    "u8"
                } else {
                    "char"
                }
            }
            "boolean_literal" => "bool",
            "integer_literal" | "float_literal" => {
                // Only a suffixed literal (`1u8`, `2.0f32`) states its type.
                const SUFFIXES: &[&str] = &[
                    "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32",
                    "i64", "i128", "isize", "f32", "f64",
                ];
                return SUFFIXES
                    .iter()
                    .find(|s| text.ends_with(*s) && !text.starts_with("0x"))
                    .map(|s| s.to_string());
            }
            "macro_invocation" => {
                let name = arg
                    .child_by_field_name("macro")
                    .map(|m| self.text(m))
                    .unwrap_or("");
                if !cgg_core::rust_types::STRING_PRODUCING_MACROS.contains(&name) {
                    return None;
                }
                "String"
            }
            "call_expression" => {
                let f = arg.child_by_field_name("function")?;
                let method = if f.kind() == "field_expression" {
                    f.child_by_field_name("field").map(|n| self.text(n))
                } else {
                    None
                };
                if !method.is_some_and(|m| {
                    cgg_core::rust_types::STRING_PRODUCING_METHODS.contains(&m)
                }) {
                    return None;
                }
                "String"
            }
            _ => return None,
        };
        Some(ty.to_string())
    }

    /// An argument that is a variable or `self.field`, as is or
    /// `.clone()`d — the same value's type — recorded for type propagation
    /// to read as [`cgg_core::ARG_VAR_PREFIX`]`name`.
    fn variable_arg(&self, arg: Node) -> Option<String> {
        let mut arg = arg;
        if arg.kind() == "call_expression"
            && arg
                .child_by_field_name("arguments")
                .is_some_and(|a| a.named_child_count() == 0)
            && let Some(f) = arg.child_by_field_name("function")
            && f.kind() == "field_expression"
            && f.child_by_field_name("field")
                .is_some_and(|m| self.text(m) == "clone")
            && let Some(v) = f.child_by_field_name("value")
        {
            arg = v;
        }
        let name = match arg.kind() {
            "identifier" => self.text(arg).to_string(),
            "field_expression"
                if arg
                    .child_by_field_name("value")
                    .is_some_and(|v| v.kind() == "self")
                    && arg
                        .child_by_field_name("field")
                        .is_some_and(|f| f.kind() == "field_identifier") =>
            {
                self.text(arg).split_whitespace().collect()
            }
            _ => return None,
        };
        Some(format!("{}{name}", cgg_core::ARG_VAR_PREFIX))
    }

    /// Serde attribute keys whose string value is a path to a function
    /// serde calls — the allowlist the serde rule's own gap text names.
    /// Everything else in an attribute string (`rename`, `alias`, doc
    /// text) is data and is ignored.
    fn record_attr_mentions(&mut self, node: Node) {
        const KEYS: &[&str] = &[
            "default",
            "deserialize_with",
            "serialize_with",
            "skip_serializing_if",
            "getter",
            "with",
        ];
        let text = self.text(node).to_string();
        let Some(body) = text
            .find("serde(")
            .filter(|i| {
                text[..*i]
                    .trim_end()
                    .trim_start_matches("#!")
                    .trim_start_matches('#')
                    .trim_start_matches('[')
                    .trim()
                    .is_empty()
            })
            .map(|i| &text[i + "serde(".len()..])
        else {
            return;
        };
        let site_line = node.start_position().row as u32 + 1;
        let site_byte = node.start_byte() as u32;
        let mut rest = body;
        while let Some(eq) = rest.find('=') {
            let key = rest[..eq]
                .trim_end()
                .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("");
            let after = rest[eq + 1..].trim_start();
            let Some(value) = after.strip_prefix('"').and_then(|v| v.split_once('"'))
            else {
                rest = &rest[eq + 1..];
                continue;
            };
            let (path, tail) = value;
            if KEYS.contains(&key) && !path.is_empty() {
                let names: Vec<String> = if key == "with" {
                    vec![format!("{path}::serialize"), format!("{path}::deserialize")]
                } else {
                    vec![path.to_string()]
                };
                for name in names {
                    self.facts.name_mentions.push(cgg_core::NameMention {
                        name,
                        via: format!("attr:{key}"),
                        site_line,
                        site_byte,
                    });
                }
            }
            rest = tail;
        }
    }

    /// The receiver hint for `value.method(..)`: the receiver's source
    /// text, except where that text cannot name anything. Parentheses,
    /// `?` and `.await` are peeled (`(x).m()`, `x.lock().await.m()` reads
    /// as `x.lock().m()`); a struct literal (`admin_jobs::Runner { .. }
    /// .spawn()`) is its type's path, `::` kept so the resolver can tell a
    /// workspace path from an external one; and a receiver split across
    /// lines (`self\n    .vec_index`) is joined, since nothing downstream
    /// matches a hint with the source's indentation inside it.
    fn receiver_text(&self, mut node: Node) -> String {
        for _ in 0..4 {
            match node.kind() {
                "parenthesized_expression" | "try_expression" | "await_expression" => {
                    let Some(inner) = node.named_child(0) else {
                        break;
                    };
                    node = inner;
                }
                "struct_expression" => {
                    if let Some(name) = node.child_by_field_name("name") {
                        return join_lines(self.text(name));
                    }
                    break;
                }
                _ => break,
            }
        }
        join_lines(self.text(node))
    }

    /// Capture functions passed *by name* as arguments — `register(f)`,
    /// `route("/", handler)` (Issue 4). Each bare identifier in argument
    /// position is recorded as a value-reference (sentinel receiver), to
    /// be resolved into a `Via::Reference` edge if it names a known
    /// callable. Pure syntax; the value is not tracked through the call.
    fn refs_from_args(&mut self, call: Node) {
        // Axum's whole routing surface is shape B:
        // `Router::new().route("/users", get(list_users))`. The handler
        // sits inside `get(...)`, which carries no path of its own, so
        // the context/route slots inherit from the enclosing `.route`
        // call — without that the entry node is an anonymous `get`.
        let context = call
            .child_by_field_name("function")
            .and_then(|n| n.utf8_text(self.source).ok())
            .unwrap_or_default()
            .to_string();
        let route = super::registrar::route_of(call, self.source);
        // `.route(paths::USERS, get(users))`: the path is a constant.
        let constant = (route.is_empty()
            && cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
                .contains(&super::registrar::last_segment(&context)))
        .then(|| super::registrar::enclosing_route_constant(call, self.source, &context))
        .flatten();
        let routed = !route.is_empty() || constant.is_some();
        self.facts.view_refs.extend(constant);
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        for arg in args.named_children(&mut cursor) {
            // A call written as the handler (`get(make_handler(state))`)
            // may build it: recorded for the framework pass, which
            // enters the callee only when it returns a closure
            // (`cgg_resolve::factories`). Kept only under a registrar
            // verb, once extraction is done.
            if arg.kind() == "call_expression"
                && routed
                && let Some(callee) = arg.child_by_field_name("function")
                && matches!(
                    callee.kind(),
                    "identifier" | "scoped_identifier" | "field_expression"
                )
            {
                let name = super::registrar::last_segment(self.text(callee)).to_string();
                if name.starts_with(|c: char| c.is_lowercase() || c == '_') {
                    self.facts.handler_factories.push(cgg_core::HandlerFactory {
                        record: RefRecord {
                            name,
                            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                            site_line: (arg.start_position().row as u32) + 1,
                            site_byte: arg.start_byte() as u32,
                            context: context.clone(),
                            route: route.clone(),
                            name_arg: super::registrar::name_arg_of(call, self.source),
                            ..Default::default()
                        },
                        end_byte: arg.end_byte() as u32,
                    });
                }
            }
            // Only a bare `identifier` / `scoped_identifier` standing
            // alone is a function-as-value reference; calls, literals,
            // closures, field accesses etc. are not.
            let ident = match arg.kind() {
                "identifier" | "scoped_identifier" => self.text(arg),
                // `&handler` — a reference to the function item.
                "reference_expression" => match arg.named_child(0) {
                    Some(inner)
                        if matches!(inner.kind(), "identifier" | "scoped_identifier") =>
                    {
                        self.text(inner)
                    }
                    _ => continue,
                },
                _ => continue,
            };
            if ident.is_empty() || matches!(ident, "Ok" | "Err" | "Some" | "None") {
                continue;
            }
            // The simple name is the last path segment; the resolver
            // matches it against callable definitions by name.
            // The path before it tells apart the ones that share the name.
            let (module, simple) = match ident.rsplit_once("::") {
                // `<T as Trait>::m` names no module, `Frame::<u8>::m` the type.
                Some((m, s)) => (
                    Some(m.split("::<").next().unwrap_or(m).trim())
                        .filter(|m| !m.starts_with('<'))
                        .map(str::to_string),
                    s.trim().to_string(),
                ),
                None => (None, ident.to_string()),
            };
            // Carry the registration context on the record itself
            // rather than emitting a second, richer copy: the two would
            // share a (name, site_byte) and whichever arrived first
            // would win, which on axum was the context-less one — every
            // real route lost its path.
            self.facts.references.push(RefRecord {
                property_read: false,
                arg_labels: Vec::new(),
                arg_type: None,
                from_macro_arg: false,
                path_receiver: false,
                dot_call: false,
                arrow: false,
                macro_call: false,
                invocant: false,
                implicit_receiver: false,
                loose_self: false,
                not_def: None,
                arity: None,
                value_ref: false,
                constructs: false,
                paren_less: false,
                typed_receiver: false,
                weak_receiver_type: false,
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: (arg.start_position().row as u32) + 1,
                site_byte: arg.start_byte() as u32,
                context: context.clone(),
                route: route.clone(),
                kwargs: Vec::new(),
                retyped_receiver: false,
                receiver_module: module,
                name_arg: super::registrar::name_arg_of(call, self.source),
                slot: String::new(),
                kotlin: None,
            });
        }
    }
}

/// Post-pass: for each inherent/trait method, push one LocalType per
/// known struct-field receiver, scoped to that method's body start.
/// Pure data plumbing — the type propagator does the lookup work.
fn emit_self_field_local_types(
    facts: &mut FileFacts,
    struct_fields: &std::collections::HashMap<String, Vec<(String, String)>>,
) {
    use cgg_core::LocalType;

    // Snapshot the defs we care about; iterating refs while mutating
    // facts.local_types is fine because the two collections are disjoint.
    let methods: Vec<(u32, String, String)> = facts
        .definitions
        .iter()
        .filter(|d| {
            // `async fn` in an impl is classified `AsyncFunction` (async
            // replaces the scope-derived variant), which left every async
            // method — all of `#[async_trait]` — with no self-field facts.
            // A free async fn's qualified name ends in a module, which
            // never matches a struct below.
            matches!(
                d.variant,
                cgg_core::DefVariant::InherentMethod
                    | cgg_core::DefVariant::TraitMethod
                    | cgg_core::DefVariant::AsyncFunction
            )
        })
        .map(|d| {
            (
                d.start_byte,
                d.qualified_name.clone(),
                d.impl_generics.clone(),
            )
        })
        .collect();

    for (start_byte, qn, impl_generics) in methods {
        let Some(owner) = self_type_from_qualified_name(&qn) else {
            continue;
        };
        let Some(fields) = struct_fields.get(&owner) else {
            continue;
        };
        for (fname, ftype) in fields {
            let type_name = match ftype.strip_prefix(STRUCT_PARAM_MARK) {
                None => ftype.clone(),
                Some(i) => {
                    let Some(ty) = i
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| impl_type_argument(&qn, &impl_generics, i))
                    else {
                        continue;
                    };
                    ty
                }
            };
            facts.local_types.push(LocalType {
                var_name: format!("self.{fname}"),
                type_name,
                scope_byte: start_byte,
                type_module: String::new(),
            });
        }
    }
}

/// [`Walker::record_struct_fields`]' stand-in for a field typed by the
/// struct's own unbounded type parameter, followed by its position.
const STRUCT_PARAM_MARK: &str = "\u{1}param:";

/// Split a generic argument or parameter list on its top-level commas.
fn split_type_args(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let bytes = src.as_bytes();
    for (i, c) in src.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if i > 0 && bytes[i - 1] == b'-' => {}
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(src[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = src[start..].trim();
    if !last.is_empty() {
        parts.push(last);
    }
    parts
}

/// The type a method's `impl` block gives its type's `index`-th generic
/// parameter: the argument written there (`impl<B: Backend> S<B>` writes
/// `B`), read as the block parameter's one real bound (`Backend`), or as
/// the argument itself when it is a plain type name (`impl S<Postgres>`).
/// `None` for anything else: an unbounded or multiply bounded parameter,
/// a lifetime, a composite type.
fn impl_type_argument(qn: &str, impl_generics: &str, index: usize) -> Option<String> {
    // The impl's type as written: the segment before the method's, or the
    // `Type` of a `<Type as Trait>` wrapper.
    let mut segs: Vec<&str> = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let b = qn.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' => depth -= 1,
            b':' if depth == 0 && b.get(i + 1) == Some(&b':') => {
                segs.push(&qn[start..i]);
                start = i + 2;
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    segs.push(&qn[start..]);
    let owner = *segs.get(segs.len().checked_sub(2)?)?;
    let owner = match owner
        .strip_prefix('<')
        .and_then(|o| o.find(" as ").map(|p| &o[..p]))
    {
        Some(ty) => ty.trim(),
        None => owner.trim(),
    };
    let open = owner.find('<')?;
    let args = owner[open + 1..].strip_suffix('>')?;
    let arg = split_type_args(args).get(index).copied()?.trim();
    if arg.is_empty() || arg.starts_with('\'') {
        return None;
    }
    let mut bound: Option<Option<String>> = None;
    for (p, bnd) in rust_generic_bounds(impl_generics) {
        if p == arg {
            bound = Some(match (bound.flatten(), bnd) {
                (Some(a), Some(c)) if a != c => None,
                (a, c) => a.or(c),
            });
        }
    }
    match bound {
        Some(b) => b,
        // A plain type name the block fills the parameter with.
        None => {
            let plain = arg
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == ':');
            let last = arg.rsplit("::").next().unwrap_or(arg);
            (plain && last.starts_with(char::is_uppercase) && last.len() > 1)
                .then(|| last.to_string())
        }
    }
}

/// `V: VectorIndex + Send, T, 'a, const N: usize` -> each type parameter
/// with its one non-marker trait bound (`None` when it has zero or
/// several). Bounds are reduced to the bare trait name.
pub fn rust_generic_bounds(src: &str) -> Vec<(String, Option<String>)> {
    const MARKERS: &[&str] = &[
        "Send",
        "Sync",
        "Sized",
        "?Sized",
        "Unpin",
        "Clone",
        "Copy",
        "Debug",
        "Default",
        "Eq",
        "PartialEq",
        "Ord",
        "PartialOrd",
        "Hash",
        "Display",
    ];
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let bytes = src.as_bytes();
    for (i, c) in src.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            // The arrow of `F: Fn(u32) -> u32` closes nothing.
            '>' if i > 0 && bytes[i - 1] == b'-' => {}
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&src[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&src[start..]);
    let mut out = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() || part.starts_with('\'') || part.starts_with("const ") {
            continue;
        }
        let (name, bounds) = part.split_once(':').unwrap_or((part, ""));
        let name = name.trim();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let real: Vec<&str> = bounds
            .split('+')
            .map(|b| b.trim())
            .filter(|b| !b.is_empty() && !b.starts_with('\''))
            .map(|b| b.split(['<', '(']).next().unwrap_or(b).trim())
            .map(|b| b.rsplit("::").next().unwrap_or(b))
            .filter(|b| !MARKERS.contains(b))
            .collect();
        let bound = (real.len() == 1).then(|| real[0].to_string());
        out.push((name.to_string(), bound));
    }
    out
}

/// Pull the bare owner type out of a Rust qualified name. Handles both
/// inherent (`crate::mod::Type::method`) and trait-impl
/// (`crate::mod::<Type as Trait>::method`) forms.
fn self_type_from_qualified_name(qn: &str) -> Option<String> {
    // Trait impl: the wrapper opens a segment (`m::<Type<'a> as a::Trait>::f`)
    // and may contain `::` of its own, so it is located by its ` as `
    // rather than by splitting on `::`.
    if let Some(as_pos) = qn.find(" as ") {
        let open = qn[..as_pos]
            .rfind("::<")
            .map(|i| i + 3)
            .or_else(|| qn.starts_with('<').then_some(1))?;
        let ty = &qn[open..as_pos];
        let bare = ty.split('<').next()?.trim();
        return Some(bare.rsplit("::").next().unwrap_or(bare).to_string());
    }
    let segs: Vec<&str> = qn.split("::").collect();
    if segs.len() < 2 {
        return None;
    }
    // Strip generic parameters: `Type<V>` -> `Type`.
    Some(segs[segs.len() - 2].split('<').next()?.to_string())
}

/// Lightweight Rust type simplifier: strips references / lifetimes /
/// up to three nested pointer/lock wrappers so the cross-file resolver sees a
/// bare nominal name. Anything ambiguous is returned unchanged — the
/// resolver will then just fail the lookup (no harm done).
fn simplify_rust_type(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // Drop leading reference + mutability + lifetime.
    s = s.trim_start_matches('&').trim_start().to_string();
    if let Some(rest) = s.strip_prefix("mut ") {
        s = rest.trim_start().to_string();
    }
    if s.starts_with('\'') {
        // `'a Foo` — drop the lifetime token.
        if let Some(space) = s.find(' ') {
            s = s[space + 1..].trim_start().to_string();
        }
    }
    // Unwrap one level of a common single-arg wrapper — only those whose
    // contents a direct method call reaches (`Deref`, or a lock guard).
    // `Option<T>`/`Vec<T>` are deliberately absent: `self.opt.m()` is never
    // `T::m` — it is the container's own method or an extension trait
    // implemented FOR the container (`impl Helper for Option<&User>`),
    // which the owner index finds under `Option`.
    // Nested (`Arc<Mutex<Store>>`) up to three deep, each level's path
    // prefix ignored (`std::sync::Arc<…>`, `tokio::sync::Mutex<…>`).
    for _ in 0..3 {
        let Some(open) = s.find('<') else { break };
        let head = &s[..open];
        let head = head.rsplit("::").next().unwrap_or(head);
        if !cgg_core::rust_types::FIELD_WRAPPERS.contains(&head) {
            break;
        }
        let Some(end) = matching_angle(&s[open + 1..]) else {
            break;
        };
        s = s[open + 1..open + 1 + end].trim().to_string();
        // Strip `dyn ` so `Arc<dyn Trait>` becomes `Trait`.
        if let Some(rest) = s.strip_prefix("dyn ") {
            s = rest.trim_start().to_string();
        }
    }
    if let Some(rest) = s.strip_prefix("dyn ") {
        s = rest.trim_start().to_string();
    }
    // `dyn Store + Send + Sync` -> `Store`.
    if let Some(idx) = s.find(" +") {
        s.truncate(idx);
    }
    // `State<AppState>`-style wrappers keep their one argument: the
    // resolver tries it when the wrapper itself has no such method.
    if cgg_core::rust_types::deref_wrapper_split(&s).is_some() {
        return s.trim().to_string();
    }
    // Drop a trailing generic suffix on the bare type so
    // `HashMap<K, V>` matches the unparameterised callable owner name.
    if let Some(idx) = s.find('<') {
        s.truncate(idx);
    }
    s.trim().to_string()
}

/// `Option<T>` (`std::option::Option<T>`, `core::option::Option<T>`) as
/// written for a field: the `T`, else `None`.
fn option_payload(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let open = s.find('<')?;
    let head = s[..open].trim();
    if !matches!(
        head,
        "Option"
            | "std::option::Option"
            | "core::option::Option"
            | "::std::option::Option"
    ) {
        return None;
    }
    let end = matching_angle(&s[open + 1..])?;
    if open + 1 + end + 1 != s.len() {
        return None;
    }
    let inner = s[open + 1..open + 1 + end].trim();
    (!inner.is_empty()).then_some(inner)
}

/// Given a string like `T, U>` (positioned just after the opening `<`),
/// return the byte index of the matching `>`. Balances nesting.
fn matching_angle(s: &str) -> Option<usize> {
    let mut depth: i32 = 1;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Reconstruct a `::`-joined path ending at `kids[idx]` (an `identifier`,
/// or a `crate`/`self`/`super`/`Self` keyword token) by walking the flat
/// token-tree siblings backwards while the token immediately before is
/// `::` and the one before THAT is itself a path segment. Used by
/// `refs_from_token_tree` for both `A :: B :: f (` and `A :: B . f (` —
/// in a token tree these are the same shape up to what follows the last
/// segment, since tree-sitter never folds a multi-segment path into one
/// `scoped_identifier` node here (see that function's comment).
fn path_back_from(kids: &[Node], idx: usize, source: &[u8]) -> String {
    let text_of = |n: Node| n.utf8_text(source).unwrap_or("");
    let mut segs: Vec<&str> = vec![text_of(kids[idx])];
    let mut j = idx;
    while j >= 2 && kids[j - 1].kind() == "::" {
        let seg = kids[j - 2];
        if matches!(
            seg.kind(),
            "identifier" | "crate" | "self" | "super" | "Self"
        ) {
            segs.push(text_of(seg));
            j -= 2;
        } else {
            break;
        }
    }
    segs.reverse();
    segs.join("::")
}

/// Like [`path_back_from`], but also walks back over `.` field steps:
/// `self . inner . field` -> `self.inner.field`, while a `::` step still
/// joins with `::` (`TrustKind::Network`).
fn dotted_path_back_from(kids: &[Node], idx: usize, source: &[u8]) -> String {
    let text_of = |n: Node| n.utf8_text(source).unwrap_or("");
    let mut out = text_of(kids[idx]).to_string();
    let mut j = idx;
    while j >= 2 {
        let sep = kids[j - 1].kind();
        let seg = kids[j - 2];
        if !matches!(sep, "." | "::")
            || !matches!(
                seg.kind(),
                "identifier" | "crate" | "self" | "super" | "Self"
            )
        {
            break;
        }
        out = format!("{}{sep}{out}", text_of(seg));
        j -= 2;
    }
    out
}

/// Macros whose expansion produces no user-callable target and which
/// therefore add only noise to a call graph. Names are matched after
/// stripping any leading path — both `format!` and `std::format!` map
/// to the bare `format` here.
///
/// Categories:
///   - core formatting: format, print*, eprint*, write*
///   - core panics/asserts: panic, assert, assert_eq, assert_ne, todo,
///     unimplemented, unreachable, debug_assert*, matches
///   - construction: vec
///   - tracing/log: trace, debug, info, warn, error, log, span
///   - anyhow / thiserror: anyhow, bail, ensure
///   - serde_json: json
///   - dbg
fn is_rust_noise_macro(name: &str) -> bool {
    let bare = name.rsplit("::").next().unwrap_or(name);
    matches!(
        bare,
        "format"
            | "print"
            | "println"
            | "eprint"
            | "eprintln"
            | "write"
            | "writeln"
            | "panic"
            | "assert"
            | "assert_eq"
            | "assert_ne"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_ne"
            | "todo"
            | "unimplemented"
            | "unreachable"
            | "matches"
            | "vec"
            | "trace"
            | "debug"
            | "info"
            | "warn"
            | "error"
            | "log"
            | "span"
            | "anyhow"
            | "bail"
            | "ensure"
            | "json"
            | "dbg"
    )
}

fn qualified_name(scope: &[ScopeSegment], simple: &str) -> String {
    let mut parts: Vec<&str> = scope.iter().map(|s| s.display()).collect();
    parts.push(simple);
    parts.join("::")
}

fn line_range(node: Node) -> (u32, u32) {
    let start = (node.start_position().row as u32) + 1;
    let end = (node.end_position().row as u32) + 1;
    (start, end)
}

/// `W::new(x)` / `W::from(x)` / `W::clone(&x)` all hand back the SAME value
/// `x` wraps, forwarded through `Deref` for every method call — so typing a
/// `let` binding as `W` rather than as whatever `x` is hides `x`'s own
/// methods from resolution. Deliberately excludes `Vec`/`Option`/`HashMap`/
/// `String`: an earlier change that unwrapped those broke push/iter/clone
/// classification, because those constructors do NOT forward through Deref
/// to a single wrapped value the way this list does.
/// Types a method call on another type reaches, as `ClassDecl`s the
/// resolver's base chain (`resolve_via_bases`) already follows:
///
/// * `impl Deref for Io { type Target = IoRef; }` — `io.encode()` is
///   `IoRef::encode` when `Io` has none of its own;
/// * `type RealCollector = Collector<RealSource>;` — a module-level alias
///   names the aliased type.
///
/// A `Deref` target that is the impl's own type parameter is skipped: it
/// names no type.
fn rust_type_links(root: Node, source: &[u8]) -> Vec<cgg_core::ClassDecl> {
    let text = |n: Node| n.utf8_text(source).unwrap_or("").to_string();
    let bare = |t: &str| -> String {
        let t = t.trim().trim_start_matches('&').trim();
        let t = t.split('<').next().unwrap_or(t).trim();
        t.rsplit("::").next().unwrap_or(t).to_string()
    };
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "impl_item" => {
                // `impl Hooks for Board {}`: the trait's default methods, which
                // no definition of the block's says the type has.
                if let (Some(tr), Some(ty), Some(body)) = (
                    n.child_by_field_name("trait"),
                    n.child_by_field_name("type"),
                    n.child_by_field_name("body"),
                ) && !body
                    .named_children(&mut body.walk())
                    .any(|i| i.kind() == "function_item")
                {
                    let (tr, ty) = (bare(&text(tr)), bare(&text(ty)));
                    if tr != "Deref" && ty.len() > 1 {
                        out.push(cgg_core::ClassDecl {
                            class_qn: ty,
                            base_types: vec![tr],
                            line: n.start_position().row as u32 + 1,
                        });
                    }
                }
                let is_deref = n
                    .child_by_field_name("trait")
                    .is_some_and(|t| bare(&text(t)) == "Deref");
                if let (true, Some(ty), Some(body)) = (
                    is_deref,
                    n.child_by_field_name("type"),
                    n.child_by_field_name("body"),
                ) {
                    let params: Vec<String> = n
                        .child_by_field_name("type_parameters")
                        .map(text)
                        .unwrap_or_default()
                        .split([',', '<', '>', ':', ' '])
                        .map(str::to_string)
                        .collect();
                    for item in body.named_children(&mut body.walk()) {
                        if item.kind() == "type_item"
                            && item
                                .child_by_field_name("name")
                                .is_some_and(|nm| text(nm) == "Target")
                            && let Some(target) = item.child_by_field_name("type")
                        {
                            let target = bare(&text(target));
                            // `Target = T` (the impl's parameter): the type
                            // derefs to its argument, which the resolver
                            // reads from the receiver's `Cfg<WebAppConfig>`.
                            let base = if params.contains(&target) {
                                "#deref-arg".to_string()
                            } else {
                                target
                            };
                            if base.starts_with(|c: char| c.is_uppercase() || c == '#') {
                                out.push(cgg_core::ClassDecl {
                                    class_qn: bare(&text(ty)),
                                    base_types: vec![base],
                                    line: n.start_position().row as u32 + 1,
                                });
                            }
                        }
                    }
                }
                continue;
            }
            "type_item" => {
                if let (Some(name), Some(target)) =
                    (n.child_by_field_name("name"), n.child_by_field_name("type"))
                {
                    let target = bare(&text(target));
                    if target.starts_with(char::is_uppercase) {
                        out.push(cgg_core::ClassDecl {
                            class_qn: text(name),
                            base_types: vec![target],
                            line: n.start_position().row as u32 + 1,
                        });
                    }
                }
                continue;
            }
            // Trait bodies hold associated types, not aliases.
            "trait_item" => continue,
            _ => {}
        }
        stack.extend(n.children(&mut n.walk()));
    }
    out
}

/// Whether the source mentions `macro_rules!` at all.
fn mentions_macro_rules(source: &[u8]) -> bool {
    source.windows(12).any(|w| w == b"macro_rules!")
}

/// Every `macro_rules!` in the file the expander can handle, by name.
pub(super) fn collect_macro_defs(
    root: Node,
    source: &[u8],
) -> std::collections::HashMap<String, super::rust_macro::MacroDef> {
    let mut out = std::collections::HashMap::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "macro_definition" {
            let name = n
                .child_by_field_name("name")
                .and_then(|c| c.utf8_text(source).ok());
            let text = n.utf8_text(source).unwrap_or("");
            if let Some(name) = name
                && let Some(idx) = text.find(['{', '(', '['])
                && let Some(def) = super::rust_macro::parse_macro_rules(&text[idx..])
            {
                out.insert(name.to_string(), def);
            }
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    out
}

/// Source text with its line breaks and the indentation after them
/// removed: `self\n        .vec_index` -> `self.vec_index`. Single-line
/// text is returned unchanged.
fn join_lines(text: &str) -> String {
    if !text.contains('\n') {
        return text.to_string();
    }
    text.lines().map(str::trim).collect()
}

/// `a::b::Type::new` -> (`a::b::Type`, `Type`, `new`): the constructed
/// type's path, its last segment, and the associated fn. `None` unless
/// that last segment looks like a type (uppercase, no generics).
/// Turbofish segments are dropped first (`Vec::<u8>::new` -> `Vec`). A
/// method chain is read at its head only — `Client::builder().url(Url::
/// parse(..)).build` is typed by `Client::builder`, never by a path inside
/// a later argument.
fn ctor_type_of(text: &str) -> Option<(String, String, String)> {
    let mut plain = String::with_capacity(text.len());
    let mut depth = 0u32;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if depth == 0 && rest.starts_with("::<") {
            depth = 1;
            rest = &rest[3..];
            continue;
        }
        match c {
            '<' if depth > 0 => depth += 1,
            '>' if depth > 0 => depth -= 1,
            '(' | '.' | '{' if depth == 0 => break,
            _ if depth == 0 && c.is_whitespace() => break,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
    let pos = plain.rfind("::")?;
    let (type_part, assoc_fn) = (&plain[..pos], &plain[pos + 2..]);
    let last = type_part.rsplit("::").next().unwrap_or(type_part);
    (last.starts_with(char::is_uppercase) && !type_part.contains('<')).then(|| {
        (
            type_part.to_string(),
            last.to_string(),
            assoc_fn.to_string(),
        )
    })
}

/// Appended to a variable or `self.<field>` name for the type its lock
/// guard dereferences to (`x.lock()` -> `x#guard`). Never valid Rust, so
/// it cannot collide with a real local.
pub(crate) const GUARD_SUFFIX: &str = "#guard";

/// Whether a `macro_invocation` sits where items go: at file or module
/// level, or in an `impl`/`trait` body — outside any function.
fn is_item_position(node: Node) -> bool {
    let at_item = |n: Node| matches!(n.kind(), "source_file" | "declaration_list");
    node.parent().is_some_and(|parent| {
        at_item(parent)
            || (parent.kind() == "expression_statement"
                && parent.parent().is_some_and(at_item))
    })
}

fn is_lock_wrapper(name: &str) -> bool {
    cgg_core::rust_types::LOCK_WRAPPERS.contains(&name)
}

fn is_deref_transparent_wrapper(name: &str) -> bool {
    cgg_core::rust_types::DEREF_TRANSPARENT_WRAPPERS.contains(&name)
}

/// The byte range of the nearest enclosing function/closure body around
/// `node`, if any. Used to bound a same-name local-type lookup to the
/// function it was actually declared in.
fn enclosing_fn_range(node: Node) -> Option<(usize, usize)> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if matches!(
            n.kind(),
            "function_item" | "function_signature_item" | "closure_expression"
        ) {
            return Some((n.start_byte(), n.end_byte()));
        }
        cur = n.parent();
    }
    None
}

/// Whether an attribute compiles its item only for tests: `#[cfg(test)]`,
/// or an `all(…)` whose direct arguments include `test`. `any(test, …)`
/// and `not(test)` are compiled outside tests too, so they do not count.
fn is_cfg_test_attr(attr: &str) -> bool {
    let compact: String = attr.chars().filter(|c| !c.is_whitespace()).collect();
    let inner = compact
        .strip_prefix("#![")
        .or_else(|| compact.strip_prefix("#["))
        .and_then(|x| x.strip_suffix(']'))
        .unwrap_or(&compact);
    let Some(pred) = inner.strip_prefix("cfg(").and_then(|x| x.strip_suffix(')')) else {
        return false;
    };
    if pred == "test" {
        return true;
    }
    let Some(args) = pred.strip_prefix("all(").and_then(|x| x.strip_suffix(')')) else {
        return false;
    };
    // Split on top-level commas only, so `all(feature = "a,test", …)` and
    // nested `not(test)` are never read as a bare `test`.
    let (mut depth, mut start, mut in_str) = (0i32, 0usize, false);
    let bytes = args.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'"' => in_str = !in_str,
            b'(' if !in_str => depth += 1,
            b')' if !in_str => depth -= 1,
            b',' if !in_str && depth == 0 => {
                if &args[start..i] == "test" {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    &args[start..] == "test"
}

/// Whether a `mod`/`impl`/`trait` is test-only: an outer `#[cfg(test)]`,
/// or an inner `#![cfg(test)]` at the head of its body.
fn is_cfg_test_container(node: Node, source: &[u8]) -> bool {
    if collect_attributes(node, source)
        .iter()
        .any(|a| is_cfg_test_attr(a))
    {
        return true;
    }
    let Some(body) = node.child_by_field_name("body") else {
        return false;
    };
    let mut c = body.walk();
    body.named_children(&mut c)
        .take_while(|ch| {
            matches!(
                ch.kind(),
                "inner_attribute_item" | "line_comment" | "block_comment"
            )
        })
        .any(|ch| {
            ch.kind() == "inner_attribute_item"
                && is_cfg_test_attr(ch.utf8_text(source).unwrap_or(""))
        })
}

fn collect_attributes(node: Node, source: &[u8]) -> Vec<String> {
    collect_attributes_with_start(node, source).0
}

/// [`collect_attributes`], plus where the first outer `#[…]` starts
/// (`(line, byte)`): the declaration's start counting its attributes
/// (`DefRecord::decl_start`). Inner `#![…]` belong to the enclosing
/// item, and comments start nothing on their own.
fn collect_attributes_with_start(
    node: Node,
    source: &[u8],
) -> (Vec<String>, Option<(u32, u32)>) {
    // Attributes appear as preceding siblings of `function_item` in
    // `declaration_list`; they look like `#[attr]` or `#![attr]`.
    let mut out = Vec::new();
    let mut first: Option<(u32, u32)> = None;
    let mut sib = node.prev_sibling();
    while let Some(s) = sib {
        match s.kind() {
            "attribute_item"
            | "inner_attribute_item"
            | "line_comment"
            | "block_comment" => {
                if s.kind().contains("attribute") {
                    out.push(s.utf8_text(source).unwrap_or("").trim().to_string());
                }
                if s.kind() == "attribute_item" {
                    first =
                        Some((s.start_position().row as u32 + 1, s.start_byte() as u32));
                }
                sib = s.prev_sibling();
            }
            _ => break,
        }
    }
    out.reverse();
    (out, first)
}

/// Expand a `use_declaration` payload into `(path, alias)` pairs.
///
/// Handles:
///   * `a::b::c`                    -> [("a::b::c", "")]
///   * `a::b::c as d`               -> [("a::b::c", "d")]
///   * `a::b::{X, Y as Z}`          -> [("a::b::X", ""), ("a::b::Y", "Z")]
///   * `a::b::{X, self}`            -> [("a::b::X", ""), ("a::b", "")]
///   * `a::b::*` -> [("a::b::*", "")] — a marker; the cross-file
///     resolver treats `*` as a wildcard.
///
/// Nested groups (`a::{b::{X, Y}, Z}`) are flattened recursively.
fn expand_use_payload(payload: &str) -> Vec<(String, String)> {
    let payload = payload.trim();
    if payload.is_empty() {
        return Vec::new();
    }

    // Split at the `::{` that starts the first group, if any, at
    // depth 0.
    let bytes = payload.as_bytes();
    let mut depth: i32 = 0;
    let mut brace_start: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                if depth == 0 && brace_start.is_none() {
                    brace_start = Some(i);
                }
                depth += 1;
            }
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }

    if let Some(bs) = brace_start {
        // Strip the trailing `::` (if any) before the group.
        let head = payload[..bs].trim_end_matches(':').trim_end_matches(':');
        let head = head.trim_end_matches("::").trim();
        // Find the matching closing brace.
        let mut d = 0i32;
        let mut be: Option<usize> = None;
        for (j, b) in bytes[bs..].iter().enumerate() {
            match b {
                b'{' => d += 1,
                b'}' => {
                    d -= 1;
                    if d == 0 {
                        be = Some(bs + j);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(be) = be else {
            // Malformed; emit the raw payload.
            return vec![(payload.to_string(), String::new())];
        };
        let inner = &payload[bs + 1..be];

        // Split inner by top-level commas.
        let mut out = Vec::new();
        for item in split_top_level(inner) {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            // `self` means "the head module itself".
            if item == "self" {
                out.push((head.to_string(), String::new()));
                continue;
            }
            for (sub_path, sub_alias) in expand_use_payload(item) {
                let joined = if head.is_empty() {
                    sub_path
                } else {
                    format!("{head}::{sub_path}")
                };
                out.push((joined, sub_alias));
            }
        }
        return out;
    }

    // No group — handle `a::b::c as d` and `a::b::c`.
    if let Some(idx) = payload.rfind(" as ") {
        let path = payload[..idx].trim().to_string();
        let alias = payload[idx + 4..].trim().to_string();
        return vec![(path, alias)];
    }
    vec![(payload.to_string(), String::new())]
}

/// Split a string by top-level commas (respecting nested braces).
fn split_top_level(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for ch in input.chars() {
        match ch {
            '{' => {
                depth += 1;
                cur.push(ch);
            }
            '}' => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
}

/// Project Rust's visibility syntax onto the shared vocabulary.
///
/// `pub` escapes the crate; `pub(crate)` / `pub(super)` / `pub(in ...)`
/// do not; absent means private to the module.
fn rust_vis(token: &str) -> cgg_core::Vis {
    let t = token.trim();
    if t.is_empty() {
        cgg_core::Vis::Private
    } else if t == "pub" {
        cgg_core::Vis::Public
    } else if t.starts_with("pub") {
        cgg_core::Vis::Internal
    } else {
        cgg_core::Vis::Private
    }
}

/// Attributes that mark a Rust test case or benchmark.
fn rust_test_role(attrs: &[String]) -> Option<cgg_core::TestRole> {
    for a in attrs {
        let k = a.trim().trim_start_matches("#[").trim_end_matches(']');
        let k = k.split('(').next().unwrap_or(k).trim();
        // A test attribute macro is named `test` in its own crate
        // (`#[tokio::test]`, `#[ntex::test]`, `#[sqlx::test]`) or `*_test`
        // (`#[wasm_bindgen_test]`, `#[crate::rt_test]`): read the last
        // path segment, as the `cargo-test` framework rule does.
        let last = k.rsplit("::").next().unwrap_or(k);
        if last == "test" || (last.len() > "_test".len() && last.ends_with("_test")) {
            return Some(cgg_core::TestRole::Case);
        }
        if matches!(
            k,
            "test"
                | "tokio::test"
                | "async_std::test"
                | "bench"
                | "rstest"
                | "proptest"
                | "quickcheck"
                | "test_case"
        ) {
            return Some(cgg_core::TestRole::Case);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ImportRecord;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    // WS20 gap 15: everything compiled only for tests is test code.
    #[test]
    fn cfg_test_items_and_modules_are_test_support() {
        let f = extract(
            "fn prod() {}\n\
             #[cfg(test)]\nfn helper() {}\n\
             #[cfg(test)]\nmod tests {\n    fn inner() {}\n    mod deeper { fn deep() {} }\n}\n\
             #[cfg(all(test, feature = \"x\"))]\nmod gated { fn g() {} }\n\
             #[cfg(not(test))]\nfn not_test() {}\n\
             #[cfg(any(test, feature = \"x\"))]\nfn any_test() {}\n\
             mod after { fn back_in_prod() {} }\n",
        );
        let role = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted"))
                .test_role
        };
        for n in ["helper", "inner", "deep", "g"] {
            assert_eq!(role(n), Some(cgg_core::TestRole::Support), "{n}");
        }
        for n in ["prod", "not_test", "any_test", "back_in_prod"] {
            assert_eq!(role(n), None, "{n}");
        }
        let whole = extract("#![cfg(test)]\nfn h() {}\n");
        assert_eq!(
            whole.definitions[0].test_role,
            Some(cgg_core::TestRole::Support)
        );
    }

    // WS18: path-qualified and `*_test` test attributes are tests; a
    // `test`-named helper and `#[cfg(test)]` are not.
    #[test]
    fn test_attributes_are_read_by_their_last_segment() {
        let role = |a: &str| rust_test_role(&[a.to_string()]);
        assert_eq!(role("#[ntex::test]"), Some(cgg_core::TestRole::Case));
        assert_eq!(role("#[crate::rt_test]"), Some(cgg_core::TestRole::Case));
        assert_eq!(role("#[wasm_bindgen_test]"), Some(cgg_core::TestRole::Case));
        assert_eq!(role("#[googletest::test]"), Some(cgg_core::TestRole::Case));
        assert_eq!(role("#[cfg(test)]"), None);
        assert_eq!(role("#[_test]"), None);
        assert_eq!(rust_test_role(&[]), None);
    }

    #[test]
    fn an_attributed_impl_block_is_recorded_as_a_container() {
        let f = extract(
            "#[pymethods]\nimpl It { fn __next__(&mut self) {} }\nimpl Plain { fn f(&self) {} }",
        );
        assert_eq!(
            f.attributed_containers.len(),
            1,
            "{:?}",
            f.attributed_containers
        );
        assert_eq!(
            f.attributed_containers[0].attributes,
            vec!["#[pymethods]".to_string()]
        );
    }

    fn extract(src: &str) -> FileFacts {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        // Use an absolute path that lives outside any cargo workspace
        // so `crate_name_for` falls back to the literal `"crate"`
        // root — the legacy behavior the rest of the assertions
        // depend on. Task 6a's integration tests cover the real
        // crate-name path.
        RustPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.rs"),
            &tree,
            src.as_bytes(),
        )
    }

    // A block-local `use` types only its own lexical span; a module-wide
    // one types anywhere in the module; a fully qualified std path needs
    // no import at all. `Component` in `proj` is the module's own enum, so
    // no project import is involved: the local std import is the only
    // candidate and used to type the later functions.
    #[test]
    fn std_variant_typing_respects_the_imports_lexical_span() {
        let payloads = |src: &str| {
            extract(src)
                .local_types
                .into_iter()
                .filter(|lt| lt.type_name.contains("PrefixComponent"))
                .map(|lt| lt.var_name)
                .collect::<Vec<_>>()
        };
        let project = "mod proj {\n    pub enum Component { Prefix(Thing) }\n    pub struct Thing;\n\
                       impl Thing { pub fn kind(&self) {} }\n";
        let arm = "match c { Component::Prefix(p) => p.kind() }\n";

        // Negative: the local import in `a` does not reach the sibling `b`.
        let src = format!(
            "{project}    pub fn a() {{\n        use std::path::Component;\n        \
             let _c: Component;\n    }}\n    pub fn b(c: Component) {{ {arm}    }}\n}}\n"
        );
        assert!(payloads(&src).is_empty(), "leaked into the sibling");

        // Negative: a nested block's import does not outlive the block.
        let src = format!(
            "{project}    pub fn a(c: Component) {{\n        {{\n            \
             use std::path::Component;\n            let _c: Component;\n        }}\n        \
             {arm}    }}\n}}\n"
        );
        assert!(payloads(&src).is_empty(), "leaked past the block");

        // Positive inside the function and inside the nested block; the
        // scrutinee is the std type, so pattern and payload are std.
        let src =
            "pub fn a(c: std::path::Component) {\n    use std::path::Component;\n    \
                   match c { Component::Prefix(p) => p.as_os_str() }\n}\n"
                .to_string();
        assert_eq!(payloads(&src), ["p"]);
        let src = "pub fn a(c: std::path::Component) {\n    {\n        use std::path::Component;\n        \
                   match c { Component::Prefix(p) => p.as_os_str() }\n    }\n}\n"
            .to_string();
        assert_eq!(payloads(&src), ["p"], "nested block shadow");

        // Positive: a module-wide import reaches every function.
        let src = "use std::path::Component;\npub fn b(c: std::path::Component) {\n    \
                   match c { Component::Prefix(p) => p.as_os_str() }\n}\n";
        assert_eq!(payloads(src), ["p"]);
        // Positive: a qualified std path needs no import.
        let src = "pub fn b(c: std::path::Component) {\n    \
                   match c { std::path::Component::Prefix(p) => p.as_os_str() }\n}\n";
        assert_eq!(payloads(src), ["p"]);
        // Negative: no import and no qualifier, project enum in scope.
        let src = format!("{project}    pub fn b(c: Component) {{ {arm}    }}\n}}\n");
        assert!(payloads(&src).is_empty());
    }

    #[test]
    fn free_function() {
        let f = extract("fn foo() { bar(); }\nfn bar() {}\n");
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"crate::foo"), "got: {names:?}");
        assert!(names.contains(&"crate::bar"), "got: {names:?}");
        let ref_names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(ref_names.contains(&"bar"));
    }

    #[test]
    fn method_in_impl() {
        let src = r#"
struct T;
impl T {
    fn m(&self) { self.n(); }
    fn n(&self) {}
}
"#;
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.clone(), d.clone()))
            .collect();
        assert!(by.contains_key("crate::T::m"), "names: {by:?}");
        assert!(by.contains_key("crate::T::n"), "names: {by:?}");
        assert_eq!(
            by["crate::T::m"].variant,
            DefVariant::InherentMethod,
            "inherent-impl methods must be classified InherentMethod"
        );
        assert_eq!(by["crate::T::n"].variant, DefVariant::InherentMethod);
    }

    #[test]
    fn let_type_sees_through_deref_transparent_wrapper() {
        // Mirrors discord_safety_bot's src/main.rs:96 —
        // `let classifier = Arc::new(Classifier::from_env(assembled, grammar.to_string())?);`
        // then `classifier.model()` etc. Base (buggy) behaviour types
        // `classifier` as `Arc` — the OUTER constructor — so step 4's owner
        // lookup finds no `Arc::model` and the site is screened as stdlib.
        let src = r#"
struct Classifier;
impl Classifier {
    fn from_env(a: i32) -> Classifier { Classifier }
    fn model(&self) -> &str { "" }
}
fn boot() {
    let classifier = Arc::new(Classifier::from_env(1)?);
    let m = classifier.model();
}
"#;
        let f = extract(src);
        let got = f
            .local_types
            .iter()
            .find(|l| l.var_name == "classifier")
            .map(|l| l.type_name.as_str());
        assert_eq!(
            got,
            Some("Classifier"),
            "`classifier` must be typed as the DEREF target `Classifier`, not the \
             wrapper `Arc` — got local_types: {:?}",
            f.local_types
        );
    }

    #[test]
    fn let_type_clone_inherits_known_type() {
        // `Arc::clone(&x)` and `x.clone()` both hand back the same value as
        // `x`, so the new local should carry `x`'s already-known type.
        let src = r#"
struct Classifier;
impl Classifier {
    fn from_env(a: i32) -> Classifier { Classifier }
}
fn boot() {
    let classifier = Arc::new(Classifier::from_env(1)?);
    let c1 = Arc::clone(&classifier);
    let c2 = classifier.clone();
}
"#;
        let f = extract(src);
        let ty = |name: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == name)
                .map(|l| l.type_name.as_str())
        };
        assert_eq!(
            ty("c1"),
            Some("Classifier"),
            "local_types: {:?}",
            f.local_types
        );
        assert_eq!(
            ty("c2"),
            Some("Classifier"),
            "local_types: {:?}",
            f.local_types
        );
    }

    // F10: `Arc::new(a::B::new())` typed the local as `Arc` — a std
    // wrapper with no methods of interest — whenever the inner constructor
    // was path-qualified, and the call site that was duck-resolvable while
    // untyped became unresolvable. Nested wrappers are seen through; an
    // unreadable inner leaves the local untyped instead of `Arc`.
    #[test]
    fn let_type_sees_through_wrappers_or_stays_untyped() {
        let src = r#"
fn boot() {
    let s = Arc::new(nkb_rules::Scheduler::new(1));
    let st = Arc::new(Mutex::new(Store::new()));
    let o = Arc::new(make_thing());
    let c = Client::builder().url(Url::parse("x")).build();
    let v = Vec::<u8>::with_capacity(4);
    let h = http::HeaderMap::new();
}
"#;
        let f = extract(src);
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.as_str())
        };
        assert_eq!(ty("s"), Some("nkb_rules::Scheduler"), "{:?}", f.local_types);
        assert_eq!(ty("st"), Some("Store"), "{:?}", f.local_types);
        assert_eq!(ty("o"), None, "{:?}", f.local_types);
        assert_eq!(ty("c"), Some("Client"), "{:?}", f.local_types);
        assert_eq!(ty("v"), Some("Vec"), "{:?}", f.local_types);
        assert_eq!(ty("h"), Some("http::HeaderMap"), "{:?}", f.local_types);
    }

    // F1: async impl methods got no `self.<field>` facts at all, and a
    // field typed by the struct's own generic parameter named no owner.
    #[test]
    fn async_methods_get_self_field_types_and_generics_use_their_bound() {
        let src = r#"
struct Memory<V: VectorIndex + Send, W> where W: Clone + Store {
    vec_index: V,
    other: W,
    plain: Box<dyn Engine>,
    free: T,
}
impl<V: VectorIndex + Send, W> Memory<V, W> {
    async fn recall(&self) { self.vec_index.search(); }
}
"#;
        let f = extract(src);
        let mut got: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .filter(|l| l.var_name.starts_with("self."))
            .map(|l| (l.var_name.as_str(), l.type_name.as_str()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                ("self.free", "T"),
                ("self.other", "Store"),
                ("self.plain", "Engine"),
                ("self.vec_index", "VectorIndex"),
            ]
        );
    }

    // F4: receivers reach the resolver as text it can match — a struct
    // literal as its type path, parens/`?`/`.await` peeled, a receiver
    // split across lines joined — and lock-wrapped bindings record the
    // type their guard dereferences to.
    #[test]
    fn receiver_hints_are_normalized_and_guards_typed() {
        let src = r#"
struct H { st: Arc<RwLock<Store>>, plain: Index }
impl H {
    async fn go(&self) {
        admin_jobs::Runner { gate: 1 }
            .spawn();
        (self.plain).len_of();
        self.st.write().await.put();
        self
            .plain
            .search();
        let m = Arc::new(Mutex::new(Store::new()));
    }
}
"#;
        let f = extract(src);
        let hint = |name: &str| {
            f.references
                .iter()
                .find(|r| r.name == name)
                .map(|r| r.receiver_hint.as_str())
                .unwrap_or_else(|| panic!("no ref {name}: {:?}", f.references))
        };
        assert_eq!(hint("spawn"), "admin_jobs::Runner");
        assert_eq!(hint("len_of"), "self.plain");
        assert_eq!(hint("put"), "self.st.write()");
        assert_eq!(hint("search"), "self.plain");
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.as_str())
        };
        assert_eq!(ty("self.st#guard"), Some("Store"));
        assert_eq!(ty("self.plain#guard"), None);
        assert_eq!(ty("m#guard"), Some("Store"));
        assert_eq!(ty("m"), Some("Store"));
    }

    // F5/F13: names cgg cannot turn into edges are still recorded —
    // serde attribute strings (allowlisted keys only) and functions passed
    // as values inside macro call arguments.
    #[test]
    fn serde_attribute_strings_and_macro_arg_values_are_mentions() {
        let src = r#"
#[derive(Deserialize)]
struct Q {
    #[serde(default = "default_hops", rename = "not_a_fn")]
    hops: u32,
    #[serde(skip_serializing_if = "Vec::is_empty", with = "humantime_serde")]
    v: Vec<u32>,
    #[doc = "default = \"nope\""]
    w: u32,
}
fn f(x: Option<i64>, name: &str) {
    let s = format!("{} {}", name, x.map(iso_day).unwrap_or_default());
}
"#;
        let f = extract(src);
        let got: Vec<(&str, &str)> = f
            .name_mentions
            .iter()
            .map(|m| (m.name.as_str(), m.via.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("default_hops", "attr:default"),
                ("Vec::is_empty", "attr:skip_serializing_if"),
                ("humantime_serde::serialize", "attr:with"),
                ("humantime_serde::deserialize", "attr:with"),
                ("iso_day", "macro-arg"),
            ]
        );
    }

    // F9: an item-position invocation of a same-file `macro_rules!`
    // generates callables — tagged with the macro, each with its
    // own slice of the invocation's span so calls inside it are attributed
    // to it. An invocation inside a function body is not an item position.
    #[test]
    fn same_file_item_macros_are_expanded_into_synthetic_callables() {
        let src = r#"
macro_rules! new_id {
    ($name:ident, $prefix:literal) => {
        pub struct $name(pub String);
        impl $name {
            pub fn new() -> Self { Self(make($prefix)) }
            pub fn as_str(&self) -> &str { &self.0 }
        }
    };
}
new_id!(DocId, "doc");
fn body() { new_id!(Inner, "x"); }
"#;
        let f = extract(src);
        let generated: Vec<&cgg_core::DefRecord> = f
            .definitions
            .iter()
            .filter(|d| d.attributes.iter().any(|a| a == "macro:new_id"))
            .collect();
        let names: Vec<&str> = generated
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.iter().any(|n| n.ends_with("DocId::new")), "{names:?}");
        assert!(
            names.iter().any(|n| n.ends_with("DocId::as_str")),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n.contains("Inner")), "{names:?}");
        assert!(
            generated
                .iter()
                .all(|d| !d.attributes.iter().any(|a| a == "synthetic"))
        );
        let mut starts: Vec<u32> = generated.iter().map(|d| d.start_byte).collect();
        starts.sort();
        starts.dedup();
        assert_eq!(starts.len(), generated.len(), "spans must not collide");
        // `make(..)` inside `new` lands inside `new`'s slice.
        let new = generated.iter().find(|d| d.simple_name == "new").unwrap();
        let make = f
            .references
            .iter()
            .find(|r| r.name == "make")
            .expect("make ref");
        assert!(new.start_byte <= make.site_byte && make.site_byte < new.end_byte);
    }

    // F9c: a `.`-chain receiver inside a macro keeps its `self` prefix.
    #[test]
    fn macro_token_tree_dot_chain_keeps_self() {
        let f = extract("fn t(){ info!(q = self.signal.quiet_for_secs(), \"x\"); }");
        let r = f
            .references
            .iter()
            .find(|r| r.name == "quiet_for_secs")
            .unwrap_or_else(|| panic!("{:?}", f.references));
        assert_eq!(r.receiver_hint, "self.signal");
    }

    #[test]
    fn macro_token_tree_self_method_keeps_self() {
        let f = extract("fn t(){ json!({ \"url\": self.get_url(host) }); }");
        let r = f.references.iter().find(|r| r.name == "get_url").unwrap();
        assert_eq!(r.receiver_hint, "self");
    }

    #[test]
    fn lib_target_name_and_mod_declarations_are_in_scope() {
        assert_eq!(
            section_value(
                "[package]\nname = \"clash-verge\"\n[lib]\nname = \"app_lib\"\n",
                "lib",
                "name"
            ),
            Some("app_lib".to_string())
        );
        let f = extract("#[path = \"../x.rs\"] mod perf; fn main() { perf::run(); }");
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "self::perf" && i.alias == "perf"),
            "{:?}",
            f.imports
        );
    }

    #[test]
    fn cargo_dependency_renames_are_parsed() {
        let crate_toml = r#"
[package]
name = "server"
[dependencies]
common = { package = "nkb-common", path = "../common" }
serde = "1"
plain = { path = "../plain" }
shared = { workspace = true }
[dev-dependencies.fixtures]
package = "test-fixtures"
path = "../fx"
"#;
        let (renames, inherited) = parse_dependency_renames(crate_toml, false);
        assert_eq!(
            renames,
            [
                ("common".to_string(), "nkb_common".to_string()),
                ("fixtures".to_string(), "test_fixtures".to_string())
            ]
        );
        assert_eq!(inherited, ["shared"]);
        let ws = "[workspace]\n[workspace.dependencies]\nshared = { package = \"nkb-shared\", path = \"x\" }\n";
        let (ws_renames, _) = parse_dependency_renames(ws, true);
        assert_eq!(
            ws_renames,
            [("shared".to_string(), "nkb_shared".to_string())]
        );
    }

    /// Every dependency table a crate manifest can declare one in, by the
    /// package the code names: normal (platform-specific too, inline,
    /// dotted and table form), dev and build, renames read through
    /// `package` and a workspace-inherited entry through the workspace's.
    #[test]
    fn cargo_dependency_tables_are_read_by_kind() {
        let crate_toml = r#"
[package]
name = "server"
build = "tools/gen.rs"
[dependencies]
common = { package = "nkb-common", path = "../common" }
serde = "1"
"quoted-dep" = "1"
dotted.path = "../dotted"
shared = { workspace = true }
inherits.workspace = true
features-test = { version = "1", features = [
    "a",
] }
[target.'cfg(target_os = "linux")'.dependencies]
linux-only = { path = "../lx" }
[target.'cfg(unix)'.dependencies.unix-table]
path = "../ux"
[dev-dependencies.fixtures]
package = "test-fixtures"
path = "../fx"
[dev_dependencies]
old-dev = "1"
[build-dependencies]
codegen = { path = "../codegen" }
[[test]]
name = "it"
path = "checks/it.rs"
[workspace.dependencies]
not-mine = "1"
[patch.crates-io]
bigint-core = { path = "../vendor/bigint" }
[patch."https://example.com/git/curve.git".curve-impl]
path = "../vendor/curve"
[replace]
"old-dep:0.1.0" = { path = "../vendor/old" }
"#;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"server\"]\n[workspace.dependencies]\n\
             shared = { package = \"nkb-shared\", path = \"x\" }\ninherits = \"1\"\n\
             [patch.crates-io]\nroot-patched = { path = \"p\" }\n",
        )
        .unwrap();
        let dir = root.join("server");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), crate_toml).unwrap();
        let files = crate::TreeFiles::new(
            [root.join("Cargo.toml"), dir.join("Cargo.toml")],
            &[root.to_path_buf()],
        );
        let deps = cargo_manifest_deps(&dir.join("src/lib.rs"), Some(&files))
            .expect("manifest read");
        assert_eq!(
            deps.normal,
            [
                "dotted",
                "features_test",
                "inherits",
                "linux_only",
                "nkb_common",
                "nkb_shared",
                "quoted_dep",
                "serde",
                "unix_table"
            ]
        );
        assert_eq!(deps.dev, ["old_dev", "test_fixtures"]);
        assert_eq!(deps.build, ["codegen"]);
        assert_eq!(
            deps.patched,
            ["bigint_core", "curve_impl", "old_dep", "root_patched"]
        );
        assert_eq!(deps.target, cgg_core::ManifestTarget::Lib);
        let target = |rel: &str| {
            cargo_manifest_deps(&dir.join(rel), Some(&files))
                .unwrap()
                .target
        };
        use cgg_core::ManifestTarget::{Build, Dev, Lib};
        assert_eq!(target("tests/a.rs"), Dev);
        assert_eq!(target("benches/b.rs"), Dev);
        assert_eq!(target("examples/e/main.rs"), Dev);
        assert_eq!(target("checks/it.rs"), Dev, "a [[test]] path");
        assert_eq!(target("tools/gen.rs"), Build, "the [package] build path");
        assert_eq!(target("src/bin/x.rs"), Lib);
        // No crate manifest: nothing is known.
        let loose = tempfile::tempdir().unwrap();
        assert_eq!(
            cargo_manifest_deps(&loose.path().join("x.rs"), Some(&files)),
            None
        );
    }

    #[test]
    fn builder_chain_is_not_typed_as_the_builder() {
        let f = extract(
            "fn t(){ let a = FormatBuilder::new().build(); let b = FormatBuilder::new(); let c = Client::builder().url(u).build(); let d = FormatBuilder::new().build().unwrap(); let e = TarballBuilder::new().add(x); let h = Handler::builder(); }",
        );
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.as_str())
        };
        assert_eq!(ty("a"), None);
        assert_eq!(ty("b"), Some("FormatBuilder"));
        assert_eq!(ty("c"), Some("Client"));
        assert_eq!(ty("d"), None);
        assert_eq!(ty("e"), Some("TarballBuilder"));
        assert_eq!(ty("h"), None);
    }

    // Types a call reaches through: a `Deref` target (or the impl's own
    // argument), and a module-level type alias. A macro method call whose
    // receiver was lost is flagged so it is not read as a bare call.
    #[test]
    fn deref_targets_aliases_and_dot_calls() {
        let src = r#"
impl Deref for Io { type Target = IoRef; fn deref(&self) -> &IoRef { &self.0 } }
impl<T> Deref for Cfg<T> { type Target = T; fn deref(&self) -> &T { &self.0 } }
type Real = Collector<Source>;
trait Tr { type Assoc = Foo; }
fn t() { assert!(make().build(x)); }
"#;
        let f = extract(src);
        let links: Vec<(&str, &str)> = f
            .classes
            .iter()
            .map(|c| (c.class_qn.as_str(), c.base_types[0].as_str()))
            .collect();
        assert!(links.contains(&("Io", "IoRef")), "{links:?}");
        assert!(links.contains(&("Cfg", "#deref-arg")), "{links:?}");
        assert!(links.contains(&("Real", "Collector")), "{links:?}");
        assert_eq!(links.len(), 3, "{links:?}");
        let build = f.references.iter().find(|r| r.name == "build").unwrap();
        assert!(build.dot_call && build.receiver_hint.is_empty());
    }

    #[test]
    fn let_type_does_not_unwrap_collection_constructors() {
        // Vec/Option/HashMap/String are NOT deref-transparent wrappers over a
        // single inner value the way Arc/Rc/Box/... are — an earlier A/B
        // showed unwrapping them breaks push/iter/clone classification.
        // `Vec::new()` takes no inner-typed argument at all, so this is
        // mostly a guard against `is_deref_transparent_wrapper` growing to
        // include them by accident.
        let src = r#"
fn boot() {
    let v = Vec::new();
}
"#;
        let f = extract(src);
        let got = f
            .local_types
            .iter()
            .find(|l| l.var_name == "v")
            .map(|l| l.type_name.as_str());
        assert_eq!(got, Some("Vec"), "local_types: {:?}", f.local_types);
    }

    #[test]
    fn trait_impl_method() {
        let src = r#"
trait R { fn r(&self); }
struct S;
impl R for S { fn r(&self) {} }
"#;
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(
            names.iter().any(|n| n.contains("<S as R>::r")),
            "got: {names:?}"
        );
    }

    #[test]
    fn trait_items_inherit_visibility_rather_than_claiming_private() {
        let src = r#"
pub trait R { fn decl(&self); fn dflt(&self) {} }
pub(crate) trait Q { fn restricted(&self); }
trait P { fn hidden(&self); }
struct S;
impl R for S { fn decl(&self) {} }
impl S { fn inherent(&self) {} pub fn exported(&self) {} }
fn free() {}
"#;
        let f = extract(src);
        let vis_of = |simple: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == simple)
                .unwrap_or_else(|| panic!("no def named {simple}"))
                .vis
        };
        // A method of a `pub trait` is callable from outside the crate:
        // it is as public as its trait, which encloses it.
        assert_eq!(
            f.definitions
                .iter()
                .find(|d| d.qualified_name.ends_with("R::decl"))
                .map(|d| d.vis),
            Some(cgg_core::Vis::Public)
        );
        assert_eq!(vis_of("dflt"), cgg_core::Vis::Public);
        // A restricted or private trait claims nothing.
        assert_eq!(vis_of("restricted"), cgg_core::Vis::Unknown);
        assert_eq!(vis_of("hidden"), cgg_core::Vis::Unknown);
        // Same for the implementing side, where the trait may not even
        // be declared in this file.
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name.contains("<S as R>::decl")
                    && d.vis == cgg_core::Vis::Unknown)
        );
        // Items that own their visibility are unaffected.
        assert_eq!(vis_of("inherent"), cgg_core::Vis::Private);
        assert_eq!(vis_of("exported"), cgg_core::Vis::Public);
        assert_eq!(vis_of("free"), cgg_core::Vis::Private);
    }

    /// WS13: a `let` typed from a plain `Type::f(..)` path call records
    /// `f` for the resolver to check; a chain after it or a
    /// method-call form does not.
    #[test]
    fn path_call_locals_record_the_associated_function() {
        let src = r#"
fn run() {
    let a = Loader::load("x");
    let b = Arc::new(Store::open(p));
    let c = Loader::new().with(1);
    let d = Loader { x: 1 };
}
"#;
        let f = extract(src);
        let rec = |v: &str| {
            f.assoc_call_locals
                .iter()
                .find(|a| a.var_name == v)
                .map(|a| a.assoc_fn.as_str())
        };
        assert_eq!(rec("a"), Some("load"));
        assert_eq!(rec("b"), Some("open"));
        assert_eq!(rec("c"), None);
        assert_eq!(rec("d"), None);
        // Every record names a local type at the same scope.
        for a in &f.assoc_call_locals {
            assert!(
                f.local_types
                    .iter()
                    .any(|lt| lt.var_name == a.var_name && lt.scope_byte == a.scope_byte)
            );
        }
    }

    /// WS13: an annotated `let` and an unqualified struct literal type
    /// their local; a path-named literal (maybe an enum variant), `Self`,
    /// a primitive and a tuple do not.
    #[test]
    fn annotated_and_struct_literal_lets_are_typed() {
        let src = r#"
fn run() {
    let a: Response = b.into();
    let c: &mut Arc<Mutex<Store>> = d();
    let e: Data<Ctx> = f();
    let g = Opts { x: 1, ..Default::default() };
    let h = Wrap::<u8> { x: 1 };
    let i = m::Kind::V { x: 1 };
    let j: u32 = 3;
    let k: (A, B) = t();
}
"#;
        let f = extract(src);
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|lt| lt.var_name == v)
                .map(|lt| lt.type_name.as_str())
        };
        assert_eq!(ty("a"), Some("Response"));
        assert_eq!(ty("c"), Some("Store"));
        assert_eq!(ty("e"), Some("Data<Ctx>"));
        assert_eq!(ty("g"), Some("Opts"));
        assert_eq!(ty("i"), None);
        assert_eq!(ty("j"), None);
        assert_eq!(ty("k"), None);
        // Turbofish literal: typed by its bare name or not at all, never
        // by a type argument.
        assert!(ty("h").is_none_or(|t| t.starts_with("Wrap")));
    }

    /// WS13: a single argument whose syntax states its type is recorded;
    /// anything needing inference is not — except a variable, which is
    /// recorded by name (WS16) for type propagation to type.
    #[test]
    fn literal_argument_types_are_recorded() {
        let src = r#"
fn run(s: String) {
    Bytes::from("abc");
    Bytes::from(b"abc");
    Bytes::from('c');
    Bytes::from(7u8);
    Bytes::from(7);
    Bytes::from(format!("{}", 1));
    Bytes::from(s.to_string());
    Bytes::from(s);
    Bytes::from("a", "b");
}
"#;
        let f = extract(src);
        let tys: Vec<Option<&str>> = f
            .references
            .iter()
            .filter(|r| r.name == "from")
            .map(|r| r.arg_type.as_deref())
            .collect();
        assert_eq!(
            tys,
            vec![
                Some("&str"),
                Some("&[u8]"),
                Some("char"),
                Some("u8"),
                None,
                Some("String"),
                Some("String"),
                Some("=s"),
                None
            ]
        );
    }

    /// WS13: names an item-position macro invocation passes (a macro whose
    /// arms cgg cannot expand) are mentions; calls stay calls, and a
    /// macro invoked inside a function records no mention.
    #[test]
    fn item_position_macro_arguments_are_mentions() {
        let src = r#"
macro_rules! table { ( $( $n:ident : $f:expr ),+ ) => {}; }
fn has_source() {}
table! { one: has_source, two: helper(), Three: Upper }
fn body() { table! { x: local_only } }
"#;
        let f = extract(src);
        let mentioned: Vec<&str> = f
            .name_mentions
            .iter()
            .filter(|m| m.via == "macro-arg")
            .map(|m| m.name.as_str())
            .collect();
        assert!(mentioned.contains(&"has_source"), "{mentioned:?}");
        assert!(mentioned.contains(&"one"), "{mentioned:?}");
        assert!(!mentioned.contains(&"helper"), "{mentioned:?}");
        assert!(!mentioned.contains(&"Upper"), "{mentioned:?}");
        assert!(!mentioned.contains(&"local_only"), "{mentioned:?}");
    }

    /// WS13: a restricted re-export records the path, not its visibility.
    #[test]
    fn restricted_visibility_use_records_the_path() {
        let f = extract(
            "pub(crate) use extra::{Extra, Mode};\npub(in crate::a) use b::C as D;\n",
        );
        let paths: Vec<(&str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert!(paths.iter().any(|(p, _)| *p == "extra::Extra"), "{paths:?}");
        assert!(paths.iter().any(|(p, _)| *p == "extra::Mode"), "{paths:?}");
        assert!(
            paths.iter().any(|(p, a)| *p == "b::C" && *a == "D"),
            "{paths:?}"
        );
        assert!(
            paths.iter().all(|(p, _)| !p.contains("crate)")),
            "{paths:?}"
        );
    }

    #[test]
    fn mod_prefix() {
        let f = extract("mod a { mod b { fn c() {} } }");
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, vec!["crate::a::b::c"]);
    }

    #[test]
    fn integration_test_file_qualified_under_crate_tests_module() {
        // VERIFIED.md (h): `tests/<name>.rs` files used to map to a bare
        // `(crate_root, [])`, so `fn cgg()` in `crates/cgg/tests/rollup.rs`
        // collided (by qualified name) with any same-named item in the
        // library crate itself, producing false cross-file edges.
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join("Cargo.toml"),
            "[package]\nname = \"cgg\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let tests_dir = tmp.path().join("tests");
        std::fs::create_dir_all(&tests_dir).unwrap();
        let file = tests_dir.join("rollup.rs");
        std::fs::write(&file, b"").unwrap();

        let files = crate::TreeFiles::new(
            [tmp.path().join("Cargo.toml")],
            &[tmp.path().to_path_buf()],
        );
        let (crate_root, mods) = rust_module_path(&file, Some(&files));
        assert_eq!(crate_root, "cgg");
        assert_eq!(
            mods,
            vec!["tests".to_string(), "rollup".to_string()],
            "tests/<name>.rs must be qualified under <crate>::tests::<name>, not the bare crate root"
        );
    }

    #[test]
    fn integration_test_main_rs_under_subdir_qualified_by_dir_name() {
        // `tests/<dir>/main.rs` is its own compilation unit named after
        // `<dir>` (cargo convention), so it must be qualified as
        // `<crate>::tests::<dir>`, not `<crate>::tests::main`.
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join("Cargo.toml"),
            "[package]\nname = \"cgg\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let sub_dir = tmp.path().join("tests").join("harness");
        std::fs::create_dir_all(&sub_dir).unwrap();
        let file = sub_dir.join("main.rs");
        std::fs::write(&file, b"").unwrap();

        let files = crate::TreeFiles::new(
            [tmp.path().join("Cargo.toml")],
            &[tmp.path().to_path_buf()],
        );
        let (crate_root, mods) = rust_module_path(&file, Some(&files));
        assert_eq!(crate_root, "cgg");
        assert_eq!(mods, vec!["tests".to_string(), "harness".to_string()]);
    }

    #[test]
    fn named_closure_is_callable() {
        let src = "fn wrap() {\n    let inc = |x: i32| x + 1;\n    inc(1);\n}\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"crate::wrap"));
        assert!(names.iter().any(|n| n.ends_with("inc")), "got: {names:?}");
        let ref_names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(ref_names.contains(&"inc"));
    }

    #[test]
    fn call_expressions_captured() {
        let src = r#"
fn main() {
    std::println!("hi");
    helper();
    self.m();
    a::b::c();
}
fn helper() {}
"#;
        let f = extract(src);
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        // Expect at minimum: helper, m, c.
        assert!(names.contains(&"helper"), "got: {names:?}");
        assert!(names.contains(&"m"), "got: {names:?}");
        assert!(names.contains(&"c"), "got: {names:?}");
    }

    #[test]
    fn use_imports_captured() {
        let src = "use a::b::c;\nuse x::y as z;\nfn main() {}\n";
        let f = extract(src);
        let uses: Vec<&ImportRecord> = f
            .imports
            .iter()
            .filter(|i| i.kind == "use" || i.kind == "pub-use")
            .collect();
        assert_eq!(uses.len(), 2);
        assert_eq!(uses[0].kind, "use");
        assert_eq!(uses[0].path, "a::b::c");
        assert_eq!(uses[0].alias, "");
        assert_eq!(uses[1].path, "x::y");
        assert_eq!(uses[1].alias, "z");
    }

    #[test]
    fn use_block_imports_flatten() {
        let src = "use a::b::{X, Y as Z};\nfn main() {}\n";
        let f = extract(src);
        let pairs: Vec<(String, String)> = f
            .imports
            .iter()
            .map(|i| (i.path.clone(), i.alias.clone()))
            .collect();
        assert!(
            pairs.contains(&("a::b::X".into(), "".into())),
            "got: {pairs:?}"
        );
        assert!(
            pairs.contains(&("a::b::Y".into(), "Z".into())),
            "got: {pairs:?}"
        );
    }

    #[test]
    fn use_self_in_block() {
        let src = "use a::b::{self, X};\nfn main() {}\n";
        let f = extract(src);
        let paths: Vec<&str> = f.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"a::b"), "got: {paths:?}");
        assert!(paths.contains(&"a::b::X"), "got: {paths:?}");
    }

    #[test]
    fn pub_use_is_tagged() {
        let src = "pub use a::b::c;\nfn main() {}\n";
        let f = extract(src);
        let pub_uses: Vec<&ImportRecord> =
            f.imports.iter().filter(|i| i.kind == "pub-use").collect();
        assert_eq!(pub_uses.len(), 1);
        assert_eq!(pub_uses[0].path, "a::b::c");
    }

    #[test]
    fn nested_use_block_flatten() {
        let src = "use a::{b::{X, Y}, c::Z};\nfn main() {}\n";
        let f = extract(src);
        let paths: Vec<&str> = f.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"a::b::X"), "got: {paths:?}");
        assert!(paths.contains(&"a::b::Y"), "got: {paths:?}");
        assert!(paths.contains(&"a::c::Z"), "got: {paths:?}");
    }

    #[test]
    fn visibility_and_async_captured() {
        let src = "pub async fn f() {}\nasync fn g() {}\npub(crate) fn h() {}\n";
        let f = extract(src);
        let by_name: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.clone()))
            .collect();
        assert_eq!(by_name["f"].visibility, "pub");
        assert_eq!(by_name["f"].variant, DefVariant::AsyncFunction);
        assert_eq!(by_name["g"].variant, DefVariant::AsyncFunction);
        assert!(by_name["h"].visibility.starts_with("pub"));
    }

    #[test]
    fn tokio_spawn_extracts_async_block_as_disjoint_callable() {
        let src = "\
async fn outer() {
    tokio::spawn(async move {
        inner_called().await;
    });
}
async fn inner_called() {}
";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        // The async block becomes its own callable; line 2 is the
        // `tokio::spawn(async move {` line.
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("crate::outer::async_at_")),
            "expected an async_at_* callable under outer; got {names:?}"
        );
        // The synthetic spawn-edge RefRecord must point at the
        // synthesized closure name from inside `outer`.
        let async_simple = f
            .definitions
            .iter()
            .find(|d| d.simple_name.starts_with("async_at_"))
            .unwrap()
            .simple_name
            .clone();
        let ref_names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            ref_names.contains(&async_simple.as_str()),
            "expected a synthetic RefRecord referencing {async_simple}; got {ref_names:?}"
        );
        // Tag survives so callers can filter.
        let asyncs = f
            .definitions
            .iter()
            .filter(|d| d.simple_name.starts_with("async_at_"))
            .collect::<Vec<_>>();
        assert!(asyncs[0].attributes.contains(&"spawned".to_string()));
    }

    #[test]
    fn inline_callback_closure_not_extracted_as_disjoint() {
        // `.map(|x| x + 1)` is a tight callback — keep it inline so the
        // graph doesn't drown in single-expression closure noise.
        let src = "\
fn outer() {
    let v: Vec<i32> = vec![1, 2, 3].into_iter().map(|x| x + 1).collect();
}
";
        let f = extract(src);
        assert!(
            !f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("closure_at_")),
            "inline .map closure should NOT become a separate callable"
        );
    }

    #[test]
    fn thread_spawn_also_extracts_closure() {
        // `std::thread::spawn` should be detected by the
        // last-segment-is-`spawn` heuristic, same as tokio.
        let src = "\
fn outer() {
    std::thread::spawn(|| {
        worker();
    });
}
fn worker() {}
";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("crate::outer::closure_at_")),
            "expected std::thread::spawn closure to be extracted; got {names:?}"
        );
    }

    // c3 (VERIFIED.md §1b, §3.3): a call inside a macro's token tree loses
    // its receiver — `refs_from_token_tree` records only the last path
    // segment with `receiver_hint: String::new()`. `p.id()` inside
    // `assert_eq!` becomes a bare `id` reference and `A::new(2)` becomes a
    // bare `new`, so cross-file resolution fans out by simple name instead
    // of following the receiver, exactly like `node_ids.rs:177`'s
    // `assert_eq!(NodeIds::resolve(..))`.
    #[test]
    fn macro_token_tree_call_keeps_receiver() {
        let src = "fn t(){ assert_eq!(p.id(), 1); assert!(A::new(2).ok()); }";
        let f = extract(src);
        let id_ref = f
            .references
            .iter()
            .find(|r| r.name == "id")
            .unwrap_or_else(|| panic!("no reference named `id`; got {:?}", f.references));
        assert_eq!(
            id_ref.receiver_hint, "p",
            "p.id() inside assert_eq! must keep receiver `p`, got {:?}",
            f.references
        );
        let new_ref = f
            .references
            .iter()
            .find(|r| r.name == "new")
            .unwrap_or_else(|| {
                panic!("no reference named `new`; got {:?}", f.references)
            });
        assert_eq!(
            new_ref.receiver_hint, "A",
            "A::new(2) inside assert! must keep receiver `A`, got {:?}",
            f.references
        );
    }

    // Multi-segment scoped path inside a macro's token tree: tree-sitter
    // never produces a `scoped_identifier` node here (verified with a
    // probe dump — `A::new` lexes as flat `identifier "A"`, `"::"`,
    // `identifier "new"` siblings, not one typed node), so the fix must
    // walk the flat `identifier "::" identifier "::" ...` run backwards,
    // not just branch on `k.kind() == "scoped_identifier"`.
    #[test]
    fn macro_token_tree_call_keeps_multi_segment_receiver() {
        let src = "fn t(){ assert_eq!(NodeIds::resolve(1), crate::a::b::helper(2)); }";
        let f = extract(src);
        let resolve_ref = f
            .references
            .iter()
            .find(|r| r.name == "resolve")
            .unwrap_or_else(|| {
                panic!("no reference named `resolve`; got {:?}", f.references)
            });
        assert_eq!(
            resolve_ref.receiver_hint, "NodeIds",
            "got {:?}",
            f.references
        );
        let helper_ref = f
            .references
            .iter()
            .find(|r| r.name == "helper")
            .unwrap_or_else(|| {
                panic!("no reference named `helper`; got {:?}", f.references)
            });
        assert_eq!(
            helper_ref.receiver_hint, "crate::a::b",
            "got {:?}",
            f.references
        );
    }

    // Amendment: the dot branch must walk the FULL path before `.`, not
    // just the identifier immediately preceding it. `assert!(TrustKind::
    // Network.untrusted_input())` (a real cgg-core call site) first cut
    // this to receiver_hint `Network`, which sent the resolver looking for
    // an owner named `Network` instead of `TrustKind::Network` — no such
    // owner exists, so the edge was LOST outright (worse than the pre-c3
    // bare name, which at least fanned out and sometimes got lucky).
    #[test]
    fn macro_token_tree_dot_call_keeps_full_path_receiver() {
        let src = "fn t(){ assert!(TrustKind::Network.untrusted_input()); }";
        let f = extract(src);
        let r = f
            .references
            .iter()
            .find(|r| r.name == "untrusted_input")
            .unwrap_or_else(|| {
                panic!(
                    "no reference named `untrusted_input`; got {:?}",
                    f.references
                )
            });
        assert_eq!(
            r.receiver_hint, "TrustKind::Network",
            "got {:?}",
            f.references
        );
    }

    // Second amendment, part (a): turbofish inside a macro token tree
    // (`Snapshot::<()>::load(..)` in `matches!`) leaks a bare `>` as
    // receiver_hint — verified by probe: the token immediately before
    // the final `::` is the closing angle bracket `>`, not a path
    // segment, and `path_back_from` otherwise stringifies it verbatim.
    // A receiver that is not an identifier path resolves nowhere and is
    // worse than none, so it must be dropped back to bare.
    #[test]
    fn macro_token_tree_turbofish_receiver_is_dropped_not_emitted() {
        let src = "fn t(){ matches!(Snapshot::<()>::load(x), Ok(_)); }";
        let f = extract(src);
        let r = f
            .references
            .iter()
            .find(|r| r.name == "load")
            .unwrap_or_else(|| {
                panic!("no reference named `load`; got {:?}", f.references)
            });
        assert_eq!(
            r.receiver_hint, "",
            "a turbofish-mangled receiver must be dropped to bare, not emitted; got {:?}",
            f.references
        );
    }

    // Turbofish callees (`generic_function`) were dropped with no
    // reference and no unresolved record, so `f::<T>()`'s callee read as
    // never-referenced and the audit held no trace of the call.
    #[test]
    fn turbofish_callee_is_recorded_like_the_plain_call() {
        let src = "fn t(){ call_llm_typed::<Foo>(a); m::parse_it::<u8>(); x.collect::<Vec<_>>(); }";
        let f = extract(src);
        let got: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(got.contains(&("call_llm_typed", "")), "got {got:?}");
        assert!(got.contains(&("parse_it", "m")), "got {got:?}");
        assert!(got.contains(&("collect", "x")), "got {got:?}");
    }

    /// WS16 (j): `Some(m)` / `Ok(m)` over a variable, directly or through a
    /// tuple, binds `m` for propagation to type; other patterns do not.
    #[test]
    fn unwrapped_pattern_bindings_are_recorded() {
        let f = extract(
            "fn f(meter: Option<&M>, done: bool) {\n\
             if let Some(m) = meter { m.go(); }\n\
             if let (Some(n), false) = (meter.as_ref(), done) { n.go(); }\n\
             if let Some(k) = make() { k.go(); }\n\
             let Ok(v) = self.res else { return };\n}\n",
        );
        let got: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .filter(|lt| lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX))
            .map(|lt| (lt.var_name.as_str(), lt.type_name.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("m", "=Some:meter"),
                ("n", "=Some:meter"),
                ("v", "=Ok:self.res")
            ]
        );
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: a trait method without a default body is a declaration;
    // a default method and an `extern` block's function are not.
    #[test]
    fn trait_method_signatures_are_tagged_abstract() {
        let f = extract(
            "pub trait T { fn a(&self); fn b(&self) {} }\nextern \"C\" { fn c(); }\n",
        );
        assert_eq!(abstract_tags(&f, "crate::T::a"), vec![true]);
        assert_eq!(abstract_tags(&f, "crate::T::b"), vec![false]);
        assert!(
            f.definitions
                .iter()
                .filter(|d| d.simple_name == "c")
                .all(|d| !d.attributes.iter().any(|a| a == "abstract"))
        );
    }
}
