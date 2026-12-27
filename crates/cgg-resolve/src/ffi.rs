//! FFI linker — cross-language edge detection.
//!
//! Scans callable attributes for known FFI markers and emits edges
//! between the foreign-facing callable and any matching call site in
//! another language.
//!
//! Supported families:
//! * `c-abi` — `#[no_mangle]`, `extern "C"`, `__declspec(dllexport)`
//! * `pyo3` — `#[pyfunction]`, `#[pymethods]`, `#[pyclass]`
//! * `wasm-bindgen` — `#[wasm_bindgen]`
//! * `napi` — `#[napi]`, `#[module_exports]`
//! * `jni` — `@JNI`, `native` keyword in Java
//! * `pinvoke` — `[DllImport]` in C#
//! * `dynamic-symbol` — a symbol looked up by name in a loaded library
//!   (Rust `lib.get(b"f")`) → the definitions with C linkage
//! * `vhdl-foreign` — `attribute foreign` of a VHDL subprogram
//! * `kv-python` — Kivy `.kv` `on_release: root.foo()` → Python methods

use std::collections::{HashMap, HashSet};

use cgg_core::FileFacts;
use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{
    CallEdge, CallableKind, CallableNode, Confidence, Graph, Uncertainty, Via,
};
use cgg_core::ids::{CallableId, ResolverId};

use crate::names::owner_from_qn;

#[derive(Debug, Default)]
pub struct FfiOutput {
    pub edges: Vec<CallEdge>,
    pub unresolved: Vec<AuditUnresolvedCall>,
    /// Functions named outside every callable, which have no edge.
    pub top_level: Vec<crate::factories::TopLevelBinding>,
}

/// Detect FFI boundaries and emit cross-language edges.
pub fn link_ffi(graph: &Graph, facts: &[FileFacts], fanout_cap: usize) -> FfiOutput {
    let mut out = FfiOutput::default();
    let resolver = ResolverId::new("ffi-linker");
    let by_file_idx = &CallablesByFile::new(graph);

    let mut by_name: HashMap<&str, Vec<(CallableId, &str)>> = HashMap::new();
    for c in graph.callables.values() {
        by_name
            .entry(c.simple_name.as_str())
            .or_default()
            .push((c.id, c.language.as_str()));
    }

    // Every edge already in the graph, plus everything this pass emits.
    // Built once so the duplicate check is a hash probe rather than a
    // scan of the whole edge list per candidate per reference.
    let mut seen_ffi_edges: std::collections::HashSet<(CallableId, CallableId, u32)> =
        graph
            .edges
            .iter()
            .map(|e| (e.src, e.dst, e.site_byte))
            .collect();

    link_asm(
        by_file_idx,
        facts,
        &by_name,
        &mut seen_ffi_edges,
        &resolver,
        fanout_cap,
        &mut out,
    );

    link_kivy_python(
        by_file_idx,
        facts,
        &by_name,
        &mut seen_ffi_edges,
        &resolver,
        fanout_cap,
        &mut out,
    );

    link_lwc_apex(
        graph,
        by_file_idx,
        facts,
        &mut seen_ffi_edges,
        &resolver,
        &mut out,
    );
    link_embedded_sql(
        graph,
        by_file_idx,
        facts,
        &mut seen_ffi_edges,
        &resolver,
        fanout_cap,
        &mut out,
    );

    link_vhdl_foreign(
        graph,
        facts,
        &by_name,
        &mut seen_ffi_edges,
        fanout_cap,
        &mut out,
    );

    link_symbols(
        by_file_idx,
        facts,
        &by_name,
        &mut seen_ffi_edges,
        fanout_cap,
        &mut out,
    );

    // --- Pass B: existing attribute-driven FFI ---------------------

    // For each callable with FFI attributes, find matching call sites
    // in other languages.
    for c in graph.callables.values() {
        let family = detect_ffi_family(c);
        if family.is_empty() {
            continue;
        }

        // This callable is exported via FFI. Find callers in other
        // languages that reference the same simple name.
        let Some(candidates) = by_name.get(c.simple_name.as_str()) else {
            continue;
        };

        // Look for unresolved references in other languages that
        // match this callable's simple name. We emit edges from
        // callers in other languages to this FFI-exported callable.
        let own_owner = ffi_owner(c);
        for &(other_id, other_lang) in candidates {
            if other_lang == c.language.as_str() || other_id == c.id {
                continue;
            }
            // The binding technology dictates which language can be on
            // the other side of the boundary: a `napi` export is only
            // ever called from the JS/TS glue `napi` itself generates,
            // a `pyo3` export only from Python, a `c-abi` export only
            // from C/C++/Obj-C. Without this, a Python `.pyi` stub with
            // the same method name as an unrelated napi struct produces
            // a phantom edge (confirmed: 14 of 19 Pass-B edges on
            // cgg-self were exactly this — a `.pyi` stub linked to
            // `cgg_node::Graph::*`).
            if let Some(allowed) = allowed_source_languages(family)
                && !allowed.contains(&other_lang)
            {
                continue;
            }
            // When both the export and the candidate caller are a
            // method/property/constructor/destructor bound to a type,
            // the owning types must match: `Graph.callables` must not
            // bind to `Metrics.callables` just because the method name
            // collides. A free function has no owner and is exempt.
            if let Some(other_c) = graph.callables.get(&other_id)
                && let (Some(a), Some(b)) = (own_owner, ffi_owner(other_c))
                && a != b
            {
                continue;
            }
            // Check if there's already an edge from other_id to c.id.
            let exists = graph
                .edges
                .iter()
                .any(|e| e.src == other_id && e.dst == c.id)
                || out.edges.iter().any(|e| e.src == other_id && e.dst == c.id);
            if exists {
                continue;
            }
            // Emit a cross-language FFI edge: the other-language
            // callable with the same name calls into this FFI export.
            // This is speculative — confidence is Medium.
            out.edges.push(CallEdge {
                src: other_id,
                dst: c.id,
                site_line: 0,
                site_byte: 0,
                confidence: Confidence::Medium,
                via: Via::Ffi(family.to_string()),
                resolver: resolver.clone(),
                weight: 1,
                uncertain: Some(Uncertainty::NameOnly),
            });
        }
    }

    out
}

/// Definitions one symbol name may reach. The name is the exact one a linker
/// or loader looks up, not a method's guessed by its last word, so more are
/// plausible than `--fanout-cap` allows by default: one in each plugin.
const SYMBOL_FANOUT_CAP: usize = 16;

/// One use of a C symbol from another language, or by name.
struct SymbolUse<'a> {
    src: Option<CallableId>,
    file: &'a FileFacts,
    site_line: u32,
    site_byte: u32,
    symbol: &'a str,
    library: &'a str,
    /// The linker binds it, so the one definition there is is the one.
    linked: bool,
    /// A stub or an `extern` item: the nearest of several definitions.
    declared: bool,
    rust_abi: bool,
    /// A call through what a lookup returned.
    through: bool,
    /// Looked up in a library, not among the program's own symbols.
    elsewhere: bool,
    family: &'static str,
}

/// Uses of a C symbol that are no call of a name in scope: a foreign
/// declaration ([`FileFacts::foreign_decls`]) to the definition it stands
/// for, and a symbol looked up in a library or called through cgo
/// ([`FileFacts::symbol_lookups`]) from the function that does it.
///
/// `high` only where the linker binds a declaration and the run holds one
/// definition of the symbol that nothing speaks against. Which library a
/// program loads, the source does not say.
fn link_symbols(
    by_file_idx: &CallablesByFile<'_>,
    facts: &[FileFacts],
    by_name: &HashMap<&str, Vec<(CallableId, &str)>>,
    seen: &mut HashSet<(CallableId, CallableId, u32)>,
    fanout_cap: usize,
    out: &mut FfiOutput,
) {
    let uses = symbol_uses(by_file_idx, facts);
    let wanted: HashSet<&str> = uses.iter().map(|u| u.symbol).collect();
    if wanted.is_empty() {
        return;
    }
    let graph = by_file_idx.graph;
    let targets = c_linkage_functions(graph, facts, by_name, &wanted);
    let paths: HashMap<cgg_core::FileId, &std::path::Path> =
        facts.iter().map(|f| (f.file, f.path.as_path())).collect();
    let bound = match fanout_cap {
        0 => 0,
        cap => cap.max(SYMBOL_FANOUT_CAP),
    };
    let in_test = |f| graph.files.get(&f).is_some_and(|r| r.test_role.is_some());
    let mut drawn: HashSet<(CallableId, CallableId)> = HashSet::new();
    let mut dropped: HashSet<(Option<CallableId>, &str)> = HashSet::new();
    for u in &uses {
        let Some(functions) = targets.get(u.symbol) else {
            continue;
        };
        if cgg_core::stdlib::is_system_library(u.library) {
            continue;
        }
        let path = |id: &CallableId| {
            let c = graph.callables.get(id)?;
            paths.get(&c.file).copied()
        };
        let mut found: Vec<CallableId> = functions
            .defined
            .iter()
            .copied()
            .filter(|id| Some(*id) != u.src)
            // A library is loaded for what the program does not hold: a
            // proxy exports the names it forwards to the real one.
            .filter(|id| !u.elsewhere || path(id) != Some(u.file.path.as_path()))
            .filter(|id| {
                !u.rust_abi
                    || graph
                        .callables
                        .get(id)
                        .is_some_and(|c| c.language == "rust")
            })
            .collect();
        let sole = functions.defined.len() == 1;
        let stem = cgg_core::stdlib::library_stem(u.library);
        let of_library: Vec<CallableId> = found
            .iter()
            .copied()
            .filter(|id| path(id).is_some_and(|p| names_library(p, &stem)))
            .collect();
        if !of_library.is_empty() {
            found = of_library;
        } else if cgg_core::stdlib::is_c_library_symbol(u.symbol) {
            // `malloc` is the C library's, whatever else defines one.
            continue;
        } else if u.declared {
            let near = |id: &CallableId| {
                path(id).map_or(0, |p| {
                    let own = u
                        .file
                        .path
                        .parent()
                        .into_iter()
                        .flat_map(|p| p.components());
                    own.zip(p.components()).take_while(|(a, b)| a == b).count()
                })
            };
            let nearest = found.iter().map(near).max().unwrap_or(0);
            found.retain(|id| near(id) == nearest);
        }
        let certain = u.linked
            && sole
            && (stem.is_empty()
                || found
                    .iter()
                    .all(|id| path(id).is_some_and(|p| names_library(p, &stem))))
            && found.iter().all(|&id| same_parameters(graph, u, id))
            // A mock stands in for a library the tree does not hold.
            && (in_test(u.file.file)
                || !found
                    .iter()
                    .any(|id| graph.callables.get(id).is_some_and(|c| in_test(c.file))));
        let mut used = functions.declared.clone();
        let too_many = found.len() > bound && !certain;
        // A call through what a lookup just listed returned is no other gap.
        let listed = too_many && !dropped.insert((u.src, u.symbol));
        if too_many && !(listed && u.through) {
            out.unresolved.push(AuditUnresolvedCall::new(
                u.src,
                u.file.file,
                u.site_line,
                u.site_byte,
                u.symbol.to_string(),
                String::new(),
                UnresolvedReason::FanoutCapExceeded {
                    candidates: found.len() as u32,
                },
            ));
        }
        match u.src.filter(|_| !too_many) {
            Some(src) => {
                let several = found.len() > 1;
                for dst in found {
                    let first = drawn.insert((src, dst));
                    if (u.through && !first) || !seen.insert((src, dst, u.site_byte)) {
                        continue;
                    }
                    let (confidence, uncertain) = if certain {
                        (Confidence::High, None)
                    } else if several && u.declared {
                        (Confidence::Medium, Some(Uncertainty::Candidates))
                    } else {
                        (Confidence::Medium, Some(Uncertainty::NameOnly))
                    };
                    out.edges.push(CallEdge {
                        src,
                        dst,
                        site_line: u.site_line,
                        site_byte: u.site_byte,
                        confidence,
                        via: Via::Ffi(u.family.into()),
                        resolver: ResolverId::new("ffi-linker"),
                        weight: 1,
                        uncertain,
                    });
                }
            }
            None => used.extend(found),
        }
        // No edge to draw, but each is used all the same: a prototype
        // is the function its header declares, not another.
        if !used.is_empty() {
            out.top_level.push(crate::factories::TopLevelBinding {
                file: u.file.file,
                site_byte: u.site_byte,
                site_line: u.site_line,
                name: u.symbol.to_string(),
                targets: used,
                confidence: Confidence::Medium,
                bound: true,
                exclusive: true,
            });
        }
    }
}

/// Every use the files record, in their order.
fn symbol_uses<'a>(
    by_file_idx: &CallablesByFile<'_>,
    facts: &'a [FileFacts],
) -> Vec<SymbolUse<'a>> {
    let mut uses = Vec::new();
    for f in facts {
        if !f.foreign_decls.is_empty() {
            let at: HashMap<u32, &CallableNode> = by_file_idx
                .by_file
                .get(&f.file)
                .into_iter()
                .flatten()
                .map(|&c| (c.start_byte, c))
                .collect();
            for d in &f.foreign_decls {
                let Some(c) = at.get(&d.start_byte) else {
                    continue;
                };
                uses.push(SymbolUse {
                    src: Some(c.id),
                    file: f,
                    site_line: c.start_line,
                    site_byte: d.start_byte,
                    symbol: &d.symbol,
                    library: named_library(&d.library),
                    linked: !d.loaded,
                    declared: true,
                    rust_abi: d.rust_abi,
                    through: false,
                    elsewhere: false,
                    family: if d.loaded { "pinvoke" } else { "c-abi" },
                });
            }
        }
        for l in &f.symbol_lookups {
            uses.push(SymbolUse {
                src: enclosing_callable(by_file_idx, f, l.site_byte),
                file: f,
                site_line: l.site_line,
                site_byte: l.site_byte,
                symbol: &l.name,
                library: named_library(&l.library),
                linked: l.linked,
                declared: l.linked,
                rust_abi: false,
                through: l.through,
                elsewhere: !l.linked && l.library != "<self>",
                family: if l.linked { "cgo" } else { "dynamic-symbol" },
            });
        }
    }
    uses
}

/// A library as the source names it, or nothing for a placeholder
/// (`<dynamic>`, `<self>`).
fn named_library(library: &str) -> &str {
    if library.starts_with('<') {
        ""
    } else {
        library
    }
}

/// Whether a directory or the file itself carries the library's name: the
/// evidence that the definition is that library's.
fn names_library(path: &std::path::Path, stem: &str) -> bool {
    !stem.is_empty()
        && path.components().any(|c| {
            let c = c.as_os_str().to_string_lossy();
            cgg_core::stdlib::library_stem(&c) == stem
        })
}

/// Whether a declaration and the definition take as many parameters. A
/// cgo call declares none.
fn same_parameters(graph: &Graph, u: &SymbolUse<'_>, dst: CallableId) -> bool {
    if u.family == "cgo" {
        return true;
    }
    let count = |id: CallableId| {
        let c = graph.callables.get(&id)?;
        let sig = c.signature_hint.as_str();
        let n = crate::type_hints::declared_param_count(sig)?;
        // C writes no parameter as `(void)`.
        let none = n == 1
            && sig
                .rsplit_once('(')
                .is_some_and(|(_, r)| r.trim_start().starts_with("void)"));
        Some(if none { 0 } else { n })
    };
    match (u.src.and_then(count), count(dst)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// The functions with C linkage that carry one name.
#[derive(Default)]
struct CFunctions {
    defined: Vec<CallableId>,
    /// Prototypes, which never take an edge.
    declared: Vec<CallableId>,
}

/// What a loader finds under each of the `wanted` names, in the order of the
/// files: functions of C, those C++ gives C linkage, and Rust's
/// `#[no_mangle]` and `#[export_name]` ones. No macro, `static` function or
/// class member.
fn c_linkage_functions<'w>(
    graph: &Graph,
    facts: &[FileFacts],
    by_name: &HashMap<&str, Vec<(CallableId, &str)>>,
    wanted: &HashSet<&'w str>,
) -> HashMap<&'w str, CFunctions> {
    let mut out: HashMap<&str, CFunctions> = HashMap::new();
    let linkage = || facts.iter().filter_map(|f| f.c_linkage.as_deref());
    let declared: HashSet<&str> = linkage()
        .flat_map(|l| &l.declared)
        .map(String::as_str)
        .collect();
    let macros: HashSet<&str> = linkage()
        .flat_map(|l| &l.macros)
        .map(String::as_str)
        .chain(["EXTERN_C"])
        .collect();
    for f in facts {
        if !cgg_core::same_family(f.language.as_str(), "c") {
            continue;
        }
        let cpp = f.language == "cpp" || f.path.extension().is_some_and(|e| e == "mm");
        for d in &f.definitions {
            let name = d.simple_name.as_str();
            let Some(&name) = wanted.get(name) else {
                continue;
            };
            let anonymous = d.qualified_name.contains("(anonymous)");
            if d.class_member || anonymous {
                continue;
            }
            // What is written before the name: `static int f(`.
            let before = d.signature_hint.split('(').next().unwrap_or("");
            let mut words = before.split(|c: char| !(c.is_alphanumeric() || c == '_'));
            if words.clone().any(|w| w == "static")
                || before.trim_start().starts_with("#")
                || before.contains(&format!("::{name}"))
            {
                continue;
            }
            let own = f
                .c_linkage
                .as_ref()
                .is_some_and(|l| l.defined.contains(&d.start_byte));
            let c_linkage = !cpp
                || own
                || words.any(|w| macros.contains(w))
                || (d.qualified_name == name && declared.contains(name));
            if !c_linkage {
                continue;
            }
            let id = by_name.get(name).into_iter().flatten().find(|(id, _)| {
                graph
                    .callables
                    .get(id)
                    .is_some_and(|c| c.file == f.file && c.start_byte == d.start_byte)
            });
            if let Some((id, _)) = id {
                let functions = out.entry(name).or_default();
                if d.has_body {
                    functions.defined.push(*id);
                } else {
                    functions.declared.push(*id);
                }
            }
        }
    }
    for c in graph.callables.values().filter(|c| c.language == "rust") {
        for a in &c.attributes {
            let a = a.trim_start_matches("#[").trim_end_matches(']');
            let a = a
                .strip_prefix("unsafe(")
                .and_then(|a| a.strip_suffix(')'))
                .unwrap_or(a);
            let name = match a.split_once('=') {
                None if a.trim() == "no_mangle" => c.simple_name.as_str(),
                Some((key, v)) if key.trim() == "export_name" => {
                    v.trim().trim_matches('"')
                }
                _ => continue,
            };
            if !c.synthetic
                && let Some(&name) = wanted.get(name)
            {
                out.entry(name).or_default().defined.push(c.id);
            }
        }
    }
    out
}

/// The symbol a VHDL `attribute foreign` names: `VHPIDIRECT [library]
/// symbol`, or `symbol library.so` as ModelSim's foreign interface writes
/// it. Any other form is another tool's.
fn foreign_symbol(value: &str) -> Option<&str> {
    let mut words = value.split([' ', '\t', ';']).filter(|w| !w.is_empty());
    let first = words.next()?;
    if first.eq_ignore_ascii_case("VHPIDIRECT") {
        let second = words.next()?;
        return Some(words.next().unwrap_or(second));
    }
    let library = words.next()?;
    [".so", ".dll", ".sl", ".dylib"]
        .iter()
        .any(|e| library.ends_with(e))
        .then_some(first)
}

/// VHDL subprograms and architectures an `attribute foreign` says are
/// implemented elsewhere: the body only stands in for a C function, or one
/// another language exports under a C name.
fn link_vhdl_foreign(
    graph: &Graph,
    facts: &[FileFacts],
    by_name: &HashMap<&str, Vec<(CallableId, &str)>>,
    seen: &mut HashSet<(CallableId, CallableId, u32)>,
    fanout_cap: usize,
    out: &mut FfiOutput,
) {
    let resolver = ResolverId::new("ffi-linker");
    let mut foreign: HashMap<&str, Vec<(&cgg_core::ids::FileId, &str)>> = HashMap::new();
    for f in facts {
        let units = f.vhdl.as_deref().into_iter().flat_map(|v| &v.foreign);
        for (name, value) in units {
            if let Some(symbol) = foreign_symbol(value) {
                foreign.entry(name).or_default().push((&f.file, symbol));
            }
        }
    }
    if foreign.is_empty() {
        return;
    }
    for c in graph.callables.values().filter(|c| c.language == "vhdl") {
        let name = c.qualified_name.to_ascii_lowercase();
        let Some(all) = foreign.get(name.as_str()) else {
            continue;
        };
        // The attribute stands with the declaration, mostly in the file of
        // the body; copies of a package each have their own.
        let own: Vec<&str> = all
            .iter()
            .filter(|(f, _)| **f == c.file)
            .map(|(_, s)| *s)
            .collect();
        let symbols: std::collections::BTreeSet<&str> = if own.is_empty() {
            all.iter().map(|(_, s)| *s).collect()
        } else {
            own.into_iter().collect()
        };
        for symbol in symbols {
            let named = by_name.get(symbol).into_iter().flatten();
            let targets: Vec<CallableId> = named
                .filter(|(dst, lang)| {
                    graph.callables.get(dst).is_some_and(|d| {
                        // A C symbol is no class's or namespace's member.
                        (cgg_core::same_family(lang, "c") && d.qualified_name == symbol)
                            || classify_ffi(&d.attributes)
                                == Some(("c-abi", FfiDirection::Export))
                    })
                })
                .map(|(dst, _)| *dst)
                .collect();
            if targets.len() > fanout_cap.max(1) {
                continue;
            }
            for dst in targets {
                if seen.insert((c.id, dst, 0)) {
                    out.edges.push(CallEdge {
                        src: c.id,
                        dst,
                        site_line: c.start_line,
                        site_byte: c.start_byte,
                        confidence: Confidence::Medium,
                        via: Via::Ffi("vhdl-foreign".into()),
                        resolver: resolver.clone(),
                        weight: 1,
                        uncertain: Some(Uncertainty::NameOnly),
                    });
                }
            }
        }
    }
}

/// Kivy `.kv` event bindings call Python methods (`root.foo()`,
/// `app.root.controller.estop()`). Same-language resolve cannot see
/// across the markup/host boundary; this is the asm↔C equivalent.
/// Salesforce Lightning: a JS/TS module importing
/// `@salesforce/apex/Class.method` (an LWC component, `import getList from
/// '@salesforce/apex/ContactController.getList'`) calls that Apex method
/// through the local name. Every call or value use of the name inside a
/// callable becomes an edge to the Apex method of that qualified name
/// (`high` when one method carries it). A namespaced import
/// (`ns.Class.method`) is read by its last two segments.
fn link_lwc_apex(
    graph: &Graph,
    by_file_idx: &CallablesByFile<'_>,
    facts: &[FileFacts],
    seen: &mut std::collections::HashSet<(CallableId, CallableId, u32)>,
    resolver: &ResolverId,
    out: &mut FfiOutput,
) {
    const PREFIX: &str = "@salesforce/apex/";
    let mut apex: HashMap<&str, Vec<CallableId>> = HashMap::new();
    for c in graph.callables.values().filter(|c| c.language == "apex") {
        apex.entry(c.qualified_name.as_str())
            .or_default()
            .push(c.id);
    }
    if apex.is_empty() {
        return;
    }
    for f in facts
        .iter()
        .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
    {
        // local name -> `Class.method`
        let mut locals: HashMap<&str, String> = HashMap::new();
        for imp in f.imports.iter().filter(|i| i.path.starts_with(PREFIX)) {
            let target = &imp.path[PREFIX.len()..];
            let segs: Vec<&str> = target.split('.').collect();
            if segs.len() < 2 {
                continue;
            }
            let qn = segs[segs.len() - 2..].join(".");
            for item in imp.alias.split(',') {
                let item = item.trim();
                let local = item.split_once(" as ").map_or(item, |(_, l)| l.trim());
                if !local.is_empty() {
                    locals.insert(local, qn.clone());
                }
            }
        }
        if locals.is_empty() {
            continue;
        }
        for r in &f.references {
            let Some(qn) = locals.get(r.name.as_str()) else {
                continue;
            };
            if !(r.receiver_hint.is_empty()
                || r.receiver_hint == cgg_core::VALUE_REF_HINT)
            {
                continue;
            }
            let Some(targets) = apex.get(qn.as_str()) else {
                continue;
            };
            let Some(src) = enclosing_callable(by_file_idx, f, r.site_byte) else {
                continue;
            };
            let confidence = if targets.len() == 1 {
                Confidence::High
            } else {
                Confidence::Medium
            };
            for &dst in targets {
                if !seen.insert((src, dst, r.site_byte)) {
                    continue;
                }
                out.edges.push(CallEdge {
                    src,
                    dst,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence,
                    via: Via::Ffi("lwc-apex".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: crate::cross_file::cause_of(confidence, targets.len()),
                });
            }
        }
    }
}

/// Embedded SQL (`cgg_lang::embedded_sql`): an `EXEC SQL CALL p(…)` in a
/// C or C++ host function, or SQL text a host-language call hands a
/// database API (`cgg_lang::sql_text`, any language, `Via::Ffi("host-sql")`),
/// reaches the in-tree SQL procedure or function `p` (names
/// compared ignoring case, a written schema narrowing to procedures
/// qualified by it, copies in several directories to the nearest). A
/// system schema (`SYSPROC`, `SYSIBM`, `sys`) is the
/// database's own and binds nothing; more candidates than the fan-out cap
/// bind nothing either.
fn link_embedded_sql(
    graph: &Graph,
    by_file_idx: &CallablesByFile<'_>,
    facts: &[FileFacts],
    seen: &mut std::collections::HashSet<(CallableId, CallableId, u32)>,
    resolver: &ResolverId,
    fanout_cap: usize,
    out: &mut FfiOutput,
) {
    use cgg_lang::embedded_sql::CALL_KIND;
    let calls = || {
        facts.iter().flat_map(|f| {
            f.view_refs
                .iter()
                .filter(|v| v.kind == CALL_KIND)
                .map(move |v| (f, v))
        })
    };
    if calls().next().is_none() {
        return;
    }
    let mut procs: HashMap<String, Vec<(CallableId, String)>> = HashMap::new();
    for c in graph
        .callables
        .values()
        .filter(|c| c.language == "sql" && crate::sql_names::is_routine(&c.attributes))
    {
        procs
            .entry(c.simple_name.to_ascii_uppercase())
            .or_default()
            .push((c.id, c.qualified_name.to_ascii_uppercase()));
    }
    for (f, v) in calls() {
        let schema =
            cgg_lang::angularjs::field(&v.detail, "schema").map(str::to_ascii_uppercase);
        if schema.as_deref().is_some_and(|s| {
            matches!(s, "SYSPROC" | "SYSIBM" | "SYSFUN" | "SYSTOOLS" | "SYS")
        }) {
            continue;
        }
        let name = v.name.to_ascii_uppercase();
        // A builtin (`COUNT`, `NOW`) is the database's own.
        if cgg_core::stdlib::stdlib_names("sql")
            .is_some_and(|b| b.contains(name.as_str()))
        {
            continue;
        }
        let Some(all) = procs.get(&name) else {
            continue;
        };
        // The schema the call writes is respected: that schema's routine,
        // else one created without a schema (which one it lands in is the
        // session's: never `high`), never another schema's. A bare name
        // means the default schema's; elsewhere it is found by name alone.
        use crate::sql_names::{SchemaMatch, schema_match, schema_of};
        let of = |want: SchemaMatch| -> Vec<CallableId> {
            all.iter()
                .filter(|(_, qn)| {
                    schema_match(schema.as_deref().unwrap_or(""), schema_of(qn)) == want
                })
                .map(|(id, _)| *id)
                .collect()
        };
        let mut targets = of(SchemaMatch::Same);
        let unstated = targets.is_empty();
        if unstated {
            targets = of(SchemaMatch::Unstated);
        }
        if targets.is_empty() {
            continue;
        }
        // Copies of one procedure (a sample per directory): the nearest,
        // never `high`.
        let copies = targets.len() > 1;
        if copies {
            let here = f.path.to_string_lossy().replace('\\', "/");
            let shared = |id: &CallableId| {
                let there = graph
                    .callables
                    .get(id)
                    .and_then(|c| graph.files.get(&c.file))
                    .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                here.split('/')
                    .zip(there.split('/'))
                    .take_while(|(a, b)| a == b)
                    .count()
            };
            let best = targets.iter().map(shared).max().unwrap_or(0);
            targets.retain(|id| shared(id) == best);
        }
        targets.sort();
        let versions = targets.len();
        // More versions than the cap: a migration history names the last.
        if fanout_cap > 0 && targets.len() > fanout_cap {
            let paths: Vec<(CallableId, String)> = targets
                .iter()
                .filter_map(|id| {
                    let file = graph.files.get(&graph.callables.get(id)?.file)?;
                    Some((*id, file.path.to_string_lossy().replace('\\', "/")))
                })
                .collect();
            let by_path: Vec<(CallableId, &str)> =
                paths.iter().map(|(id, p)| (*id, p.as_str())).collect();
            match crate::sql_names::in_force(&by_path, None) {
                Some(last) if last.len() <= fanout_cap => targets = last,
                _ => continue,
            }
        }
        let Some(src) = enclosing_callable(by_file_idx, f, v.site_byte) else {
            continue;
        };
        let confidence = if targets.len() == 1 && !copies && !unstated {
            Confidence::High
        } else {
            Confidence::Medium
        };
        let uncertain = crate::cross_file::cause_of(confidence, versions);
        // SQL text a host-language call hands a database API
        // (`cgg_lang::sql_text`, `host=` in the detail) or an `EXEC SQL`
        // statement of an embedded-SQL host.
        let via = if cgg_lang::angularjs::field(&v.detail, "host").is_some() {
            "host-sql"
        } else {
            "embedded-sql"
        };
        for dst in targets {
            if !seen.insert((src, dst, v.site_byte)) {
                continue;
            }
            out.edges.push(CallEdge {
                src,
                dst,
                site_line: v.site_line,
                site_byte: v.site_byte,
                confidence,
                via: Via::Ffi(via.into()),
                resolver: resolver.clone(),
                weight: 1,
                uncertain,
            });
        }
    }
}

/// The instruction set a directory or file name names, as (family, width):
/// `x86` is the family of both `i386` and `x86_64`.
fn arch_of_component(name: &str) -> Option<(&'static str, u8)> {
    let name = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    Some(match name.as_str() {
        "x86" => ("x86", 0),
        "i386" | "i486" | "i586" | "i686" | "x86_32" | "x86-32" | "ia32" => ("x86", 32),
        "x32" => ("x86", 33),
        "x86_64" | "x86-64" | "amd64" | "x64" => ("x86", 64),
        "arm" => ("arm", 0),
        "arm32" | "armv6" | "armv7" | "armv7a" | "armv7m" | "thumb" => ("arm", 32),
        "arm64" | "aarch64" | "armv8" => ("arm", 64),
        "riscv" => ("riscv", 0),
        "riscv32" => ("riscv", 32),
        "riscv64" => ("riscv", 64),
        "mips" => ("mips", 0),
        "mips64" | "mipsn32" => ("mips", 64),
        "powerpc" | "ppc" => ("powerpc", 0),
        "powerpc64" | "ppc64" | "ppc64le" => ("powerpc", 64),
        "s390" | "s390x" => ("s390", 0),
        "sparc" => ("sparc", 0),
        "sparc64" => ("sparc", 64),
        "loongarch" | "loongarch64" => ("loongarch", 0),
        "m68k" => ("m68k", 0),
        "microblaze" => ("microblaze", 0),
        "or1k" | "openrisc" => ("or1k", 0),
        "xtensa" => ("xtensa", 0),
        "avr" => ("avr", 0),
        "hexagon" => ("hexagon", 0),
        _ => return None,
    })
}

/// The instruction set a path is for: that of its innermost component that
/// names one.
fn arch_of_path(path: &str) -> Option<(&'static str, u8)> {
    path.rsplit('/').find_map(arch_of_component)
}

/// Joins assembly to the C family and to the assembly of other files, by
/// symbol name: `call f` in assembly reaches the C function `f`, or the label
/// `f` another assembly file exports; `f()` in C reaches the exported label.
///
/// The name as written comes first. Only when nothing carries it, one leading
/// `_` is the symbol prefix of Mach-O and 32-bit Windows: assembly `_foo` is
/// C `foo`. `__dlsym` is never `dlsym`. No edge joins files whose paths name
/// different instruction sets (`arch/x86/`, `arch/arm64/`).
fn link_asm(
    by_file_idx: &CallablesByFile<'_>,
    facts: &[FileFacts],
    by_name: &HashMap<&str, Vec<(CallableId, &str)>>,
    seen: &mut HashSet<(CallableId, CallableId, u32)>,
    resolver: &ResolverId,
    fanout_cap: usize,
    out: &mut FfiOutput,
) {
    let graph = by_file_idx.graph;
    let labels: HashSet<&str> = facts
        .iter()
        .filter(|f| f.language == "asm")
        .flat_map(|f| f.definitions.iter().map(|d| d.simple_name.as_str()))
        .collect();
    if !facts.iter().any(|f| f.language == "asm") {
        return;
    }
    let underscored: HashSet<&str> =
        labels.iter().filter_map(|l| l.strip_prefix('_')).collect();
    let arches: HashMap<cgg_core::FileId, Option<(&'static str, u8)>> = facts
        .iter()
        .filter(|f| {
            f.language == "asm" || cgg_core::same_family(f.language.as_str(), "c")
        })
        .filter_map(|f| {
            let path = graph.files.get(&f.file)?.path_below_root();
            Some((f.file, arch_of_path(&path)))
        })
        .collect();
    let same_arch = |a: cgg_core::FileId, b: cgg_core::FileId| match (
        arches.get(&a).copied().flatten(),
        arches.get(&b).copied().flatten(),
    ) {
        (Some((fa, wa)), Some((fb, wb))) => fa == fb && (wa == wb || wa == 0 || wb == 0),
        _ => true,
    };
    // Callables of `name` a symbol reference in `file` can reach.
    let rows = |name: &str, file: cgg_core::FileId, asm: bool| {
        let mut found: Vec<&cgg_core::graph::CallableNode> = Vec::new();
        for (id, lang) in by_name.get(name).into_iter().flatten() {
            let wanted = if asm {
                *lang == "asm"
            } else {
                *lang != "asm" && cgg_core::same_family(lang, "c")
            };
            let Some(n) = graph.callables.get(id).filter(|_| wanted) else {
                continue;
            };
            // A label its file does not export, a `static` function and a
            // member function have no symbol of this name.
            if n.file == file
                || (n.vis != cgg_core::Vis::Private
                    && matches!(n.kind, cgg_core::graph::CallableKind::Function)
                    && (asm || !static_c_function(n))
                    && same_arch(file, n.file))
            {
                found.push(n);
            }
        }
        found
    };
    for f in facts {
        let from_asm = f.language == "asm";
        if !from_asm && !cgg_core::same_family(f.language.as_str(), "c") {
            continue;
        }
        for r in &f.references {
            let mut targets: Vec<(CallableId, &str)> = Vec::new();
            if from_asm {
                let labels = if labels.contains(r.name.as_str()) {
                    rows(&r.name, f.file, true)
                } else {
                    Vec::new()
                };
                let own: Vec<_> = labels.iter().filter(|n| n.file == f.file).collect();
                // The file's own label is what its name means, unless it is
                // a weak default that a C definition replaces.
                if own.is_empty() || own.iter().any(|n| n.visibility == "weak") {
                    let mut c = rows(&r.name, f.file, false);
                    if c.is_empty()
                        && let Some(bare) = r.name.strip_prefix('_')
                    {
                        c = rows(bare, f.file, false);
                    }
                    // Every program of the tree has a `main`.
                    let mut c = likeliest(graph, f, &c, fanout_cap);
                    if labels.iter().any(|n| beside(graph, f, n)) {
                        c.retain(|n| beside(graph, f, n));
                    }
                    if c.len() <= fanout_cap {
                        targets.extend(c.iter().map(|n| (n.id, "asm-c")));
                    }
                }
                if !r.value_ref {
                    let mut near: Vec<_> = if own.len() > 1 {
                        // One definition per `#if` branch; private ones are
                        // as often the `loop` of several scopes.
                        own.into_iter()
                            .copied()
                            .filter(|n| n.vis != cgg_core::Vis::Private)
                            .collect()
                    } else if own.is_empty() {
                        nearest(graph, f, &labels)
                    } else {
                        Vec::new()
                    };
                    if near.len() > fanout_cap {
                        near.clear();
                    }
                    targets.extend(near.iter().map(|n| (n.id, "asm-asm")));
                }
            } else {
                // A function handed to `atexit(_fini)` is a value, not a
                // call made here; an FFI *call* edge would claim one. A call
                // on an object (`s.start()`), and a C++ member initializer
                // (`: name(x)`, receiver `super`), never names a label.
                if r.value_ref || !r.receiver_hint.is_empty() {
                    continue;
                }
                let name = r.name.as_str();
                let labels = if labels.contains(name) {
                    rows(name, f.file, true)
                } else if underscored.contains(name)
                    // A prototype says only that the function is elsewhere.
                    && rows(name, f.file, false)
                        .iter()
                        .all(|n| n.signature_hint.trim_end().ends_with(';'))
                {
                    rows(&format!("_{name}"), f.file, true)
                } else {
                    continue;
                };
                if labels.is_empty() {
                    continue;
                }
                // The body the calling file holds itself is the one it calls,
                // and one in its directory excludes a label of another
                // component.
                let bodies: Vec<_> = rows(name, f.file, false)
                    .into_iter()
                    .filter(|n| !n.signature_hint.trim_end().ends_with(';'))
                    .collect();
                if bodies.iter().any(|n| n.file == f.file) {
                    continue;
                }
                let local = bodies.iter().any(|n| beside(graph, f, n));
                // A file that exports nothing is linked with no C, unless a
                // macro this does not know exports for it: then the C is of
                // the same component.
                let labels: Vec<_> = likeliest(graph, f, &labels, fanout_cap)
                    .into_iter()
                    .filter(|n| {
                        (n.vis == cgg_core::Vis::Public && !local)
                            || same_component(graph, f, n)
                    })
                    .collect();
                targets.extend(labels.iter().map(|n| (n.id, "c-asm")));
            }
            if targets.is_empty() {
                continue;
            }
            let Some(src) = enclosing_callable(by_file_idx, f, r.site_byte) else {
                continue;
            };
            for (dst, via) in targets {
                if dst == src || !seen.insert((src, dst, r.site_byte)) {
                    continue;
                }
                out.edges.push(CallEdge {
                    src,
                    dst,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence: Confidence::Medium,
                    via: Via::Ffi(via.into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: Some(Uncertainty::NameOnly),
                });
            }
        }
    }
}

/// Whether the two files are in one directory.
fn beside(graph: &Graph, f: &FileFacts, n: &cgg_core::graph::CallableNode) -> bool {
    graph
        .files
        .get(&n.file)
        .is_some_and(|t| t.path.parent() == f.path.parent())
}

/// The candidates of the calling file's own directory if there are any, else
/// all of them, else (more than `cap`) the nearest. A startup file is often far
/// from the `main` it calls, so distance alone does not choose.
fn likeliest<'g>(
    graph: &Graph,
    f: &FileFacts,
    candidates: &[&'g cgg_core::graph::CallableNode],
    cap: usize,
) -> Vec<&'g cgg_core::graph::CallableNode> {
    let own_directory: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|n| beside(graph, f, n))
        .collect();
    if !own_directory.is_empty() {
        own_directory
    } else if candidates.len() <= cap {
        candidates.to_vec()
    } else {
        nearest(graph, f, candidates)
    }
}

/// Whether the directory of one of the two files holds the other.
fn same_component(
    graph: &Graph,
    f: &FileFacts,
    n: &cgg_core::graph::CallableNode,
) -> bool {
    let Some(to) = graph.files.get(&n.file).and_then(|t| t.path.parent()) else {
        return false;
    };
    f.path
        .parent()
        .is_some_and(|from| from.starts_with(to) || to.starts_with(from))
}

/// Whether a C-family function is declared `static`: no other object file sees
/// it.
fn static_c_function(n: &cgg_core::graph::CallableNode) -> bool {
    n.signature_hint
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .take_while(|w| *w != n.simple_name)
        .any(|w| w == "static")
}

/// The candidates whose file shares the most leading directories with `f`:
/// a tree of several boards or programs has one `_start` in each.
fn nearest<'g>(
    graph: &Graph,
    f: &FileFacts,
    candidates: &[&'g cgg_core::graph::CallableNode],
) -> Vec<&'g cgg_core::graph::CallableNode> {
    let shared = |n: &cgg_core::graph::CallableNode| {
        graph.files.get(&n.file).map_or(0, |t| {
            f.path
                .components()
                .zip(t.path.components())
                .take_while(|(a, b)| a == b)
                .count()
        })
    };
    let best = candidates.iter().map(|n| shared(n)).max().unwrap_or(0);
    candidates
        .iter()
        .copied()
        .filter(|n| shared(n) == best)
        .collect()
}

fn link_kivy_python(
    by_file_idx: &CallablesByFile<'_>,
    facts: &[FileFacts],
    by_name: &HashMap<&str, Vec<(CallableId, &str)>>,
    seen: &mut std::collections::HashSet<(CallableId, CallableId, u32)>,
    resolver: &ResolverId,
    fanout_cap: usize,
    out: &mut FfiOutput,
) {
    let graph = by_file_idx.graph;
    let (app_classes, app_roots) = kivy_app_context(graph, facts);

    // Build a field→type index from class_fields so receiver chains
    // like `root.remote_rv.goto_path()` resolve through declared fields:
    // remote_rv = ObjectProperty(…) on the rule class → the type is used
    // as preferred_owner instead of capitalising the attribute name.
    let field_types: HashMap<(String, String), String> = facts
        .iter()
        .filter(|f| f.language == "python")
        .flat_map(|f| {
            f.class_fields.iter().map(|cf| {
                (
                    (cf.class_qn.clone(), cf.field_name.clone()),
                    cf.type_name.clone(),
                )
            })
        })
        .collect();

    for f in facts {
        if f.language != "kivy" {
            continue;
        }
        for r in &f.references {
            if r.name.is_empty() {
                continue;
            }
            let Some(rows) = by_name.get(r.name.as_str()) else {
                out.unresolved.push(AuditUnresolvedCall::new(
                    enclosing_callable(by_file_idx, f, r.site_byte),
                    f.file,
                    r.site_line,
                    r.site_byte,
                    r.name.clone(),
                    r.receiver_hint.clone(),
                    UnresolvedReason::NoCandidateCrossFile,
                ));
                continue;
            };
            let python: Vec<CallableId> = rows
                .iter()
                .filter(|(_, lang)| *lang == "python")
                .map(|(id, _)| *id)
                .collect();
            if python.is_empty() {
                out.unresolved.push(AuditUnresolvedCall::new(
                    enclosing_callable(by_file_idx, f, r.site_byte),
                    f.file,
                    r.site_line,
                    r.site_byte,
                    r.name.clone(),
                    r.receiver_hint.clone(),
                    UnresolvedReason::NoCandidateCrossFile,
                ));
                continue;
            }
            let Some(src_id) = enclosing_callable(by_file_idx, f, r.site_byte) else {
                out.unresolved.push(AuditUnresolvedCall::new(
                    None,
                    f.file,
                    r.site_line,
                    r.site_byte,
                    r.name.clone(),
                    r.receiver_hint.clone(),
                    UnresolvedReason::NoEnclosingCallable,
                ));
                continue;
            };
            let preferred = r.context.as_str();
            // Refine the preferred owner through declared class fields.
            // `root.remote_rv.goto_path()` has context "Remote_rv" from
            // the capitalisation heuristic; if the rule class declares
            // `remote_rv = ObjectProperty(…)` the field type wins.
            let refined =
                refine_owner_via_fields(preferred, &r.receiver_hint, &field_types);
            let preferred = refined.as_deref().unwrap_or(preferred);
            let mut scored: Vec<(i32, CallableId)> = Vec::new();
            for dst in &python {
                if *dst == src_id {
                    continue;
                }
                let Some(node) = graph.callables.get(dst) else {
                    continue;
                };
                let owner = owner_from_qn(&node.qualified_name).unwrap_or("");
                let score = kivy_owner_score(preferred, owner, &app_classes, &app_roots);
                if score > 0 {
                    scored.push((score, *dst));
                }
            }
            let (confidence, chosen) = if scored.is_empty() {
                // Name-only fallback: decide on receiver_hint, not
                // context (which is the rule class name, never "root").
                let hint = r.receiver_hint.as_str();
                let first_seg = hint.split('.').next().unwrap_or(hint);
                let bare = matches!(first_seg, "" | "root" | "self" | "app" | "App");
                let rooted_chain = bare && hint.contains('.');
                let candidate_ok = python.len() == 1
                    && python[0] != src_id
                    && bare
                    && graph
                        .callables
                        .get(&python[0])
                        .is_some_and(|n| n.test_role.is_none());
                if candidate_ok {
                    let conf = if rooted_chain {
                        Confidence::Low
                    } else {
                        Confidence::Medium
                    };
                    (conf, vec![python[0]])
                } else {
                    out.unresolved.push(AuditUnresolvedCall::new(
                        Some(src_id),
                        f.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::Other(format!(
                            "kv-python: {} candidates, no owner match",
                            python.len()
                        )),
                    ));
                    continue;
                }
            } else {
                let max = scored.iter().map(|(s, _)| *s).max().unwrap_or(0);
                let best: Vec<CallableId> = scored
                    .into_iter()
                    .filter(|(s, _)| *s == max)
                    .map(|(_, id)| id)
                    .collect();
                if best.len() > fanout_cap {
                    out.unresolved.push(AuditUnresolvedCall::new(
                        Some(src_id),
                        f.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::FanoutCapExceeded {
                            candidates: best.len() as u32,
                        },
                    ));
                    continue;
                }
                let conf = if best.len() == 1 && max >= 3 {
                    Confidence::High
                } else {
                    Confidence::Medium
                };
                (conf, best)
            };
            let uncertain = crate::cross_file::cause_of(confidence, chosen.len());
            for dst in chosen {
                if !seen.insert((src_id, dst, r.site_byte)) {
                    continue;
                }
                out.edges.push(CallEdge {
                    src: src_id,
                    dst,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence,
                    via: Via::Ffi("kv-python".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain,
                });
            }
        }
    }
}

fn kivy_owner_score(
    preferred: &str,
    owner: &str,
    app_classes: &HashSet<String>,
    app_roots: &HashSet<String>,
) -> i32 {
    if preferred.is_empty() || owner.is_empty() {
        return 0;
    }
    if preferred == "app.root" {
        return if set_has(app_roots, owner) { 4 } else { 0 };
    }
    if preferred == "App" {
        if set_has(app_classes, owner) {
            return 4;
        }
        if owner.ends_with("App") {
            return 2;
        }
        return 0;
    }
    if owner == preferred {
        return 4;
    }
    if owner.eq_ignore_ascii_case(preferred) {
        return 3;
    }
    0
}

fn set_has(set: &HashSet<String>, owner: &str) -> bool {
    set.contains(owner) || set.iter().any(|s| s.eq_ignore_ascii_case(owner))
}

/// `App` subclasses and the widget class each `build()` returns.
///
/// `app.root.foo()` in KV is a call on that returned widget. The Python
/// plugin already records `return Makera(...)` as a constructor ref
/// inside `build`; we harvest those, and fall back to edges from `build`
/// onto `__init__` if the facts pass saw none.
fn kivy_app_context(
    graph: &Graph,
    facts: &[FileFacts],
) -> (HashSet<String>, HashSet<String>) {
    let mut apps = HashSet::new();
    let mut roots = HashSet::new();
    for f in facts {
        if f.language != "python" {
            continue;
        }
        for d in &f.definitions {
            if d.simple_name != "build"
                || !d.base_types.iter().any(|b| is_kivy_app_base(b))
            {
                continue;
            }
            if let Some(owner) = owner_from_qn(&d.qualified_name) {
                apps.insert(owner.to_string());
            }
            for r in &f.references {
                if r.site_byte < d.start_byte || r.site_byte >= d.end_byte {
                    continue;
                }
                if r.receiver_hint.is_empty()
                    && r.name.starts_with(|c: char| c.is_ascii_uppercase())
                {
                    roots.insert(r.name.clone());
                }
            }
        }
    }
    if roots.is_empty() && !apps.is_empty() {
        for c in graph.callables.values() {
            if c.language != "python" || c.simple_name != "build" {
                continue;
            }
            let Some(owner) = owner_from_qn(&c.qualified_name) else {
                continue;
            };
            if !set_has(&apps, owner) {
                continue;
            }
            for e in &graph.edges {
                if e.src != c.id {
                    continue;
                }
                let Some(dst) = graph.callables.get(&e.dst) else {
                    continue;
                };
                if dst.simple_name == "__init__" || dst.kind == CallableKind::Constructor
                {
                    if let Some(o) = owner_from_qn(&dst.qualified_name) {
                        roots.insert(o.to_string());
                    }
                }
            }
        }
    }
    (apps, roots)
}

fn is_kivy_app_base(b: &str) -> bool {
    b.rsplit('.')
        .next()
        .unwrap_or(b)
        .eq_ignore_ascii_case("App")
}

/// Resolve a receiver chain like `root.remote_rv.goto_path()` through
/// class-field declarations.
///
/// The extraction pass produces context "Remote_rv" (capitalised
/// heuristic), but the rule class may declare
/// `remote_rv: DataRV` or `remote_rv = DataRV()`. When the field's type
/// name matches a Python class, use that instead of the capitalised
/// guess.  Kivy `*Property()` descriptors are skipped — their type name
/// is the descriptor, not the stored value.
fn refine_owner_via_fields(
    preferred: &str,
    receiver: &str,
    field_types: &HashMap<(String, String), String>,
) -> Option<String> {
    if preferred.is_empty() || receiver.is_empty() || field_types.is_empty() {
        return None;
    }
    let segments: Vec<&str> = receiver.split('.').collect();
    if segments.len() < 2 {
        return None;
    }
    let field = *segments.last()?;
    if matches!(field, "root" | "self" | "app" | "parent" | "ids") {
        return None;
    }
    // Prefer the rule class (preferred), but fall back to any class
    // that declares this field.
    let mut fallback: Option<&str> = None;
    for ((class, fname), tname) in field_types {
        if fname != field {
            continue;
        }
        // Skip Kivy descriptor types — their name is the descriptor,
        // not the value type stored in the attribute.
        if tname.ends_with("Property") {
            continue;
        }
        if class.rsplit('.').next() == Some(preferred) {
            return Some(tname.clone());
        }
        if fallback.is_none() {
            fallback = Some(tname.as_str());
        }
    }
    fallback.map(|s| s.to_string())
}

/// Smallest-enclosing-range callable for `(file, byte)`.
/// The callables of each file, in graph order, built once per run.
///
/// `enclosing_callable` used to scan every callable in the graph per
/// reference: on Zig's compiler (361k callables) that was 16 s of one
/// thread, a third of the run. The per-file list keeps the graph's order,
/// so the tie-break (the first of the smallest spans) is unchanged.
struct CallablesByFile<'g> {
    graph: &'g Graph,
    by_file: HashMap<cgg_core::FileId, Vec<&'g cgg_core::graph::CallableNode>>,
}

impl<'g> CallablesByFile<'g> {
    fn new(graph: &'g Graph) -> Self {
        let mut by_file: HashMap<cgg_core::FileId, Vec<&cgg_core::graph::CallableNode>> =
            HashMap::new();
        for c in graph.callables.values() {
            by_file.entry(c.file).or_default().push(c);
        }
        Self { graph, by_file }
    }
}

fn enclosing_callable(
    idx: &CallablesByFile<'_>,
    f: &FileFacts,
    byte: u32,
) -> Option<CallableId> {
    let mut best: Option<(&cgg_core::graph::CallableNode, u32)> = None;
    for &c in idx.by_file.get(&f.file)?.iter() {
        if c.start_byte > byte || c.end_byte < byte {
            continue;
        }
        let span = c.end_byte.saturating_sub(c.start_byte);
        match best {
            Some((_, sp)) if sp <= span => {}
            _ => best = Some((c, span)),
        }
    }
    best.map(|(c, _)| c.id)
}

/// Which side of an FFI boundary a symbol sits on.
///
/// This distinction did not exist before, and it inverts the meaning of
/// the finding: `#[no_mangle] extern "C" fn` is an **export**, called
/// from outside the analyzed tree and therefore unfalsifiably live,
/// whereas `[DllImport]` is an **import**, a call *out* of the tree that
/// says nothing about liveness. Both used to return the same family.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FfiDirection {
    Export,
    Import,
}

/// Classify an FFI symbol by family and direction.
///
/// Compares normalized attribute *keys* for equality rather than
/// substring-matching the raw text: `a.contains("jni")` previously
/// matched any annotation whose text happened to contain those three
/// letters.
pub fn classify_ffi(attrs: &[String]) -> Option<(&'static str, FfiDirection)> {
    use FfiDirection::{Export, Import};
    for attr in attrs {
        let raw = attr.trim();
        let key = raw
            .trim_start_matches("#[")
            .trim_start_matches('[')
            .trim_start_matches('@')
            .trim_end_matches(']');
        let key = key.split('(').next().unwrap_or(key);
        let key = key.split('=').next().unwrap_or(key).trim();
        let lower = key.to_ascii_lowercase();

        let hit = match lower.as_str() {
            "pyfunction" | "pymethods" | "pyclass" => Some(("pyo3", Export)),
            "wasm_bindgen" => Some(("wasm-bindgen", Export)),
            "napi" | "module_exports" => Some(("napi", Export)),
            "no_mangle" | "unsafe(no_mangle)" | "export_name" => Some(("c-abi", Export)),
            "extern:c" => Some(("c-abi", Export)),
            "uniffi::export" => Some(("uniffi", Export)),
            "unmanagedcallersonly" => Some(("c-abi", Export)),
            "jniexport" => Some(("jni", Export)),
            "dllexport" => Some(("c-abi", Export)),
            // Imports: a call leaving the tree.
            "dllimport" => Some(("pinvoke", Import)),
            "native" => Some(("jni", Import)),
            "link" => Some(("c-abi", Import)),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    None
}

fn detect_ffi_family(c: &cgg_core::graph::CallableNode) -> &'static str {
    // Only exports get a speculative cross-language peer edge: an
    // import is a call *out* of the tree and has no in-tree callee.
    match classify_ffi(&c.attributes) {
        Some((family, FfiDirection::Export)) => family,
        _ => "",
    }
}

/// Which source languages can plausibly call an export of this family.
///
/// `None` means the family is not restricted here (unchanged behaviour):
/// only the three families with a concrete, unambiguous binding
/// generator are narrowed, per the verified defect (14 of 19 Pass-B
/// edges on cgg-self were a `.pyi` stub linked to a `napi` export).
fn allowed_source_languages(family: &str) -> Option<&'static [&'static str]> {
    match family {
        "napi" => Some(&["javascript", "typescript"]),
        "pyo3" => Some(&["python"]),
        "c-abi" => Some(cgg_core::language_family("c")),
        _ => None,
    }
}

/// The owning type for a method/property/constructor/destructor, or
/// `None` for a free function (which has no owner to disagree about).
///
/// Deliberately narrower than [`owner_from_qn`] alone: that helper
/// returns the enclosing *module* segment even for a free function
/// (`names.rs` documents this — "callers that only want type owners can
/// compare and discard"), which would wrongly reject same-name free
/// functions in differently-named modules/crates across languages.
fn ffi_owner(c: &CallableNode) -> Option<&str> {
    match c.kind {
        CallableKind::Method
        | CallableKind::Constructor
        | CallableKind::Destructor
        | CallableKind::Property => owner_from_qn(&c.qualified_name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::graph::{CallableKind, CallableNode, FileRecord, Graph};
    use cgg_core::ids::{CallableId, FileId};
    use std::path::PathBuf;

    fn mk_graph() -> Graph {
        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("lib.rs"),
            language: "rust".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_file(FileRecord {
            id: FileId::new(1),
            path: PathBuf::from("app.py"),
            language: "python".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        // Rust FFI export
        g.add_callable(CallableNode {
            id: CallableId::new(0),
            qualified_name: "mylib::add".into(),
            simple_name: "add".into(),
            kind: CallableKind::Function,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 1,
            end_line: 3,
            start_byte: 0,
            end_byte: 50,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec!["#[pyfunction]".into()],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        // Python caller with same name (it imported the binding)
        g.add_callable(CallableNode {
            id: CallableId::new(1),
            qualified_name: "app.add".into(),
            simple_name: "add".into(),
            kind: CallableKind::Function,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 1,
            end_line: 2,
            start_byte: 0,
            end_byte: 30,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        g
    }

    /// Every FFI form the README and the `cgg` skill promise to detect,
    /// as `(attribute-as-written, family, direction)`.
    ///
    /// This table is the documented contract — "detect `#[pyfunction]`,
    /// `#[wasm_bindgen]`, `#[napi]`, `@JNI`, `[DllImport]`, `extern "C"`
    /// and link across language boundaries". Only the PyO3 row was
    /// exercised, so a regression in any other family was invisible.
    const DOCUMENTED_FORMS: &[(&str, &str, FfiDirection)] = &[
        ("#[pyfunction]", "pyo3", FfiDirection::Export),
        ("#[pymethods]", "pyo3", FfiDirection::Export),
        ("#[pyclass]", "pyo3", FfiDirection::Export),
        ("#[wasm_bindgen]", "wasm-bindgen", FfiDirection::Export),
        ("#[napi]", "napi", FfiDirection::Export),
        ("#[module_exports]", "napi", FfiDirection::Export),
        ("#[no_mangle]", "c-abi", FfiDirection::Export),
        ("#[export_name = \"x\"]", "c-abi", FfiDirection::Export),
        ("#[uniffi::export]", "uniffi", FfiDirection::Export),
        ("@JNIEXPORT", "jni", FfiDirection::Export),
        ("[UnmanagedCallersOnly]", "c-abi", FfiDirection::Export),
        // Recorded as the bare key; `__declspec(...)` is unwrapped by
        // the plugin, not here.
        ("dllexport", "c-abi", FfiDirection::Export),
        // Imports: a call leaving the tree.
        (
            "[DllImport(\"user32.dll\")]",
            "pinvoke",
            FfiDirection::Import,
        ),
        ("native", "jni", FfiDirection::Import),
        ("#[link(name = \"c\")]", "c-abi", FfiDirection::Import),
    ];

    #[test]
    fn every_documented_ffi_form_classifies() {
        for (attr, family, dir) in DOCUMENTED_FORMS {
            let got = classify_ffi(&[attr.to_string()]);
            let (gf, gd) = got.unwrap_or_else(|| {
                panic!("`{attr}` is documented as detected but classified as nothing")
            });
            assert_eq!(gf, *family, "`{attr}` classified into the wrong family");
            assert_eq!(
                std::mem::discriminant(&gd),
                std::mem::discriminant(dir),
                "`{attr}` classified with the wrong direction"
            );
        }
    }

    #[test]
    fn classification_ignores_attribute_case() {
        // Annotations arrive spelled the way each language spells them;
        // `[DllImport]` and `[dllimport]` are the same thing.
        assert!(classify_ffi(&["[DLLIMPORT]".into()]).is_some());
        assert!(classify_ffi(&["#[No_Mangle]".into()]).is_some());
    }

    #[test]
    fn an_unrelated_attribute_classifies_as_nothing() {
        for attr in [
            "#[derive(Debug)]",
            "@Override",
            "[Serializable]",
            "#[inline]",
        ] {
            assert!(
                classify_ffi(&[attr.to_string()]).is_none(),
                "`{attr}` must not be mistaken for an FFI marker"
            );
        }
        assert!(classify_ffi(&[]).is_none());
    }

    #[test]
    fn only_exports_advertise_a_family_for_peer_edges() {
        // An import is a call *out* of the tree with no in-tree callee,
        // so it must never seed a speculative cross-language edge.
        for (attr, _, dir) in DOCUMENTED_FORMS {
            let mut c = CallableNode {
                id: CallableId::new(0),
                qualified_name: "x".into(),
                simple_name: "x".into(),
                kind: CallableKind::Function,
                language: "rust".into(),
                file: FileId::new(0),
                start_line: 1,
                end_line: 1,
                start_byte: 0,
                end_byte: 1,
                signature_hint: String::new(),
                visibility: String::new(),
                attributes: vec![],
                synthetic: false,
                trait_impl_target: None,
                ..Default::default()
            };
            c.attributes = vec![attr.to_string()];
            let family = detect_ffi_family(&c);
            match dir {
                FfiDirection::Export => {
                    assert!(
                        !family.is_empty(),
                        "`{attr}` is an export and must name a family"
                    )
                }
                FfiDirection::Import => {
                    assert!(
                        family.is_empty(),
                        "`{attr}` is an import and must not seed a peer edge"
                    )
                }
            }
        }
    }

    #[test]
    fn wasm_bindgen_links_rust_to_javascript() {
        // The same shape as the PyO3 case, in a second family, so the
        // linker is exercised beyond one hard-coded key.
        let mut g = mk_graph();
        g.callables.get_mut(&CallableId::new(0)).unwrap().attributes =
            vec!["#[wasm_bindgen]".into()];
        let f = g.files.get_mut(&FileId::new(1)).unwrap();
        f.path = PathBuf::from("app.js");
        f.language = "javascript".into();
        g.callables.get_mut(&CallableId::new(1)).unwrap().language = "javascript".into();

        let out = link_ffi(&g, &[], 5);
        assert_eq!(out.edges.len(), 1, "one cross-language edge expected");
        assert!(matches!(out.edges[0].via, Via::Ffi(ref fam) if fam == "wasm-bindgen"));
    }

    // B4: `atexit(_fini)` hands an asm label over as a value. The call
    // `_fini()` is an FFI call; the value is not, and must not become one.
    #[test]
    fn a_value_reference_to_an_asm_label_is_not_an_ffi_call() {
        let mut g = mk_graph();
        for (id, lang) in [(0u32, "c"), (1, "asm")] {
            let f = g.files.get_mut(&FileId::new(id)).unwrap();
            f.language = lang.into();
        }
        for (id, qn, lang) in [(0u32, "start", "c"), (1, "_fini", "asm")] {
            let c = g.callables.get_mut(&CallableId::new(id)).unwrap();
            c.qualified_name = qn.into();
            c.simple_name = qn.into();
            c.language = lang.into();
            c.attributes.clear();
        }
        let mut facts = FileFacts::new(FileId::new(0), PathBuf::from("crt.c"), "c");
        facts.references.push(cgg_core::RefRecord {
            name: "_fini".into(),
            site_line: 1,
            site_byte: 10,
            ..Default::default()
        });
        facts.references.push(cgg_core::RefRecord {
            name: "_fini".into(),
            receiver_hint: cgg_core::VALUE_REF_HINT.into(),
            context: "atexit".into(),
            site_line: 2,
            site_byte: 20,
            ..Default::default()
        });
        // WS26: a value-position name (`ops.fini = _fini`) is not a call.
        facts.references.push(cgg_core::RefRecord {
            name: "_fini".into(),
            value_ref: true,
            site_line: 3,
            site_byte: 30,
            ..Default::default()
        });
        let out = link_ffi(&g, &[facts], 5);
        let sites: Vec<u32> = out.edges.iter().map(|e| e.site_byte).collect();
        assert_eq!(sites, vec![10], "{:?}", out.edges);
    }

    /// WS16: an asm `jg __dlsym` is a call to `__dlsym`, never to the C
    /// `dlsym` (a different symbol: the Mach-O prefix is ONE underscore),
    /// and a name with no C carrier still loses its single `_`.
    #[test]
    fn an_asm_call_strips_at_most_one_underscore_and_only_when_needed() {
        let mut g = mk_graph();
        let f = g.files.get_mut(&FileId::new(0)).unwrap();
        f.language = "asm".into();
        let f = g.files.get_mut(&FileId::new(1)).unwrap();
        f.language = "c".into();
        g.callables.clear();
        let node = |id: u32, name: &str, lang: &str, file: u32, b: u32| CallableNode {
            id: CallableId::new(id),
            qualified_name: name.into(),
            simple_name: name.into(),
            kind: CallableKind::Function,
            language: lang.into(),
            file: FileId::new(file),
            start_byte: b,
            end_byte: b + 100,
            ..Default::default()
        };
        g.add_callable(node(0, "dlsym", "asm", 0, 0));
        g.add_callable(node(1, "__dlsym", "c", 1, 0));
        g.add_callable(node(2, "dlsym", "c", 1, 200));
        g.add_callable(node(3, "init", "c", 1, 400));
        let mut facts = FileFacts::new(FileId::new(0), PathBuf::from("dlsym.s"), "asm");
        for (name, b) in [("__dlsym", 10u32), ("_init", 20)] {
            facts.references.push(cgg_core::RefRecord {
                name: name.into(),
                site_line: 1,
                site_byte: b,
                ..Default::default()
            });
        }
        let out = link_ffi(&g, &[facts], 5);
        let dsts: Vec<u64> = out.edges.iter().map(|e| e.dst.as_u64()).collect();
        assert_eq!(dsts, vec![1, 3], "{:?}", out.edges);
    }

    #[test]
    fn pyo3_cross_language_edge() {
        let g = mk_graph();
        let out = link_ffi(&g, &[], 5);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].src, CallableId::new(1));
        assert_eq!(out.edges[0].dst, CallableId::new(0));
        assert!(matches!(out.edges[0].via, Via::Ffi(ref f) if f == "pyo3"));
    }

    #[test]
    fn no_edge_same_language() {
        let mut g = mk_graph();
        // Change python callable to rust — should not emit FFI edge.
        g.callables.get_mut(&CallableId::new(1)).unwrap().language = "rust".into();
        let out = link_ffi(&g, &[], 5);
        assert!(out.edges.is_empty());
    }

    #[test]
    fn exports_and_imports_are_opposite_directions() {
        use FfiDirection::{Export, Import};
        assert_eq!(
            classify_ffi(&["#[no_mangle]".into()]),
            Some(("c-abi", Export))
        );
        assert_eq!(
            classify_ffi(&["#[pyfunction]".into()]),
            Some(("pyo3", Export))
        );
        assert_eq!(classify_ffi(&["extern:C".into()]), Some(("c-abi", Export)));
        // An import is a call *out* of the tree and says nothing about
        // whether anything here is used.
        assert_eq!(
            classify_ffi(&["[DllImport]".into()]),
            Some(("pinvoke", Import))
        );
        assert_eq!(classify_ffi(&["native".into()]), Some(("jni", Import)));
    }

    #[test]
    fn classification_is_key_exact_not_substring() {
        // `a.contains("jni")` used to match anything containing those
        // three letters.
        assert_eq!(classify_ffi(&["@InjniSomething".into()]), None);
        assert_eq!(classify_ffi(&["#[derive(Debug)]".into()]), None);
        assert_eq!(classify_ffi(&[]), None);
    }

    #[test]
    fn only_exports_get_a_speculative_peer_edge() {
        let mut n = CallableNode {
            id: CallableId::new(0),
            qualified_name: "x".into(),
            simple_name: "x".into(),
            language: "rust".into(),
            ..Default::default()
        };
        n.attributes = vec!["[DllImport]".into()];
        assert_eq!(detect_ffi_family(&n), "", "an import has no in-tree callee");
        n.attributes = vec!["#[no_mangle]".into()];
        assert_eq!(detect_ffi_family(&n), "c-abi");
    }

    /// A Python `.pyi` stub with the same method name AND the same
    /// owning-type name as a `napi`-exported Rust method must not be
    /// linked: `napi` glue is JS/TS, never Python, and a Python stub
    /// with a same-named class is (at best) mirroring an unrelated
    /// `pyo3` binding, not calling into this one.
    ///
    /// This is the confirmed defect (VERIFIED §1j / SPECS c7): before
    /// the language-family + owner checks, Pass B linked every
    /// other-language callable sharing a simple name, so this exact
    /// shape (owners equal, languages incompatible) produced a false
    /// edge.
    #[test]
    fn napi_export_does_not_link_a_python_stub_of_the_same_name() {
        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("graph.rs"),
            language: "rust".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_file(FileRecord {
            id: FileId::new(1),
            path: PathBuf::from("cgg_node.pyi"),
            language: "python".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        // napi-exported Rust method: Graph::callables
        g.add_callable(CallableNode {
            id: CallableId::new(0),
            qualified_name: "cgg_node::Graph::callables".into(),
            simple_name: "callables".into(),
            kind: CallableKind::Method,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 1,
            end_line: 3,
            start_byte: 0,
            end_byte: 50,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec!["#[napi]".into()],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        // Python stub with the SAME owner name ("Graph") and method
        // name — the case the owner check alone would let through.
        g.add_callable(CallableNode {
            id: CallableId::new(1),
            qualified_name: "cgg._cgg.Graph.callables".into(),
            simple_name: "callables".into(),
            kind: CallableKind::Method,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 1,
            end_line: 2,
            start_byte: 0,
            end_byte: 30,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });

        let out = link_ffi(&g, &[], 5);
        assert!(
            out.edges.is_empty(),
            "a napi export must not link a Python stub, even with a matching owner name: {:?}",
            out.edges
        );
    }

    /// A `pyo3`-exported free function must still link to a Python
    /// caller of the same name — the language-family and owner checks
    /// must not reject the case they exist to keep working.
    #[test]
    fn pyo3_export_links_a_python_caller_of_the_same_name() {
        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("lib.rs"),
            language: "rust".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_file(FileRecord {
            id: FileId::new(1),
            path: PathBuf::from("app.py"),
            language: "python".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(0),
            qualified_name: "mylib::analyze".into(),
            simple_name: "analyze".into(),
            kind: CallableKind::Function,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 1,
            end_line: 3,
            start_byte: 0,
            end_byte: 50,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec!["#[pyfunction]".into()],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(1),
            qualified_name: "app.analyze".into(),
            simple_name: "analyze".into(),
            kind: CallableKind::Function,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 1,
            end_line: 2,
            start_byte: 0,
            end_byte: 30,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });

        let out = link_ffi(&g, &[], 5);
        assert_eq!(
            out.edges.len(),
            1,
            "a python caller of a pyo3 export must still link"
        );
        assert_eq!(out.edges[0].src, CallableId::new(1));
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    #[test]
    fn kivy_binding_links_the_matching_python_method() {
        use cgg_core::RefRecord;

        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("ui.kv"),
            language: "kivy".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_file(FileRecord {
            id: FileId::new(1),
            path: PathBuf::from("popup.py"),
            language: "python".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(0),
            qualified_name: "FacingWizardPopup.on_release:3".into(),
            simple_name: "on_release".into(),
            kind: CallableKind::Method,
            language: "kivy".into(),
            file: FileId::new(0),
            start_line: 3,
            end_line: 3,
            start_byte: 0,
            end_byte: 80,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec!["kv-binding".into()],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(1),
            qualified_name: "popup.FacingWizardPopup.generate_program".into(),
            simple_name: "generate_program".into(),
            kind: CallableKind::Method,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 10,
            end_line: 20,
            start_byte: 0,
            end_byte: 40,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(2),
            qualified_name: "other.Other.generate_program".into(),
            simple_name: "generate_program".into(),
            kind: CallableKind::Method,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 40,
            end_line: 50,
            start_byte: 100,
            end_byte: 140,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });

        let mut facts = FileFacts::new(FileId::new(0), PathBuf::from("ui.kv"), "kivy");
        facts.references.push(RefRecord {
            name: "generate_program".into(),
            receiver_hint: "root".into(),
            site_line: 3,
            site_byte: 40,
            context: "FacingWizardPopup".into(),
            ..Default::default()
        });

        let out = link_ffi(&g, &[facts], 5);
        let kv: Vec<_> = out
            .edges
            .iter()
            .filter(|e| matches!(&e.via, Via::Ffi(s) if s == "kv-python"))
            .collect();
        assert_eq!(
            kv.len(),
            1,
            "expected one kv-python edge, got {:?}",
            out.edges
        );
        assert_eq!(kv[0].src, CallableId::new(0));
        assert_eq!(kv[0].dst, CallableId::new(1));
        assert_eq!(kv[0].confidence, Confidence::High);
    }

    #[test]
    fn app_root_links_to_the_widget_app_build_returns() {
        use cgg_core::{DefRecord, RefRecord};

        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("ui.kv"),
            language: "kivy".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_file(FileRecord {
            id: FileId::new(1),
            path: PathBuf::from("app.py"),
            language: "python".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(0),
            qualified_name: "kv.on_release:4".into(),
            simple_name: "on_release".into(),
            kind: CallableKind::Method,
            language: "kivy".into(),
            file: FileId::new(0),
            start_line: 4,
            end_line: 4,
            start_byte: 0,
            end_byte: 80,
            attributes: vec!["kv-binding".into()],
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(1),
            qualified_name: "app.Makera.run_macro".into(),
            simple_name: "run_macro".into(),
            kind: CallableKind::Method,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 20,
            end_line: 25,
            start_byte: 200,
            end_byte: 260,
            ..Default::default()
        });
        g.add_callable(CallableNode {
            id: CallableId::new(2),
            qualified_name: "other.Other.run_macro".into(),
            simple_name: "run_macro".into(),
            kind: CallableKind::Method,
            language: "python".into(),
            file: FileId::new(1),
            start_line: 40,
            end_line: 45,
            start_byte: 400,
            end_byte: 460,
            ..Default::default()
        });

        let mut kv = FileFacts::new(FileId::new(0), PathBuf::from("ui.kv"), "kivy");
        kv.references.push(RefRecord {
            name: "run_macro".into(),
            receiver_hint: "app.root".into(),
            site_line: 4,
            site_byte: 40,
            context: "app.root".into(),
            ..Default::default()
        });
        let mut py = FileFacts::new(FileId::new(1), PathBuf::from("app.py"), "python");
        py.definitions.push(DefRecord {
            simple_name: "build".into(),
            qualified_name: "app.MakeraApp.build".into(),
            start_byte: 10,
            end_byte: 80,
            base_types: vec!["App".into()],
            ..Default::default()
        });
        py.references.push(RefRecord {
            name: "Makera".into(),
            site_line: 12,
            site_byte: 40,
            ..Default::default()
        });

        let out = link_ffi(&g, &[kv, py], 5);
        let kv_edges: Vec<_> = out
            .edges
            .iter()
            .filter(|e| matches!(&e.via, Via::Ffi(s) if s == "kv-python"))
            .collect();
        assert_eq!(
            kv_edges.len(),
            1,
            "app.root should pick Makera.run_macro, got {:?}",
            out.edges
        );
        assert_eq!(kv_edges[0].dst, CallableId::new(1));
    }
}
