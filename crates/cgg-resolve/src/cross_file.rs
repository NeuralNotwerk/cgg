// Pipeline helpers thread run state explicitly rather than through a
// context struct, which keeps each stage's inputs visible at the call
// site. The arity is the point, not an accident.
#![allow(clippy::too_many_arguments)]
//! Cross-file scope-aware resolver.
//!
//! This is a lightweight companion to the stack-graphs resolver. It
//! walks each file's declared imports and, for every call-site whose
//! simple name matches an imported symbol (or an imported module's
//! member), emits a cross-file `CallEdge` with `confidence=Medium`
//! and `resolver="cross-file:imports"`.
//!
//! It is deliberately conservative: it emits an edge only when there's
//! an unambiguous imported target. Ambiguous cases are left alone
//! (either the stack-graphs resolver or the intra-file linker will
//! have already made a decision about them).
//!
//! Rules, per file:
//!
//! * Python — `from m import foo` + call `foo(...)` → edge to
//!   `m.foo`. `import m as mod` + call `mod.bar(...)` → edge to
//!   `m.bar`. Matching on the file whose qualified-name chain
//!   begins with `m`.
//! * JS / TS — `import { foo } from "./m.js"` and ESM aliases likewise.
//!
//! For languages where the extractor produces well-formed imports
//! (Task 4 does this for Python and Rust) the resolver is effective.
//! For languages where Task 4 only stubbed extraction, this pass is a
//! no-op.

use std::collections::{HashMap, HashSet};

use rayon::prelude::*;

use cgg_core::{
    FileFacts,
    audit::{AuditUnresolvedCall, UnresolvedReason},
    graph::{CallEdge, CallableKind, Confidence, Graph, Uncertainty, Via},
    ids::{CallableId, FileId, ResolverId},
};

use crate::kotlin_scope::{Named, Reach, Takes};
use crate::names::owner_from_qn;
use cgg_lang::plugins::include_path::{DYNAMIC_DIR_KIND, OWN_DIR_KIND};

/// The cause of a resolution that scored `confidence` with `targets`
/// callables, when nothing more specific is known: `None` at `high`, one
/// of several candidates, else bound by name alone.
pub(crate) fn cause_of(confidence: Confidence, targets: usize) -> Option<Uncertainty> {
    match confidence {
        Confidence::High => None,
        _ if targets > 1 => Some(Uncertainty::Candidates),
        _ => Some(Uncertainty::NameOnly),
    }
}

/// Std/core types whose bare name MUST NOT be captured by a local trait
/// impl in `by_owner_method` (c13, `ab2/SPECS.md`). `impl From<Foo> for
/// String` is indexed under the qualified-name owner `String` by
/// [`owner_from_qn`] exactly like an inherent method would be, so without
/// this list a local trait impl for a std type answers every bare
/// `String::from(..)` call in the tree. Verified false edge:
/// `String::from("root")` at
/// `/home/dev/Documents/Github/llmitm-v5/vmm/src/builder.rs:1192`
/// resolving to `clippy_tracing::<String as From<StripVisitor>>::from`.
const STD_CORE_TYPES: &[&str] = &[
    "String", "str", "Vec", "Option", "Result", "Box", "Arc", "Rc", "Cow", "HashMap",
    "HashSet", "BTreeMap", "BTreeSet", "VecDeque", "PathBuf", "Path", "OsString", "i8",
    "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "isize", "usize",
    "f32", "f64", "bool", "char", "()",
];

/// For `…::<T as Trait>::m`, the trait's bare name (`Trait`); `None` for
/// any other shape.
fn trait_of_impl_qn(qn: &str) -> Option<String> {
    let (prefix, _) = crate::names::split_last_segment(qn)?;
    let (_, owner) = crate::names::split_last_segment(prefix)?;
    let owner = owner.trim();
    if !(owner.starts_with('<') && owner.contains(" as ")) {
        return None;
    }
    let after = owner.split(" as ").nth(1)?;
    let bare = after.trim_end_matches('>').trim();
    let bare = bare.split('<').next().unwrap_or(bare);
    Some(bare.rsplit("::").next().unwrap_or(bare).to_string())
}

/// Base recorded by the Rust plugin for a type whose `Deref::Target` is
/// its own type parameter. Mirrors `cgg-lang`'s `rust_type_links`.
const DEREF_TO_ARG: &str = "#deref-arg";

/// Per-language index behind [`ScopedSimple`]: every definition by simple
/// name, as `(position of its file in the language's file list, id)`, in
/// file-list then declaration order.
struct ScopedIndex<'a> {
    files: &'a [(FileId, String)],
    by_name: HashMap<&'a str, Vec<(u32, CallableId)>>,
}

impl<'a> ScopedIndex<'a> {
    fn build(
        files: &'a [(FileId, String)],
        def_cids: &HashMap<FileId, Vec<(&'a str, CallableId)>>,
    ) -> Self {
        let mut by_name: HashMap<&'a str, Vec<(u32, CallableId)>> = HashMap::new();
        for (i, (fid, _)) in files.iter().enumerate() {
            for (simple, cid) in def_cids.get(fid).map(Vec::as_slice).unwrap_or(&[]) {
                by_name.entry(simple).or_default().push((i as u32, *cid));
            }
        }
        Self { files, by_name }
    }
}

/// The callables defined in files whose path contains one of a file's
/// import path fragments (`Text.Pandoc` → `*/text/pandoc*`), looked up by
/// simple name (step 1c).
///
/// Evaluated per name on demand. Building the whole map up front read
/// every file of the language against every fragment, for every file —
/// O(files² × fragments): 70 s of a 90 s `--jobs 1` run on a
/// 56k-callable PHP repo, 20 s of CPU on a 9k-file Go tree — while a file
/// queries only the names it calls. The answer for a name is the same
/// list, in the same order, the eager map held.
struct ScopedSimple<'a> {
    index: Option<&'a ScopedIndex<'a>>,
    fragments: Vec<String>,
    /// Whether the file at a position in the language's file list
    /// matches a fragment, memoized.
    matched: std::cell::RefCell<HashMap<u32, bool>>,
}

impl<'a> ScopedSimple<'a> {
    fn empty() -> Self {
        Self {
            index: None,
            fragments: Vec::new(),
            matched: Default::default(),
        }
    }

    fn new(index: &'a ScopedIndex<'a>, fragments: Vec<String>) -> Self {
        Self {
            index: Some(index),
            fragments,
            matched: Default::default(),
        }
    }

    /// The candidates named `name`, at most `cap` of them: `None` when
    /// there are none or more than `cap` (the caller treats both as no
    /// scoped answer, so counting stops at `cap + 1`).
    #[cfg(test)]
    fn get_capped(&self, name: &str, cap: usize) -> Option<Vec<CallableId>> {
        self.get_capped_by(name, cap, |_| None::<()>)
    }

    /// As [`Self::get_capped`], counting toward `cap` one per distinct
    /// `(file, k)` for the definitions where `callee` gives a key `k`
    /// (the overloads of one callee, one file and one qualified name, are
    /// one candidate: a class with nine constructors is one callee, not
    /// nine) and one per entry where it gives `None`, as the plain cap
    /// does.
    fn get_capped_by<K: Eq + std::hash::Hash>(
        &self,
        name: &str,
        cap: usize,
        callee: impl Fn(CallableId) -> Option<K>,
    ) -> Option<Vec<CallableId>> {
        let index = self.index?;
        if self.fragments.is_empty() {
            return None;
        }
        let defs = index.by_name.get(name)?;
        let mut matched = self.matched.borrow_mut();
        let mut out = Vec::new();
        let mut callees: std::collections::HashSet<(u32, K)> =
            std::collections::HashSet::new();
        let mut counted = 0usize;
        for (pos, cid) in defs {
            let hit = *matched.entry(*pos).or_insert_with(|| {
                let path = index.files[*pos as usize].1.as_str();
                self.fragments.iter().any(|f| path.contains(f.as_str()))
            });
            if hit {
                let new_candidate = match callee(*cid) {
                    Some(k) => callees.insert((*pos, k)),
                    None => true,
                };
                if new_candidate {
                    if counted == cap {
                        return None;
                    }
                    counted += 1;
                }
                out.push(*cid);
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

/// The `T` of a wasm-bindgen extern method `fn m(this: &T, …)`.
fn wasm_bindgen_method_owner(c: &cgg_core::graph::CallableNode) -> Option<String> {
    if !c
        .attributes
        .iter()
        .any(|a| a.contains("wasm_bindgen") && a.contains("method"))
    {
        return None;
    }
    let params = c.signature_hint.split_once('(')?.1;
    let first = params.split([',', ')']).next()?.trim();
    let ty = first
        .strip_prefix("this")?
        .trim_start()
        .strip_prefix(':')?
        .trim();
    let ty = ty.trim_start_matches('&').trim_start_matches("mut ").trim();
    let ty = ty.split('<').next()?.trim();
    let ty = ty.rsplit("::").next()?;
    ty.starts_with(char::is_uppercase).then(|| ty.to_string())
}

/// `--guess-unique-names`: the one callable named `r.name`, when binding
/// to it is a defensible guess. Every refusal mirrors a rule the default
/// resolver already keeps:
///
/// * a standard-library name (`iter`, `join`, `map_err`) is almost never
///   the workspace's one same-named method;
/// * `self`/`Self` and a typed receiver (uppercase — a type whose own
///   lookup already failed) never degrade to name matching;
/// * a path whose head is an external crate is a call into that crate —
///   judged on crate-root membership, so a hint that carries no `::` is
///   no loophole;
/// * a test-module helper is no production caller's target, and the
///   candidate must be reachable from the caller at all.
#[allow(clippy::too_many_arguments)]
fn unique_name_guess(
    graph: &Graph,
    r: &cgg_core::RefRecord,
    caller_file: FileId,
    caller_qn: Option<&str>,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    rust_path_heads: &RustPathVocab,
    workspace_owner_names: &std::collections::HashSet<String>,
    direct_imports: &HashMap<String, Vec<String>>,
    module_aliases: &HashMap<String, String>,
) -> Option<CallableId> {
    if r.receiver_hint == cgg_core::VALUE_REF_HINT
        || r.receiver_hint == cgg_core::STRING_REF_HINT
    {
        return None;
    }
    let [cid] = by_simple
        .get(&("rust".to_string(), r.name.clone()))?
        .as_slice()
    else {
        return None;
    };
    if cgg_core::stdlib::stdlib_names("rust")
        .is_some_and(|std| std.contains(r.name.as_str()))
    {
        return None;
    }
    let rh = r.receiver_hint.as_str();
    if matches!(rh, "self" | "Self") || rh.starts_with(char::is_uppercase) {
        return None;
    }
    let head = rh
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    let path_like = r.path_receiver || rh.starts_with(&format!("{head}::"));
    if !head.is_empty()
        && path_like
        && is_external_rust_head(
            head,
            rust_path_heads,
            workspace_owner_names,
            direct_imports,
            module_aliases,
            caller_qn,
        )
    {
        return None;
    }
    let in_tests = |qn: &str| {
        qn.split("::")
            .any(|seg| seg == "tests" || seg.ends_with("_tests"))
    };
    let target = graph.callables.get(cid)?;
    if in_tests(&target.qualified_name) && !caller_qn.is_some_and(in_tests) {
        return None;
    }
    rust_candidate_reachable(graph, *cid, caller_file, caller_qn, direct_imports)
        .then_some(*cid)
}

/// F6: the one in-graph declaration `T::name` when every candidate is an
/// implementation of workspace trait `T` (or that declaration itself).
///
/// The trait is read from `trait_impl_target` or, failing that, the
/// `<X as T>` wrapper in the qualified name. Candidates in test modules
/// (`tests`, `store_tests`) are left out of the vote — a stub impl there
/// says nothing about production dispatch — and synthetic closures never
/// vote. Any inherent method (no wrapper, not the declaration) makes the
/// set heterogeneous: an inherent `in_flight` and a trait's `in_flight`
/// share the name and the owner index, and are different calls. `None`
/// unless exactly one declaration exists, so a std trait (no declaration
/// node) keeps the cap.
fn homogeneous_trait_declaration(
    graph: &Graph,
    cids: &[CallableId],
    name: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Option<CallableId> {
    let is_test_module = |qn: &str| {
        crate::names::split_last_segment(qn).is_some_and(|(prefix, _)| {
            prefix
                .split("::")
                .any(|seg| seg == "tests" || seg.ends_with("_tests"))
        })
    };
    let mut trait_name: Option<String> = None;
    let mut impls = 0usize;
    for c in cids {
        let node = graph.callables.get(c)?;
        let qn = node.qualified_name.as_str();
        if qn.contains("closure_at_") || qn.contains("async_at_") || is_test_module(qn) {
            continue;
        }
        let t = node
            .trait_impl_target
            .clone()
            .or_else(|| trait_of_impl_qn(qn));
        let t = match t {
            Some(t) => {
                impls += 1;
                t
            }
            // Not an impl: only the trait's own declaration may stand here.
            None => owner_from_qn(qn)?.to_string(),
        };
        match &trait_name {
            None => trait_name = Some(t),
            Some(prev) if *prev == t => {}
            Some(_) => return None,
        }
    }
    let t = trait_name?;
    if impls == 0 {
        return None;
    }
    let decls: Vec<CallableId> = by_owner_method
        .get(&("rust".to_string(), t, name.to_string()))?
        .iter()
        .copied()
        .filter(|c| {
            graph.callables.get(c).is_some_and(|n| {
                !n.qualified_name.contains(" as ") && n.trait_impl_target.is_none()
            })
        })
        .collect();
    match decls.as_slice() {
        [d] => Some(*d),
        _ => None,
    }
}

/// True when `qn` is `…::Trait::m` with no impl wrapper and `Trait` is
/// one of `traits` — a declaration some sibling candidate implements.
fn is_trait_declaration_of(qn: &str, traits: &[String]) -> bool {
    if qn.contains(" as ") {
        return false;
    }
    let Some((prefix, _)) = crate::names::split_last_segment(qn) else {
        return false;
    };
    let owner = prefix.rsplit("::").next().unwrap_or(prefix);
    traits.iter().any(|t| t == owner)
}

/// True when `qn` is a Rust trait-impl callable (`<Owner as Trait>::method`)
/// whose owner is a std/core type. Such a callable MUST NOT be indexed
/// under the bare owner name in `by_owner_method`; it stays reachable
/// through the exact qualified-name lookup (`by_qn`) via an explicit
/// `<String as From<X>>::from(..)` receiver.
fn is_std_type_local_trait_impl(lang: &str, qn: &str) -> bool {
    if lang != "rust" {
        return false;
    }
    let Some((prefix, _simple)) = crate::names::split_last_segment(qn) else {
        return false;
    };
    let Some((_, owner_raw)) = crate::names::split_last_segment(prefix) else {
        return false;
    };
    let owner_raw = owner_raw.trim();
    if !(owner_raw.starts_with('<') && owner_raw.contains(" as ")) {
        return false;
    }
    STD_CORE_TYPES.contains(&crate::names::normalize_owner(owner_raw))
}

/// One duck-typed fan-out as emitted ([`CrossFileOutput::fanout_sets`]).
#[derive(Debug, Clone)]
pub struct FanoutSet {
    /// The calling callable.
    pub src: CallableId,
    pub site_byte: u32,
    /// The called name.
    pub name: String,
    /// The receiver as written (`this.repo`, `gesture`), which the
    /// facade/delegatee narrowing reads for which of the pair it names.
    pub receiver: String,
    /// The candidate set before the narrowing.
    pub cands: Vec<CallableId>,
}

/// Output of the cross-file resolver.
#[derive(Debug, Default)]
pub struct CrossFileOutput {
    pub edges: Vec<CallEdge>,
    /// Duck-typed fan-outs (`RECEIVER_METHOD_LANGS`) as emitted, per
    /// (caller, site, name):
    /// the candidate set before the facade/delegatee narrowing (fork.5),
    /// which runs as a post-pass once every file's edges exist — the
    /// delegating edge itself may be minted in this very pass.
    pub fanout_sets: Vec<FanoutSet>,
    /// Sites this pass saw but could not turn into an edge, and that no
    /// earlier pass recorded either. Currently only module-scope value
    /// references — see the `VALUE_REF_HINT` arm in [`resolve`].
    pub unresolved: Vec<AuditUnresolvedCall>,
    /// Handler-factory calls outside every callable and what this pass
    /// bound them to (`crate::factories`): with no caller there is no
    /// edge to carry the binding.
    pub top_level: Vec<crate::factories::TopLevelBinding>,
    /// `high` edges an earlier pass (`intra_file`) drew for a `self`/`this`
    /// call that are not certain once every file's classes are known: a
    /// class derived from the caller's overrides the member, or several
    /// ancestors declare it ([`self_call_doubts`]). The driver lowers
    /// them to `medium` (`guessed-type`).
    pub demoted: Vec<(CallableId, CallableId, u32)>,
    /// Edges an earlier pass drew from a C++ member's bare call to a
    /// function of its file that a member its class inherits hides
    /// (`crate::cpp_scope`). The driver removes them; `edges` holds the
    /// member.
    pub retracted: Vec<(CallableId, CallableId, u32)>,
}

/// The caller is a block of a Ruby spec (`it "x" do … end`), minted as a
/// callable by the plugin.
fn in_ruby_spec(graph: &Graph, caller: Option<CallableId>) -> bool {
    caller
        .and_then(|id| graph.callables.get(&id))
        .is_some_and(|c| {
            c.language == "ruby"
                && c.attributes.iter().any(|a| a == "synthetic")
                && graph
                    .files
                    .get(&c.file)
                    .is_some_and(|f| f.test_role.is_some())
        })
}

/// What a language calls the method a constructor call lands on.
///
/// `Widget(3)` names a class; the callable it enters is that class's
/// initializer. cgg has no node for a type, so without this mapping
/// "who constructs X?" is unanswerable — in the field report, 107
/// constructors had zero inbound edges out of 1206.
fn constructor_names(lang: &str) -> &'static [&'static str] {
    match lang {
        "python" => &["__init__"],
        "javascript" | "typescript" => &["constructor"],
        "php" => &["__construct"],
        "ruby" => &["initialize"],
        "swift" => &["init"],
        _ => &[],
    }
}

/// The method an instance-call `x(...)` enters when `x` is an object.
fn call_operator_names(lang: &str) -> &'static [&'static str] {
    match lang {
        "python" => &["__call__"],
        "php" => &["__invoke"],
        "ruby" => &["call"],
        _ => &[],
    }
}

/// Walk a type's declared bases looking for one that owns `method`.
///
/// Python resolves an inherited call through the MRO; cgg matched only
/// the instantiated class, so `w.apply()` on a subclass that inherits
/// `apply` produced no edge while `w.extra()` declared on the subclass
/// did. Bounded and visited-guarded: a base list read from syntax can be
/// cyclic, and depth is not evidence.
/// Store the bare type name: the owner index is keyed that way, and a
/// base is written as `generic.ObjectListView` or `Handler<T>` as often
/// as plainly.
pub(crate) fn push_bare_base(slot: &mut Vec<String>, b: &str) {
    let bare = b.split(['<', '[']).next().unwrap_or(b).trim();
    let bare = bare.rsplit(['.', ':', '\\']).next().unwrap_or(bare);
    if !bare.is_empty() && !slot.iter().any(|x| x == bare) {
        slot.push(bare.to_string());
    }
}

/// The classes that name each class as a base, per language: the reverse
/// of `bases_by_owner`, keyed the same way (bare names), each list sorted.
/// Only the languages whose bare calls `member_of_calling_class` binds.
fn derived_index(
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> HashMap<(String, String), Vec<String>> {
    derived_index_for(bases_by_owner, |lang| {
        matches!(lang, "java" | "apex" | "csharp")
    })
}

/// [`derived_index`] over the languages `keep` admits.
fn derived_index_for(
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    keep: impl Fn(&str) -> bool,
) -> HashMap<(String, String), Vec<String>> {
    let mut out: HashMap<(String, String), Vec<String>> = HashMap::new();
    for ((lang, owner), bases) in bases_by_owner {
        if !keep(lang.as_str()) {
            continue;
        }
        for b in bases {
            out.entry((lang.clone(), b.clone()))
                .or_default()
                .push(owner.clone());
        }
    }
    for v in out.values_mut() {
        v.sort();
        v.dedup();
    }
    out
}

/// The overrides of `method` below `owners`: the same-named methods the
/// classes deriving from them (by the recorded bases, transitively,
/// depth 8) declare, in breadth-first order. A bare call reaching the
/// declaration in `owners` dispatches at run time to any of them.
fn overrides_below(
    lang: &str,
    owners: &[&str],
    method: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    derived_by_base: &HashMap<(String, String), Vec<String>>,
) -> Vec<CallableId> {
    let mut out: Vec<CallableId> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = owners.iter().copied().collect();
    let mut frontier: Vec<&str> = owners.to_vec();
    for _ in 0..8 {
        let mut next: Vec<&str> = Vec::new();
        for t in frontier {
            let Some(derived) = derived_by_base.get(&(lang.to_string(), t.to_string()))
            else {
                continue;
            };
            for d in derived {
                if !seen.insert(d.as_str()) {
                    continue;
                }
                if let Some(v) = by_owner_method.get(&(
                    lang.to_string(),
                    d.clone(),
                    method.to_string(),
                )) {
                    for c in v {
                        if !out.contains(c) {
                            out.push(*c);
                        }
                    }
                }
                next.push(d.as_str());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    out
}

/// The overrides a call from `caller_file` can dispatch to: a test or
/// mock subclass's override (a file with a test role) only from test code.
/// Production code is not run on a test double, so an override in a test
/// file reached from a production caller is a test's substitution, not a
/// callee of the production call; a test caller keeps every override.
fn overrides_seen_from(
    graph: &Graph,
    caller_file: FileId,
    overrides: Vec<CallableId>,
) -> Vec<CallableId> {
    let is_test = |f: FileId| graph.files.get(&f).is_some_and(|r| r.test_role.is_some());
    if overrides.is_empty() || is_test(caller_file) {
        return overrides;
    }
    overrides
        .into_iter()
        .filter(|c| graph.callables.get(c).is_none_or(|n| !is_test(n.file)))
        .collect()
}

/// Copies of one class (the same qualified owner vendored into several
/// samples or modules), or same-named classes reached through a base
/// recorded by its bare name: the group the caller can see. A group is
/// one owner path in one directory — an overload set, or a C# partial
/// class split across files beside each other, stays together. The
/// group sharing the longest directory prefix with the caller wins; a
/// tie is ambiguous (`None`), never settled by indexing order.
fn nearest_class_copies(
    graph: &Graph,
    cids: &[CallableId],
    caller_file: FileId,
) -> Option<Vec<CallableId>> {
    let dir_of = |f: FileId| {
        graph
            .files
            .get(&f)
            .and_then(|r| r.path.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_default()
    };
    let mut groups: Vec<((String, std::path::PathBuf), Vec<CallableId>)> = Vec::new();
    for c in cids {
        let Some(n) = graph.callables.get(c) else {
            continue;
        };
        let owner = crate::names::split_last_segment(&n.qualified_name)
            .map(|(o, _)| o.to_string())
            .unwrap_or_default();
        let key = (owner, dir_of(n.file));
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => {
                if !v.contains(c) {
                    v.push(*c);
                }
            }
            None => groups.push((key, vec![*c])),
        }
    }
    if groups.len() <= 1 {
        return groups.pop().map(|(_, v)| v);
    }
    let caller_dir = dir_of(caller_file);
    let shared = |d: &std::path::Path| {
        d.components()
            .zip(caller_dir.components())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let best = groups.iter().map(|((_, d), _)| shared(d)).max()?;
    let mut winners = groups.into_iter().filter(|((_, d), _)| shared(d) == best);
    let first = winners.next()?;
    if winners.next().is_some() {
        return None;
    }
    Some(first.1)
}

/// What [`qn_copies_near`] reads of the calling file.
struct CopyScope<'a> {
    caller_file: FileId,
    file_pkgs: &'a HashMap<FileId, String>,
    /// PHP: the namespace of each callable (`""`: the global one).
    php_pkgs: &'a HashMap<CallableId, &'a str>,
    direct_imports: &'a HashMap<String, Vec<String>>,
    unqualified_prefixes: &'a [String],
    fanout_cap: usize,
}

impl CopyScope<'_> {
    /// Whether the calling file sees package `pkg`: its own, or one it
    /// imports a name of or imports whole.
    fn sees_package(&self, pkg: &str) -> bool {
        let under = |path: &str| {
            path == pkg
                || path.strip_prefix(pkg).is_some_and(|rest| {
                    rest.starts_with(['.', '\\']) || rest.starts_with("::")
                })
        };
        self.file_pkgs
            .get(&self.caller_file)
            .is_some_and(|p| p == pkg)
            || self.unqualified_prefixes.iter().any(|p| {
                let p = p.trim_end_matches(['*', '_']).trim_end_matches(['.', ':']);
                p == pkg
            })
            || self.direct_imports.values().flatten().any(|q| under(q))
    }
}

/// A Rust callable and its `#[cfg]` twins: every callable of the same
/// file and qualified name (`by_qn` keeps one of them). Bound together,
/// as an overload set, never one picked by indexing order.
fn rust_cfg_twins(
    graph: &Graph,
    cid: CallableId,
    by_full_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Vec<CallableId> {
    let Some(n) = graph.callables.get(&cid) else {
        return vec![cid];
    };
    if n.language != "rust" {
        return vec![cid];
    }
    let Some(owner) = crate::names::full_owner_from_qn(&n.qualified_name) else {
        return vec![cid];
    };
    // A macro and a function may share a name; neither is the other's twin.
    let is_macro =
        |n: &cgg_core::graph::CallableNode| n.attributes.iter().any(|a| a == "macro");
    let twins: Vec<CallableId> = by_full_owner_method
        .get(&(n.language.clone(), owner.to_string(), n.simple_name.clone()))
        .map(|v| {
            v.iter()
                .copied()
                .filter(|c| {
                    graph.callables.get(c).is_some_and(|m| {
                        m.file == n.file
                            && m.qualified_name == n.qualified_name
                            && is_macro(m) == is_macro(n)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if twins.len() < 2 || !twins.contains(&cid) {
        return vec![cid];
    }
    twins
}

/// The copies of `cid`'s qualified name a path lookup means. `by_qn`
/// keeps one callable per qualified name, the one indexed last, so an
/// exact path (`Util.go()`) written against a class copied into several
/// directories bound whichever copy came last.
///
/// A name one file carries is `cid` itself (an overload set is expanded
/// later). Carriers in files of different packages are distinct
/// declarations, not copies: only those whose package the caller sees
/// (its own, or one it imports) remain, and when that settles nothing the
/// lookup's own answer stands — except in PHP, where the caller's `use`
/// and namespace name one class exactly (`libscope::PhpIndex`, asked
/// first): a class of the name in another namespace is none of the
/// caller's, so the call stays unbound. Copies — one package, or none declared —
/// narrow to the group nearest the caller (`nearest_class_copies`); a
/// tie, or a nearest group over the fan-out cap, is ambiguous (`None`).
fn qn_copies_near(
    graph: &Graph,
    cid: CallableId,
    multi_file_qns: &std::collections::HashSet<(String, String)>,
    by_full_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    scope: &CopyScope<'_>,
) -> Option<Vec<CallableId>> {
    let Some(n) = graph.callables.get(&cid) else {
        return Some(vec![cid]);
    };
    if !multi_file_qns.contains(&(n.language.clone(), n.qualified_name.clone())) {
        return Some(vec![cid]);
    }
    let Some(owner) = crate::names::full_owner_from_qn(&n.qualified_name) else {
        return Some(vec![cid]);
    };
    let mut all: Vec<CallableId> = by_full_owner_method
        .get(&(n.language.clone(), owner.to_string(), n.simple_name.clone()))
        .map(|v| {
            v.iter()
                .copied()
                .filter(|c| {
                    graph
                        .callables
                        .get(c)
                        .is_some_and(|m| m.qualified_name == n.qualified_name)
                })
                .collect()
        })
        .unwrap_or_default();
    if all.len() < 2 {
        return Some(vec![cid]);
    }
    let php = n.language == "php";
    let pkg_of = |c: &CallableId| {
        if php {
            return scope.php_pkgs.get(c).copied().unwrap_or("");
        }
        graph
            .callables
            .get(c)
            .and_then(|m| scope.file_pkgs.get(&m.file))
            .map(String::as_str)
            .unwrap_or("")
    };
    let pkgs: std::collections::BTreeSet<&str> = all.iter().map(pkg_of).collect();
    if pkgs.len() > 1 {
        let seen: Vec<CallableId> = all
            .iter()
            .copied()
            .filter(|c| {
                let p = pkg_of(c);
                !p.is_empty() && scope.sees_package(p)
            })
            .collect();
        if seen.is_empty() || seen.len() == all.len() {
            return (!php).then(|| vec![cid]);
        }
        all = seen;
        if all.len() < 2 {
            return Some(all);
        }
    }
    // Copies distance cannot settle: when exactly one of them is a
    // bodiless declaration (a Kotlin `expect`, an interface stub beside
    // its platform bodies), that declaration is the one callee.
    let declaration = || {
        let decls: Vec<CallableId> = all
            .iter()
            .copied()
            .filter(|c| {
                graph
                    .callables
                    .get(c)
                    .is_some_and(|m| m.attributes.iter().any(|a| a == "abstract"))
            })
            .collect();
        (decls.len() == 1).then_some(decls)
    };
    let Some(near) = nearest_class_copies(graph, &all, scope.caller_file) else {
        return declaration();
    };
    if near.len() <= scope.fanout_cap || one_method(graph, &near, scope.fanout_cap) {
        Some(near)
    } else {
        declaration()
    }
}

/// Java/C#: a bare name is a member of the calling class or one it
/// inherits before any static import (JLS 15.12.1) — the whole overload
/// set, wherever in the class's files it is declared.
///
/// * The calling class is its qualified owner path, not its bare name:
///   a nested `X._Fields` reaches its own `_Fields.findByThriftId`, never
///   every generated class's `_Fields` (FINDINGS R17).
/// * Copies of the class (one qualified name in several samples) are
///   narrowed to the caller's copy (`nearest_class_copies`, R18).
/// * A member that a class derived from the calling class overrides is a
///   virtual call with several bodies: the member and those overrides, as
///   the bare-name fan-out bound them before (R20) — never the
///   declaration alone, which left each override looking uncalled. Over
///   `--fanout-cap` the call is refused and recorded as capped.
///
/// `None`: nothing in the class or its bases; `Some(None)`: refused.
#[allow(clippy::too_many_arguments)]
fn member_of_calling_class(
    graph: &Graph,
    lang: &str,
    name: &str,
    caller_qn: &str,
    caller_file: FileId,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    derived_by_base: &HashMap<(String, String), Vec<String>>,
    fanout_cap: usize,
    capped: &mut u32,
    // Set when the member is structurally certain: declared by the
    // calling class itself (its exact owner path) with nothing below it
    // overriding it, or inherited from a base that, like the calling
    // class, is the only type of its name (`CertainCtx`).
    cert: &CertainCtx<'_>,
    certain: &mut bool,
    // The call's argument count and the signatures it is read against
    // (see [`OverloadFit`]).
    fit: &OverloadFit<'_>,
) -> Option<Option<Vec<CallableId>>> {
    let (own_path, _) = crate::names::split_last_segment(caller_qn)?;
    let own = owner_from_qn(caller_qn)?;
    let owner_path_of = |c: &CallableId| {
        graph
            .callables
            .get(c)
            .and_then(|n| crate::names::split_last_segment(&n.qualified_name))
            .map(|(o, _)| o.to_string())
    };
    let direct: Vec<CallableId> = by_owner_method
        .get(&(lang.to_string(), own.to_string(), name.to_string()))
        .map(|v| {
            v.iter()
                .copied()
                .filter(|c| owner_path_of(c).as_deref() == Some(own_path))
                .collect()
        })
        .unwrap_or_default();
    // Java, C#, Kotlin, Groovy, Swift, Apex and QL look an overload up
    // among the members the class declares and inherits: when none of the
    // calling class's own overloads can take the call's argument count,
    // the callee is an inherited one that can (`log("x")` in a class
    // declaring only `log(a, b)` is its base's `log(s)`). Nothing fitting
    // up the chain leaves the class's own set, as before.
    let own_fits = direct.is_empty() || fit.any_fits(graph, &direct);
    let own_class = !direct.is_empty() && own_fits;
    let found = if direct.is_empty() {
        resolve_via_bases_fitting(lang, own, name, by_owner_method, bases_by_owner, |v| {
            fit.any_fits(graph, v)
        })
        .or_else(|| resolve_via_bases(lang, own, name, by_owner_method, bases_by_owner))?
    } else if !own_fits {
        match resolve_via_bases_fitting(
            lang,
            own,
            name,
            by_owner_method,
            bases_by_owner,
            |v| fit.any_fits(graph, v),
        ) {
            Some(inherited) => inherited,
            None => {
                // No inherited overload fits either: the class's own set
                // stands, read as before.
                return member_of_calling_class(
                    graph,
                    lang,
                    name,
                    caller_qn,
                    caller_file,
                    by_owner_method,
                    bases_by_owner,
                    derived_by_base,
                    fanout_cap,
                    capped,
                    cert,
                    certain,
                    &OverloadFit::NONE,
                );
            }
        }
    } else {
        direct
    };
    let Some(set) = nearest_class_copies(graph, &found, caller_file) else {
        return Some(None);
    };
    // A member a class derived from the CALLING class overrides is a
    // virtual call (`this` is the caller's class or below it — never a
    // sibling): the set is the member and those overrides, bounded by the
    // fan-out cap like any other several-bodied call; over the cap it is
    // refused and recorded.
    let mut overrides = overrides_seen_from(
        graph,
        caller_file,
        overrides_below(lang, &[own], name, by_owner_method, derived_by_base),
    );
    // A C# member that is not `virtual` is hidden by a derived class's
    // `new` member of its name, never overridden: the call is the
    // member's alone.
    if !overrides.is_empty()
        && !set.iter().any(|c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| dispatched_member(graph, n, &overrides))
        })
    {
        overrides.clear();
    }
    if overrides.is_empty() {
        *certain = if own_class {
            cert.path(&set)
        } else {
            cert.owner_name(lang, own)
                && cert.owner(&set)
                && cert.bases_anchored(own, bases_by_owner)
                && one_declaring_ancestor(
                    lang,
                    own,
                    name,
                    by_owner_method,
                    bases_by_owner,
                )
        };
        return Some(Some(set));
    }
    let mut set = set;
    for c in overrides {
        if !set.contains(&c) {
            set.push(c);
        }
    }
    if set.len() > fanout_cap {
        *capped = set.len() as u32;
        return Some(None);
    }
    Some(Some(set))
}

/// The call's argument count in a language that overloads across a class
/// and its bases, and the signatures to read it against: whether an
/// overload set has a member that can take the call. One-sided like
/// [`narrow_by_arity`]: an unreadable parameter list fits.
pub(crate) struct OverloadFit<'a> {
    arity: Option<u32>,
    signatures: Option<&'a HashMap<CallableId, &'a str>>,
    language: &'a str,
    /// Kotlin: the call ends in a lambda (`f { … }`).
    trailing_lambda: bool,
}

/// Whether the last parameter of a Java or Groovy method is a Groovy
/// `Closure`: a class, to which no Kotlin lambda converts.
fn ends_in_closure(sig: &str) -> bool {
    let list = sig.rsplit_once('(').map_or("", |(_, l)| l);
    let last = list.split(')').next().unwrap_or("");
    let ty = last.rsplit(',').next().unwrap_or("").split_whitespace();
    let words: Vec<&str> = ty.collect();
    words.len() > 1
        && words[..words.len() - 1].iter().any(|w| {
            let head = w.split('<').next().unwrap_or(w);
            head == "Closure" || head == "groovy.lang.Closure"
        })
}

impl<'a> OverloadFit<'a> {
    const NONE: OverloadFit<'static> = OverloadFit {
        arity: None,
        signatures: None,
        language: "",
        trailing_lambda: false,
    };

    /// Read only in [`crate::intra_file::inherits_overloads`] languages.
    pub(crate) fn new(
        lang: &'a str,
        arity: Option<u32>,
        signatures: &'a HashMap<CallableId, &'a str>,
    ) -> Self {
        OverloadFit {
            arity: arity.filter(|_| crate::intra_file::inherits_overloads(lang)),
            signatures: Some(signatures),
            language: lang,
            trailing_lambda: false,
        }
    }

    /// With the call's argument labels ([`RefRecord::arg_labels`]).
    fn labelled(mut self, labels: &[String]) -> Self {
        self.trailing_lambda =
            self.language == "kotlin" && labels.last().is_some_and(|l| l == "{");
        self
    }

    /// Whether some member of `cids` can take the call (always, when the
    /// count is unknown).
    pub(crate) fn any_fits(&self, graph: &Graph, cids: &[CallableId]) -> bool {
        let Some(n) = self.arity else {
            return true;
        };
        cids.iter().any(|c| {
            graph.callables.get(c).is_none_or(|node| {
                let sig = self
                    .signatures
                    .and_then(|s| s.get(c).copied())
                    .unwrap_or(node.signature_hint.as_str());
                if self.trailing_lambda
                    && matches!(node.language.as_str(), "java" | "groovy")
                    && ends_in_closure(sig)
                {
                    return false;
                }
                !crate::type_hints::rejects_arity(sig, n)
                    // Defaults only make arguments optional.
                    || crate::type_hints::override_inherits_defaults(self.language, sig)
                        && crate::type_hints::arity_range(sig)
                            .is_none_or(|(_, max)| max.is_none_or(|m| n <= m))
            })
        })
    }
}

/// Whether the calling class declares `name` but none of its overloads
/// can take the call, while an inherited one can.
fn inherited_overload_only(
    graph: &Graph,
    lang: &str,
    name: &str,
    caller_qn: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    fit: &OverloadFit<'_>,
) -> bool {
    let (Some((own_path, _)), Some(own)) = (
        crate::names::split_last_segment(caller_qn),
        owner_from_qn(caller_qn),
    ) else {
        return false;
    };
    let direct: Vec<CallableId> = by_owner_method
        .get(&(lang.to_string(), own.to_string(), name.to_string()))
        .map(|v| {
            v.iter()
                .copied()
                .filter(|c| {
                    graph
                        .callables
                        .get(c)
                        .and_then(|n| crate::names::split_last_segment(&n.qualified_name))
                        .is_some_and(|(o, _)| o == own_path)
                })
                .collect()
        })
        .unwrap_or_default();
    !direct.is_empty()
        && !fit.any_fits(graph, &direct)
        && resolve_via_bases_fitting(
            lang,
            own,
            name,
            by_owner_method,
            bases_by_owner,
            |v| fit.any_fits(graph, v),
        )
        .is_some()
}

/// [`resolve_via_bases`], passing over a level whose same-named members
/// `fits` rejects (none can take the call's argument count): the nearest
/// ancestor with a fitting overload.
fn resolve_via_bases_fitting(
    lang: &str,
    owner: &str,
    method: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    fits: impl Fn(&[CallableId]) -> bool,
) -> Option<Vec<CallableId>> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut frontier: Vec<String> = vec![owner.to_string()];
    for _ in 0..8 {
        let mut next: Vec<String> = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            if t != owner
                && let Some(cids) = by_owner_method.get(&(
                    lang.to_string(),
                    t.clone(),
                    method.to_string(),
                ))
                && !cids.is_empty()
                && fits(cids)
            {
                return Some(cids.clone());
            }
            if let Some(bases) = bases_by_owner.get(&(lang.to_string(), t)) {
                next.extend(bases.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    None
}

fn resolve_via_bases(
    lang: &str,
    owner: &str,
    method: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> Option<Vec<CallableId>> {
    let _sp = cgg_core::profile::span("xfile::via-bases");
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut frontier: Vec<String> = vec![owner.to_string()];
    for _ in 0..8 {
        let mut next: Vec<String> = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            if t != owner
                && let Some(cids) = by_owner_method.get(&(
                    lang.to_string(),
                    t.clone(),
                    method.to_string(),
                ))
                && !cids.is_empty()
            {
                return Some(cids.clone());
            }
            if let Some(bases) = bases_by_owner.get(&(lang.to_string(), t)) {
                next.extend(bases.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    None
}

/// The class declarations of the languages whose plugins record no
/// `ClassDecl` but a `class-bases` view ref per class
/// (`cgg_lang::plugins::CLASS_BASES_KIND`): `(language, simple class
/// name)` to the bases its declarations name (last segment, type
/// arguments dropped; `None` for a computed base such as a mixin call).
#[derive(Default)]
pub(crate) struct SuperChains {
    classes: HashMap<(String, String), Vec<Option<String>>>,
}

/// What [`SuperChains::walk`] found for `super.m()`.
pub(crate) enum SuperWalk {
    /// The nearest level of the chain declaring `m`.
    Found(Vec<CallableId>),
    /// Every class of the chain is recorded or outside the tree, none
    /// declares `m`, and the chain ends in plain base names: `m` is
    /// outside the tree.
    LeavesTree,
    /// The calling class is not recorded, or the chain passes a computed
    /// base: the earlier readings stand.
    Unknown,
}

impl SuperChains {
    pub(crate) fn build(facts: &[FileFacts]) -> Self {
        let mut out = SuperChains::default();
        for f in facts {
            if !matches!(
                f.language.as_str(),
                "javascript" | "typescript" | "dart" | "swift" | "objc"
            ) {
                continue;
            }
            for v in &f.view_refs {
                if v.kind != cgg_lang::plugins::CLASS_BASES_KIND {
                    continue;
                }
                // Swift records the full path (`Outer.Inner`); the walk
                // reads simple names.
                let name = v.name.rsplit(['.', ':']).next().unwrap_or(&v.name);
                let slot = out
                    .classes
                    .entry((f.language.clone(), name.to_string()))
                    .or_default();
                for b in v.detail.lines() {
                    let b = b.trim();
                    if b.is_empty() {
                        continue;
                    }
                    let read = if b.contains('(') {
                        None
                    } else {
                        let b = b.split('<').next().unwrap_or(b).trim();
                        Some(b.rsplit('.').next().unwrap_or(b).trim().to_string())
                    };
                    if !slot.contains(&read) {
                        slot.push(read);
                    }
                }
            }
        }
        out
    }

    /// `super.<method>()` from a member of `own`: the chain's nearest
    /// declaring level, breadth first, depth 8, through the recorded
    /// declarations and the bases methods carry.
    pub(crate) fn walk(
        &self,
        lang: &str,
        own: &str,
        method: &str,
        by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
        bases_by_owner: &HashMap<(String, String), Vec<String>>,
    ) -> SuperWalk {
        let own = own.rsplit(['.', ':']).next().unwrap_or(own);
        let key = |t: &str| (lang.to_string(), t.to_string());
        if !self.classes.contains_key(&key(own)) {
            return SuperWalk::Unknown;
        }
        let mut seen: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        let mut frontier: Vec<String> = vec![own.to_string()];
        for _ in 0..8 {
            let mut found: Vec<CallableId> = Vec::new();
            let mut next: Vec<String> = Vec::new();
            for t in std::mem::take(&mut frontier) {
                if !seen.insert(t.clone()) {
                    continue;
                }
                if t != own
                    && let Some(cids) = by_owner_method.get(&(
                        lang.to_string(),
                        t.clone(),
                        method.to_string(),
                    ))
                    && !cids.is_empty()
                {
                    for c in cids {
                        if !found.contains(c) {
                            found.push(*c);
                        }
                    }
                    continue;
                }
                for b in self.classes.get(&key(&t)).into_iter().flatten() {
                    match b {
                        Some(b) => next.push(b.clone()),
                        None => return SuperWalk::Unknown,
                    }
                }
                for b in bases_by_owner.get(&key(&t)).into_iter().flatten() {
                    if b.contains('(') {
                        return SuperWalk::Unknown;
                    }
                    next.push(b.clone());
                }
            }
            if !found.is_empty() {
                return SuperWalk::Found(found);
            }
            if next.is_empty() {
                return SuperWalk::LeavesTree;
            }
            frontier = next;
        }
        SuperWalk::Unknown
    }
}

/// [`resolve_via_bases`], keeping every declaring base of the nearest
/// level rather than the first: QL's unqualified `super.m()` names no
/// base, so two bases declaring `m` are both candidates. In base order.
fn resolve_via_bases_all(
    graph: &Graph,
    lang: &str,
    owner: &str,
    method: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> Option<Vec<CallableId>> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    seen.insert(owner.to_string());
    let mut frontier: Vec<String> = bases_by_owner
        .get(&(lang.to_string(), owner.to_string()))
        .cloned()
        .unwrap_or_default();
    for _ in 0..8 {
        let mut found: Vec<CallableId> = Vec::new();
        let mut next: Vec<String> = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            match by_owner_method
                .get(&(lang.to_string(), t.clone(), method.to_string()))
                .filter(|c| !c.is_empty())
            {
                Some(cids) => {
                    for c in cids {
                        if !found.contains(c) {
                            found.push(*c);
                        }
                    }
                }
                None => {
                    if let Some(bases) = bases_by_owner.get(&(lang.to_string(), t)) {
                        next.extend(bases.iter().cloned());
                    }
                }
            }
        }
        if !found.is_empty() {
            // A base's definition that another candidate's class
            // overrides is not what `super` reaches: the most specific
            // definitions are (`class D extends Impl, Base` where `Impl`
            // overrides `Base`'s `m`).
            if found.len() > 1 {
                let owners: Vec<Option<String>> =
                    found.iter().map(|c| owner_of_callable(graph, *c)).collect();
                let kept: Vec<CallableId> = found
                    .iter()
                    .zip(&owners)
                    .filter(|(_, o)| {
                        let Some(o) = o.as_deref() else { return true };
                        !owners.iter().flatten().any(|other| {
                            other != o && has_ancestor(lang, other, o, bases_by_owner)
                        })
                    })
                    .map(|(c, _)| *c)
                    .collect();
                if !kept.is_empty() {
                    return Some(kept);
                }
            }
            return Some(found);
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    None
}

/// The short owner name of a callable (`C` of `M::C::m`).
fn owner_of_callable(graph: &Graph, c: CallableId) -> Option<String> {
    let n = graph.callables.get(&c)?;
    owner_from_qn(&n.qualified_name).map(str::to_string)
}

/// Whether `ancestor` is up `owner`'s declared base chain (depth 8).
fn has_ancestor(
    lang: &str,
    owner: &str,
    ancestor: &str,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> bool {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut frontier = vec![owner.to_string()];
    for _ in 0..8 {
        let mut next = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            for b in bases_by_owner
                .get(&(lang.to_string(), t))
                .map(Vec::as_slice)
                .unwrap_or(&[])
            {
                if b == ancestor {
                    return true;
                }
                next.push(b.clone());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    false
}

/// Parameter names a signature accepts, and whether it takes `**kwargs`.
///
/// Parsed from `signature_hint`, which the extractors already record —
/// no new extraction, and no attempt to be a type checker. `None` means
/// "cannot tell", and every caller treats that as "accepts anything".
fn accepted_params(sig: &str) -> Option<(std::collections::HashSet<String>, bool)> {
    let open = sig.find('(')?;
    let rest = &sig[open + 1..];
    let mut depth = 0i32;
    let mut end = rest.len();
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                end = i;
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    let mut names = std::collections::HashSet::new();
    let mut star_star = false;
    let mut depth = 0i32;
    let mut cur = String::new();
    fn flush(
        cur: &mut String,
        names: &mut std::collections::HashSet<String>,
        star_star: &mut bool,
    ) {
        let t = cur.trim();
        if t.starts_with("**") {
            *star_star = true;
        } else {
            let name = t
                .trim_start_matches('*')
                .split([':', '='])
                .next()
                .unwrap_or("")
                .trim();
            if !name.is_empty() {
                names.insert(name.to_string());
            }
        }
        cur.clear();
    }
    for c in rest[..end].chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' | '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth <= 0 => flush(&mut cur, &mut names, &mut star_star),
            _ => cur.push(c),
        }
    }
    flush(&mut cur, &mut names, &mut star_star);
    Some((names, star_star))
}

/// Whether `sig` could accept a call passing these keyword names.
///
/// Deliberately one-sided: it returns `false` only when a keyword is
/// provably not a parameter and the signature has no `**kwargs`. An
/// unparseable signature, or one cgg has no hint for, accepts anything —
/// narrowing fan-out must not become a way to lose real edges.
fn signature_accepts(sig: &str, kwargs: &[String]) -> bool {
    if kwargs.is_empty() || sig.is_empty() {
        return true;
    }
    let Some((params, star_star)) = accepted_params(sig) else {
        return true;
    };
    if star_star || params.is_empty() {
        return true;
    }
    kwargs.iter().all(|k| params.contains(k))
}

/// The default duck-typing fan-out cap.
///
/// When a method call's receiver type is unknown, cgg emits an edge to
/// every same-named method it can see. Past a handful that stops being
/// informative and starts being noise, so the set is dropped — but the
/// drop is recorded (`fanout-cap-exceeded`), never silent.
pub const DEFAULT_FANOUT_CAP: usize = 5;

/// Best-effort "owning module path" for a Rust file, used only to
/// resolve `self::`/`super::` in that file's own `use`/`pub use`
/// imports back to a workspace-qualified path.
///
/// The Rust plugin states it (`FileFacts::module_path`). Facts without it
/// recover it from the file's own definitions: every definition's
/// `qualified_name` is `crate_root::mod_a::mod_b::(Type::)leaf`, so the
/// longest common prefix across all of them, with each one's own leaf
/// dropped, is the module (or, for a file of one `impl` block, the type: a
/// `self::` import then matches nothing). A file with no definitions of its
/// own falls back to the crate root.
fn rust_own_module(facts: &FileFacts, crate_root: &str) -> String {
    if let Some(m) = facts.module_path.as_deref().filter(|m| !m.is_empty()) {
        return m.to_string();
    }
    let mut prefix: Option<Vec<&str>> = None;
    for d in &facts.definitions {
        let mut segs: Vec<&str> = d.qualified_name.split("::").collect();
        segs.pop(); // drop this definition's own leaf name
        prefix = Some(match prefix {
            None => segs,
            Some(p) => {
                let common = p
                    .iter()
                    .zip(segs.iter())
                    .take_while(|(a, b)| a == b)
                    .count();
                p[..common].to_vec()
            }
        });
    }
    match prefix {
        Some(p) if !p.is_empty() => p.join("::"),
        _ => crate_root.to_string(),
    }
}

/// Rewrite a Rust `use`/`pub use` path's leading `crate`, `self`, or
/// `super` segment into a workspace-qualified path — the form
/// definitions' `qualified_name` (and therefore `by_qn`/`reexports`)
/// are keyed on. The Rust plugin emits these sentinels verbatim
/// (`ImportRecord` is documented as "not yet interpreted"); resolution
/// is this crate's job. Any other leading segment (an external crate,
/// or a sibling module named literally) is left untouched.
pub(crate) fn rewrite_rust_use_path(
    path: &str,
    crate_root: &str,
    own_module: &str,
) -> String {
    if let Some(rest) = path.strip_prefix("crate::") {
        return format!("{crate_root}::{rest}");
    }
    if path == "crate" {
        return crate_root.to_string();
    }
    if let Some(rest) = path.strip_prefix("self::") {
        return if own_module.is_empty() {
            rest.to_string()
        } else {
            format!("{own_module}::{rest}")
        };
    }
    if path == "self" {
        return own_module.to_string();
    }
    if path == "super" || path.starts_with("super::") {
        // Each `super::` climbs one module level from `own_module`.
        let mut segments: Vec<&str> =
            own_module.split("::").filter(|s| !s.is_empty()).collect();
        let mut rest = path;
        loop {
            if let Some(stripped) = rest.strip_prefix("super::") {
                segments.pop();
                rest = stripped;
            } else if rest == "super" {
                segments.pop();
                rest = "";
                break;
            } else {
                break;
            }
        }
        let base = segments.join("::");
        return match (base.is_empty(), rest.is_empty()) {
            (true, true) => String::new(),
            (true, false) => rest.to_string(),
            (false, true) => base,
            (false, false) => format!("{base}::{rest}"),
        };
    }
    path.to_string()
}

/// Rust 2018 uniform paths: in a module that declares `mod expand;`,
/// `use expand::run;` and `pub use expand::run;` name the child module,
/// `<own module>::expand::run` — the qualified name the definition
/// carries; `use expand as e;` names the module itself. `None` when the path's head is a crate root (an external or
/// workspace crate, which wins) or names no child module of `own_module`.
fn rust_child_module_path(
    path: &str,
    own_module: &str,
    vocab: &RustPathVocab,
) -> Option<String> {
    let head = path.split("::").next()?;
    if own_module.is_empty() || head.is_empty() || vocab.crate_roots.contains(head) {
        return None;
    }
    vocab
        .module_paths
        .contains(&format!("{own_module}::{head}"))
        .then(|| format!("{own_module}::{path}"))
}

/// C#: the types of files with a file-scoped `namespace N;`, whose
/// members' qualified names carry no namespace (`T.Go`, not `N.T.Go`), by
/// the name those carry, with the namespaces that declare one.
#[derive(Default)]
struct CsFileScopedTypes<'a> {
    namespaces: HashMap<&'a str, std::collections::BTreeSet<&'a str>>,
}

impl<'a> CsFileScopedTypes<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut out = Self::default();
        if !facts.iter().any(|f| {
            f.language == "csharp" && f.imports.iter().any(|i| i.kind == "using-static")
        }) {
            return out;
        }
        for f in facts.iter().filter(|f| f.language == "csharp") {
            let ns = f.packages.first().map_or("", String::as_str);
            for d in &f.definitions {
                if let Some((owner, _)) =
                    crate::names::split_last_segment(&d.qualified_name)
                {
                    out.namespaces.entry(owner).or_default().insert(ns);
                }
            }
        }
        out
    }

    /// How the members of the type `path` (`N.T`) are spelled, when that
    /// is `T` and no other namespace declares a `T` spelled so.
    fn spelled<'p>(&self, path: &'p str) -> Option<&'p str> {
        path.match_indices('.').find_map(|(i, _)| {
            let (ns, owner) = (&path[..i], &path[i + 1..]);
            let declared = self.namespaces.get(owner)?;
            (declared.len() == 1 && declared.contains(ns)).then_some(owner)
        })
    }
}

/// Resolve call-site references across files using import tables.
pub fn resolve(
    graph: &Graph,
    facts: &[FileFacts],
    fanout_cap: usize,
    dynamic_dispatch: bool,
    guess_unique_names: bool,
    // Directories holding a license file: a C-family bare call is never
    // bound by name from one such component into a sibling one.
    components: &crate::components::ComponentRoots,
) -> CrossFileOutput {
    // Edges already emitted by `intra_file`, keyed for O(1) lookup.
    //
    // The de-duplication test below used to scan every edge in the graph
    // per resolved reference. That is O(references x edges), which stayed
    // invisible while PHP resolved almost nothing and became ~4s of a
    // Laravel run the moment it started resolving properly.
    // Keyed by (src, dst, call-site byte offset).
    let existing_edges: std::collections::HashSet<(CallableId, CallableId, u32)> = graph
        .edges
        .iter()
        .map(|e| (e.src, e.dst, e.site_byte))
        .collect();
    // Keyed by (src, call-site byte offset, referenced NAME) — not just
    // dropping the dst, but requiring the name to match too.
    //
    // `existing_edges` above only suppresses a re-resolution that lands
    // on the *identical* dst. A duck-typed fan-out or an import-table
    // hit can resolve the same site to a DIFFERENT dst than the one
    // intra-file already bound it to — e.g. a local `mk` intra-file
    // binds the site, and cross-file's import table separately resolves
    // the same site to an imported same-named `mk` in another file.
    // Both checks then pass (the tuples differ) and the site ends up
    // with two outbound edges from one call. A site intra-file already
    // bound is settled: cross-file must not re-open it under a
    // different candidate for the SAME name. Measured: 299 of 1,976
    // medium edges landed on a site that already had an intra-file High
    // edge.
    //
    // The name is load-bearing, not decoration: tree-sitter gives a
    // chained call's inner and outer `call_expression` the SAME start
    // byte as the receiver they share — `classifier().classify(..)`
    // emits a ref for `classifier` and a ref for `classify` at one
    // `site_byte`. Keying on `(src, site_byte)` alone conflated them:
    // once intra-file bound the inner `classifier()`, the outer
    // `.classify(..)` at the identical byte was silently dropped before
    // cross-file ever got to resolve it. Measured on
    // discord_safety_bot: `classifier().classify(...)` and
    // `classifier().probe_grammar_door()` both lost their outer edge.
    let intra_bound_sites: std::collections::HashSet<(CallableId, u32, String)> = graph
        .edges
        .iter()
        .filter_map(|e| {
            graph
                .callables
                .get(&e.dst)
                .map(|c| (e.src, e.site_byte, c.simple_name.clone()))
        })
        .collect();
    // C++: what the bare calls of members bound in their own file, by
    // caller and site.
    let mut cpp_intra: HashMap<(CallableId, u32), Vec<CallableId>> = HashMap::new();
    for e in &graph.edges {
        if matches!(e.via, Via::Direct)
            && graph
                .callables
                .get(&e.src)
                .is_some_and(|n| n.language == "cpp")
        {
            cpp_intra
                .entry((e.src, e.site_byte))
                .or_default()
                .push(e.dst);
        }
    }
    let mut out = CrossFileOutput::default();
    let _sp_idx = cgg_core::profile::span("xfile::index-build");
    let resolver_id = ResolverId::new("cross-file:imports");

    // Index callables by (language, qualified_name) and (language, simple_name).
    // Also build a (language, owner_type, method) index (Issue 2) so a
    // method call on a receiver of known type resolves with an O(1)
    // lookup instead of scanning every qualified name.
    let mut by_qn: HashMap<(String, String), CallableId> = HashMap::new();
    let mut by_simple: HashMap<(String, String), Vec<CallableId>> = HashMap::new();
    let mut by_owner_method: HashMap<(String, String, String), Vec<CallableId>> =
        HashMap::new();
    // Keyed by the FULL (unreduced) owner path instead of its bare last
    // segment — `kvm_bindings::CpuId`, not `CpuId`. Used only when a
    // receiver's head names a crate outside the workspace: a bare-name
    // match there is a coincidence (`kvm_ioctls::Kvm::new()` must not
    // bind to an unrelated local `Kvm::new` just because both owners
    // reduce to "Kvm"), so an external-headed receiver is matched
    // against this full-path index instead of `by_owner_method`.
    let mut by_full_owner_method: HashMap<(String, String, String), Vec<CallableId>> =
        HashMap::new();
    // Trait impls for an instantiated or std type, keyed by the type's
    // BASE name: `<Option<&User> as Helper>::id` under `Option`, and the
    // std-type impls `by_owner_method` refuses (see `STD_CORE_TYPES`). A
    // *path* call (`String::from(..)`) must never reach them, but a
    // *value* typed as the base (`self.user.id()`, `user: Option<&User>`)
    // calling a method the type has no inherent version of can only mean
    // such an extension trait — step 4 consults this index for exactly
    // that case, after every exact owner lookup has missed.
    let mut std_owner_trait_impls: HashMap<(String, String, String), Vec<CallableId>> =
        HashMap::new();
    // Types the workspace itself declares, by bare name, from their
    // inherent methods (`Mutex::new` in a crate that defines its own
    // `Mutex`). A local trait impl for such a type is the type's own
    // method and must stay indexed under the bare owner; the std-type
    // guard below is only for impls written for the REAL std type.
    let workspace_inherent_owners: std::collections::HashSet<(String, String)> = graph
        .callables
        .values()
        .filter(|c| {
            crate::names::split_last_segment(&c.qualified_name)
                .is_some_and(|(prefix, _)| !prefix.contains(" as "))
        })
        .filter_map(|c| {
            owner_from_qn(&c.qualified_name).map(|o| (c.language.clone(), o.to_string()))
        })
        .collect();
    // Kotlin extension functions (`fun Foo.ext()`), by the file that
    // declares them, and as a set. See step 0b of `try_resolve_ref`.
    let mut kotlin_ext_by_file: HashMap<(FileId, String), Vec<CallableId>> =
        HashMap::new();
    let mut kotlin_ext_ids: std::collections::HashSet<CallableId> =
        std::collections::HashSet::new();
    // `(language, qualified name)` keys more than one callable carries.
    // `by_qn` keeps only the last of them, so a lookup of such a key by a
    // *bare* name (see step 2) would be a choice by indexing order; those
    // lookups consult this set and refuse instead.
    let mut qn_collisions: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    // The collisions whose carriers all sit in one file: an overload set
    // (WS28), one callee once the call's argument count picks among it,
    // not copies of a name in several files.
    let mut qn_files: HashMap<(String, String), FileId> = HashMap::new();
    // The package or namespace each file declares first: copies of a
    // qualified name in files of different packages are distinct
    // declarations (a qualified name need not carry its package), told
    // apart by the caller's imports rather than by distance.
    // Scala records its `package` clauses as imports of their own kind.
    let file_pkgs: HashMap<FileId, String> = facts
        .iter()
        .filter_map(|f| {
            f.packages
                .first()
                .or_else(|| {
                    f.imports
                        .iter()
                        .rfind(|i| i.kind == "scala-package")
                        .map(|i| &i.path)
                })
                .map(|p| (f.file, p.clone()))
        })
        .collect();
    // PHP records each `namespace` as an import, and one file may declare
    // several: kept per definition.
    let php_files: HashMap<FileId, &FileFacts> = facts
        .iter()
        .filter(|f| f.language == "php")
        .map(|f| (f.file, f))
        .collect();
    let php_pkgs: HashMap<CallableId, &str> = graph
        .callables
        .iter()
        .filter_map(|(id, n)| {
            let f = php_files.get(&n.file)?;
            Some((*id, crate::libscope::php_namespace_at(f, n.start_byte)))
        })
        .collect();
    let export_lists = ExportLists::build(facts);
    let lean_imports = LeanImports::build(facts);
    let mut multi_file_qns: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    // Functions nested in another function, in the languages whose bare
    // names are lexically scoped: visible only inside their enclosing
    // function, so never a by-name candidate from another file (WS33).
    let nested_fns = nested_function_ids(graph);
    // Kotlin's and Rust's are named like the members of the type around
    // them, and no path or receiver reaches one: intra-file linking binds
    // every call that can.
    let local_fns: std::collections::HashSet<(FileId, u32)> = facts
        .iter()
        .flat_map(|f| f.local_functions.keys().map(|&at| (f.file, at)))
        .collect();
    for c in graph.callables.values() {
        // Named only inside the function around it, which intra-file
        // linking settles, never by its enclosing type or its bare name.
        if local_fns.contains(&(c.file, c.start_byte))
            || c.attributes.iter().any(|a| a == cgg_core::NESTED_FN_ATTR)
        {
            continue;
        }
        let key = (c.language.clone(), c.qualified_name.clone());
        match qn_files.get(&key) {
            Some(f) if *f != c.file => {
                multi_file_qns.insert(key.clone());
            }
            Some(_) => {}
            None => {
                qn_files.insert(key.clone(), c.file);
            }
        }
        if let Some(prev) = by_qn.insert(key.clone(), c.id)
            && prev != c.id
        {
            qn_collisions.insert(key);
        }
        // Callables a macro expansion generated are reachable by path and
        // by owner, never by name alone: a template stamped out once per
        // newtype would otherwise multiply every same-named candidate set
        // (14 generated `from`s pushing a 5-candidate set over the cap).
        let macro_generated = c.attributes.iter().any(|a| a.starts_with("macro:"));
        // A Clojure `letfn` function is reached only in its own form,
        // which intra-file linking settles (WS37): never by name here.
        let letfn = c.language == "clojure"
            && c.attributes
                .iter()
                .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR);
        // A template's view class (JSP, Razor, HAML) is reached through
        // the class or by dispatch, never by name alone.
        let view_member = cgg_core::is_view_member(&c.language, &c.qualified_name);
        if !macro_generated && !letfn && !view_member {
            by_simple
                .entry((c.language.clone(), c.simple_name.clone()))
                .or_default()
                .push(c.id);
        }
        if c.language == "kotlin"
            && is_kotlin_extension(&c.signature_hint, &c.simple_name)
        {
            kotlin_ext_by_file
                .entry((c.file, c.simple_name.clone()))
                .or_default()
                .push(c.id);
            kotlin_ext_ids.insert(c.id);
        }
        if let Some(owner) = owner_from_qn(&c.qualified_name) {
            let key = (c.language.clone(), owner.to_string(), c.simple_name.clone());
            let base = owner.split('<').next().unwrap_or(owner).trim();
            if base != owner
                || is_std_type_local_trait_impl(&c.language, &c.qualified_name)
            {
                std_owner_trait_impls
                    .entry((c.language.clone(), base.to_string(), c.simple_name.clone()))
                    .or_default()
                    .push(c.id);
            }
            if !is_std_type_local_trait_impl(&c.language, &c.qualified_name)
                || workspace_inherent_owners
                    .contains(&(c.language.clone(), owner.to_string()))
            {
                by_owner_method.entry(key).or_default().push(c.id);
            }
        }
        // A wasm-bindgen `#[wasm_bindgen(method)] fn m(this: &T, …)` in an
        // `extern` block is `T::m` to every caller (`storage.m()`), though
        // its qualified name is the module's.
        if c.language == "rust"
            && let Some(owner) = wasm_bindgen_method_owner(c)
        {
            by_owner_method
                .entry((c.language.clone(), owner, c.simple_name.clone()))
                .or_default()
                .push(c.id);
        }
        // A method of a trait that generates client types (`#[zbus::proxy]
        // trait Notifications` makes `NotificationsProxy`) is that type's
        // method to every caller.
        if c.language == "rust" {
            for owner in c
                .attributes
                .iter()
                .filter_map(|a| a.strip_prefix(cgg_core::GENERATED_OWNER_ATTR))
            {
                by_owner_method
                    .entry((c.language.clone(), owner.to_string(), c.simple_name.clone()))
                    .or_default()
                    .push(c.id);
            }
        }
        if let Some(owner) = crate::names::full_owner_from_qn(&c.qualified_name) {
            by_full_owner_method
                .entry((c.language.clone(), owner.to_string(), c.simple_name.clone()))
                .or_default()
                .push(c.id);
        }
    }
    // Clojure `(import-vars [a.b f])` in namespace `x` makes `x/f` the
    // var `a.b/f`: a call or value through `x` binds there (chains
    // followed, depth 8). Added only where `x/f` names nothing itself.
    {
        let reexports: std::collections::BTreeMap<&str, &str> = facts
            .iter()
            .filter(|f| f.language == "clojure")
            .flat_map(|f| f.imports.iter())
            .filter(|i| i.kind == cgg_core::CLOJURE_REEXPORT_KIND)
            .map(|i| (i.alias.as_str(), i.path.as_str()))
            .collect();
        for (&alias, &src) in &reexports {
            let lang = "clojure".to_string();
            if by_qn.contains_key(&(lang.clone(), alias.to_string())) {
                continue;
            }
            let mut target = src;
            for _ in 0..8 {
                if by_qn.contains_key(&(lang.clone(), target.to_string())) {
                    break;
                }
                match reexports.get(target) {
                    Some(next) if *next != target => target = next,
                    _ => break,
                }
            }
            if let Some(&cid) = by_qn.get(&(lang.clone(), target.to_string())) {
                by_qn.insert((lang, alias.to_string()), cid);
            }
        }
    }

    let unique_owners = OwnerFacts::build(graph, facts);

    // Crate-root first segments seen in Rust qualified names — the set
    // of crates cgg actually indexed for this workspace. A path-headed
    // receiver (`serde_json::de::from_str`, `toml::from_str`) whose head
    // is absent from this set (after import-alias substitution — see
    // `workspace_head` below) names a crate cgg never saw, so it cannot
    // be a local call.
    //
    // AMENDMENT 2 tried indexing every segment (not just the crate
    // root) to catch a receiver written relative to a nested module
    // (`arg_parser::Arguments`, real qn
    // `mycrate::utils::arg_parser::Arguments::single_value`). That was
    // WRONG and is reverted here: `qn.split("::")` does not understand
    // `<A as Trait<B>>` wrapper syntax, so splitting a trait-impl qn
    // whose wrapper embeds a qualified path — e.g.
    // `vmm::builder::<StartMicrovmError as
    // std::convert::From<linux_loader::cmdline::Error>>::from` — inserted
    // `std`, `linux_loader`, `cmdline` and `Error` into this set as if
    // they were real local crates, which is exactly how
    // `std::io::Error::from(..)` started binding to
    // `StartMicrovmError`'s `From` impl. Only the FIRST segment of a qn
    // is safe to take this way, because a plugin always emits the
    // file's own real crate root first, before any embedded generic
    // text. The nested-module case is instead handled by resolving the
    // receiver's head through the file's own `use` imports first
    // (`workspace_head`).
    //
    // Module paths are the other half of the vocabulary: every proper
    // prefix of a Rust qualified name, cut before the first segment
    // carrying `<` so a trait-impl wrapper's embedded paths (the
    // AMENDMENT 2 trap above) never enter it. A one-segment head that
    // is not a crate root is still in-workspace when the caller's own
    // module (or an ancestor) declares a child module by that name —
    // `mod admin_jobs;` + `admin_jobs::CascadeRunner { .. }.spawn()` with
    // no `use` — which is how rustc resolves a relative path.
    let mut rust_path_heads = RustPathVocab::default();
    for f in facts {
        for (at, ty) in &f.rust_builtin_receivers {
            rust_path_heads
                .builtin_receivers
                .insert((f.file, *at), ty.clone());
        }
    }
    for (lang_key, qn) in by_qn.keys() {
        if lang_key != "rust" {
            continue;
        }
        if let Some(head) = qn.split("::").next() {
            rust_path_heads.crate_roots.insert(head.to_string());
        }
        // Every plain segment is a path prefix except the callable's own
        // name — which is only among them when no wrapper cut the list.
        let segs = rust_plain_segments(qn);
        let last = if segs.len() < qn.split("::").count() {
            segs.len()
        } else {
            segs.len().saturating_sub(1)
        };
        for i in 1..=last {
            rust_path_heads.module_paths.insert(segs[..i].join("::"));
            rust_path_heads.module_names.insert(segs[i - 1].to_string());
        }
    }
    // A crate made only of re-exports (`salvo`'s `lib.rs`) contributes no
    // qualified name, but every one of its files records its crate root.
    for f in facts.iter().filter(|f| f.language == "rust") {
        for i in f.imports.iter().filter(|i| i.kind == "crate-root") {
            if i.path != "crate" {
                rust_path_heads.crate_roots.insert(i.path.clone());
            }
        }
    }

    // Type names the workspace declares, so a receiver that leads with a
    // TYPE (`TrustKind::Network`) is not mistaken for an external crate.
    let workspace_owner_names: std::collections::HashSet<String> = by_owner_method
        .keys()
        .filter(|(l, _, _)| l == "rust")
        .map(|(_, owner, _)| owner.clone())
        .collect();

    // Declarations rather than implementations: a `typing.Protocol`
    // member, an `@abstractmethod`, or a bodiless interface/abstract
    // member a plugin tags `abstract` (an interface method, an `abstract`
    // or pure virtual member, a protocol requirement, a trait method
    // without a default body). They carry no body worth entering,
    // so counting them as call targets inflates "how many things does
    // this reach" — three implementations where two exist. Dropped from
    // duck-typed fan-out only when a concrete candidate survives, so a
    // call whose *only* visible target is the declaration still resolves
    // rather than vanishing.
    let stub_ids: std::collections::HashSet<CallableId> = {
        let mut protocol_owners: std::collections::HashSet<(&str, &str)> =
            std::collections::HashSet::new();
        for f in facts {
            for d in &f.definitions {
                if let Some(owner) = owner_from_qn(&d.qualified_name)
                    && d.base_types.iter().any(|b| {
                        let bare = b.split(['<', '[']).next().unwrap_or(b).trim();
                        let bare = bare.rsplit(['.', ':']).next().unwrap_or(bare);
                        matches!(bare, "Protocol" | "ABC" | "ABCMeta")
                    })
                {
                    protocol_owners.insert((f.language.as_str(), owner));
                }
            }
        }
        graph
            .callables
            .values()
            .filter(|c| {
                c.attributes
                    .iter()
                    .any(|a| a.contains("abstractmethod") || a == "abstract")
                    || owner_from_qn(&c.qualified_name).is_some_and(|o| {
                        protocol_owners.contains(&(c.language.as_str(), o))
                    })
            })
            .map(|c| c.id)
            .collect()
    };

    // Signature text per callable, for narrowing duck-typed fan-out by
    // what a candidate can actually accept.
    // Borrowed, not cloned: the graph outlives this pass, and cloning
    // one string per callable cost ~4% on a 20k-callable tree for
    // nothing.
    let signatures: HashMap<CallableId, &str> = graph
        .callables
        .values()
        .filter(|c| c.signature_hint.contains('('))
        .map(|c| (c.id, c.signature_hint.as_str()))
        .collect();

    // Every type cgg has at least one method for. Distinguishes "this
    // class declares no initializer" from "cgg has never seen this name".
    let known_owners: std::collections::HashSet<(String, String)> = by_owner_method
        .keys()
        .map(|(l, o, _)| (l.clone(), o.clone()))
        .collect();

    // Every class and module the tree's Ruby declares, by its bare name.
    let ruby_classes: std::collections::HashSet<&str> = known_owners
        .iter()
        .filter(|(l, _)| l == "ruby")
        .map(|(_, o)| o.as_str())
        .chain(
            facts
                .iter()
                .filter(|f| f.language == "ruby")
                .flat_map(|f| f.classes.iter())
                .map(|c| c.class_qn.rsplit("::").next().unwrap_or(&c.class_qn)),
        )
        .collect();

    // Owner type -> its declared bases, for walking the inheritance
    // chain when a method is inherited rather than declared. Seeded from
    // class records where the plugin writes them (Python), because a
    // bodiless `class Middle(Base): pass` has no method to carry its
    // bases and the chain would otherwise end at it; then from methods,
    // for plugins that record bases only there.
    let mut bases_by_owner: HashMap<(String, String), Vec<String>> = HashMap::new();
    // Class qualified path -> bases as written (qualifier kept). QL's
    // `X.super.m()` and C++'s `X::m()` choose the named base even when
    // several classes share its short name; `bases_by_owner` above is
    // keyed by that short name and cannot.
    let mut base_paths_by_owner = QlBasePaths::default();
    // Java/C# class records carry each class's bases exactly; a method's
    // own `base_types` may name an anonymous class's base instead
    // (`new Base() { … }`), which is not a base of the enclosing class.
    let mut exact_classes: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    for f in facts {
        // Ruby's class records serve framework base matching; its
        // methods already carry their class's bases here, and reading
        // the records too moved bare calls between same-named members
        // of a class and its base (rubygems `render_forbidden`). Only a
        // class with no method of its own (`class Mid < Base; end`), whose
        // bases nothing else carries, is read from its record.
        if f.language == "ruby" {
            for c in &f.classes {
                let owner = c.class_qn.rsplit("::").next().unwrap_or(&c.class_qn);
                let key = (f.language.clone(), owner.to_string());
                if !known_owners.contains(&key) {
                    let slot = bases_by_owner.entry(key).or_default();
                    for b in &c.base_types {
                        push_bare_base(slot, b);
                    }
                }
            }
            continue;
        }
        for c in &f.classes {
            // `::`-joined owners (QL, C++) and dot-joined ones (Java,
            // Python) alike: a dot split leaves the whole qn and no
            // lookup matches. The full class path is kept separately so
            // a qualified `X.super.m()` can choose one copy of a base
            // whose short name is shared.
            // `::` only here: the dot split below is the long-standing
            // Java behaviour and changing Java's owner key moved an
            // anonymous-body narrowing (confidence.rs WS22).
            let owner = if f.language == "ql" {
                match crate::names::split_last_segment(&c.class_qn) {
                    Some((_, owner)) => owner,
                    None => continue,
                }
            } else if f.language == "cpp" {
                cpp_class_name(&c.class_qn)
            } else {
                match c.class_qn.rsplit('.').next() {
                    Some(owner) => owner,
                    None => continue,
                }
            };
            if crate::dispatch::CLASS_RECORDS_ARE_EXACT.contains(&f.language.as_str()) {
                exact_classes.insert((f.language.clone(), owner.to_string()));
            }
            if f.language == "ql" {
                base_paths_by_owner.insert(
                    &f.language,
                    &c.class_qn,
                    &c.base_types,
                    f.file,
                );
            }
            let slot = bases_by_owner
                .entry((f.language.clone(), owner.to_string()))
                .or_default();
            for b in &c.base_types {
                push_bare_base(slot, b);
            }
        }
    }
    // JS/TS, Dart and Swift record each class declaration's bases in a
    // `class-bases` view ref rather than a `ClassDecl`: a class declaring
    // no method carries them nowhere else, and the chain a typed receiver
    // walks (`x: Mid` for `Mid extends Base {}`) would end at it. A
    // computed base (a mixin call) names no class and is skipped.
    for f in facts {
        if !MEMBERLESS_CLASS_VIEW_LANGS.contains(&f.language.as_str()) {
            continue;
        }
        for v in &f.view_refs {
            if v.kind != cgg_lang::plugins::CLASS_BASES_KIND {
                continue;
            }
            let owner = v.name.rsplit(['.', ':']).next().unwrap_or(&v.name);
            if owner.is_empty() {
                continue;
            }
            let bases: Vec<&str> = v
                .detail
                .lines()
                .map(str::trim)
                .filter(|b| !b.is_empty() && !b.contains('('))
                .collect();
            if bases.is_empty() {
                continue;
            }
            let slot = bases_by_owner
                .entry((f.language.clone(), owner.to_string()))
                .or_default();
            for b in bases {
                push_bare_base(slot, b);
            }
        }
    }
    // Scala records every type with its bases as a type span.
    for f in facts.iter().filter(|f| f.language == "scala") {
        for t in f.type_spans.iter().filter(|t| !t.name.is_empty()) {
            let owner = t.name.rsplit('.').next().unwrap_or(&t.name);
            let slot = bases_by_owner
                .entry((f.language.clone(), owner.to_string()))
                .or_default();
            for b in &t.bases {
                push_bare_base(slot, b);
            }
        }
    }
    // The bases a method's own record names when they are not its
    // class's: a Java anonymous class body. `super.m()` there names them.
    let super_chains = SuperChains::build(facts);
    let mut own_bases: HashMap<CallableId, Vec<String>> = HashMap::new();
    let by_span: HashMap<(FileId, u32), CallableId> = if exact_classes.is_empty() {
        HashMap::new()
    } else {
        graph
            .callables
            .values()
            .map(|c| ((c.file, c.start_byte), c.id))
            .collect()
    };
    for f in facts {
        for d in &f.definitions {
            if d.base_types.is_empty() {
                continue;
            }
            let Some(owner) = owner_from_qn(&d.qualified_name) else {
                continue;
            };
            if exact_classes.contains(&(f.language.clone(), owner.to_string())) {
                let mut mine: Vec<String> = Vec::new();
                for b in &d.base_types {
                    push_bare_base(&mut mine, b);
                }
                let class = bases_by_owner.get(&(f.language.clone(), owner.to_string()));
                if class.is_none_or(|c| *c != mine)
                    && let Some(&id) = by_span.get(&(f.file, d.start_byte))
                {
                    own_bases.insert(id, mine);
                }
                continue;
            }
            // Keyed by the bare type: `impl Trait for Tuple<'_>` declares
            // `Tuple<'_>`'s bases, and a receiver names `Tuple`.
            let owner = owner.split('<').next().unwrap_or(owner).trim();
            let slot = bases_by_owner
                .entry((f.language.clone(), owner.to_string()))
                .or_default();
            for b in &d.base_types {
                push_bare_base(slot, b);
            }
        }
    }

    base_paths_by_owner.finish();
    let derived_by_base = derived_index(&bases_by_owner);
    let mut zig_packages: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for f in graph.files.values().filter(|f| f.language == "zig") {
        if let Some(stem) = f.path.file_stem() {
            zig_packages.insert(stem.to_string_lossy().into_owned());
        }
        // Inside the tree: a directory it sits in names no package.
        let tree = std::path::PathBuf::from(f.path_in_tree().into_owned());
        if let Some(dir) = tree.parent() {
            for c in dir.components() {
                if let std::path::Component::Normal(s) = c {
                    zig_packages.insert(s.to_string_lossy().into_owned());
                }
            }
        }
    }
    let mut kotlin_extensions = KotlinExtensions {
        by_file: kotlin_ext_by_file,
        ids: kotlin_ext_ids,
        scopes: crate::kotlin_scope::KotlinScopes::build(graph, facts),
        ..KotlinExtensions::default()
    };
    if facts.iter().any(|f| f.language == "kotlin") {
        let packages: std::collections::HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "kotlin")
            .flat_map(|f| f.packages.iter().map(String::as_str))
            .collect();
        for f in facts.iter().filter(|f| f.language == "kotlin") {
            let java = ["java.", "javax.", "android."];
            if f.star_imports.iter().any(|p| {
                !packages.contains(p.as_str()) && !java.iter().any(|j| p.starts_with(j))
            }) {
                kotlin_extensions.open_star.insert(f.file);
            }
            kotlin_extensions
                .typed_sites
                .extend(f.written_receivers.iter().map(|(at, _, _)| (f.file, *at)));
            kotlin_extensions.file_scope.insert(
                f.file,
                (
                    f.packages.first().cloned().unwrap_or_default(),
                    f.imports
                        .iter()
                        .map(|i| i.path.trim().to_string())
                        .collect(),
                ),
            );
        }
        for c in graph.callables.values() {
            if c.language != "kotlin" {
                continue;
            }
            let pkg = kotlin_extensions
                .file_scope
                .get(&c.file)
                .map(|(p, _)| p.as_str())
                .unwrap_or("");
            let top_level = if pkg.is_empty() {
                c.qualified_name == c.simple_name
            } else {
                c.qualified_name.len() == pkg.len() + 1 + c.simple_name.len()
                    && c.qualified_name.starts_with(pkg)
                    && c.qualified_name.ends_with(c.simple_name.as_str())
            };
            if !top_level {
                continue;
            }
            if c.kind == CallableKind::Constructor {
                kotlin_extensions.top_level_classes.insert(c.id);
            } else if kotlin_extensions.ids.contains(&c.id) {
                kotlin_extensions
                    .top_level_pkg
                    .insert(c.id, pkg.to_string());
            } else {
                kotlin_extensions.top_level_fns.insert(c.id);
            }
        }
    }

    // Languages whose plugin records every class declaration, bodiless
    // ones included (`FileFacts::classes`). Only there does an
    // inheritance chain that finds nothing prove the method is outside the
    // tree: elsewhere a class with no methods carries no bases, and the
    // chain stops at it although the method lives one level further up.
    // Ruby records its classes too (for framework base matching), but a
    // method no recorded ancestor declares can still come from a module
    // mixed in at run time, a reopened class in a gem or
    // `method_missing`: a chain finding nothing proves nothing there.
    let class_record_langs: std::collections::BTreeSet<String> = facts
        .iter()
        .filter(|f| !f.classes.is_empty() && f.language != "ruby")
        .map(|f| f.language.clone())
        .collect();

    // Build a re-export map (Rust only, for now). Every `pub use` in a
    // file that lives under an identifiable crate makes that symbol
    // appear under the re-exporting crate's namespace. Example:
    //   crate cgg_core/src/lib.rs contains `pub use audit::AuditEvent;`
    //   => `cgg_core::AuditEvent` resolves to whatever
    //      `cgg_core::audit::AuditEvent` resolves to.
    let mut reexports: HashMap<(String, String), String> = HashMap::new();
    for f in facts {
        if f.language != "rust" {
            continue;
        }
        // Prefer the explicit crate-root marker emitted by the Rust
        // plugin; fall back to the first definition's crate prefix
        // or the literal "crate" sentinel.
        let crate_root = f
            .imports
            .iter()
            .find(|i| i.kind == "crate-root")
            .map(|i| i.path.clone())
            .or_else(|| {
                f.definitions
                    .first()
                    .and_then(|d| d.qualified_name.split("::").next())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| "crate".to_string());
        let own_module = rust_own_module(f, &crate_root);
        let inline = crate::rust_modules::RustModules::build(f);
        for imp in &f.imports {
            if imp.kind != "pub-use" && imp.kind != "use" {
                continue;
            }
            let path = imp.path.trim();
            if path.contains('*') || path.contains('{') {
                continue;
            }
            let target = rewrite_rust_use_path(path, &crate_root, &own_module);
            let target = rust_child_module_path(&target, &own_module, &rust_path_heads)
                .unwrap_or(target);
            let exported_name = if imp.alias.is_empty() {
                target.rsplit("::").next().unwrap_or(&target).to_string()
            } else {
                imp.alias.clone()
            };
            // The module the `use` is written in: an inline `mod prelude {
            // pub use … }` exports under its own path.
            let in_module = inline
                .as_ref()
                .map_or_else(|| own_module.clone(), |m| m.import_module(imp));
            // `pub use macros::web_get as get;` re-exports an attribute
            // macro, which no call names: `web::get()` is the function a
            // glob beside it brings.
            let attribute_macro = by_qn
                .get(&("rust".to_string(), target.clone()))
                .and_then(|c| graph.callables.get(c))
                .is_some_and(|n| {
                    n.attributes.iter().any(|a| {
                        a.starts_with("#[proc_macro_attribute")
                            || a.starts_with("#[proc_macro_derive")
                    })
                });
            if attribute_macro {
                continue;
            }
            if imp.kind == "pub-use" {
                let alias_qn = format!("{crate_root}::{exported_name}");
                if in_module == own_module {
                    reexports.insert(("rust".to_string(), alias_qn), target.clone());
                } else {
                    reexports
                        .entry(("rust".to_string(), alias_qn))
                        .or_insert_with(|| target.clone());
                }
                // The item is exported by the module writing the `pub use`
                // (`report::views::build` for `pub use model::build;` in
                // `views/mod.rs`), not only at the crate root. A name the
                // module defines itself is found before any re-export.
                let module_qn = format!("{in_module}::{exported_name}");
                if in_module != crate_root && module_qn != target {
                    reexports
                        .entry(("rust".to_string(), module_qn))
                        .or_insert_with(|| target.clone());
                }
            }
            // A `use` of a module (private too) names the module inside
            // the module that writes it: `use llm_v2 as llm;` in the crate
            // root makes `crate::llm` a path, which its submodules reach
            // through `use crate::llm;` and `llm::f()`. Only modules
            // (`module_paths` also holds type owners, so the last segment
            // must be snake_case as rustc's lint has it): a function or
            // type keeps the import-table reading, which binds every
            // `#[cfg]` twin and never leaks into a sibling file. An
            // earlier `pub use` at the crate root wins.
            let local_qn = format!("{in_module}::{exported_name}");
            let names_a_module = rust_path_heads.module_paths.contains(&target)
                && target.rsplit("::").next().is_some_and(|s| {
                    s.starts_with(|c: char| c.is_lowercase() || c == '_')
                });
            if local_qn != target && names_a_module {
                reexports
                    .entry(("rust".to_string(), local_qn))
                    .or_insert(target);
            }
        }
    }

    // `(file, start, end) -> callable`, built once. See
    // `enclosing_callable_id`.
    let mut callables_by_span: HashMap<(FileId, u32, u32), CallableId> = HashMap::new();
    for c in graph.callables.values() {
        callables_by_span
            .entry((c.file, c.start_byte, c.end_byte))
            .or_insert(c.id);
    }

    let facts_by_id: HashMap<FileId, &FileFacts> =
        facts.iter().map(|f| (f.file, f)).collect();

    // C family: a body whose merged prototype gives default arguments
    // takes the argument counts the prototype allows
    // (`DefRecord::declared_signature`).
    let signatures = {
        let mut signatures = signatures;
        for f in facts {
            if !cgg_core::same_family(&f.language, "c") {
                continue;
            }
            for d in &f.definitions {
                if d.declared_signature.is_empty() {
                    continue;
                }
                if let Some(id) =
                    callables_by_span.get(&(f.file, d.start_byte, d.end_byte))
                {
                    signatures.insert(*id, d.declared_signature.as_str());
                }
            }
        }
        signatures
    };

    // C++: the callables declared inside a class body
    // (`DefRecord::class_member`).
    let class_members: std::collections::HashSet<CallableId> = facts
        .iter()
        .filter(|f| f.language == "cpp")
        .flat_map(|f| {
            f.definitions
                .iter()
                .filter(|d| d.class_member)
                .filter_map(|d| {
                    callables_by_span.get(&(f.file, d.start_byte, d.end_byte))
                })
        })
        .copied()
        .collect();

    let cpp_tables = crate::cpp_scope::CppTables::build(facts, |f, i| {
        let d = &f.definitions[i];
        callables_by_span
            .get(&(f.file, d.start_byte, d.end_byte))
            .copied()
    });
    let mut cpp_class_index = crate::cpp_construct::ClassIndex::new();
    for f in facts.iter().filter(|f| f.language == "cpp") {
        for c in &f.classes {
            let path = crate::cpp_scope::named_scopes(&c.class_qn);
            let bare = path.rsplit("::").next().unwrap_or(&path).to_string();
            cpp_class_index
                .entry(bare)
                .or_default()
                .push((path, f.file));
        }
    }
    let using_by_file: HashMap<FileId, &[cgg_core::CppUsing]> = facts
        .iter()
        .filter(|f| !f.cpp_using.is_empty())
        .map(|f| (f.file, f.cpp_using.as_slice()))
        .collect();
    let cpp_scope = crate::cpp_scope::CppScope {
        graph,
        tables: &cpp_tables,
    };

    // C family: each declaration `unify_declarations` merged into bodies
    // elsewhere, by declaring file, with those bodies as callables (a
    // body is found by its file, start byte and name). Read per calling
    // file into `FileModules::declared` from the file and its closure.
    let facts_by_path: HashMap<&std::path::Path, &FileFacts> =
        if facts.iter().any(|f| !f.unified_decls.is_empty()) {
            facts.iter().map(|f| (f.path.as_path(), f)).collect()
        } else {
            HashMap::new()
        };
    let declared_by_file: HashMap<FileId, Vec<(String, crate::modules::DeclaredBodies)>> =
        facts
            .iter()
            .filter(|f| {
                !f.unified_decls.is_empty() && cgg_core::same_family(&f.language, "c")
            })
            .map(|f| {
                let decls = f
                    .unified_decls
                    .iter()
                    .map(|d| {
                        let mut bodies: Vec<CallableId> = Vec::new();
                        for (path, start) in &d.bodies {
                            let Some(body_file) = facts_by_path.get(path.as_path())
                            else {
                                continue;
                            };
                            let (file, start, lang) =
                                (body_file.file, *start, body_file.language.as_str());
                            let found = by_simple
                                .get(&(lang.to_string(), d.simple_name.clone()))
                                .into_iter()
                                .flatten()
                                .copied()
                                .filter(|c| {
                                    graph.callables.get(c).is_some_and(|n| {
                                        n.file == file && n.start_byte == start
                                    })
                                });
                            for c in found {
                                if !bodies.contains(&c) {
                                    bodies.push(c);
                                }
                            }
                        }
                        (
                            d.qualified_name.clone(),
                            crate::modules::DeclaredBodies {
                                file: f.file,
                                bodies,
                                macro_alternative: d.macro_alternative,
                            },
                        )
                    })
                    .collect();
                (f.file, decls)
            })
            .collect();

    // Paths grouped by language, built once. The scoped-by-simple-name
    // fallback only ever considers files of the *same* language.
    //
    // An inverted `(language, path fragment) -> files` index was tried
    // here and reverted: the match is `path.contains(fragment)`, which
    // permits a fragment to begin *mid-segment*, and no segment-aligned
    // index reproduces that. The corpus caught it as -9,331 nodes and
    // edges across 34 repos. Any future index has to be proven against
    // the full corpus before it replaces this scan.
    // Each file's definitions as `(simple name, id)`, resolved once. The
    // scoped scan below visits a matching file once per *referencing*
    // file, and resolving there allocated two strings per definition per
    // visit — O(files²) allocations on a large tree.
    //
    // Resolved within the definition's own file: the last callable THAT
    // file declares under the qualified name (clauses and overloads of one
    // function share one, as before). It used to go through `by_qn`, which
    // keeps the last callable per qualified name across the whole tree, so
    // a definition whose qualified name another file shares (every
    // same-named JavaScript function, a Zig `assert` copied into a test
    // case) resolved to that other file's callable — the scoped lookup
    // then bound the call into a file it had not matched.
    let mut last_in_file: HashMap<(FileId, &str), CallableId> = HashMap::new();
    // Every callable one file declares under one qualified name: an
    // overload set (`add(sb, n, long)`, `add(sb, n, String)`). An exact
    // lookup that lands on one of them reaches them all.
    let mut overloads: HashMap<(FileId, &str), Vec<CallableId>> = HashMap::new();
    for c in graph.callables.values() {
        if local_fns.contains(&(c.file, c.start_byte)) {
            continue;
        }
        last_in_file.insert((c.file, c.qualified_name.as_str()), c.id);
        overloads
            .entry((c.file, c.qualified_name.as_str()))
            .or_default()
            .push(c.id);
    }
    let def_cids: HashMap<FileId, Vec<(&str, CallableId)>> = facts
        .iter()
        .map(|f| {
            let ids = f
                .definitions
                .iter()
                .filter(|d| !f.local_functions.contains_key(&d.start_byte))
                .filter_map(|d| {
                    last_in_file
                        .get(&(f.file, d.qualified_name.as_str()))
                        .map(|cid| (d.simple_name.as_str(), *cid))
                })
                .collect();
            (f.file, ids)
        })
        .collect();
    let mut files_by_lang: HashMap<&str, Vec<(FileId, String)>> = HashMap::new();
    for f in facts {
        // Inside the tree only: a fragment (`os` of `import os`) must not
        // match a directory the tree merely sits in (`~/repos/`).
        let path = if f.tree_path.is_empty() {
            f.path.to_string_lossy().to_ascii_lowercase()
        } else {
            f.tree_path.to_ascii_lowercase()
        };
        files_by_lang
            .entry(f.language.as_str())
            .or_default()
            .push((f.file, path));
    }
    let scoped_index: HashMap<&str, ScopedIndex> = files_by_lang
        .iter()
        .map(|(lang, files)| (*lang, ScopedIndex::build(files, &def_cids)))
        .collect();

    // Include resolution used to scan every file in the tree for every
    // `#include`, of every file — O(files x includes x files). `HashMap`
    // iteration is unordered, so even the exact-match short-circuit read
    // half the map on average, and a miss read all of it. On
    // terraform-provider-aws (12,825 files) that was 82% of the whole
    // run: 341s of 415s CPU inside the import-table build alone.
    //
    // Two indexes built once instead. Exact path is the common case and
    // is now O(1); the suffix case keeps its old meaning — lowest FileId
    // among the matches — by bucketing on the last path segment and
    // verifying the full suffix, which is a handful of candidates rather
    // than the corpus.
    let mut include_by_exact: HashMap<&std::path::Path, &FileFacts> = HashMap::new();
    let mut include_by_last = IncludeByLast::default();
    for f in facts {
        include_by_exact.entry(f.path.as_path()).or_insert(f);
        include_by_last.add(f);
    }
    let ql_scope = QlScope::build(facts, &include_by_last);
    // Rust: the crates each file's code can call into.
    let rust_crates = crate::crate_scope::RustCrateScope::build(facts);
    let rust_trait_decls =
        crate::crate_scope::trait_declarations(graph, facts, &rust_crates);
    // No sort here on purpose. The comment above promises "lowest FileId
    // among the matches"; `facts` arrives in walk order and the loop
    // above pushes in that order, so each bucket already holds it — the
    // old `sort_by_key(|f| f.file.as_u32())` was a no-op that only
    // looked load-bearing. It stops being a no-op the moment ids become
    // content hashes, at which point it actively scrambles the buckets,
    // and this walk is order-sensitive: it memoizes by remaining depth
    // and caps candidates per name, so which header expands first
    // decides what resolves and at what confidence. Re-sorting by path
    // would restore the order but pay a `PathBuf` comparison per probe
    // — measured at +30% on erlang-otp. Keeping insertion order is both
    // correct and free.

    // Per-file and independent: the body reads the shared indexes
    // (`by_qn`, `by_simple`, `by_owner_method`, `reexports`) and writes
    // only into its own output. Collecting in parallel and concatenating
    // in input order keeps the edge sequence identical to the serial
    // form, which the determinism test in crates/cgg/tests pins.
    // What the tree declares as its own modules / packages / namespaces,
    // so a call through an import of a dependency is never name-matched
    // onto a workspace callable (FINDINGS A1; see `heads`).
    let vocab = crate::heads::WorkspaceVocab::build(graph, facts);
    let cs_file_scoped = CsFileScopedTypes::build(facts);
    let cs_types = crate::cs_types::CsTypes::build(facts);
    // Import → file, for calls written through a workspace module
    // (FINDINGS A4/A5; see `modules`).
    let modix = crate::modules::ModuleIndex::build(graph, facts, &vocab);
    // Library scope (Dart imports, exports, parts; WS14; see `libscope`).
    let libix = crate::libscope::LibIndex::build(graph, facts);
    let phpix = crate::libscope::PhpIndex::build(graph, facts);
    // A module a build script declares is the tree's, whatever its root
    // file is named (`@import("pkg")` → `src/main.zig`).
    zig_packages.extend(libix.zig_module_names().map(str::to_string));

    drop(_sp_idx);
    let _sp_loop = cgg_core::profile::span("xfile::parallel-loop");
    let sql_routines = crate::sql_names::SqlRoutines::build(facts, &callables_by_span);
    let jvm_names = jvm_declared_names(facts);
    let resolve_file = |facts: &FileFacts, file_has_scoped: bool| -> CrossFileOutput {
        if facts.language == "sql" {
            return crate::sql_names::resolve_file(
                graph,
                facts,
                &sql_routines,
                &callables_by_span,
                fanout_cap,
            );
        }
        {
            let _sp_file = cgg_core::profile::span("xfile::per-file");
            let mut out = CrossFileOutput::default();
            let lang = facts.language.clone();
            // PHP: `$this-><name>` of every property with a written type, or
            // built from an outside class.
            let php_typed_fields: std::collections::HashSet<&str> = facts
                .local_types
                .iter()
                .filter(|_| lang == "php")
                .map(|lt| lt.var_name.as_str())
                // A property built from a class the tree does not declare
                // holds a library's object.
                .chain(
                    facts
                        .php_built_fields
                        .iter()
                        .filter(|(_, class)| {
                            let bare = class.rsplit('\\').next().unwrap_or(class);
                            !known_owners.contains(&(lang.clone(), bare.to_string()))
                        })
                        .map(|(field, _)| field.as_str()),
                )
                .collect();
            // Zig: an `@import` bound to no name of its own
            // (`const f = @import("x.zig").f;`) still makes the file one
            // that imports, for step 1d's gate.
            let file_has_scoped = file_has_scoped
                || lang == "zig"
                    && facts
                        .imports
                        .iter()
                        .any(|i| i.kind == "import" && i.alias.trim().is_empty());
            // Same crate-root / own-module resolution the re-export map
            // uses above, computed once per file rather than per `use`
            // item — see `rewrite_rust_use_path`.
            let rust_crate_root = if lang == "rust" {
                facts
                    .imports
                    .iter()
                    .find(|i| i.kind == "crate-root")
                    .map(|i| i.path.clone())
            } else {
                None
            };
            let rust_module_for_use = rust_crate_root
                .as_deref()
                .map(|cr| rust_own_module(facts, cr));
            let rust_inline = crate::rust_modules::RustModules::build(facts);

            // Variable -> its inferred type, for resolving a call *on an
            // instance* (`agent("prompt")` → `Agent.__call__`). A name
            // bound to two different types in one file is dropped rather
            // than guessed at: the whole point of this lookup is that the
            // receiver is known.
            let mut var_types: HashMap<String, String> = HashMap::new();
            {
                let mut conflicted: std::collections::HashSet<&str> =
                    std::collections::HashSet::new();
                for lt in &facts.local_types {
                    // An untyped entry only ends a Go variable's scope; a
                    // `<local>` one only marks a shadowed package name.
                    if lt.type_name.is_empty()
                        || lt.type_name.starts_with('<')
                        || conflicted.contains(lt.var_name.as_str())
                    {
                        continue;
                    }
                    match var_types.get(&lt.var_name) {
                        Some(prev) if prev != &lt.type_name => {
                            conflicted.insert(lt.var_name.as_str());
                            var_types.remove(&lt.var_name);
                        }
                        Some(_) => {}
                        None => {
                            var_types.insert(lt.var_name.clone(), lt.type_name.clone());
                        }
                    }
                }
            }

            // Normalize imports into lookup tables:
            //   imported_simple_name -> candidate qualified_names.
            // Python: `from helpers import greet` -> map "greet" ->
            //   "helpers.greet".
            //   `import helpers as h` -> map "h" -> "helpers" (module prefix).
            // Rust: `use a::b::c;` -> map "c" -> "a::b::c".
            let mut direct_imports: HashMap<String, Vec<String>> = HashMap::new();
            // Scoped to this file: a header is expanded once per
            // translation unit, which is exactly C's own semantics
            // under include guards.
            let mut include_visited = IncludeClosure::default();
            let _sp_imports = cgg_core::profile::span("xfile::import-table");
            let mut module_aliases: HashMap<String, String> = HashMap::new();
            // Aliases no source text binds: the last segment of a Ruby
            // `require` or a Lua `require` assigned to nothing. A call
            // through one is looked up as before, but the name is no
            // evidence of the module, so it never makes the call certain.
            let mut implicit_aliases: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            // Namespace prefixes that bring symbols into scope unqualified —
            // e.g. Haskell `import Data.Map`, OCaml `open Foo`, Elixir
            // `import Foo`, F# `open System`, PowerShell `using namespace`.
            // Resolution tries `<prefix>.<ref-name>` (and `<prefix>::<name>`
            // for ::-joined languages) for each prefix.
            let mut unqualified_prefixes: Vec<String> = Vec::new();
            // Scala: the packages / objects the file imports from, for the
            // scoped lookup's file match only (an import binds no name
            // for its prefix).
            let mut scala_import_dirs: Vec<String> = Vec::new();

            // A declaration this file made itself, merged into a body elsewhere,
            // is still visible here — whether or not the file includes anything.
            for d in &facts.unified_decls {
                let slot = direct_imports.entry(d.simple_name.clone()).or_default();
                if !slot.contains(&d.qualified_name) {
                    slot.push(d.qualified_name.clone());
                }
            }
            for imp in &facts.imports {
                match imp.kind.as_str() {
                    "from-import" => {
                        // Python: imp.path is module; imp.alias is the
                        // items list ("greet, compute" or "greet as g").
                        // JS/TS: imp.path is relative path; items are
                        // exported names from that file.
                        let module = imp.path.trim();
                        // `from . import x` / `from ..pkg import y` name a
                        // module relative to this file's package. Made
                        // absolute here, the exact lookups below can find
                        // `pkg.x` instead of missing on `..x` and falling
                        // to a match by name.
                        let py_abs = if lang == "python" && module.starts_with('.') {
                            modix.py_abs(facts.file, module)
                        } else {
                            None
                        };
                        let module = py_abs.as_deref().unwrap_or(module);
                        for item in imp.alias.split(',') {
                            // Defensive: a plugin that forwards a
                            // parenthesised list verbatim must not
                            // register `(a` and `b)` as names.
                            let item = item.trim().trim_matches(|c| c == '(' || c == ')');
                            let (src, alias) = match item.split_once(" as ") {
                                Some((s, a)) => (s.trim(), a.trim()),
                                None => (item.trim(), item.trim()),
                            };
                            if src.is_empty() {
                                continue;
                            }
                            // Java `import static a.b.C.*;`: every static
                            // member of `C` is in scope unqualified.
                            if matches!(lang.as_str(), "java" | "groovy") && src == "*" {
                                unqualified_prefixes.push(module.to_string());
                                continue;
                            }
                            // Java `import static a.b.C.m;` arrives with the
                            // member already on the path, Groovy's with its
                            // other name if it has one (`… as n`).
                            let qn = if lang == "java"
                                && module.rsplit('.').next() == Some(src)
                                || lang == "groovy"
                            {
                                module.to_string()
                            } else {
                                format!("{module}.{src}")
                            };
                            direct_imports
                                .entry(alias.to_string())
                                .or_default()
                                .push(qn);
                            // Definitions in some languages carry no
                            // module prefix, so the bare name is tried
                            // too. Not for JS/TS: a bare-name lookup there
                            // returns whichever same-named function was
                            // indexed last; their imports are followed to
                            // the file instead (`modules`).
                            if (module.starts_with('.') || module.starts_with('/'))
                                && !matches!(lang.as_str(), "javascript" | "typescript")
                            {
                                direct_imports
                                    .entry(alias.to_string())
                                    .or_default()
                                    .push(src.to_string());
                            }
                        }
                    }
                    "import"
                        if matches!(
                            lang.as_str(),
                            "python"
                                | "go"
                                | "javascript"
                                | "typescript"
                                | "swift"
                                | "zig"
                                | "r"
                                | "perl"
                        ) =>
                    {
                        // Python: `import a.b.c`               (no alias)
                        //         `import a.b.c as d`          (aliased)
                        // Go:     `import "fmt"`               (no alias)
                        //         `import "net/http"`          (no alias)
                        //         `import al "other/lib"`      (aliased)
                        //
                        // The call we want to resolve looks like
                        // `<root>.name()` — `<root>` is the alias if
                        // supplied, else the binding name implied by the
                        // path. That binding name is:
                        //   * Go (path contains '/'): last segment.
                        //   * Python (dotted path):   first segment.
                        //   * bare identifier:        the path itself.
                        // The target "module root" we map to:
                        //   * Go with slashes: the last segment
                        //                      (package name by
                        //                      convention = last dir).
                        //   * Python or bare: the full path.
                        let path = imp.path.trim();
                        let has_slash = path.contains('/');
                        let (binding, target) = if let Some(stripped_alias) =
                            Some(imp.alias.trim()).filter(|a| !a.is_empty() && *a != "_")
                        {
                            // Aliased — user wrote the binding name.
                            let target = if has_slash {
                                path.rsplit('/').next().unwrap_or(path).to_string()
                            } else {
                                path.to_string()
                            };
                            (stripped_alias.to_string(), target)
                        } else if has_slash {
                            let last =
                                path.rsplit('/').next().unwrap_or(path).to_string();
                            (last.clone(), last)
                        } else if path.contains('.') {
                            // Python dotted — bind first segment, target is full.
                            let first =
                                path.split('.').next().unwrap_or(path).to_string();
                            (first, path.to_string())
                        } else {
                            (path.to_string(), path.to_string())
                        };
                        // Zig: an `@import` bound to no name (`@import("x.zig").f`,
                        // recorded again as the member import it is) binds
                        // nothing; its path is no dotted module name.
                        // (`if (c) @import("x")`, also unnamed, is the module.)
                        let unbound_zig = lang == "zig"
                            && imp.alias.trim().is_empty()
                            && facts.imports.iter().any(|m| {
                                m.kind == "import-member"
                                    && m.path
                                        .split_once('#')
                                        .is_some_and(|(spec, _)| spec == imp.path)
                            });
                        if !binding.is_empty() && !unbound_zig {
                            module_aliases.insert(binding, target);
                        }
                    }
                    "use" | "pub-use" if lang == "rust" => {
                        // Rust: `a::b::c` or `a::b::c as d`. The Rust
                        // plugin emits `imp.path` verbatim, including a
                        // literal leading `crate`/`self`/`super` — those
                        // never match `by_qn`, which is keyed on the
                        // workspace-qualified path every definition
                        // actually carries. Rewrite it here, once
                        // resolution (not extraction) is the right place
                        // to interpret it.
                        let raw = imp.path.trim();
                        let full = match (&rust_crate_root, &rust_module_for_use) {
                            (Some(cr), Some(om)) => {
                                let full = rewrite_rust_use_path(raw, cr, om);
                                rust_child_module_path(&full, om, &rust_path_heads)
                                    .unwrap_or(full)
                            }
                            _ => raw.to_string(),
                        };
                        let full = full.as_str();
                        let alias = if imp.alias.is_empty() {
                            full.rsplit("::").next().unwrap_or(full).to_string()
                        } else {
                            imp.alias.clone()
                        };
                        direct_imports
                            .entry(alias)
                            .or_default()
                            .push(full.to_string());
                    }
                    "namespace-alias" if lang == "cpp" => {
                        // C++: `namespace llm = bot::llm_v2;` — a call
                        // `llm::f()` is `bot::llm_v2::f()`, looked up
                        // exactly by the head rewrite, never by name.
                        let full = imp.path.trim();
                        if !imp.alias.is_empty() && !full.is_empty() {
                            direct_imports
                                .entry(imp.alias.clone())
                                .or_default()
                                .push(full.to_string());
                        }
                    }
                    "using" if lang == "csharp" => {
                        // C#: `using X.Y.Z;`                 -> module alias Z -> X.Y.Z
                        //     `using Alias = X.Y.Z;`         -> alias Alias -> X.Y.Z
                        let full = imp.path.trim();
                        if !imp.alias.is_empty() {
                            module_aliases.insert(imp.alias.clone(), full.to_string());
                        } else if let Some(last) = full.rsplit('.').next() {
                            // One of the project's never displaces the
                            // file's own, and an outside one binds no
                            // name: `Serilog.ILogger` stays the type's
                            // own spelling.
                            if imp.is_ambient() {
                                if vocab.declares_import(&lang, full) {
                                    module_aliases
                                        .entry(last.to_string())
                                        .or_insert_with(|| full.to_string());
                                }
                            } else {
                                module_aliases.insert(last.to_string(), full.to_string());
                            }
                        }
                    }
                    "using-static" => {
                        // C#: `using static X.Y;` — every member of Y is
                        // callable unqualified. We record each definition
                        // by its leaf name once we've walked the graph;
                        // at resolve time we try `X.Y.<name>` directly.
                        let full = imp.path.trim().to_string();
                        unqualified_prefixes.push(full.clone());
                        unqualified_prefixes
                            .extend(cs_file_scoped.spelled(&full).map(str::to_string));
                        direct_imports
                            .entry("__using_static__".into())
                            .or_default()
                            .push(full);
                    }
                    "include"
                        if cgg_core::same_family(&lang, "c")
                            || lang == "ql"
                            || lang == "glsl" =>
                    {
                        // C family: `#include "helpers.h"` / `#import "Foo.h"`
                        // (GLSL's `GL_GOOGLE_include_directive` the same way)
                        // — all definitions from the included file become
                        // available in this TU. We resolve the path relative
                        // to the current file and transitively chase includes
                        // up to 8 levels deep.
                        // QL: `import a.b.C` is `a/b/C.qll`; `::Inner` is
                        // kept on the path by the plugin and split here.
                        let raw = imp.path.trim();
                        let (included_path, inner) = match raw.split_once("::") {
                            Some((p, i)) => (p, Some(i)),
                            None => (raw, None),
                        };
                        // QL's transitive import scope is `QlScope`, built
                        // once for the run.
                        if !included_path.is_empty() && lang != "ql" {
                            collect_include_defs(
                                included_path,
                                facts,
                                &include_by_exact,
                                &include_by_last,
                                &mut direct_imports,
                                8,
                                &mut include_visited,
                            );
                        }
                        // A call through the import's local name (`D::p`,
                        // `Inner::p`) rewrites to the in-file qn: the
                        // stem, then any imported inner module. An alias
                        // wins; otherwise `::Inner` binds `Inner`.
                        if lang == "ql" && !included_path.is_empty() {
                            let stem = included_path
                                .rsplit('/')
                                .next()
                                .unwrap_or(included_path)
                                .trim_end_matches(".qll");
                            let target = match inner {
                                Some(i) => format!("{stem}::{i}"),
                                None => stem.to_string(),
                            };
                            let local = if !imp.alias.trim().is_empty() {
                                imp.alias.trim()
                            } else {
                                inner.and_then(|i| i.rsplit("::").next()).unwrap_or("")
                            };
                            if !local.is_empty() {
                                module_aliases.insert(local.to_string(), target);
                            }
                        }
                    }
                    // `#include <helper_cuda.h>` names a file in the tree
                    // whenever the build passes `-I` — CUDA samples,
                    // `<spdlog/spdlog.h>` in spdlog's own tests — and the
                    // suffix fallback finds it. A standard or platform
                    // header never does, and following one into a
                    // vendored libc copy would bind `strlen` to whichever
                    // copy sorts first, so those stay unfollowed.
                    // QL `module Impl = Make<Input>;`: `Impl::C` is
                    // `Make::C`; the module body carries the alias.
                    "module-alias" if lang == "ql" => {
                        let raw = imp.path.trim();
                        let (file, inner) = match raw.split_once("::") {
                            Some((f, i)) => (f, Some(i)),
                            None => (raw, None),
                        };
                        let stem = file.rsplit('/').next().unwrap_or(file);
                        let target = match inner {
                            Some(i) => format!("{stem}::{i}"),
                            None => stem.to_string(),
                        };
                        if !imp.alias.trim().is_empty() && !target.is_empty() {
                            module_aliases.insert(imp.alias.trim().to_string(), target);
                        }
                    }
                    "system-include"
                        if matches!(lang.as_str(), "c" | "cpp" | "objc")
                            && !is_platform_header(imp.path.trim()) =>
                    {
                        collect_include_defs(
                            imp.path.trim(),
                            facts,
                            &include_by_exact,
                            &include_by_last,
                            &mut direct_imports,
                            8,
                            &mut include_visited,
                        );
                    }
                    "source" => {
                        // Bash: `source ./lib.sh` — same semantics as
                        // C #include: all definitions from the sourced
                        // file become available.
                        let sourced_path = imp.path.trim();
                        if !sourced_path.is_empty() {
                            collect_include_defs(
                                sourced_path,
                                facts,
                                &include_by_exact,
                                &include_by_last,
                                &mut direct_imports,
                                4,
                                &mut include_visited,
                            );
                        }
                    }
                    OWN_DIR_KIND => {
                        collect_own_dir_include(
                            imp.path.trim(),
                            facts,
                            &include_by_exact,
                            &include_by_last,
                            &mut direct_imports,
                            &mut include_visited,
                        );
                    }
                    DYNAMIC_DIR_KIND => {
                        collect_dynamic_include(
                            imp.path.trim(),
                            facts,
                            &include_by_exact,
                            &include_by_last,
                            &mut direct_imports,
                            &mut include_visited,
                        );
                    }
                    "require" => {
                        // Ruby: `require './helper'`
                        // Lua:  `local m = require('foo.bar')`  (path = "foo.bar")
                        // Clojure: `(:require [foo.bar :as fb])`
                        // Erlang: `-include("x.hrl").`           (kind="include" — handled above)
                        // All three want every definition from the named file
                        // to become reachable. We try a few path resolutions.
                        let req_path = imp.path.trim();
                        if req_path.is_empty() {
                            continue;
                        }
                        // Clojure: `(:require [a.b :as x])` makes `x/f` and
                        // `a.b/f` reachable, never a bare `f` — that takes a
                        // `:refer` (the `refer` / `refer-all` records).
                        if lang == "clojure" {
                            let key = if imp.alias.is_empty() {
                                req_path.to_string()
                            } else {
                                imp.alias.clone()
                            };
                            module_aliases.insert(key, req_path.to_string());
                            continue;
                        }

                        // 1) Direct file-include resolution.
                        for try_path in [
                            req_path.to_string(),
                            format!("{req_path}.rb"),
                            format!("{req_path}.lua"),
                            format!("{req_path}.clj"),
                            req_path.replace('.', "/") + ".lua",
                            req_path.replace('.', "/") + ".clj",
                        ] {
                            collect_include_defs(
                                &try_path,
                                facts,
                                &include_by_exact,
                                &include_by_last,
                                &mut direct_imports,
                                4,
                                &mut include_visited,
                            );
                        }

                        // 2) Module-alias / unqualified-prefix.
                        if !imp.alias.is_empty() {
                            module_aliases
                                .insert(imp.alias.clone(), req_path.to_string());
                        } else {
                            let last = req_path
                                .rsplit(['.', '/', ':'])
                                .next()
                                .unwrap_or(req_path);
                            if !last.is_empty() {
                                module_aliases
                                    .insert(last.to_string(), req_path.to_string());
                                implicit_aliases.insert(last.to_string());
                            }
                        }
                        unqualified_prefixes.push(req_path.to_string());
                    }
                    // Clojure `(:require [a.b :refer [f]])`: the bare `f` is
                    // `a.b/f`.
                    "refer" if lang == "clojure" => {
                        let qn = format!("{}/{}", imp.path.trim(), imp.alias);
                        let slot = direct_imports.entry(imp.alias.clone()).or_default();
                        if !slot.contains(&qn) {
                            slot.push(qn);
                        }
                    }
                    // Clojure `:refer :all`: every var of the namespace.
                    "refer-all" if lang == "clojure" => {
                        unqualified_prefixes.push(imp.path.trim().to_string());
                    }
                    "load" => {
                        // Starlark: `load("//path:file.bzl", "symbol", aliased="other")`.
                        // path is the .bzl file ref. We treat it as include-like
                        // (every def in the loaded file becomes available) since
                        // tracking the actual symbols list would require a
                        // separate Starlark-aware import representation.
                        match starlark_load_target(
                            imp.path.trim(),
                            facts,
                            &include_by_exact,
                        ) {
                            StarlarkLoad::File(target) => expand_include(
                                target,
                                &include_by_exact,
                                &include_by_last,
                                &mut direct_imports,
                                4,
                                &mut include_visited,
                            ),
                            StarlarkLoad::Suffix(rel) => {
                                for try_path in [rel.clone(), format!("{rel}.bzl")] {
                                    collect_include_defs(
                                        &try_path,
                                        facts,
                                        &include_by_exact,
                                        &include_by_last,
                                        &mut direct_imports,
                                        4,
                                        &mut include_visited,
                                    );
                                }
                            }
                            StarlarkLoad::Nothing => {}
                        }
                    }
                    // Fortran `use m, x => f`: `x` is `m::f`.
                    k if lang == "fortran"
                        && k == cgg_lang::plugins::fortran::USE_RENAME_KIND =>
                    {
                        let slot = direct_imports.entry(imp.alias.clone()).or_default();
                        if !slot.contains(&imp.path) {
                            slot.push(imp.path.clone());
                        }
                    }
                    // Nix `with import ./f.nix; body` (or `with h;`, `h`
                    // bound to the import): the file's names over the
                    // body. The record is scoped, so only the body's sites
                    // see it.
                    k if lang == "nix"
                        && k == cgg_lang::plugins::nix::WITH_IMPORT_KIND =>
                    {
                        let cleaned = imp.path.trim();
                        for try_path in
                            [cleaned.to_string(), format!("{cleaned}/default.nix")]
                        {
                            collect_include_defs(
                                &try_path,
                                facts,
                                &include_by_exact,
                                &include_by_last,
                                &mut direct_imports,
                                1,
                                &mut include_visited,
                            );
                        }
                    }
                    // Nix `inherit (import ./f.nix) a;`: that file's `a`.
                    k if lang == "nix"
                        && k == cgg_lang::plugins::nix::INHERIT_IMPORT_KIND =>
                    {
                        let cleaned = imp.path.trim();
                        let mut from: HashMap<String, Vec<String>> = HashMap::new();
                        let mut visited = IncludeClosure::default();
                        for try_path in
                            [cleaned.to_string(), format!("{cleaned}/default.nix")]
                        {
                            collect_include_defs(
                                &try_path,
                                facts,
                                &include_by_exact,
                                &include_by_last,
                                &mut from,
                                1,
                                &mut visited,
                            );
                        }
                        if let Some(qns) = from.remove(&imp.alias) {
                            let slot =
                                direct_imports.entry(imp.alias.clone()).or_default();
                            for qn in qns.into_iter().filter(|q| *q == imp.alias) {
                                if !slot.contains(&qn) {
                                    slot.push(qn);
                                }
                            }
                        }
                    }
                    "open" => {
                        // OCaml / F#: `open Module` — brings every symbol in
                        // `Module` into scope unqualified.
                        let path = imp.path.trim();
                        if !path.is_empty() {
                            unqualified_prefixes.push(path.to_string());
                            // Last segment also aliases the module.
                            if let Some(last) = path.rsplit('.').next() {
                                module_aliases.insert(last.to_string(), path.to_string());
                            }
                        }
                    }
                    "alias" => {
                        // Elixir: `alias Foo.Bar` => Bar refers to Foo.Bar.
                        // `alias Foo.Bar, as: B` => B refers to Foo.Bar.
                        let path = imp.path.trim();
                        let alias = if imp.alias.is_empty() {
                            path.rsplit('.').next().unwrap_or(path).to_string()
                        } else {
                            imp.alias.clone()
                        };
                        if !alias.is_empty() {
                            module_aliases.insert(alias, path.to_string());
                        }
                    }
                    "use" => {
                        // Elixir `use Foo` / Fortran `use module` — typically
                        // brings module contents into scope unqualified.
                        // Rust `use` is handled above; this arm only fires for
                        // other languages because match arms above already
                        // claim the kind for Rust.
                        let path = imp.path.trim();
                        // Elixir `use M, opts`: the module precedes them.
                        let path = if lang == "elixir" {
                            path.split(',').next().unwrap_or(path).trim()
                        } else {
                            path
                        };
                        if !path.is_empty() {
                            unqualified_prefixes.push(path.to_string());
                        }
                    }
                    "import qualified" => {
                        // Haskell: `import qualified Data.Map [as M]`. Without
                        // an alias, the module is referenced by its full name
                        // (`Data.Map.lookup`); with an alias, by `M.lookup`.
                        let path = imp.path.trim();
                        let alias = if imp.alias.is_empty() {
                            path
                        } else {
                            imp.alias.as_str()
                        };
                        if !alias.is_empty() {
                            insert_haskell_alias(&mut module_aliases, alias, path);
                        }
                    }
                    "import" => {
                        // Generic "import" — language-specific dispatch. The
                        // Python/Go/JS variant is handled by the earlier arm
                        // pattern via specific kinds; here we cover the langs
                        // whose plugins emit a bare "import" kind.
                        let path = imp.path.trim();
                        if path.is_empty() {
                            continue;
                        }
                        match lang.as_str() {
                            // Scala / Java-style: `import pkg.{A,B}` or `import pkg.A`.
                            "scala" | "java" | "kotlin" | "groovy" => {
                                let renamed = (lang == "scala"
                                    || crate::renames::RENAMING_LANGS
                                        .contains(&lang.as_str()))
                                .then(|| crate::renames::import_rename(imp))
                                .flatten()
                                .map(|(alias, _)| alias);
                                if let Some(idx) = path.rfind('.') {
                                    let prefix = &path[..idx];
                                    let suffix = &path[idx + 1..];
                                    let suffix =
                                        suffix.trim_matches(|c| c == '{' || c == '}');
                                    if suffix == "_" || suffix == "*" {
                                        unqualified_prefixes.push(prefix.to_string());
                                    } else {
                                        for name in suffix.split(',') {
                                            let name = name.trim();
                                            if name.is_empty() {
                                                continue;
                                            }
                                            let (src, alias) = match name.split_once("=>")
                                            {
                                                Some((s, a)) => (s.trim(), a.trim()),
                                                // `import a.b.f as g` binds
                                                // `g` only.
                                                None => (name, renamed.unwrap_or(name)),
                                            };
                                            direct_imports
                                                .entry(alias.to_string())
                                                .or_default()
                                                .push(format!("{prefix}.{src}"));
                                        }
                                    }
                                    // Scala binds only what the import
                                    // names (`import a.sql.QueryTest`
                                    // binds `QueryTest`, not `sql`).
                                    // Only an import that can name a
                                    // package object's member (a wildcard,
                                    // a lowercase member) points the
                                    // scoped lookup at its package; a class
                                    // import does not.
                                    if lang == "scala" {
                                        let members = suffix == "_"
                                            || suffix.split(',').any(|n| {
                                                n.trim().starts_with(char::is_lowercase)
                                            });
                                        if members {
                                            scala_import_dirs.push(prefix.to_string());
                                        }
                                    } else if let Some(last) = prefix.rsplit('.').next() {
                                        module_aliases
                                            .insert(last.to_string(), prefix.to_string());
                                    }
                                }
                            }
                            // Nix: `import ./f.nix` is a value, not an
                            // include. The file's attributes are reached
                            // through it (`h.f x`), or by bare name only
                            // under a `with` or an `inherit` of it (the
                            // `nix-with`/`nix-inherit` records below).
                            "nix" => {}
                            // Dart / Solidity: file-relative paths.
                            "dart" | "solidity" => {
                                let cleaned = path.trim_matches(|c| {
                                    c == '\'' || c == '"' || c == '<' || c == '>'
                                });
                                for try_path in [
                                    cleaned.to_string(),
                                    format!("{cleaned}.sol"),
                                    format!("{cleaned}.dart"),
                                    format!("{cleaned}.nix"),
                                ] {
                                    collect_include_defs(
                                        &try_path,
                                        facts,
                                        &include_by_exact,
                                        &include_by_last,
                                        &mut direct_imports,
                                        4,
                                        &mut include_visited,
                                    );
                                }
                                if !imp.alias.is_empty() {
                                    let derived = cleaned
                                        .rsplit('/')
                                        .next()
                                        .unwrap_or(cleaned)
                                        .trim_end_matches(".dart")
                                        .trim_end_matches(".sol")
                                        .trim_end_matches(".nix")
                                        .to_string();
                                    module_aliases.insert(imp.alias.clone(), derived);
                                }
                            }
                            // Haskell / Erlang / Elixir / generic: dotted module name,
                            // unqualified import.
                            // Julia `import M` binds the module name only
                            // (`M.f`); `import M.f` also binds `f`.
                            "julia" => {
                                let path = path.trim_start_matches('.');
                                let alias = if imp.alias.is_empty() {
                                    path.rsplit('.').next().unwrap_or(path)
                                } else {
                                    imp.alias.as_str()
                                };
                                if path.is_empty() || alias.is_empty() {
                                    continue;
                                }
                                module_aliases
                                    .insert(alias.to_string(), path.to_string());
                                if path.contains('.') {
                                    direct_imports
                                        .entry(alias.to_string())
                                        .or_default()
                                        .push(path.to_string());
                                }
                            }
                            // Lean `import A.B` loads a file, opening no
                            // namespace (`open` does): its declarations are
                            // in reach (`LeanImports`), not bare names.
                            "lean" => {}
                            "haskell" | "erlang" | "elixir" | "fsharp" | "ocaml" => {
                                // Elixir `import M, only: [f: 1]`: the
                                // module is what precedes the options.
                                let path = if lang == "elixir" {
                                    path.split(',').next().unwrap_or(path).trim()
                                } else {
                                    path
                                };
                                unqualified_prefixes.push(path.to_string());
                                // A Haskell module imported without `as` is
                                // named only by its full name (`A.B.f`), so
                                // its last segment is no alias: it would
                                // compete with a real `as B` of another
                                // module.
                                if lang != "haskell"
                                    && let Some(last) = path.rsplit('.').next()
                                {
                                    module_aliases
                                        .insert(last.to_string(), path.to_string());
                                }
                                // Erlang `-import(m, [f/1])`: a bare `f(…)`
                                // is `m:f`.
                                if lang == "erlang" {
                                    for list in facts.import_lists.iter().filter(|l| {
                                        l.site_byte == imp.site_byte && l.path == path
                                    }) {
                                        for name in &list.names {
                                            direct_imports
                                                .entry(name.clone())
                                                .or_default()
                                                .push(format!("{path}:{name}"));
                                        }
                                    }
                                }
                                // Haskell `import Data.Map as M`: `M.f` too.
                                // Several imports may share one alias
                                // (`import qualified B as U`, `import
                                // qualified C as U`): the first keeps the
                                // plain key, the others numbered keys
                                // ([`HASKELL_ALIAS_SEP`]).
                                if lang == "haskell" && !imp.alias.is_empty() {
                                    insert_haskell_alias(
                                        &mut module_aliases,
                                        imp.alias.trim(),
                                        path,
                                    );
                                }
                            }
                            _ => {
                                // Fall back to module-alias on last segment.
                                let last =
                                    path.rsplit(['.', '/', ':']).next().unwrap_or(path);
                                if !last.is_empty() {
                                    module_aliases
                                        .insert(last.to_string(), path.to_string());
                                }
                            }
                        }
                    }
                    // Julia `using M`: the module's exported names and `M`
                    // itself come into scope (exports are not tracked, so
                    // every name the module declares counts).
                    "using" if lang == "julia" => {
                        let path = imp.path.trim().trim_start_matches('.');
                        if !path.is_empty() {
                            unqualified_prefixes.push(path.to_string());
                            if let Some(last) = path.rsplit('.').next() {
                                module_aliases.insert(last.to_string(), path.to_string());
                            }
                        }
                    }
                    // Julia `using M: f` / `import M: g as h`: the one name.
                    "import-name" if lang == "julia" => {
                        let path = imp.path.trim().trim_start_matches('.');
                        if !path.is_empty() && !imp.alias.is_empty() {
                            direct_imports
                                .entry(imp.alias.clone())
                                .or_default()
                                .push(path.to_string());
                        }
                    }
                    "using" if lang == "powershell" => {
                        // PowerShell `using namespace System.IO` — namespace open.
                        let path = imp.path.trim();
                        if !path.is_empty() {
                            unqualified_prefixes.push(path.to_string());
                        }
                    }
                    k if k.starts_with("using-") && lang == "powershell" => {
                        let path = imp.path.trim();
                        if !path.is_empty() {
                            unqualified_prefixes.push(path.to_string());
                        }
                    }
                    "import-module" | "dot-source" => {
                        // PowerShell: include-like.
                        let path = imp.path.trim();
                        for try_path in [
                            path.to_string(),
                            format!("{path}.psm1"),
                            format!("{path}.ps1"),
                        ] {
                            collect_include_defs(
                                &try_path,
                                facts,
                                &include_by_exact,
                                &include_by_last,
                                &mut direct_imports,
                                4,
                                &mut include_visited,
                            );
                        }
                        unqualified_prefixes.push(path.to_string());
                    }
                    "include" | "add_subdirectory" | "find_package" => {
                        // CMake-style file inclusion (the C/C++ "include" arm
                        // above already claims the kind for those languages).
                        if lang == "cmake"
                            || lang == "verilog"
                            || lang == "vhdl"
                            || lang == "erlang"
                            || lang == "fortran"
                        {
                            let path = imp.path.trim();
                            // `include(${PROJECT_DIR}/cmake/x.cmake)`: the
                            // variable is a directory of the tree; what
                            // follows it is matched as a path suffix.
                            let path = match path.strip_prefix("${") {
                                Some(_) if lang == "cmake" => {
                                    path.split_once("}/").map_or(path, |(_, rest)| rest)
                                }
                                _ => path,
                            };
                            // The files the statement can name: CMake's
                            // `add_subdirectory(dir)` is `dir/CMakeLists.txt`
                            // (never any other `CMakeLists.txt` of the
                            // tree), `find_package(P)` a `FindP.cmake` or
                            // `PConfig.cmake` module, `include(x)` the file
                            // or module `x.cmake`.
                            let tries: Vec<String> =
                                match (lang.as_str(), imp.kind.as_str()) {
                                    ("cmake", "add_subdirectory") => {
                                        vec![format!(
                                            "{}/CMakeLists.txt",
                                            path.trim_end_matches('/')
                                        )]
                                    }
                                    ("cmake", "find_package") => vec![
                                        format!("Find{path}.cmake"),
                                        format!("{path}Config.cmake"),
                                        format!(
                                            "{}-config.cmake",
                                            path.to_ascii_lowercase()
                                        ),
                                    ],
                                    ("cmake", _) => {
                                        vec![path.to_string(), format!("{path}.cmake")]
                                    }
                                    ("verilog", _) => {
                                        vec![path.to_string(), format!("{path}.v")]
                                    }
                                    ("erlang", _) => {
                                        vec![path.to_string(), format!("{path}.hrl")]
                                    }
                                    ("fortran", _) => vec![
                                        path.to_string(),
                                        format!("{path}.f90"),
                                        format!("{path}.f95"),
                                    ],
                                    _ => vec![path.to_string()],
                                };
                            for try_path in tries {
                                collect_include_defs(
                                    &try_path,
                                    facts,
                                    &include_by_exact,
                                    &include_by_last,
                                    &mut direct_imports,
                                    4,
                                    &mut include_visited,
                                );
                            }
                        }
                    }
                    "using-namespace" => {
                        let path = imp.path.trim();
                        if !path.is_empty() {
                            unqualified_prefixes.push(path.to_string());
                        }
                    }
                    _ => {}
                }
            }

            package_import_names(facts, &jvm_names, &mut direct_imports);

            // Compute "scoped candidates": for each unqualified_prefix,
            // collect the callables defined in files whose path matches
            // the prefix (e.g. `Text.Pandoc` matches `*/Text/Pandoc.hs`).
            // This is what lets Haskell / OCaml — whose plugins don't put
            // module prefixes on qualified_name — still get cross-file
            // resolution without resorting to global by-simple noise.
            let mut scoped_simple = ScopedSimple::empty();
            // The modules this file imports, as lowercased path forms
            // (`data/map`, `lists`, `type.zig`): what tells a same-named
            // copy in the imported module from one elsewhere.
            let mut module_files: Vec<String> = Vec::new();
            for m in unqualified_prefixes.iter().chain(module_aliases.values()) {
                let m = m.trim().to_ascii_lowercase();
                if !m.is_empty() {
                    // OCaml: a file is a compilation unit, so `open A.B`
                    // opens a submodule of the file `a.ml` — the module
                    // path's head names the file.
                    if lang == "ocaml"
                        && let Some((head, _)) = m.split_once('.')
                    {
                        module_files.push(head.to_string());
                    }
                    module_files.push(m.replace('.', "/"));
                    module_files.push(m);
                }
            }
            module_files.sort();
            module_files.dedup();
            if !unqualified_prefixes.is_empty()
                || !direct_imports.is_empty()
                || !module_aliases.is_empty()
            {
                let mut path_fragments: Vec<String> = unqualified_prefixes
                    .iter()
                    .map(|p| p.replace('.', "/").to_ascii_lowercase())
                    .collect();
                // OCaml: `open A.B` is a submodule of the file `a.ml`.
                if lang == "ocaml" {
                    for p in &unqualified_prefixes {
                        if let Some((head, _)) = p.split_once('.') {
                            path_fragments.push(head.to_ascii_lowercase());
                        }
                    }
                }
                // Also include single-segment module aliases (Lua `require('foo')`,
                // Scala `import play.Foo` last segment, etc.)
                for target in module_aliases.values().chain(scala_import_dirs.iter()) {
                    path_fragments.push(target.replace('.', "/").to_ascii_lowercase());
                }
                path_fragments.retain(|f| !f.is_empty());
                path_fragments.sort();
                path_fragments.dedup();
                if let Some(index) = scoped_index.get(lang.as_str()) {
                    scoped_simple = ScopedSimple::new(index, path_fragments);
                }
            }

            let heads = crate::heads::FileHeads::build(facts, &vocab);
            // Lean: the files this one's `import`s reach, transitively.
            let lean_reach = (lang == "lean").then(|| lean_imports.reach(facts.file));
            let locals = &heads.locals;
            let scala_wild = if lang == "scala" {
                with_ancestors(
                    &lang,
                    unqualified_prefixes
                        .iter()
                        .filter_map(|p| p.rsplit('.').next())
                        .map(str::to_string)
                        .collect(),
                    &bases_by_owner,
                )
            } else {
                std::collections::BTreeSet::new()
            };
            let mut file_mods = crate::modules::FileModules::build(&modix, facts, &vocab);
            file_mods.includes = std::mem::take(&mut include_visited.visited);
            file_mods.uncertain_includes = include_visited.take_uncertain();
            if cgg_core::same_family(&lang, "c") && !declared_by_file.is_empty() {
                let mut seen: Vec<FileId> = file_mods.includes.keys().copied().collect();
                seen.push(facts.file);
                seen.sort_unstable();
                seen.dedup();
                for f in seen {
                    for (qn, d) in declared_by_file.get(&f).into_iter().flatten() {
                        file_mods
                            .declared
                            .entry(qn.clone())
                            .or_default()
                            .push(d.clone());
                    }
                }
            }

            drop(_sp_imports);
            // C++: the constructors its declarations and `new`s run. A
            // `new` settled here is not read again as a reference.
            let mut constructed: std::collections::HashSet<(u32, &str)> =
                std::collections::HashSet::new();
            if !facts.constructions.is_empty() {
                let made = crate::cpp_construct::Constructions {
                    graph,
                    scope: &cpp_scope,
                    classes: &cpp_class_index,
                    by_owner_method: &by_owner_method,
                    signatures: &signatures,
                    nearness: &|f| {
                        if f == facts.file {
                            Some(u8::MAX)
                        } else {
                            file_mods.includes.get(&f).copied()
                        }
                    },
                    doubtful: &|f| file_mods.uncertain_includes.contains(&f),
                };
                for c in &facts.constructions {
                    let bare = c.type_name.rsplit("::").next().unwrap_or(&c.type_name);
                    let src =
                        enclosing_callable_id(&callables_by_span, facts, c.site_byte);
                    if src.is_some_and(|s| {
                        intra_bound_sites.contains(&(s, c.site_byte, bare.to_string()))
                    }) {
                        continue;
                    }
                    let caller_qn = src
                        .and_then(|s| graph.callables.get(&s))
                        .map(|n| n.qualified_name.as_str());
                    let Some((targets, confidence)) = made.resolve(c, caller_qn) else {
                        continue;
                    };
                    if targets.len() > fanout_cap {
                        continue;
                    }
                    constructed.insert((c.site_byte, bare));
                    let Some(src) = src else {
                        out.top_level.push(crate::factories::TopLevelBinding {
                            file: facts.file,
                            site_byte: c.site_byte,
                            site_line: c.site_line,
                            name: bare.to_string(),
                            targets,
                            confidence,
                            bound: true,
                            exclusive: true,
                        });
                        continue;
                    };
                    let uncertain = (confidence != Confidence::High)
                        .then_some(cgg_core::graph::Uncertainty::Candidates);
                    for dst in targets.into_iter().filter(|d| *d != src) {
                        out.edges.push(CallEdge {
                            src,
                            dst,
                            site_line: c.site_line,
                            site_byte: c.site_byte,
                            confidence,
                            via: Via::Direct,
                            resolver: ResolverId::new("cross-file:construction"),
                            weight: 1,
                            uncertain,
                        });
                    }
                }
            }

            // C++: the `using`s written here or in the include closure.
            let mut cpp_using: Vec<&cgg_core::CppUsing> = Vec::new();
            if lang == "cpp" && !using_by_file.is_empty() {
                let mut files: Vec<FileId> = file_mods.includes.keys().copied().collect();
                files.push(facts.file);
                files.sort_unstable();
                files.dedup();
                for f in files {
                    let written =
                        using_by_file.get(&f).into_iter().flat_map(|u| u.iter());
                    cpp_using
                        .extend(written.filter(|u| f == facts.file || u.block.is_none()));
                }
            }
            let cpp_rooted: std::collections::HashSet<(u32, &str)> = facts
                .cpp_rooted
                .iter()
                .map(|(b, n)| (*b, n.as_str()))
                .collect();

            let _sp_refs = cgg_core::profile::span("xfile::ref-loop");
            for (ri, r, macro_body) in facts
                .references
                .iter()
                .enumerate()
                .map(|(ri, r)| (ri, r, false))
                .chain(
                    facts
                        .c_macro_body_refs
                        .iter()
                        .map(|r| (usize::MAX, r, true)),
                )
            {
                // A string literal that names a callable is never a call.
                // §8 is explicit: string routing may lower confidence, it
                // must not manufacture an edge.
                if r.receiver_hint == cgg_core::STRING_REF_HINT {
                    continue;
                }

                // A property read (`voxel.feats`) is the property-edge
                // pass's input, not a call. Resolving it here would duck-
                // type the attribute name across every same-named callable
                // in the tree — call-syntax noise around a use that never
                // had parentheses.
                if r.property_read {
                    continue;
                }

                // Compute enclosing callable up front so we can pass its
                // qualified name into the resolver — needed for the
                // intra-crate qualified-path retry (e.g., `crawl::foo()`
                // inside `nkb_research::ResearchRunner::run` should find
                // `nkb_research::crawl::foo`).
                let enclosing =
                    enclosing_callable_id(&callables_by_span, facts, r.site_byte);

                if is_bare_call(r)
                    && constructed.contains(&(r.site_byte, r.name.as_str()))
                {
                    continue;
                }

                // The intra-file pass already settled this NAME at this
                // call site — do not let cross-file re-open it under a
                // different candidate for the same name (see
                // `intra_bound_sites` above). This also covers a
                // `VALUE_REF_HINT` site that intra-file already bound;
                // a site it did NOT bind falls through to that arm
                // exactly as before. The name is required in the key so
                // a chained call's inner and outer references — which
                // tree-sitter gives the same `site_byte` — are not
                // conflated: binding `classifier` must not suppress
                // `classify` at the identical byte.
                let rooted = cpp_rooted.contains(&(r.site_byte, r.name.as_str()));
                // C++: what the intra-file pass bound, when a name the
                // includes bring is found before it, and that name.
                let mut hidden: Vec<CallableId> = Vec::new();
                let mut hiding: Vec<CallableId> = Vec::new();
                if let Some(src) = enclosing
                    && intra_bound_sites.contains(&(src, r.site_byte, r.name.clone()))
                {
                    if lang == "cpp"
                        && !macro_body
                        && !rooted
                        && is_bare_call(r)
                        && direct_imports.contains_key(&r.name)
                        && let Some(bound) = cpp_intra.get(&(src, r.site_byte))
                    {
                        let named = |c: &CallableId| {
                            graph
                                .callables
                                .get(c)
                                .is_some_and(|n| n.simple_name == r.name)
                        };
                        hidden = bound.iter().copied().filter(named).collect();
                        let mut all = hidden.clone();
                        let brought = direct_imports.get(&r.name);
                        all.extend(
                            by_simple
                                .get(&(lang.clone(), r.name.clone()))
                                .into_iter()
                                .flatten()
                                .copied()
                                .filter(|c| {
                                    !bound.contains(c)
                                        && graph.callables.get(c).is_some_and(|n| {
                                            file_mods.includes.contains_key(&n.file)
                                                || brought.is_some_and(|q| {
                                                    q.contains(&n.qualified_name)
                                                })
                                        })
                                }),
                        );
                        if all.len() > hidden.len()
                            && let Some(found) = cpp_scope.lookup(
                                &crate::cpp_scope::NameCall {
                                    caller: src,
                                    site: r.site_byte,
                                    arity: r.arity,
                                    using: &cpp_using,
                                },
                                &all,
                            )
                            && !found.doubt
                            // What was bound may be its definition, read
                            // in the wrong scope (`#if` around a brace).
                            && !found.cids.iter().all(|c| cpp_scope.is_bodiless(*c))
                            && !hidden.iter().any(|c| found.cids.contains(c))
                        {
                            hiding = found.cids;
                        }
                    }
                    if hiding.is_empty() {
                        continue;
                    }
                }

                // Value references (`register(handler)`) resolve by name,
                // not through the import tables, and produce a
                // `Via::Reference` edge gated behind `--reference-edges`.
                //
                // Two gaps closed here at once: `intra_file` could only bind
                // a value ref to a callable in the *same file*, so
                // `app.get('/x', handler)` with the handler in another
                // module resolved to nothing; and letting the record fall
                // through to the generic path below tagged it `Via::Direct`,
                // which claims a call site that does not exist and escapes
                // the flag that is supposed to gate it.
                if r.receiver_hint == cgg_core::VALUE_REF_HINT {
                    // A value reference at module scope has no callable to
                    // hang the edge on: `callback=_validate_key` inside a
                    // click decorator, `event.listen(cls, "...", cls._x)`,
                    // a dispatch-table literal. Dropping it silently made
                    // the *target* look never-referenced, and — because
                    // nothing was on record to doubt it — promoted it to
                    // `High`. Measured on flask, httpie, black, flaskbb and
                    // dispatch, that single omission produced 28 of 45
                    // false positives in the top band.
                    //
                    // The reference is still real, so record it as an
                    // unresolved site. The dead-code pass correlates
                    // unresolved sites by name and will refuse to promote
                    // any callable one of them might target. The hint is
                    // cleared because `VALUE_REF_HINT` is plumbing, not a
                    // receiver type, and the correlation reads that field
                    // as a type.
                    // Reasons below are the `ValueRef*` pair, deliberately
                    // NOT `NoEnclosingCallable`/`AmbiguousInFile` — those
                    // are read by other consumers (the `ambiguous-in-file`
                    // metrics bucket, the dead-code correlation) as an
                    // ordinary ambiguous *call*, and on cgg's own corpus
                    // value refs were 940 of 972 entries in that bucket
                    // (VERIFIED.md §1a / §3.8).
                    let Some(src) = enclosing else {
                        out.unresolved.push(AuditUnresolvedCall::new(
                            None,
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            String::new(),
                            UnresolvedReason::ValueRefNoEnclosing,
                        ));
                        // A bare name at module level (`on_handoff=
                        // on_handoff`) is a binding of the module, never a
                        // method: one free function the file declares
                        // outside every other callable is what it names.
                        if r.receiver_module.is_none()
                            && let Some(target) = top_level_value_target(
                                graph,
                                facts,
                                by_simple.get(&(lang.clone(), r.name.clone())),
                            )
                        {
                            out.top_level.push(crate::factories::TopLevelBinding {
                                file: facts.file,
                                site_byte: r.site_byte,
                                site_line: r.site_line,
                                name: r.name.clone(),
                                targets: vec![target],
                                confidence: Confidence::Medium,
                                bound: true,
                                exclusive: true,
                            });
                        }
                        continue;
                    };
                    let Some(cands) = by_simple.get(&(lang.clone(), r.name.clone()))
                    else {
                        continue;
                    };
                    // Ambiguity is dropped rather than guessed: a reference
                    // edge to the wrong `handler` is worse than none. But
                    // dropping it *silently* is what turned flask's two
                    // `_make_timedelta` definitions into two `High`
                    // findings — the reference names one of them, and
                    // refusing to say which is not the same as there being
                    // no reference. Record the site so the name
                    // correlation can still see it.
                    // A registrar value written through a module
                    // (`user.SignIn`) names that module's definition:
                    // narrow by the owner segment before calling the
                    // name ambiguous (issue #16).
                    let narrowed: Vec<CallableId> = match r.receiver_module.as_deref() {
                        Some(q) if cands.len() > 1 => {
                            let seg = |s: &str| {
                                s.rsplit(['.', ':', '/', '\\'])
                                    .find(|p| !p.is_empty())
                                    .unwrap_or(s)
                                    .to_string()
                            };
                            let owner = facts
                                .imports
                                .iter()
                                .find(|i| i.alias == q && !i.path.is_empty())
                                .map(|i| seg(i.path.trim_matches('"')))
                                .unwrap_or_else(|| seg(q));
                            cands
                                .iter()
                                .copied()
                                .filter(|id| {
                                    graph.callables.get(id).is_some_and(|c| {
                                        c.qualified_name
                                            .strip_suffix(r.name.as_str())
                                            .map(|h| {
                                                h.trim_end_matches(['.', ':', '/', '\\'])
                                            })
                                            .is_some_and(|h| {
                                                !h.is_empty() && seg(h) == owner
                                            })
                                    })
                                })
                                .collect()
                        }
                        _ => Vec::new(),
                    };
                    let cands: &[CallableId] = if narrowed.len() == 1 {
                        &narrowed
                    } else {
                        cands.as_slice()
                    };
                    let [cid] = cands else {
                        out.unresolved.push(AuditUnresolvedCall::new(
                            Some(src),
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            String::new(),
                            UnresolvedReason::ValueRefAmbiguous {
                                candidates: cands.len() as u32,
                            },
                        ));
                        // `get :show` in a spec: credited like a spec's
                        // call by a shared name, below.
                        if in_ruby_spec(graph, enclosing) {
                            out.top_level.push(crate::factories::TopLevelBinding {
                                file: facts.file,
                                site_byte: r.site_byte,
                                site_line: r.site_line,
                                name: r.name.clone(),
                                targets: cands.to_vec(),
                                confidence: Confidence::Medium,
                                bound: true,
                                exclusive: false,
                            });
                        }
                        continue;
                    };
                    if *cid == src {
                        continue;
                    }
                    // The target of a value-reference edge must be
                    // something that can actually be *called* by whatever
                    // eventually invokes the reference — a free function
                    // or a method. A closure bound to the same simple name
                    // (`on_click = lambda: …`) is never the real target:
                    // emitting an edge into it manufactures a call that
                    // does not exist. Silently skipped, matching the
                    // self-reference and dedup skips just below.
                    let target_kind = graph.callables.get(cid).map(|c| c.kind);
                    if matches!(target_kind, Some(CallableKind::Closure) | None) {
                        continue;
                    }
                    let dup = existing_edges.contains(&(src, *cid, r.site_byte));
                    if !dup {
                        out.edges.push(CallEdge {
                            src,
                            dst: *cid,
                            site_line: r.site_line,
                            site_byte: r.site_byte,
                            confidence: Confidence::Medium,
                            via: Via::Reference,
                            resolver: resolver_id.clone(),
                            weight: 1,
                            uncertain: None,
                        });
                    }
                    continue;
                }
                let caller_qn = enclosing
                    .and_then(|id| graph.callables.get(&id))
                    .map(|c| c.qualified_name.as_str());
                let in_ruby_spec = in_ruby_spec(graph, enclosing);

                // A bare call through a parameter or local (`cb()`,
                // `debug("x")` after `const debug = makeDebug()`) calls
                // the value the name holds. No other file's function is
                // the callee, whatever shares its name (WS14).
                // A C-family function-like macro of that name expands
                // before any scope applies (`binary_strings(state)` beside a
                // local `binary_strings`): the call is resolved as written
                // (WS27).
                let names_a_macro = !macro_body
                    && matches!(lang.as_str(), "c" | "cpp" | "objc")
                    && by_simple.get(&(lang.clone(), r.name.clone())).is_some_and(
                        |ids| {
                            ids.iter().any(|id| {
                                graph.callables.get(id).is_some_and(|c| {
                                    c.attributes.iter().any(|a| a == "macro")
                                })
                            })
                        },
                    );
                if locals.shadows_bare_call(r) && !names_a_macro {
                    // A local whose type is known is an instance: calling
                    // it enters its type's call operator (step 7's
                    // `agent("x")` → `Agent.__call__`), the one reading a
                    // value binding has.
                    let call_op: Option<Vec<CallableId>> =
                        var_types.get(&r.name).and_then(|ty| {
                            call_operator_names(&lang).iter().find_map(|op| {
                                by_owner_method
                                    .get(&(lang.clone(), ty.clone(), (*op).to_string()))
                                    .filter(|v| !v.is_empty())
                                    .cloned()
                                    .or_else(|| {
                                        resolve_via_bases(
                                            &lang,
                                            ty,
                                            op,
                                            &by_owner_method,
                                            &bases_by_owner,
                                        )
                                    })
                            })
                        });
                    if let (Some(cids), Some(src)) = (call_op, enclosing) {
                        for cid in cids {
                            if cid != src
                                && !existing_edges.contains(&(src, cid, r.site_byte))
                            {
                                out.edges.push(CallEdge {
                                    src,
                                    dst: cid,
                                    site_line: r.site_line,
                                    site_byte: r.site_byte,
                                    confidence: Confidence::Medium,
                                    via: Via::Direct,
                                    resolver: resolver_id.clone(),
                                    weight: 1,
                                    // The local's type was inferred.
                                    uncertain: Some(Uncertainty::GuessedType),
                                });
                            }
                        }
                        continue;
                    }
                    // Lua `local a = m.b` at file scope, `m` a `require`: a
                    // bare `a(…)` is the call `m.b(…)`, resolved exactly as
                    // that call is — through the module and the table it
                    // returns, at that call's confidence (WS19).
                    if let Some(cids_conf) = member_alias_call(
                        graph, facts, r, locals, &modix, &file_mods, enclosing,
                    ) {
                        let (cids, confidence) = cids_conf;
                        let uncertain = cause_of(confidence, cids.len());
                        if let Some(src) = enclosing {
                            for cid in cids {
                                if cid != src
                                    && !existing_edges.contains(&(src, cid, r.site_byte))
                                {
                                    out.edges.push(CallEdge {
                                        src,
                                        dst: cid,
                                        site_line: r.site_line,
                                        site_byte: r.site_byte,
                                        confidence,
                                        via: Via::Direct,
                                        resolver: resolver_id.clone(),
                                        weight: 1,
                                        uncertain,
                                    });
                                }
                            }
                        }
                        continue;
                    }
                    // A replacement-list call is not a source site: it
                    // leaves no audit record of its own.
                    if !macro_body
                        && by_simple
                            .get(&(lang.clone(), r.name.clone()))
                            .is_some_and(|c| !c.is_empty())
                    {
                        out.unresolved.push(AuditUnresolvedCall::new(
                            enclosing,
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            r.receiver_hint.clone(),
                            UnresolvedReason::ShadowedByLocal,
                        ));
                    }
                    continue;
                }

                // Go: a call of a struct field (`s.hook()`) runs whatever
                // function the field holds, no method of the name.
                if lang == "go"
                    && facts.ns_calls.get(&ri).is_some_and(|c| c.defs.is_empty())
                {
                    if by_simple
                        .get(&(lang.clone(), r.name.clone()))
                        .is_some_and(|c| !c.is_empty())
                    {
                        out.unresolved.push(AuditUnresolvedCall::new(
                            enclosing,
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            r.receiver_hint.clone(),
                            UnresolvedReason::ShadowedByLocal,
                        ));
                    }
                    continue;
                }

                // QL: a member of a primitive (`s.toString()`, `s` a
                // `string`) is built in. Intra-file already filed the site
                // in the stdlib bucket (its receiver is a stdlib name), so
                // no tree predicate is its callee and no record is added.
                if lang == "ql"
                    && !r.path_receiver
                    && cgg_core::stdlib::stdlib_names(&lang)
                        .is_some_and(|s| s.contains(r.receiver_hint.trim()))
                {
                    continue;
                }
                let _sp_ref = cgg_core::profile::span("xfile::resolve-ref");
                let mut capped = 0u32;
                let mut no_ctor = false;
                let mut fanout_rec: Option<Vec<CallableId>> = None;
                let mut external: Option<String> = None;
                let mut refused_module: Option<String> = None;
                let mut module_certain = false;
                let mut by_name = false;
                let mut instance_guess = false;
                let super_recv = is_super_receiver(&lang, &r.receiver_hint);
                // Rust: `super::f()`, `super::super::x::f()`, `self::f()` and
                // `crate::x::f()` name one path, read from the module the
                // call is written in: a method's own path would count its
                // type as a module.
                let anchored = match (&rust_crate_root, &rust_module_for_use) {
                    (Some(root), Some(own))
                        if r.path_receiver
                            && matches!(
                                r.receiver_hint.split("::").next(),
                                Some("super" | "self" | "crate")
                            ) =>
                    {
                        let path = rust_inline
                            .as_ref()
                            .and_then(|m| m.receiver_path(&r.receiver_hint, r.site_byte))
                            .unwrap_or_else(|| {
                                rewrite_rust_use_path(&r.receiver_hint, root, own)
                            });
                        let qn = format!("{path}::{}", r.name);
                        lookup_with_reexports(&lang, &qn, &by_qn, &reexports)
                            .map(|c| rust_cfg_twins(graph, c, &by_full_owner_method))
                    }
                    _ => None,
                };
                if let Some([one]) = anchored.as_deref() {
                    module_certain = graph.callables.get(one).is_some_and(|n| {
                        !qn_collisions
                            .contains(&(n.language.clone(), n.qualified_name.clone()))
                    });
                }
                let resolved = anchored
                    .or_else(|| {
                        try_resolve_ref(
                            graph,
                            facts.file,
                            &lang,
                            r,
                            &heads,
                            &vocab,
                            &mut external,
                            &direct_imports,
                            &module_aliases,
                            &unqualified_prefixes,
                            file_has_scoped,
                            &scoped_simple,
                            &module_files,
                            &by_qn,
                            &by_simple,
                            &by_owner_method,
                            &by_full_owner_method,
                            &std_owner_trait_impls,
                            &reexports,
                            &bases_by_owner,
                            &base_paths_by_owner,
                            &ql_scope,
                            &derived_by_base,
                            &zig_packages,
                            &known_owners,
                            &stub_ids,
                            &signatures,
                            &var_types,
                            caller_qn,
                            enclosing,
                            fanout_cap,
                            &rust_path_heads,
                            &workspace_owner_names,
                            &class_record_langs,
                            &own_bases,
                            &super_chains,
                            &kotlin_extensions,
                            &modix,
                            &file_mods,
                            &libix,
                            &phpix,
                            &cs_types,
                            &scala_wild,
                            &qn_collisions,
                            &multi_file_qns,
                            &file_pkgs,
                            &php_pkgs,
                            &overloads,
                            &unique_owners,
                            &mut refused_module,
                            &mut module_certain,
                            &mut capped,
                            &mut no_ctor,
                            &mut fanout_rec,
                            components,
                            &mut by_name,
                            &mut instance_guess,
                        )
                    })
                    .and_then(|cids| {
                        if super_recv {
                            without_own_class(
                                graph,
                                &lang,
                                &r.name,
                                caller_qn,
                                &by_owner_method,
                                cids,
                            )
                        } else {
                            Some(cids)
                        }
                    });
                // A TypeScript namespace member, settled by scope
                // (`ts_namespaces::settle`): the definitions it names, or
                // none, whatever the lookup by name above found.
                let resolved = match facts.ns_calls.get(&ri) {
                    // A parameter, a local or a nested declaration hides
                    // the name: it leads to no namespace's member.
                    None if facts.ns_hidden.contains_key(&ri) => resolved
                        .map(|mut cids| {
                            cids.retain(|c| !modix.ts_namespace_member(*c));
                            cids
                        })
                        .filter(|cids| !cids.is_empty()),
                    None => resolved,
                    Some(ns) => {
                        let cids = modix.definitions_at(&ns.qn, &ns.defs);
                        (external, refused_module, fanout_rec) = (None, None, None);
                        (no_ctor, by_name, instance_guess) = (false, false, false);
                        capped = 0;
                        module_certain = cids.len() == 1;
                        if cids.is_empty() {
                            let path = ns.qn.rsplit_once('.').map_or("", |(p, _)| p);
                            refused_module = Some(path.to_string());
                            None
                        } else if cids.len() > 1
                            && cids.len() > fanout_cap
                            // The methods of one Julia function: the callee
                            // is known, as in `one_method`.
                            && (lang != "julia" || fanout_cap == 0)
                        {
                            capped = cids.len() as u32;
                            None
                        } else {
                            Some(cids)
                        }
                    }
                };
                // Rust: `use ext::f;` of a declared crate the tree does not
                // hold names that crate's `f`, whatever `f` the tree has.
                let resolved = resolved.filter(|_| {
                    let outside = lang == "rust"
                        && by_name
                        && r.receiver_hint.is_empty()
                        && !r.dot_call
                        && rust_imports_only_outside(
                            &r.name,
                            &direct_imports,
                            &rust_path_heads,
                            facts.manifest_deps.as_ref(),
                        );
                    if outside {
                        external =
                            direct_imports.get(&r.name).and_then(|p| p.first()).cloned();
                    }
                    !outside
                });
                // C++: the scopes around the caller decide which of the
                // names the include closure brings is meant.
                let mut adl_open = false;
                let resolved =
                    if !hiding.is_empty() {
                        out.retracted.extend(enclosing.iter().flat_map(|src| {
                            hidden.iter().map(|d| (*src, *d, r.site_byte))
                        }));
                        Some(hiding)
                    } else if lang != "cpp" {
                        resolved
                    } else if rooted {
                        let found = resolved.map(|cids| {
                            cpp_scope.rooted(&r.receiver_hint, &cpp_using, &cids)
                        });
                        if let Some([one]) = found.as_deref()
                            && cpp_scope.is_at(*one, &r.receiver_hint)
                        {
                            module_certain = import_binding_certain(
                                graph,
                                *one,
                                facts.file,
                                &qn_collisions,
                                &by_simple,
                                &file_mods,
                            );
                        }
                        found.filter(|cids| !cids.is_empty())
                    } else if let (Some(cids), Some(src)) = (&resolved, enclosing)
                        && r.receiver_hint == "this"
                        && let Some(members) = cpp_scope.of_this(src, cids)
                    {
                        module_certain = members.len() == 1
                            && import_binding_certain(
                                graph,
                                members[0],
                                facts.file,
                                &qn_collisions,
                                &by_simple,
                                &file_mods,
                            );
                        Some(members)
                    } else if let (Some(cids), Some(src)) = (&resolved, enclosing)
                        && !by_name
                        && is_bare_call(r)
                        && let Some(mut found) = cpp_scope.lookup(
                            &crate::cpp_scope::NameCall {
                                caller: src,
                                site: r.site_byte,
                                arity: r.arity,
                                using: &cpp_using,
                            },
                            cids,
                        )
                    {
                        if found.in_class {
                            let overrides = cpp_scope.unseen_overrides(cids, &found.cids);
                            found.cids.extend(overrides);
                        }
                        adl_open = found.doubt;
                        (!found.cids.is_empty()).then_some(found.cids)
                    } else {
                        resolved
                    };
                // Go: a receiver whose declared type is a dependency's.
                let resolved = match facts.dep_receivers.get(&ri) {
                    None => resolved,
                    Some(module) => {
                        external = Some(module.clone());
                        (refused_module, fanout_rec, capped) = (None, None, 0);
                        None
                    }
                };
                // QL: a type, a module or a predicate is only in scope
                // through the caller's imports. Every language's library
                // declares an `Expr` with a `getType`; the one the caller
                // can see is the call's, and the cap applies to what is
                // left (a receiver typed by name used to bind them all).
                let resolved = if lang == "ql" {
                    resolved.and_then(|cids| {
                        let visible: Vec<CallableId> =
                            cids.iter()
                                .copied()
                                .filter(|c| {
                                    graph.callables.get(c).is_some_and(|n| {
                                        ql_scope.sees(facts.file, n.file)
                                    })
                                })
                                .collect();
                        let cids = if visible.is_empty() {
                            // Nothing found is in scope: a same-named copy
                            // of it that is (an import alias names a file
                            // whose qualified names another language's
                            // library repeats), else nothing.
                            let mut copies: Vec<CallableId> = Vec::new();
                            for c in &cids {
                                let Some(n) = graph.callables.get(c) else {
                                    continue;
                                };
                                for o in by_simple
                                    .get(&(lang.clone(), n.simple_name.clone()))
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[])
                                {
                                    if graph.callables.get(o).is_some_and(|m| {
                                        m.qualified_name == n.qualified_name
                                            && ql_scope.sees(facts.file, m.file)
                                    }) && !copies.contains(o)
                                    {
                                        copies.push(*o);
                                    }
                                }
                            }
                            module_certain = module_certain && copies.len() == 1;
                            copies
                        } else if visible.len() < cids.len() {
                            module_certain = module_certain && visible.len() == 1;
                            visible
                        } else {
                            cids
                        };
                        if cids.is_empty() {
                            return None;
                        }
                        if cids.len() > fanout_cap
                            && !one_method(graph, &cids, fanout_cap)
                        {
                            capped = cids.len() as u32;
                            module_certain = false;
                            None
                        } else {
                            Some(cids)
                        }
                    })
                } else {
                    resolved
                };
                // An import that does not bring the name: a Haskell module
                // imported only `qualified`, or with a list leaving the name
                // out (`hiding (f)`, `(g)`); a Fortran `use … only:` or
                // rename; a Perl module whose `@EXPORT`/import list does not
                // name it; a PowerShell module that does not export it.
                // Julia: a bare name of another module is in scope only
                // through `using` (see `intra_file::julia_module_sees`).
                let resolved = if lang == "julia"
                    && r.receiver_hint.is_empty()
                    && !facts.ns_calls.contains_key(&ri)
                    && let Some(caller) = caller_qn
                {
                    resolved.and_then(|cids| {
                        let kept: Vec<CallableId> = cids
                            .into_iter()
                            .filter(|c| {
                                graph.callables.get(c).is_none_or(|n| {
                                    crate::intra_file::julia_module_sees(
                                        facts,
                                        caller,
                                        &n.qualified_name,
                                        r.site_byte,
                                    )
                                })
                            })
                            .collect();
                        if kept.is_empty() {
                            module_certain = false;
                            None
                        } else {
                            Some(kept)
                        }
                    })
                } else {
                    resolved
                };
                // Lean: a declaration of another file is in scope only
                // through the `import` chain (`B.foo` with no `import B`
                // is no call of `B.foo`).
                let resolved = match &lean_reach {
                    Some(reach) => resolved.and_then(|cids| {
                        let (kept, hidden): (Vec<CallableId>, Vec<CallableId>) =
                            cids.into_iter().partition(|c| {
                                graph
                                    .callables
                                    .get(c)
                                    .is_none_or(|n| reach.contains(&n.file))
                            });
                        if kept.is_empty() {
                            refused_module = hidden.first().and_then(|c| {
                                graph
                                    .callables
                                    .get(c)
                                    .and_then(|n| lean_imports.module_of(n.file))
                            });
                            module_certain = false;
                            None
                        } else {
                            Some(kept)
                        }
                    }),
                    None => resolved,
                };
                // Scala: a bare call never reaches a member of the
                // calling class's companion object (or, from the object,
                // the class's), whatever path found it by owner name.
                let resolved = if lang == "scala" && r.receiver_hint.is_empty() {
                    resolved.and_then(|cids| {
                        let kept: Vec<CallableId> = cids
                            .into_iter()
                            .filter(|c| {
                                graph.callables.get(c).is_none_or(|n| {
                                    crate::intra_file::scala_companion_synthesized(
                                        &n.simple_name,
                                        &n.attributes,
                                    ) || !libix.scala_companion_apart(
                                        facts.file,
                                        r.site_byte,
                                        n.file,
                                        n.start_byte,
                                    )
                                })
                            })
                            .collect();
                        if kept.is_empty() {
                            module_certain = false;
                            None
                        } else {
                            Some(kept)
                        }
                    })
                } else {
                    resolved
                };
                // Nix: `import ./helpers.nix` is that file and `import
                // ./helpers` the directory's `default.nix`; a call through
                // the binding is never the same-named attribute of the
                // other, which matches the module name as well.
                let resolved = if lang == "nix" && !r.receiver_hint.is_empty() {
                    resolved.map(|cids| nix_import_targets_only(graph, facts, cids))
                } else {
                    resolved
                };
                let resolved = if r.receiver_hint.is_empty()
                    && matches!(
                        lang.as_str(),
                        "haskell" | "fortran" | "perl" | "powershell"
                    ) {
                    resolved.and_then(|cids| {
                        let mut hidden_from: Option<String> = None;
                        let kept: Vec<CallableId> = cids
                            .into_iter()
                            .filter(|c| {
                                let Some(n) = graph.callables.get(c) else {
                                    return true;
                                };
                                match export_lists.hidden_from(facts, r, n) {
                                    Some(m) => {
                                        hidden_from.get_or_insert(m);
                                        false
                                    }
                                    None => true,
                                }
                            })
                            .collect();
                        if kept.is_empty() {
                            refused_module = hidden_from;
                            module_certain = false;
                            None
                        } else {
                            Some(kept)
                        }
                    })
                } else {
                    resolved
                };
                // A typed C++ receiver whose lookup found nothing falls back
                // to the receiver as written — exactly what 0.8.5 resolved
                // it with — and anything that finds is a guess, so medium.
                let mut untyped_fallback = false;
                let resolved = match resolved {
                    // Zig (WS14b): a receiver typed as something the
                    // container lookup could not follow (a generic's
                    // `const T = Fn(…)` alias) is read as written; a type
                    // that was followed and refused, or led out of the
                    // tree, stands.
                    None if lang == "cpp"
                        || (lang == "zig"
                            && refused_module.is_none()
                            && external.is_none())
                        // JS/TS (WS23): a local constructed from a
                        // constructor function (`var A = function () {}`,
                        // its methods assigned to `A.prototype`) has a type
                        // no class declares members of; it is read as
                        // written. A type the tree does not define at all
                        // (a builtin `FileReader`) stands.
                        || (matches!(lang.as_str(), "javascript" | "typescript")
                            && refused_module.is_none()
                            && external.is_none()
                            && by_simple
                                .get(&(lang.clone(), r.receiver_hint.clone()))
                                .is_some_and(|c| !c.is_empty()))
                        // Go (WS23): a declared receiver type that declares
                        // no such method may promote it from an embedded
                        // type the base chain does not reach (another
                        // package's, or outside the tree).
                        || (lang == "go"
                            && refused_module.is_none()
                            && external.is_none())
                        // Ruby: a class of the tree may answer a method no
                        // `def` in it shows (`method_missing`, a mixin at
                        // run time). An object of a class the tree does not
                        // declare, or whose base it does not (`User <
                        // ActiveRecord::Base`), has that library's.
                        || (lang == "ruby"
                            && ruby_chain_in_tree(
                                &r.receiver_hint,
                                &ruby_classes,
                                &bases_by_owner,
                            )) =>
                    {
                        facts
                            .untyped_receivers
                            .iter()
                            .find(|(b, n, _)| *b == r.site_byte && *n == r.name)
                            .and_then(|(_, _, orig)| {
                                let mut r2 = r.clone();
                                r2.receiver_hint = orig.clone();
                                r2.typed_receiver = false;
                                let (mut c2, mut n2) = (0u32, false);
                                let mut e2: Option<String> = None;
                                let (mut m2, mut mc2) = (None, false);
                                try_resolve_ref(
                                    graph,
                                    facts.file,
                                    &lang,
                                    &r2,
                                    &heads,
                                    &vocab,
                                    &mut e2,
                                    &direct_imports,
                                    &module_aliases,
                                    &unqualified_prefixes,
                                    file_has_scoped,
                                    &scoped_simple,
                                    &module_files,
                                    &by_qn,
                                    &by_simple,
                                    &by_owner_method,
                                    &by_full_owner_method,
                                    &std_owner_trait_impls,
                                    &reexports,
                                    &bases_by_owner,
                                    &base_paths_by_owner,
                                    &ql_scope,
                                    &derived_by_base,
                                    &zig_packages,
                                    &known_owners,
                                    &stub_ids,
                                    &signatures,
                                    &var_types,
                                    caller_qn,
                                    enclosing,
                                    fanout_cap,
                                    &rust_path_heads,
                                    &workspace_owner_names,
                                    &class_record_langs,
                                    &own_bases,
                                    &super_chains,
                                    &kotlin_extensions,
                                    &modix,
                                    &file_mods,
                                    &libix,
                                    &phpix,
                                    &cs_types,
                                    &scala_wild,
                                    &qn_collisions,
                                    &multi_file_qns,
                                    &file_pkgs,
                                    &php_pkgs,
                                    &overloads,
                                    &unique_owners,
                                    &mut m2,
                                    &mut mc2,
                                    &mut c2,
                                    &mut n2,
                                    &mut None,
                                    components,
                                    &mut false,
                                    &mut false,
                                )
                            })
                            .inspect(|_| {
                                untyped_fallback = true;
                                external = None;
                            })
                    }
                    other => other,
                };
                // A non-recursive binding is not the callee of a call in
                // its own body (OCaml `let f x = f …`, WS14b).
                let resolved = match (resolved, r.not_def) {
                    (Some(cids), Some(b)) => {
                        let kept: Vec<CallableId> = cids
                            .into_iter()
                            .filter(|c| {
                                graph.callables.get(c).is_none_or(|n| {
                                    !(n.file == facts.file && n.start_byte == b)
                                })
                            })
                            .collect();
                        (!kept.is_empty()).then_some(kept)
                    }
                    (other, _) => other,
                };
                // QL: a member call (`x.p()`, `this.p()`, `x.(T).p()`)
                // calls a member predicate; a classless predicate is reached
                // bare or through a module path (`M::p()`) only.
                let resolved =
                    if lang == "ql" && !r.receiver_hint.is_empty() && !r.path_receiver {
                        resolved
                            .map(|cids| {
                                cids.into_iter()
                                    .filter(|c| {
                                        graph.callables.get(c).is_none_or(|n| {
                                            n.kind != CallableKind::Function
                                        })
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .filter(|cids| !cids.is_empty())
                    } else {
                        resolved
                    };
                let resolved = resolved.or_else(|| {
                    (lang == "php"
                        && external.is_none()
                        && refused_module.is_none()
                        && !php_typed_fields.contains(r.receiver_hint.as_str()))
                    .then(|| php_lone_method(graph, r, caller_qn, &by_simple, &stub_ids))
                    .flatten()
                    .map(|c| vec![c])
                });
                // An overload set (or any several candidates) the call's
                // argument count can tell apart.
                // Several lookups keep one callable per qualified name
                // (`by_qn`, the scoped index), which in an overloading
                // language is an arbitrary member of an overload set. With
                // the argument count known, the whole set is read and the
                // count picks among it.
                let lookup_len = resolved.as_ref().map_or(0, Vec::len);
                let resolved = resolved.map(|cids| {
                    // Swift and Groovy (WS23), and C#, Kotlin and
                    // TypeScript (WS28), read the whole set even when the
                    // count is unknown (named arguments, a spread): every
                    // overload is a candidate then, never the one the
                    // index happened to keep.
                    let cids = if (r.arity.is_some()
                        || matches!(
                            lang.as_str(),
                            "swift"
                                | "groovy"
                                | "csharp"
                                | "kotlin"
                                | "typescript"
                                | "solidity"
                        ))
                        && crate::type_hints::OVERLOAD_ARITY_LANGS
                            .contains(&lang.as_str())
                    {
                        let mut all: Vec<CallableId> = Vec::new();
                        for c in &cids {
                            let set = graph.callables.get(c).and_then(|n| {
                                overloads.get(&(n.file, n.qualified_name.as_str()))
                            });
                            for x in set
                                .map(|v| v.as_slice())
                                .unwrap_or(std::slice::from_ref(c))
                            {
                                if !all.contains(x)
                                    && (x == c
                                        || kotlin_extensions
                                            .takes_alike(graph, enclosing, r, *c, *x))
                                {
                                    all.push(*x);
                                }
                            }
                        }
                        all
                    } else {
                        cids
                    };
                    let cids = narrow_by_arity(graph, &lang, r.arity, cids, &signatures);
                    narrow_by_labels(graph, &lang, &r.arg_labels, cids)
                });
                // The labels leaving only the caller itself, behind another
                // receiver: no edge is drawn for it, so say the site is
                // unresolved.
                let resolved = resolved.filter(|cids| {
                    let only_itself = lookup_len > 1
                        && lang == "kotlin"
                        && !r.arg_labels.is_empty()
                        && !matches!(r.receiver_hint.as_str(), "" | "this")
                        && enclosing.is_some_and(|e| cids.as_slice() == [e]);
                    if only_itself {
                        capped = 0;
                        out.unresolved.push(AuditUnresolvedCall::new(
                            enclosing,
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            r.receiver_hint.clone(),
                            UnresolvedReason::CandidatesInOtherFiles {
                                candidates: lookup_len as u32,
                            },
                        ));
                    }
                    !only_itself
                });
                // A function nested in another function is visible by name
                // only inside it, never from another file (WS33). A call
                // through a receiver may still reach one — a factory's
                // returned object, a class declared in a function — so
                // only a bare call drops it. Dropped after the fan-out cap
                // was applied, so a set the cap refused stays refused
                // rather than binding its other members.
                // A binding under another name came through an alias the
                // caller holds (`local sort = require("topo")`, a module
                // returning its `local function topo_sort`), not by name,
                // so it stays.
                let bare = r.receiver_hint.is_empty() && !r.dot_call;
                let resolved = if bare {
                    resolved
                        .map(|cids| {
                            cids.into_iter()
                                .filter(|c| {
                                    !nested_fns.contains(c)
                                        || graph
                                            .callables
                                            .get(c)
                                            .is_some_and(|n| n.simple_name != r.name)
                                })
                                .collect::<Vec<_>>()
                        })
                        .filter(|cids| !cids.is_empty())
                } else {
                    resolved
                };
                // Reading the whole overload set is a guess among its
                // members, bounded by the cap like any other: a set the
                // count cannot cut below it is refused, recorded with its
                // size (intra-file binds an overload set the same way).
                let resolved = match resolved {
                    Some(cids)
                        if cids.len() > fanout_cap
                            && cids.len() > lookup_len
                            && !one_method(graph, &cids, fanout_cap) =>
                    {
                        capped = cids.len() as u32;
                        None
                    }
                    other => other,
                };
                // Solidity: importing a file brings its contracts, libraries
                // and free functions into scope, not a library's functions —
                // those are called as `L.f(x)` or through `using L for T`.
                // A bare call reaches one only from inside that library.
                let resolved = if lang == "solidity" && r.receiver_hint.is_empty() {
                    let own = caller_qn.and_then(owner_from_qn);
                    resolved
                        .map(|cids| {
                            cids.into_iter()
                                .filter(|c| {
                                    graph.callables.get(c).is_none_or(|n| {
                                        !n.attributes.iter().any(|a| {
                                            a == cgg_lang::plugins::solidity::LIBRARY_MEMBER
                                        }) || owner_from_qn(&n.qualified_name) == own
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .filter(|v| !v.is_empty())
                } else {
                    resolved
                };
                // `--guess-unique-names`: a Rust site nothing placed, whose
                // name exactly one callable in the tree carries. Opt-in and
                // `low`, because a unique name is evidence, not proof.
                let mut guessed = false;
                let resolved = match resolved {
                    None if guess_unique_names
                        && lang == "rust"
                        && capped == 0
                        && !super_recv
                        && !no_ctor =>
                    {
                        unique_name_guess(
                            graph,
                            r,
                            facts.file,
                            caller_qn,
                            &by_simple,
                            &rust_path_heads,
                            &workspace_owner_names,
                            &direct_imports,
                            &module_aliases,
                        )
                        .map(|cid| vec![cid])
                        .inspect(|_| guessed = true)
                    }
                    other => other,
                };
                // Rust: a candidate in a crate outside the caller's
                // dependency closure is no call target (`crate_scope`).
                // A path the source writes (`module_certain`) stands; what
                // the narrowing leaves is never more certain than the set
                // it came from, so it stays `medium`.
                // A dropped impl of a trait method still runs here when
                // generic code of this crate dispatches to it (an impl in a
                // crate downstream of the trait's): the trait's own
                // declaration of the method, where this crate reaches it,
                // stands in for it, so `--dynamic-dispatch` (and the
                // dead-code pass, which forces it) fans out from there.
                let mut crate_narrowed = false;
                // Rust: a function of another inline module of this file is
                // out of a bare name's reach unless a `use` brings it.
                let resolved = match (resolved, &rust_inline) {
                    (Some(cids), Some(m)) if by_name && r.receiver_hint.is_empty() => {
                        let kept: Vec<CallableId> = cids
                            .iter()
                            .copied()
                            .filter(|c| {
                                graph.callables.get(c).is_none_or(|n| {
                                    n.file != facts.file
                                        || !m.declares(&n.qualified_name)
                                        || !crate::rust_modules::scoped_by_module(
                                            &n.attributes,
                                        )
                                        || m.in_scope(
                                            &[(n.start_byte, n.qualified_name.as_str())],
                                            |d| d,
                                            &r.name,
                                            r.site_byte,
                                        )
                                        .is_some()
                                })
                            })
                            .collect();
                        crate_narrowed = kept.len() < cids.len();
                        (!kept.is_empty()).then_some(kept)
                    }
                    (resolved, _) => resolved,
                };
                let resolved = match resolved {
                    Some(cids) if lang == "rust" && !module_certain => {
                        let mut kept: Vec<CallableId> = Vec::with_capacity(cids.len());
                        let mut stand_ins: Vec<CallableId> = Vec::new();
                        for &c in &cids {
                            let Some(n) = graph.callables.get(&c) else {
                                kept.push(c);
                                continue;
                            };
                            if rust_crates.reaches(facts.file, n.file) {
                                kept.push(c);
                                continue;
                            }
                            crate_narrowed = true;
                            if let Some(t) = n.trait_impl_target.as_deref() {
                                for &d in rust_trait_decls
                                    .get(crate::dispatch::type_stem(t), &n.simple_name)
                                {
                                    if !stand_ins.contains(&d)
                                        && graph.callables.get(&d).is_some_and(|dn| {
                                            rust_crates.reaches(facts.file, dn.file)
                                        })
                                    {
                                        stand_ins.push(d);
                                    }
                                }
                            }
                        }
                        for d in stand_ins {
                            if !kept.contains(&d) {
                                kept.push(d);
                            }
                        }
                        (!kept.is_empty()).then_some(kept)
                    }
                    other => other,
                };
                // An unambiguous binding is not a guess. A bare name
                // bound by `from x import y` in this very file, or a
                // module alias resolving to exactly one callable, is as
                // certain as same-file resolution — and while it scored
                // `medium`, a same-file method with a colliding name
                // could outrank the correct target at `high`. Anything
                // with more than one candidate stays `medium`: that is
                // fan-out, and fan-out is a hypothesis.
                // C++: a bare call reaches a class's member only from inside
                // the class or a class derived from it; a member another
                // class's header declares is in the include closure, not in
                // the call's scope. Judged only for a caller that is itself
                // a class member: a free function calls no member bare, so
                // one that does was made by a macro (a test fixture's case)
                // whose class is not written.
                let member_out_of_scope = lang == "cpp"
                    && r.receiver_hint.is_empty()
                    && !r.dot_call
                    && enclosing.is_some_and(|id| class_members.contains(&id))
                    && resolved.as_ref().is_some_and(|cids| {
                        cids.len() == 1
                            && class_members.contains(&cids[0])
                            && graph.callables.get(&cids[0]).is_some_and(|n| {
                                // A construction names its class anywhere,
                                // a constructor read as a method behind a
                                // macro (`API Span(T* p)`) included.
                                n.kind == CallableKind::Method
                                    && owner_from_qn(&n.qualified_name).is_none_or(|o| {
                                        let o = o.split('<').next().unwrap_or(o);
                                        o.rsplit("::").next().unwrap_or(o).trim()
                                            != n.simple_name
                                    })
                                    && !c_member_in_scope(
                                        &lang,
                                        caller_qn,
                                        &n.qualified_name,
                                        &bases_by_owner,
                                        cpp_tables.aliases(),
                                    )
                            })
                    });
                let settled_doubt = facts.ns_calls.get(&ri).is_some_and(|c| c.doubtful);
                let confidence = match &resolved {
                    _ if guessed => Confidence::Low,
                    _ if untyped_fallback || crate_narrowed || settled_doubt => {
                        Confidence::Medium
                    }
                    // A definition found by name alone (step 1d), with
                    // nothing anchoring it: in the C family no declaration
                    // in the include closure; in Lua, a function of a
                    // `require`d module's file named like the local the
                    // module is bound to; in Python, when the name is
                    // one the file imports, the import named something
                    // the lookup did not find (`from pkg import config`
                    // with no `config` in `pkg`), so it vouches for
                    // nothing found under the name elsewhere (Kotlin
                    // alike). In Rust, `use ext::helper` with `ext` no
                    // crate of the tree vouches for no in-tree `helper`;
                    // a path through the tree's own crates keeps its
                    // reading (re-exports and globs reach the callee by
                    // another path than its definition's).
                    _ if by_name
                        && (cgg_core::same_family(lang.as_str(), "c")
                            || lang == "lua"
                            || lang == "rust"
                                && rust_imports_only_outside(
                                    &r.name,
                                    &direct_imports,
                                    &rust_path_heads,
                                    facts.manifest_deps.as_ref(),
                                )
                            || (matches!(lang.as_str(), "python" | "kotlin")
                                || IMPORT_NAMED_BY_NAME_LANGS
                                    .contains(&lang.as_str())
                                    && direct_imports.contains_key(&r.name))
                                && !resolved.as_ref().is_some_and(|cids| {
                                    cids.len() == 1
                                        && graph.callables.get(&cids[0]).is_some_and(
                                            |n| {
                                                import_vouches(
                                                    graph,
                                                    n,
                                                    direct_imports.get(&r.name),
                                                    &r.name,
                                                    caller_qn,
                                                    &rust_path_heads,
                                                    &facts.file,
                                                )
                                            },
                                        )
                                })) =>
                    {
                        Confidence::Medium
                    }
                    _ if member_out_of_scope || adl_open => Confidence::Medium,
                    // Looked up by its exact name in the one module the
                    // call is written through, or bound by structure alone
                    // (`CertainCtx`) — through a receiver whose type is
                    // known, not guessed (`RefRecord::weak_receiver_type`).
                    Some(cids)
                        if cids.len() == 1 && module_certain && !r.weak_receiver_type =>
                    {
                        Confidence::High
                    }
                    // A bare name the file imports or includes, bound to the
                    // one callable that carries it — or, when copies share
                    // its name (WS19: a sourced or loaded file's function
                    // beside a decoy elsewhere), to the copy in the file or
                    // the files its includes name, never to an arbitrary
                    // one. A call through a module alias, not through a
                    // guessed receiver type.
                    Some(cids)
                        if cids.len() == 1
                            && !r.weak_receiver_type
                            && (r.receiver_hint.is_empty()
                                && direct_imports.contains_key(&r.name)
                                && import_binding_certain(
                                    graph,
                                    cids[0],
                                    facts.file,
                                    &qn_collisions,
                                    &by_simple,
                                    &file_mods,
                                )
                                // JS/TS: a call the module lookup (step
                                // 0c) did not bind reaches here by name;
                                // the import must name the callee's file.
                                && (!matches!(lang.as_str(), "javascript" | "typescript")
                                    || graph.callables.get(&cids[0]).is_some_and(|n| {
                                        import_vouches(
                                            graph,
                                            n,
                                            direct_imports.get(&r.name),
                                            &r.name,
                                            caller_qn,
                                            &rust_path_heads,
                                            &facts.file,
                                        )
                                    }))
                                || !r.receiver_hint.is_empty()
                                    // A local of the name is not the
                                    // module, and a name no import binds
                                    // is no evidence of it.
                                    && !locals.shadows_receiver_head(r)
                                    && !implicit_aliases.contains(r.receiver_hint.as_str())
                                    && module_aliases
                                        .get(r.receiver_hint.as_str())
                                        .is_some_and(|target| {
                                            graph.callables.get(&cids[0]).is_some_and(
                                                |n| {
                                                    !file_mods
                                                        .uncertain_includes
                                                        .contains(&n.file)
                                                        && alias_owns_callee(
                                                            lang.as_str(),
                                                            target,
                                                            &n.qualified_name,
                                                        )
                                                },
                                            )
                                        })) =>
                    {
                        Confidence::High
                    }
                    // The same evidence for a Kotlin extension the file
                    // imports by name: `"…".toHttpUrl()` after `import
                    // okhttp3.HttpUrl.Companion.toHttpUrl`.
                    Some(cids)
                        if cids.len() == 1
                            && lang == "kotlin"
                            && !r.receiver_hint.is_empty()
                            && kotlin_extensions.ids.contains(&cids[0])
                            && graph.callables.get(&cids[0]).is_some_and(|c| {
                                direct_imports.get(&r.name).is_some_and(|qns| {
                                    qns.iter().any(|q| {
                                        kotlin_import_path(q) == c.qualified_name
                                    })
                                })
                            }) =>
                    {
                        Confidence::High
                    }
                    _ => Confidence::Medium,
                };
                if macro_body {
                    // A replacement list is not evidence for project-wide
                    // name guessing or for a second macro expansion.
                    if let (Some(src), Some([dst])) = (enclosing, resolved.as_deref())
                        && confidence == Confidence::High
                        && graph
                            .callables
                            .get(dst)
                            .is_some_and(|c| !c.attributes.iter().any(|a| a == "macro"))
                        && !existing_edges.contains(&(src, *dst, r.site_byte))
                    {
                        out.edges.push(CallEdge {
                            src,
                            dst: *dst,
                            site_line: r.site_line,
                            site_byte: r.site_byte,
                            confidence: Confidence::Medium,
                            via: Via::Direct,
                            resolver: ResolverId::new("c-macro-body"),
                            weight: 1,
                            uncertain: Some(Uncertainty::Preprocessor),
                        });
                    }
                    continue;
                }
                // Why it is not `high`, in the order the match above weighs
                // the evidence.
                let uncertain = match &resolved {
                    _ if confidence == Confidence::High => None,
                    _ if guessed => Some(Uncertainty::NameOnly),
                    _ if untyped_fallback || instance_guess => {
                        Some(Uncertainty::GuessedType)
                    }
                    Some(cids)
                        if cids.len() == 1
                            && by_name
                            && (cgg_core::same_family(&lang, "c")
                                || lang == "python"
                                || lang == "lua"
                                || IMPORT_NAMED_BY_NAME_LANGS
                                    .contains(&lang.as_str())
                                    && direct_imports.contains_key(&r.name)) =>
                    {
                        Some(Uncertainty::NameOnly)
                    }
                    _ if member_out_of_scope => Some(Uncertainty::OutOfScope),
                    _ if adl_open => Some(Uncertainty::Candidates),
                    // A declaration's body and the macro of its name in the
                    // other branch of the chain holding it.
                    Some(cids)
                        if cids.len() > 1
                            && cgg_core::same_family(&lang, "c")
                            && c_preproc_alternatives(graph, cids, &file_mods) =>
                    {
                        Some(Uncertainty::Preprocessor)
                    }
                    Some(cids)
                        if cids.len() > 1
                            && cids.first().is_some_and(|first| {
                                graph.callables.get(first).is_some_and(|f| {
                                    cids.iter().all(|c| {
                                        graph.callables.get(c).is_some_and(|n| {
                                            n.qualified_name == f.qualified_name
                                                && n.file == f.file
                                        })
                                    })
                                })
                            }) =>
                    {
                        Some(Uncertainty::Overloads)
                    }
                    Some(cids) if cids.len() > 1 => Some(Uncertainty::Candidates),
                    _ if r.weak_receiver_type => Some(Uncertainty::GuessedType),
                    Some(cids)
                        if graph.callables.get(&cids[0]).is_some_and(|n| {
                            file_mods.uncertain_includes.contains(&n.file)
                        }) =>
                    {
                        Some(Uncertainty::SharedInclude)
                    }
                    // C family: the include closure declares the name and
                    // the body was picked among copies in other files (the
                    // one its declaration was merged into, or the one beside
                    // the caller).
                    Some(cids)
                        if cgg_core::same_family(&lang, "c")
                            && r.receiver_hint.is_empty()
                            && direct_imports.contains_key(&r.name)
                            && graph.callables.get(&cids[0]).is_some_and(|n| {
                                c_body_elsewhere(graph, n, &by_simple)
                            }) =>
                    {
                        Some(Uncertainty::Candidates)
                    }
                    _ => Some(Uncertainty::NameOnly),
                };
                // Ruby records bases and receiver types by their last
                // segment (`Lib::Base` is a `Base`, `A::Maker` a
                // `Maker`), so a `Foo.new` or `super` that is not
                // structurally certain lands on a same-named class of
                // another namespace about as often as on the right one.
                // Refused, with the candidates counted, rather than guessed.
                // A construction written through a namespace path
                // (`A::Maker.new`) is that class's: a same-named
                // class of another namespace (`B::Maker`) is not,
                // however certain its lookup looked by the last segment.
                let ruby_ctor =
                    lang == "ruby" && r.typed_receiver && r.name == "initialize";
                let foreign_path = ruby_ctor
                    && r.receiver_hint.contains("::")
                    && resolved.as_ref().is_some_and(|cids| {
                        cids.iter().any(|c| {
                            graph.callables.get(c).is_some_and(|n| {
                                let owner =
                                    crate::names::split_last_segment(&n.qualified_name)
                                        .map_or("", |(o, _)| o);
                                owner != r.receiver_hint
                                    && !owner.ends_with(&format!("::{}", r.receiver_hint))
                            })
                        })
                    });
                let ruby_guess = lang == "ruby"
                    && (foreign_path
                        || matches!(confidence, Confidence::Medium)
                            && (super_recv || ruby_ctor));
                let ruby_guessed = if ruby_guess {
                    resolved.as_ref().map_or(0, |v| v.len() as u32)
                } else {
                    0
                };
                let resolved = if ruby_guessed > 0 { None } else { resolved };
                if ruby_guessed > 0 {
                    out.unresolved.push(AuditUnresolvedCall::new(
                        enclosing,
                        facts.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::CandidatesInOtherFiles {
                            candidates: ruby_guessed,
                        },
                    ));
                } else if let Some(cids) = resolved.as_ref().filter(|cids| {
                    in_ruby_spec && cids.len() > 1 && !one_method(graph, cids, fanout_cap)
                }) {
                    // An RSpec or Minitest block reads model attributes of
                    // no known type (`user.username`), whose names several
                    // classes define: no edge to each of them. The dead-code
                    // pass still credits them, as it does a call of a file's
                    // top level.
                    out.unresolved.push(AuditUnresolvedCall::new(
                        enclosing,
                        facts.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::FanoutCapExceeded {
                            candidates: cids.len() as u32,
                        },
                    ));
                    out.top_level.push(crate::factories::TopLevelBinding {
                        file: facts.file,
                        site_byte: r.site_byte,
                        site_line: r.site_line,
                        name: r.name.clone(),
                        targets: cids.clone(),
                        confidence,
                        bound: true,
                        exclusive: false,
                    });
                } else if let Some(cids) = resolved {
                    // A call outside every callable has no edge to carry
                    // its binding: reported apart, for handler factories
                    // and the dead-code pass's top-level roots.
                    if enclosing.is_none() {
                        out.top_level.push(crate::factories::TopLevelBinding {
                            file: facts.file,
                            site_byte: r.site_byte,
                            site_line: r.site_line,
                            name: r.name.clone(),
                            targets: cids.clone(),
                            confidence,
                            bound: true,
                            exclusive: false,
                        });
                    }
                    if let Some(cands) = fanout_rec.take()
                        && let Some(src) = enclosing
                    {
                        out.fanout_sets.push(FanoutSet {
                            src,
                            site_byte: r.site_byte,
                            name: r.name.clone(),
                            receiver: r.receiver_hint.clone(),
                            cands,
                        });
                    }
                    for cid in cids {
                        // A self-edge intra-file did not emit is a
                        // recursive call it could not see (`parent.m()`
                        // inside `m`, `parent` a subclass inheriting it):
                        // kept when certain, never a by-name guess, and
                        // never when the caller's own parameter list cannot
                        // take the call's arguments (`m(23)` inside `m()`
                        // calls an inherited overload). A Julia method is
                        // one of those a settled call of its function runs.
                        if let Some(src) = enclosing {
                            if src == cid
                                && !(lang == "julia" && facts.ns_calls.contains_key(&ri))
                                && (confidence != Confidence::High
                                    || r.arity.is_some_and(|n| {
                                        graph.callables.get(&cid).is_none_or(|node| {
                                            let sig = signatures
                                                .get(&cid)
                                                .copied()
                                                .unwrap_or(node.signature_hint.as_str());
                                            crate::type_hints::accepts_arity(sig, n)
                                                != Some(true)
                                        })
                                    }))
                            {
                                continue;
                            }
                            // Avoid duplicating intra-file-emitted edges.
                            if existing_edges.contains(&(src, cid, r.site_byte)) {
                                continue;
                            }
                            out.edges.push(CallEdge {
                                src,
                                dst: cid,
                                site_line: r.site_line,
                                site_byte: r.site_byte,
                                confidence,
                                via: Via::Direct,
                                resolver: if guessed {
                                    ResolverId::new("cross-file:name-unique")
                                } else {
                                    resolver_id.clone()
                                },
                                weight: 1,
                                uncertain,
                            });
                        }
                    }
                } else if let Some(module) = external {
                    // A call into a dependency that shares a name with
                    // workspace callables. Recorded with the import it was
                    // attributed to — the driver files it in the external
                    // bucket, replacing the intra-file record of the site,
                    // so it is neither silent nor counted twice. A name no
                    // workspace callable carries changed nothing and keeps
                    // the intra-file record as it was.
                    if by_simple
                        .get(&(lang.clone(), r.name.clone()))
                        .is_some_and(|c| !c.is_empty())
                    {
                        let mut u = AuditUnresolvedCall::new(
                            enclosing,
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            r.receiver_hint.clone(),
                            UnresolvedReason::ExternalModule { module },
                        );
                        u.name_screen_applied = Some("external".to_string());
                        out.unresolved.push(u);
                    }
                } else if let Some(module) = refused_module {
                    // Written through a workspace module that provides
                    // nothing the call names: refused rather than bound to
                    // a same-named callable elsewhere, and recorded. A name
                    // no workspace callable carries changed nothing.
                    if by_simple
                        .get(&(lang.clone(), r.name.clone()))
                        .is_some_and(|c| !c.is_empty())
                    {
                        out.unresolved.push(AuditUnresolvedCall::new(
                            enclosing,
                            facts.file,
                            r.site_line,
                            r.site_byte,
                            r.name.clone(),
                            r.receiver_hint.clone(),
                            UnresolvedReason::NotInImportedModule { module },
                        ));
                    }
                } else if capped > 0 {
                    // A drop is never silent. Without this the call site
                    // is indistinguishable from one that calls nothing —
                    // in the field report a method with 24 grep-visible
                    // call sites showed 2 inbound edges and no signal
                    // that 22 were dropped.
                    out.unresolved.push(AuditUnresolvedCall::new(
                        enclosing,
                        facts.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::FanoutCapExceeded { candidates: capped },
                    ));
                } else if super_recv
                    && lang == "cpp"
                    && !known_owners.contains(&(lang.clone(), r.name.clone()))
                {
                    // A C++ member initializer naming no type the tree
                    // declares: a data member's (`n_(0)`) or an outside
                    // base's — no call into the tree, and nothing to say.
                } else if super_recv {
                    // `super()` with every candidate excluded means the
                    // base is not in the analyzed tree. Saying so beats
                    // both a wrong edge and silence.
                    out.unresolved.push(AuditUnresolvedCall::new(
                        enclosing,
                        facts.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::SuperBaseOutOfGraph,
                    ));
                } else if no_ctor {
                    out.unresolved.push(AuditUnresolvedCall::new(
                        enclosing,
                        facts.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::ClassWithoutExplicitInit,
                    ));
                } else if let Some(elsewhere) =
                    by_simple.get(&(lang.clone(), r.name.clone()))
                    && !elsewhere.is_empty()
                    // A builtin container's method (`dict.get`) is the
                    // language's own: no in-tree candidate it could be.
                    && !cgg_core::stdlib::is_builtin_container_type(&lang, &r.receiver_hint)
                {
                    // The name *is* in the graph, just not reachable
                    // from here. `no-candidate-in-file` reads as "this
                    // name does not exist", which was being reported for
                    // names cgg had parsed and indexed — in one case
                    // with nine candidates.
                    out.unresolved.push(AuditUnresolvedCall::new(
                        enclosing,
                        facts.file,
                        r.site_line,
                        r.site_byte,
                        r.name.clone(),
                        r.receiver_hint.clone(),
                        UnresolvedReason::CandidatesInOtherFiles {
                            candidates: elsewhere.len() as u32,
                        },
                    ));
                }
            }

            let _ = &facts_by_id;
            out
        }
    };
    // A file whose imports include scoped ones (written inside a function
    // or block) is resolved once per set of scoped imports a call site
    // can see, each pass with only the module-level imports plus that
    // set: a function-local `from m import f` binds `f()` in its own
    // function, never in a sibling that imports another `f` or none.
    let per_file: Vec<CrossFileOutput> = facts
        .par_iter()
        .map(|facts| match scoped_import_views(facts) {
            None => resolve_file(facts, false),
            Some(mut views) => {
                let mut out = CrossFileOutput::default();
                // A declaration's construction reads no import: once.
                for v in views.iter_mut().skip(1) {
                    v.constructions.clear();
                }
                for view in &views {
                    let mut o = resolve_file(view, true);
                    out.edges.append(&mut o.edges);
                    out.unresolved.append(&mut o.unresolved);
                    out.fanout_sets.append(&mut o.fanout_sets);
                    out.top_level.append(&mut o.top_level);
                    out.retracted.append(&mut o.retracted);
                }
                out
            }
        })
        .collect();
    for mut o in per_file {
        out.edges.append(&mut o.edges);
        out.unresolved.append(&mut o.unresolved);
        out.fanout_sets.append(&mut o.fanout_sets);
        out.top_level.append(&mut o.top_level);
        out.retracted.append(&mut o.retracted);
    }
    // A hidden function goes only where the member that hides it came in.
    if !out.retracted.is_empty() {
        let replaced: std::collections::HashSet<(CallableId, u32)> =
            out.edges.iter().map(|e| (e.src, e.site_byte)).collect();
        out.retracted
            .retain(|(src, _, site)| replaced.contains(&(*src, *site)));
    }

    // Kotlin's operators and infix calls, by the receiver's type.
    crate::kotlin_operators::link(
        graph,
        facts,
        &kotlin_extensions,
        &by_simple,
        &signatures,
        &mut out.edges,
    );

    // The facade/delegatee narrowing (`RECEIVER_METHOD_LANGS`), over the merged
    // output. When one candidate's body calls another candidate, the
    // call written against the receiver goes to the facade — the
    // delegatee is reached THROUGH it, and its edge for this site comes
    // off. Sibling candidates stay: an untyped receiver may hold any of
    // them. The narrowing runs here, after every file's edges exist,
    // because the delegating edge itself may be minted in this pass.
    if !out.fanout_sets.is_empty() {
        // Only a structurally certain edge is evidence that one candidate
        // delegates to another: a guessed (by-name) edge between two
        // candidates is exactly the ambiguity this pass is resolving, and
        // reading it as delegation dropped the right target (a DataFrame
        // method kept, its RDD twin dropped, or the reverse).
        let mut targets: HashMap<CallableId, std::collections::HashSet<CallableId>> =
            HashMap::new();
        for e in graph.edges.iter().chain(out.edges.iter()) {
            if e.confidence == Confidence::High {
                targets.entry(e.src).or_default().insert(e.dst);
            }
        }
        let holds = MemberFieldTypes::build(facts);
        let mut drop: std::collections::HashSet<(CallableId, CallableId, u32)> =
            std::collections::HashSet::new();
        // What each site actually emitted: later filters may have
        // narrowed the recorded set, and a candidate the site never bound
        // is no facade for it — dropping the one emitted target in favour
        // of an unemitted one left the site with no edge at all.
        let mut emitted: HashMap<
            (CallableId, u32),
            std::collections::HashSet<CallableId>,
        > = HashMap::new();
        for e in &out.edges {
            emitted
                .entry((e.src, e.site_byte))
                .or_default()
                .insert(e.dst);
        }
        let derived_by_base = derived_index_for(&bases_by_owner, |lang| {
            RECEIVER_METHOD_LANGS.contains(&lang)
        });
        let keep = DelegateeKeep {
            graph,
            holds: &holds,
            bases_by_owner: &bases_by_owner,
            derived_by_base: &derived_by_base,
            by_owner_method: &by_owner_method,
        };
        for fs in &out.fanout_sets {
            let (src, site, recorded) = (&fs.src, &fs.site_byte, &fs.cands);
            let Some(bound) = emitted.get(&(*src, *site)) else {
                continue;
            };
            let cands: Vec<CallableId> = recorded
                .iter()
                .copied()
                .filter(|c| bound.contains(c))
                .collect();
            let cands = &cands;
            let dropped: Vec<CallableId> = cands
                .iter()
                .copied()
                .filter(|b| {
                    cands.iter().any(|a| {
                        // The calling function is never the facade: a
                        // wrapper `Worker.stop()` calling `thread.stop()`
                        // is delegation, and `thread.stop` is its target.
                        *a != *b
                            && *a != *src
                            && targets.get(a).is_some_and(|ts| ts.contains(b))
                            && !keep.stays(*a, *b, &fs.name, &fs.receiver)
                    })
                })
                .collect();
            if !dropped.is_empty() && dropped.len() < cands.len() {
                for d in dropped {
                    drop.insert((*src, d, *site));
                }
            }
        }
        if !drop.is_empty() {
            let before = out.edges.len();
            out.edges
                .retain(|e| !drop.contains(&(e.src, e.dst, e.site_byte)));
            cgg_core::profile::count(
                "xfile::delegatee-dropped",
                (before - out.edges.len()) as u64,
            );
        }
    }

    // A `self.m()`/`this.m()` edge, or a bare `m()` reaching a member of
    // the calling class (implicit `this`), is certain only when no class
    // derived from the caller's overrides `m` and, for an inherited
    // member, exactly one ancestor declares it: `self` may be an instance
    // of any subclass, so the call can dispatch to an override at run
    // time. The edge goes to `medium`, and the call also reaches each
    // override (`medium`, one of several bodies), within `--fanout-cap`.
    {
        // Every language with a `self`/`this` receiver or a bare call
        // reaching members, not only the Java/C# classes
        // `derived_by_base` keeps for bare calls.
        add_side_recorded_bases(facts, &mut bases_by_owner);
        let derived_by_any_base = derived_index_for(&bases_by_owner, |lang| {
            crate::intra_file::self_receiver_reaches_bases(lang, "self")
                || crate::intra_file::self_receiver_reaches_bases(lang, "this")
                || BARE_MEMBER_DISPATCH_LANGS.contains(&lang)
                || SELF_SITE_ONLY_LANGS.contains(&lang)
        });
        let retracted: std::collections::HashSet<(CallableId, CallableId, u32)> =
            out.retracted.iter().copied().collect();
        let doubts = self_call_doubts(
            graph,
            facts,
            graph
                .edges
                .iter()
                .filter(|e| !retracted.contains(&(e.src, e.dst, e.site_byte)))
                .chain(out.edges.iter()),
            &by_owner_method,
            &bases_by_owner,
            &derived_by_any_base,
        );
        let mut doubted: std::collections::HashSet<(CallableId, CallableId, u32)> =
            doubts.iter().map(|d| d.key).collect();
        // Haskell: a type class method's body is chosen by the type of
        // its argument, so one instance (or class default) found by name
        // is a guess, the only one in the tree included.
        for e in graph.edges.iter().chain(out.edges.iter()) {
            if e.confidence == Confidence::High
                && graph.callables.get(&e.dst).is_some_and(|n| {
                    n.language == "haskell"
                        && n.attributes
                            .iter()
                            .any(|a| a == cgg_core::HASKELL_TYPECLASS_MEMBER_ATTR)
                })
            {
                doubted.insert((e.src, e.dst, e.site_byte));
            }
        }
        for e in out.edges.iter_mut() {
            if doubted.contains(&(e.src, e.dst, e.site_byte)) {
                e.confidence = Confidence::Medium;
                e.uncertain = Some(cgg_core::graph::Uncertainty::GuessedType);
            }
        }
        let mut demoted: Vec<(CallableId, CallableId, u32)> = graph
            .edges
            .iter()
            .map(|e| (e.src, e.dst, e.site_byte))
            .filter(|k| doubted.contains(k))
            .collect();
        demoted.sort();
        demoted.dedup();
        out.demoted = demoted;
        // The overrides the call dispatches to. A site whose bodies are
        // more than the cap keeps its lowered edge alone.
        let mut present: std::collections::HashSet<(CallableId, CallableId, u32)> = graph
            .edges
            .iter()
            .chain(out.edges.iter())
            .map(|e| (e.src, e.dst, e.site_byte))
            .collect();
        let resolver = ResolverId::new("cross-file:override");
        for d in doubts {
            if d.overrides.is_empty() || d.overrides.len() + 1 > fanout_cap {
                continue;
            }
            let (src, _, site) = d.key;
            // C++ override fan-out is `Via::Dynamic` and opt-in
            // (`cpp_virtual_dispatch`), through `this` as through any
            // receiver.
            if graph
                .callables
                .get(&src)
                .is_some_and(|n| n.language == "cpp")
            {
                continue;
            }
            for o in d.overrides {
                if o == src || !present.insert((src, o, site)) {
                    continue;
                }
                out.edges.push(CallEdge {
                    src,
                    dst: o,
                    site_line: d.site_line,
                    site_byte: site,
                    confidence: Confidence::Medium,
                    via: Via::Direct,
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: Some(cgg_core::graph::Uncertainty::Candidates),
                });
            }
        }
    }

    // C++ virtual and member-pointer fan-out is `Via::Dynamic`, and every
    // dynamic edge is opt-in: `--dynamic-dispatch` (which `--dead-code`
    // turns on) never changes the default graph.
    if dynamic_dispatch {
        let extra = cpp_virtual_dispatch(graph, facts, &out.edges, &by_owner_method);
        out.edges.extend(extra);
    }
    out
}

/// Languages whose bare call reaches a member of the calling class
/// (implicit `this`), and so dispatches like `this.m()`.
const BARE_MEMBER_DISPATCH_LANGS: &[&str] = &[
    "java", "apex", "csharp", "kotlin", "groovy", "scala", "swift", "dart", "ruby", "cpp",
];

/// Languages whose call through the instance (`[self m]`, `$self->m`,
/// `$this.M()`, F#'s `x.M()` in `member x.C`) dispatches on the run-time
/// type, read by [`self_call_doubts`] only: a bare call there never
/// reaches a member, and the inherited lookup is not
/// [`crate::intra_file::self_receiver_reaches_bases`]'s.
const SELF_SITE_ONLY_LANGS: &[&str] = &["objc", "perl", "powershell", "fsharp"];

/// Whether `r` calls a member of the calling object in one of the
/// languages of [`SELF_SITE_ONLY_LANGS`]. F# names its instance per member
/// (`member x.C`), read from `instances` ([`fsharp_instances`]).
fn self_site_only(
    lang: &str,
    r: &cgg_core::RefRecord,
    instances: &[(u32, u32, &str)],
) -> bool {
    match lang {
        "objc" => r.receiver_hint == "self",
        "perl" => r.invocant,
        "powershell" => r.receiver_hint.eq_ignore_ascii_case("this"),
        "fsharp" => {
            !r.receiver_hint.is_empty()
                && instances.iter().any(|&(s, e, name)| {
                    s <= r.site_byte && r.site_byte < e && name == r.receiver_hint
                })
        }
        _ => false,
    }
}

/// `(start, end, instance name)` of every F# member of `f`: `x` of
/// `override x.M() = …`. Empty for another language.
fn fsharp_instances(f: &FileFacts) -> Vec<(u32, u32, &str)> {
    if f.language != "fsharp" {
        return Vec::new();
    }
    f.definitions
        .iter()
        .filter_map(|d| {
            let member = format!(".{}", d.simple_name);
            let head = &d.signature_hint[..d.signature_hint.find(&member)?];
            let name = head
                .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()?;
            (!name.is_empty()).then_some((d.start_byte, d.end_byte, name))
        })
        .collect()
}

/// Perl's bases by full package name, for [`perl_derives`].
fn perl_packages(facts: &[FileFacts]) -> HashMap<&str, Vec<&str>> {
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "perl") {
        for i in f.imports.iter().filter(|i| i.kind == "perl-isa") {
            out.entry(i.alias.trim()).or_default().push(i.path.trim());
        }
    }
    out
}

/// Whether the package of `sub` derives from the package of `caller`:
/// [`overrides_below`] matches packages by their last segment, which
/// several packages may share (`A::Base`, `B::Base`).
fn perl_derives(isa: &HashMap<&str, Vec<&str>>, sub: &str, caller: &str) -> bool {
    let pkg = |qn| crate::names::split_last_segment(qn).map(|(p, _)| p);
    let (Some(start), Some(want)) = (pkg(sub), pkg(caller)) else {
        return false;
    };
    let mut seen = std::collections::HashSet::from([start]);
    let mut stack = vec![start];
    while let Some(p) = stack.pop() {
        for b in isa.get(p).into_iter().flatten() {
            if *b == want {
                return true;
            }
            if seen.insert(b) {
                stack.push(b);
            }
        }
    }
    false
}

/// Bases recorded beside the definitions, for [`self_call_doubts`] alone:
/// Objective-C superclasses (often written in a header another plugin
/// reads) and Perl's `use parent` / `@ISA`. Added after every edge is
/// resolved, so no lookup of the resolver reads them.
fn add_side_recorded_bases(
    facts: &[FileFacts],
    bases_by_owner: &mut HashMap<(String, String), Vec<String>>,
) {
    for f in facts {
        for (class, superclass) in crate::dispatch::objc_superclasses(f) {
            let slot = bases_by_owner
                .entry(("objc".to_string(), class.to_string()))
                .or_default();
            push_bare_base(slot, superclass);
        }
        if f.language != "perl" {
            continue;
        }
        for i in f.imports.iter().filter(|i| i.kind == "perl-isa") {
            let owner = i.alias.rsplit("::").next().unwrap_or(&i.alias);
            let base = i.path.rsplit("::").next().unwrap_or(&i.path);
            let slot = bases_by_owner
                .entry(("perl".to_string(), owner.to_string()))
                .or_default();
            push_bare_base(slot, base);
        }
    }
}

/// One `high` edge [`self_call_doubts`] lowers: its key, its site's line,
/// and the overrides below the caller's class the call can dispatch to.
struct SelfCallDoubt {
    key: (CallableId, CallableId, u32),
    site_line: u32,
    overrides: Vec<CallableId>,
}

/// Whether a member is dispatched on the run-time type, read from its
/// declaration: never a `private` or `static` one (a subclass's
/// same-named member hides it), in C# only a `virtual`, `abstract` or
/// `override` one (or an interface member), in F# only an `abstract`,
/// `default` or `override` one, in C++ only a `virtual` one
/// (or one an override below names with `override`).
fn dispatched_member(
    graph: &Graph,
    dst: &cgg_core::graph::CallableNode,
    overrides: &[CallableId],
) -> bool {
    let words = |sig: &str, name: &str| -> Vec<String> {
        sig.split(|c: char| !c.is_alphanumeric() && c != '_')
            .take_while(|w| *w != name)
            .map(str::to_string)
            .collect()
    };
    let w = words(&dst.signature_hint, &dst.simple_name);
    if w.iter().any(|w| w == "private" || w == "static") {
        return false;
    }
    match dst.language.as_str() {
        "csharp" => {
            w.iter()
                .any(|w| matches!(w.as_str(), "virtual" | "abstract" | "override"))
                || dst.attributes.iter().any(|a| a == "abstract")
        }
        "fsharp" => w
            .iter()
            .any(|w| matches!(w.as_str(), "abstract" | "default" | "override")),
        "cpp" => {
            dst.attributes
                .iter()
                .any(|a| a == "virtual" || a == "override")
                || overrides.iter().any(|o| {
                    graph
                        .callables
                        .get(o)
                        .is_some_and(|n| n.attributes.iter().any(|a| a == "override"))
                })
        }
        _ => true,
    }
}

/// The `high` direct edges among `edges` at a `self`/`this` call site
/// ([`crate::intra_file::self_receiver_reaches_bases`]), or at a bare
/// call to a member of the calling class in
/// [`BARE_MEMBER_DISPATCH_LANGS`], that dispatch can take elsewhere: a
/// class derived from the caller's class overrides the member, or the
/// member is inherited and more than one ancestor of the caller's class
/// declares it. In edge order.
fn self_call_doubts<'e>(
    graph: &Graph,
    facts: &[FileFacts],
    edges: impl Iterator<Item = &'e CallEdge>,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    derived_by_base: &HashMap<(String, String), Vec<String>>,
) -> Vec<SelfCallDoubt> {
    // `true` for a bare site, whose callee must be a member the calling
    // class declares or inherits.
    let mut sites: HashMap<(FileId, u32, &str), bool> = HashMap::new();
    let perl_isa = perl_packages(facts);
    for f in facts {
        let instances = fsharp_instances(f);
        let bare_lang = BARE_MEMBER_DISPATCH_LANGS.contains(&f.language.as_str());
        for r in &f.references {
            if crate::intra_file::self_receiver_reaches_bases(
                &f.language,
                &r.receiver_hint,
            ) || matches!(f.language.as_str(), "scala" | "cpp" | "apex")
                && r.receiver_hint == "this"
                || self_site_only(&f.language, r, &instances)
            {
                sites.insert((f.file, r.site_byte, r.name.as_str()), false);
            } else if bare_lang
                && r.receiver_hint.is_empty()
                && !r.dot_call
                && !r.value_ref
                && !r.path_receiver
            {
                sites
                    .entry((f.file, r.site_byte, r.name.as_str()))
                    .or_insert(true);
            }
        }
    }
    let mut out = Vec::new();
    if sites.is_empty() {
        return out;
    }
    let mut seen: std::collections::HashSet<(CallableId, CallableId, u32)> =
        std::collections::HashSet::new();
    // Functions a method may be nested in. Not a constructor: Kotlin and
    // Scala name a class's (primary) constructor by the class, which
    // would make every method look nested in it.
    let callable_qns: std::collections::HashSet<(FileId, &str)> = graph
        .callables
        .values()
        .filter(|c| c.kind != CallableKind::Constructor)
        .map(|c| (c.file, c.qualified_name.as_str()))
        .collect();
    for e in edges {
        if e.confidence != Confidence::High || !matches!(e.via, Via::Direct) {
            continue;
        }
        let (Some(src), Some(dst)) =
            (graph.callables.get(&e.src), graph.callables.get(&e.dst))
        else {
            continue;
        };
        let name = dst.simple_name.as_str();
        let Some(&bare) = sites.get(&(src.file, e.site_byte, name)) else {
            continue;
        };
        let lang = src.language.as_str();
        // The caller's class: for a function nested in a method (whose
        // `self` is the method's), the class of the outermost enclosing
        // callable.
        let dst_owner = owner_from_qn(&dst.qualified_name);
        let mut cur = src.qualified_name.as_str();
        while let Some((p, _)) = crate::names::split_last_segment(cur)
            && callable_qns.contains(&(src.file, p))
        {
            cur = p;
        }
        let own = owner_from_qn(cur);
        let Some(own) = own else {
            continue;
        };
        let inherited = dst_owner != Some(own);
        // A bare call is a member call only when it landed on a method
        // the calling class declares or inherits (not a free function,
        // a nested function or another class's member).
        if bare
            && (dst.kind != CallableKind::Method
                // The Scala plugin records class members as owned free
                // functions.
                && !(lang == "scala" && dst_owner.is_some())
                || inherited
                    && !resolve_via_bases(
                        lang,
                        own,
                        name,
                        by_owner_method,
                        bases_by_owner,
                    )
                    .is_some_and(|v| v.contains(&e.dst)))
        {
            continue;
        }
        let overrides: Vec<CallableId> = overrides_seen_from(
            graph,
            src.file,
            overrides_below(lang, &[own], name, by_owner_method, derived_by_base),
        )
        .into_iter()
        .filter(|c| *c != e.dst)
        .filter(|c| {
            lang != "perl"
                || graph
                    .callables
                    .get(c)
                    .is_some_and(|n| perl_derives(&perl_isa, &n.qualified_name, cur))
        })
        // Objective-C methods are named by their first keyword; only the
        // same selector overrides.
        .filter(|c| {
            lang != "objc"
                || graph.callables.get(c).is_none_or(|n| {
                    crate::dispatch::same_objc_selector(
                        &n.signature_hint,
                        &dst.signature_hint,
                    )
                })
        })
        .collect();
        if !dispatched_member(graph, dst, &overrides) {
            continue;
        }
        let ambiguous = inherited
            && !one_declaring_ancestor(lang, own, name, by_owner_method, bases_by_owner);
        if (!overrides.is_empty() || ambiguous)
            && seen.insert((e.src, e.dst, e.site_byte))
        {
            out.push(SelfCallDoubt {
                key: (e.src, e.dst, e.site_byte),
                site_line: e.site_line,
                overrides,
            });
        }
    }
    out
}

/// The views of one file a call site's imports differ between, when the
/// file has scoped imports ([`cgg_core::ImportRecord::scope`]); `None`
/// when every import is module-level, the common case, resolved as is.
///
/// Each view is the file with the module-level imports plus the scoped
/// imports visible at its call sites, and only those call sites. Views
/// come in a fixed order (by the indices of the scoped imports they
/// see), so output stays deterministic.
fn scoped_import_views(facts: &FileFacts) -> Option<Vec<FileFacts>> {
    if let Some(modules) = crate::rust_modules::RustModules::build(facts) {
        return rust_module_views(facts, &modules);
    }
    let scoped: Vec<usize> = facts
        .imports
        .iter()
        .enumerate()
        .filter(|(_, i)| i.scope.is_some())
        .map(|(n, _)| n)
        .collect();
    if scoped.is_empty() {
        return None;
    }
    let mut groups: std::collections::BTreeMap<Vec<usize>, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (ri, r) in facts.references.iter().enumerate() {
        let key: Vec<usize> = scoped
            .iter()
            .copied()
            .filter(|&n| facts.imports[n].visible_at(r.site_byte))
            .collect();
        groups.entry(key).or_default().push(ri);
    }
    // Every call site sees every import (a file whose `using`s stand in its
    // one namespace): the file as it is.
    if groups.len() == 1 && groups.contains_key(&scoped) {
        return None;
    }
    let visible = |key: &Vec<usize>, n: usize| {
        facts.imports[n].scope.is_none() || key.binary_search(&n).is_ok()
    };
    Some(import_views(facts, groups, visible))
}

/// One view of `facts` per group of call sites (by index), holding the imports
/// `visible` admits for the group's key.
fn import_views<K>(
    facts: &FileFacts,
    groups: std::collections::BTreeMap<K, Vec<usize>>,
    visible: impl Fn(&K, usize) -> bool,
) -> Vec<FileFacts> {
    let mut base = facts.clone();
    base.references = Vec::new();
    base.imports = Vec::new();
    base.ns_calls = HashMap::new();
    base.ns_hidden = HashMap::new();
    base.dep_receivers = HashMap::new();
    groups
        .into_iter()
        .map(|(key, references)| {
            let mut view = base.clone();
            view.imports = facts
                .imports
                .iter()
                .enumerate()
                .filter(|(n, _)| visible(&key, *n))
                .map(|(_, i)| i.clone())
                .collect();
            // What was settled of a call goes by its place in the list.
            fn moved<T: Clone>(
                of: &HashMap<usize, T>,
                places: &[usize],
            ) -> HashMap<usize, T> {
                if of.is_empty() {
                    return HashMap::new();
                }
                places
                    .iter()
                    .enumerate()
                    .filter_map(|(new, old)| Some((new, of.get(old)?.clone())))
                    .collect()
            }
            view.ns_calls = moved(&facts.ns_calls, &references);
            view.ns_hidden = moved(&facts.ns_hidden, &references);
            view.dep_receivers = moved(&facts.dep_receivers, &references);
            view.references = references
                .iter()
                .map(|&ri| facts.references[ri].clone())
                .collect();
            view
        })
        .collect()
}

/// [`scoped_import_views`] of a Rust file with inline modules: a call site
/// sees the `use`s of its own module, not those of the module around it
/// unless a glob brings them.
fn rust_module_views(
    facts: &FileFacts,
    modules: &crate::rust_modules::RustModules<'_>,
) -> Option<Vec<FileFacts>> {
    let mut sets = HashMap::new();
    let mut groups: std::collections::BTreeMap<Vec<usize>, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (ri, r) in facts.references.iter().enumerate() {
        let key: &Vec<usize> = sets
            .entry(modules.place(r.site_byte))
            .or_insert_with(|| modules.imports_at(r.site_byte));
        match groups.get_mut(key) {
            Some(g) => g.push(ri),
            None => {
                groups.insert(key.clone(), vec![ri]);
            }
        }
    }
    Some(import_views(facts, groups, |key, n| {
        key.binary_search(&n).is_ok()
    }))
}

/// C++ virtual calls and indexed member-pointer tables.
///
/// A typed call that already landed on `Shape::draw` also reaches every
/// override on a type that inherits from `Shape`. An indexed
/// `(m->*table[i])()` reaches every `&Type::method` stored in `table`,
/// then those methods' overrides. The override set is the real vtable,
/// so it is not sent through the duck-typing cap. The extra edges are
/// `Via::Dynamic` / low confidence — a site runs at most one of them —
/// and they stay in the default graph because the vtable is declared,
/// not guessed (`--dynamic-dispatch` is a separate, opt-in pass over
/// `trait_impl_target` and does not emit these).
fn cpp_virtual_dispatch(
    graph: &Graph,
    facts: &[FileFacts],
    new_edges: &[CallEdge],
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Vec<CallEdge> {
    let resolver = ResolverId::new("cross-file:cpp-virtual");
    let mut virtual_methods: std::collections::HashSet<(String, String, String)> =
        std::collections::HashSet::new();
    let mut bases_by_owner: HashMap<(String, String), Vec<String>> = HashMap::new();
    let mut tables: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for f in facts {
        if f.language != "cpp" {
            continue;
        }
        for d in &f.definitions {
            let Some(owner) = owner_from_qn(&d.qualified_name) else {
                continue;
            };
            if d.attributes.iter().any(|a| a == "virtual") {
                virtual_methods.insert((
                    f.language.clone(),
                    owner.to_string(),
                    d.simple_name.clone(),
                ));
            }
            if !d.base_types.is_empty() {
                let slot = bases_by_owner
                    .entry((f.language.clone(), owner.to_string()))
                    .or_default();
                for b in &d.base_types {
                    push_bare_base(slot, b);
                }
            }
        }
        for c in f.classes.iter().filter(|c| !c.base_types.is_empty()) {
            let slot = bases_by_owner
                .entry((f.language.clone(), cpp_class_name(&c.class_qn).to_string()))
                .or_default();
            for b in &c.base_types {
                push_bare_base(slot, b);
            }
        }
        for t in &f.member_ptr_takes {
            let slot = tables.entry(t.table.clone()).or_default();
            let pair = (t.owner.clone(), t.method.clone());
            if !slot.contains(&pair) {
                slot.push(pair);
            }
        }
    }
    if virtual_methods.is_empty() && tables.is_empty() {
        return Vec::new();
    }
    let mut derived_by_base: HashMap<(String, String), Vec<String>> = HashMap::new();
    for ((lang, owner), bases) in &bases_by_owner {
        for b in bases {
            let slot = derived_by_base
                .entry((lang.clone(), b.clone()))
                .or_default();
            if !slot.iter().any(|x| x == owner) {
                slot.push(owner.clone());
            }
        }
    }
    for kids in derived_by_base.values_mut() {
        kids.sort();
    }

    let mut existing: std::collections::HashSet<(CallableId, CallableId, u32)> = graph
        .edges
        .iter()
        .map(|e| (e.src, e.dst, e.site_byte))
        .collect();
    for e in new_edges {
        existing.insert((e.src, e.dst, e.site_byte));
    }

    let mut extra = Vec::new();
    for f in facts {
        if f.language != "cpp" {
            continue;
        }
        for r in &f.references {
            if r.name != "->*" {
                continue;
            }
            let Some(src) = innermost_at(graph, f.file, r.site_byte) else {
                continue;
            };
            let Some(takes) = tables.get(&r.receiver_hint) else {
                continue;
            };
            for (owner, method) in takes {
                let targets = cpp_override_set(
                    owner,
                    method,
                    &virtual_methods,
                    &bases_by_owner,
                    &derived_by_base,
                    by_owner_method,
                );
                for dst in targets {
                    if dst == src {
                        continue;
                    }
                    if !existing.insert((src, dst, r.site_byte)) {
                        continue;
                    }
                    extra.push(CallEdge {
                        src,
                        dst,
                        site_line: r.site_line,
                        site_byte: r.site_byte,
                        confidence: Confidence::Low,
                        via: Via::Dynamic,
                        resolver: resolver.clone(),
                        weight: 1,
                        uncertain: None,
                    });
                }
            }
        }
    }

    let seed: Vec<(CallableId, CallableId, u32, u32)> = graph
        .edges
        .iter()
        .chain(new_edges.iter())
        .chain(extra.iter())
        .map(|e| (e.src, e.dst, e.site_line, e.site_byte))
        .collect();
    for (src, dst, site_line, site_byte) in seed {
        let Some(node) = graph.callables.get(&dst) else {
            continue;
        };
        if node.language != "cpp" {
            continue;
        }
        if node.simple_name.starts_with('~') {
            continue;
        }
        let Some(owner) = owner_from_qn(&node.qualified_name) else {
            continue;
        };
        if owner == node.simple_name {
            continue;
        }
        if !cpp_slot_is_virtual(
            owner,
            &node.simple_name,
            &virtual_methods,
            &bases_by_owner,
        ) {
            continue;
        }
        for ov in
            cpp_descendants(owner, &node.simple_name, &derived_by_base, by_owner_method)
        {
            if ov == dst || ov == src {
                continue;
            }
            if !existing.insert((src, ov, site_byte)) {
                continue;
            }
            extra.push(CallEdge {
                src,
                dst: ov,
                site_line,
                site_byte,
                confidence: Confidence::Low,
                via: Via::Dynamic,
                resolver: resolver.clone(),
                weight: 1,
                uncertain: None,
            });
        }
    }
    extra.sort_by_key(|e| (e.src.as_u64(), e.dst.as_u64(), e.site_byte));
    extra
}

fn innermost_at(graph: &Graph, file: FileId, site_byte: u32) -> Option<CallableId> {
    graph
        .callables
        .values()
        .filter(|c| c.file == file && c.start_byte <= site_byte && site_byte < c.end_byte)
        .min_by_key(|c| c.end_byte.saturating_sub(c.start_byte))
        .map(|c| c.id)
}

fn cpp_slot_is_virtual(
    owner: &str,
    method: &str,
    virtual_methods: &std::collections::HashSet<(String, String, String)>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> bool {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut frontier = vec![owner.to_string()];
    for _ in 0..8 {
        let mut next = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            if virtual_methods.contains(&("cpp".into(), t.clone(), method.to_string())) {
                return true;
            }
            if let Some(bases) = bases_by_owner.get(&("cpp".into(), t)) {
                next.extend(bases.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    false
}

fn cpp_descendants(
    owner: &str,
    method: &str,
    derived_by_base: &HashMap<(String, String), Vec<String>>,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Vec<CallableId> {
    let mut seen_types: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    seen_types.insert(owner.to_string());
    let mut frontier: Vec<String> = derived_by_base
        .get(&("cpp".into(), owner.to_string()))
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut seen_ids: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
    for _ in 0..8 {
        let mut next = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen_types.insert(t.clone()) {
                continue;
            }
            if let Some(cids) =
                by_owner_method.get(&("cpp".into(), t.clone(), method.to_string()))
            {
                for id in cids {
                    if seen_ids.insert(id.as_u64()) {
                        out.push(*id);
                    }
                }
            }
            if let Some(kids) = derived_by_base.get(&("cpp".into(), t)) {
                next.extend(kids.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    out
}

fn cpp_override_set(
    owner: &str,
    method: &str,
    virtual_methods: &std::collections::HashSet<(String, String, String)>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    derived_by_base: &HashMap<(String, String), Vec<String>>,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Vec<CallableId> {
    let mut out = Vec::new();
    let mut seen: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
    if let Some(cids) =
        by_owner_method.get(&("cpp".into(), owner.to_string(), method.to_string()))
    {
        for id in cids {
            if seen.insert(id.as_u64()) {
                out.push(*id);
            }
        }
    }
    if cpp_slot_is_virtual(owner, method, virtual_methods, bases_by_owner) {
        for id in cpp_descendants(owner, method, derived_by_base, by_owner_method) {
            if seen.insert(id.as_u64()) {
                out.push(id);
            }
        }
    }
    out
}

/// A C/C++ standard, POSIX or OS header: `<stdio.h>`, `<vector>`,
/// `<sys/types.h>`, `<windows.h>`. These are provided by the toolchain,
/// never by the tree being analysed, even when the tree vendors a copy.
fn is_platform_header(path: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sys/",
        "bits/",
        "linux/",
        "asm/",
        "asm-generic/",
        "netinet/",
        "arpa/",
        "net/",
        "mach/",
        "mach-o/",
        "gnu/",
        "machine/",
        "libkern/",
        "os/",
        "xlocale/",
    ];
    const NAMES: &[&str] = &[
        // C11/C17/C23
        "assert.h",
        "complex.h",
        "ctype.h",
        "errno.h",
        "fenv.h",
        "float.h",
        "inttypes.h",
        "iso646.h",
        "limits.h",
        "locale.h",
        "math.h",
        "setjmp.h",
        "signal.h",
        "stdalign.h",
        "stdarg.h",
        "stdatomic.h",
        "stdbit.h",
        "stdbool.h",
        "stdckdint.h",
        "stddef.h",
        "stdint.h",
        "stdio.h",
        "stdlib.h",
        "stdnoreturn.h",
        "string.h",
        "tgmath.h",
        "threads.h",
        "time.h",
        "uchar.h",
        "wchar.h",
        "wctype.h",
        // POSIX and common libc extensions
        "aio.h",
        "alloca.h",
        "cpio.h",
        "dirent.h",
        "dlfcn.h",
        "endian.h",
        "err.h",
        "execinfo.h",
        "fcntl.h",
        "features.h",
        "fmtmsg.h",
        "fnmatch.h",
        "ftw.h",
        "getopt.h",
        "glob.h",
        "grp.h",
        "iconv.h",
        "ifaddrs.h",
        "langinfo.h",
        "libgen.h",
        "libintl.h",
        "link.h",
        "malloc.h",
        "memory.h",
        "monetary.h",
        "mqueue.h",
        "ndbm.h",
        "netdb.h",
        "nl_types.h",
        "paths.h",
        "poll.h",
        "pthread.h",
        "pwd.h",
        "regex.h",
        "sched.h",
        "search.h",
        "semaphore.h",
        "spawn.h",
        "strings.h",
        "stropts.h",
        "syslog.h",
        "tar.h",
        "termios.h",
        "ucontext.h",
        "ulimit.h",
        "unistd.h",
        "utime.h",
        "utmp.h",
        "utmpx.h",
        "wordexp.h",
        "elf.h",
        "byteswap.h",
        "error.h",
        "sysexits.h",
        // Windows
        "windows.h",
        "winsock.h",
        "winsock2.h",
        "ws2tcpip.h",
        "windef.h",
        "winbase.h",
        "winuser.h",
        "winnt.h",
        "winerror.h",
        "tchar.h",
        "io.h",
        "process.h",
        "direct.h",
        "conio.h",
        "shlobj.h",
        "shellapi.h",
        "objbase.h",
        "intrin.h",
        "crtdbg.h",
        // Compiler intrinsics
        "immintrin.h",
        "emmintrin.h",
        "xmmintrin.h",
        "pmmintrin.h",
        "tmmintrin.h",
        "smmintrin.h",
        "nmmintrin.h",
        "wmmintrin.h",
        "x86intrin.h",
        "arm_neon.h",
        "cpuid.h",
    ];
    let p = path.trim().trim_matches(['<', '>']);
    // `<vector>`, `<cstdio>`, `<QtWidgets>`: an extensionless name is a
    // C++ standard or framework umbrella header, not a file in the tree.
    if !p.rsplit('/').next().unwrap_or(p).contains('.') {
        return true;
    }
    PREFIXES.iter().any(|pre| p.starts_with(pre)) || NAMES.contains(&p)
}

/// Whether a path has a `.` or `..` segment (`./x.h`, `../x.h`, `a/../b`).
/// Nix: of `cids`, those in a file one of `facts`' path imports names
/// exactly (`./x.nix` the file, `./x` the file or `./x/default.nix`),
/// when there are any; otherwise `cids` as they were.
fn nix_import_targets_only(
    graph: &Graph,
    facts: &FileFacts,
    cids: Vec<CallableId>,
) -> Vec<CallableId> {
    let dir = facts.path.parent().unwrap_or(std::path::Path::new(""));
    let mut targets: Vec<std::path::PathBuf> = Vec::new();
    for imp in facts.imports.iter().filter(|i| i.kind == "import") {
        let p = imp.path.trim();
        if !(p.starts_with("./") || p.starts_with("../")) {
            continue;
        }
        let base = normalize_lexically(&dir.join(p));
        if !p.ends_with(".nix") {
            targets.push(base.join("default.nix"));
        }
        targets.push(base);
    }
    if targets.is_empty() {
        return cids;
    }
    let in_target = |c: &CallableId| {
        graph
            .callables
            .get(c)
            .and_then(|n| graph.files.get(&n.file))
            .is_some_and(|f| targets.contains(&f.path))
    };
    if cids.iter().any(in_target) {
        cids.into_iter().filter(in_target).collect()
    } else {
        cids
    }
}

fn has_dot_segment(path: &str) -> bool {
    path.split(['/', '\\']).any(|seg| seg == "." || seg == "..")
}

/// Resolve `.` and `..` components without touching the filesystem. A
/// `..` that would climb above the path's first component is kept.
pub(crate) fn normalize_lexically(p: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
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

/// What a Starlark `load()` label names (see [`starlark_load_target`]).
enum StarlarkLoad<'a> {
    /// The tree's file the label names.
    File(&'a FileFacts),
    /// A workspace-absolute label whose root the tree does not show: the
    /// package path, matched by suffix as before.
    Suffix(String),
    /// Another repository's file (`@repo//…`), or a relative label naming
    /// no file of the tree.
    Nothing,
}

/// The file a Starlark `load()` label names. `//pkg:file.bzl` is
/// `pkg/file.bzl` under the workspace root: the nearest directory above
/// the loading file holding a `WORKSPACE`, `WORKSPACE.bazel` or
/// `MODULE.bazel`, else the nearest one under which the path exists (a
/// Buck cell, or a tree analyzed below its root); `//:file.bzl` is in the
/// root package. A relative label (`:file.bzl`, `file.bzl`) is in the
/// loading file's package: the nearest directory holding a `BUILD`,
/// `BUILD.bazel` or `BUCK`, else the loading file's own. `@repo//…` is
/// another repository (`@//…` and `@@//…` are the main one).
fn starlark_load_target<'a>(
    label: &str,
    includer: &FileFacts,
    include_by_exact: &HashMap<&std::path::Path, &'a FileFacts>,
) -> StarlarkLoad<'a> {
    use std::path::Path;
    let label = label.trim().trim_matches(|c| c == '"' || c == '\'');
    let label = label
        .strip_prefix("@@//")
        .or_else(|| label.strip_prefix("@//"))
        .map_or_else(|| label.to_string(), |rest| format!("//{rest}"));
    if label.starts_with('@') || label.is_empty() {
        return StarlarkLoad::Nothing;
    }
    let dir = includer.path.parent().unwrap_or(Path::new(""));
    let has = |p: &Path| include_by_exact.get(p).copied();
    let with_bzl = |rel: &str| [rel.to_string(), format!("{rel}.bzl")];
    if let Some(abs) = label.strip_prefix("//") {
        let (pkg, name) = match abs.split_once(':') {
            Some((p, n)) => (p, n),
            // `//pkg/x` is `//pkg/x:x`.
            None => (abs, abs.rsplit('/').next().unwrap_or(abs)),
        };
        let pkg = pkg.trim_matches('/');
        let rel = if pkg.is_empty() {
            name.to_string()
        } else {
            format!("{pkg}/{name}")
        };
        const ROOT_MARKERS: [&str; 3] = ["WORKSPACE", "WORKSPACE.bazel", "MODULE.bazel"];
        let root = dir.ancestors().find(|a| {
            ROOT_MARKERS
                .iter()
                .any(|m| include_by_exact.contains_key(a.join(m).as_path()))
        });
        if let Some(root) = root {
            for r in with_bzl(&rel) {
                if let Some(f) = has(&root.join(&r)) {
                    return StarlarkLoad::File(f);
                }
            }
        }
        for a in dir.ancestors() {
            for r in with_bzl(&rel) {
                if let Some(f) = has(&a.join(&r)) {
                    return StarlarkLoad::File(f);
                }
            }
        }
        return StarlarkLoad::Suffix(rel);
    }
    // Relative: `:name`, `name`, or (old style) `pkg:name` read as a
    // path below the package.
    let name = label.trim_start_matches(':').replace(':', "/");
    const PACKAGE_MARKERS: [&str; 3] = ["BUILD", "BUILD.bazel", "BUCK"];
    let package = dir.ancestors().find(|a| {
        PACKAGE_MARKERS
            .iter()
            .any(|m| include_by_exact.contains_key(a.join(m).as_path()))
    });
    for base in package.into_iter().chain(std::iter::once(dir)) {
        for r in with_bzl(&name) {
            if let Some(f) = has(&base.join(&r)) {
                return StarlarkLoad::File(f);
            }
        }
    }
    StarlarkLoad::Nothing
}

/// How deep a shell-style include's own includes are followed.
const SOURCE_DEPTH: u8 = 4;

/// The file an include names relative to its own file
/// ([`cgg_lang::plugins::include_path::OWN_DIR_KIND`]). When no file is
/// there the directory is another script's (`$0` in a sourced library),
/// and the path is a guess like any other variable's.
fn collect_own_dir_include(
    path: &str,
    includer: &FileFacts,
    include_by_exact: &HashMap<&std::path::Path, &FileFacts>,
    include_by_last: &IncludeByLast<'_>,
    direct_imports: &mut HashMap<String, Vec<String>>,
    closure: &mut IncludeClosure,
) {
    let dir = includer.path.parent().unwrap_or(std::path::Path::new(""));
    let full = normalize_lexically(&dir.join(path));
    let mut target = include_by_exact.get(full.as_path());
    // `Import-Module "$PSScriptRoot\M"` is `M.psm1` or the module directory
    // `M`; a manifest's functions are its module's.
    if includer.language == "powershell"
        && target.is_none_or(|f| f.path.extension().is_some_and(|e| e == "psd1"))
        && let Some(stem) = full.file_stem()
    {
        let module = std::path::Path::new(stem).with_extension("psm1");
        target = include_by_exact
            .get(full.with_extension("psm1").as_path())
            .or_else(|| include_by_exact.get(full.join(module).as_path()))
            .or(target);
    }
    if let Some(target) = target {
        expand_include(
            target,
            include_by_exact,
            include_by_last,
            direct_imports,
            SOURCE_DEPTH,
            closure,
        );
        return;
    }
    collect_dynamic_include(
        path.trim_start_matches("./").trim_start_matches("../"),
        includer,
        include_by_exact,
        include_by_last,
        direct_imports,
        closure,
    );
}

/// The file an include whose directory is a variable names
/// ([`cgg_lang::plugins::include_path::DYNAMIC_DIR_KIND`]): the literal
/// rest of the path under the nearest directory above the includer that
/// holds it, else the files of the tree ending in it, when they are few.
/// Always a guess: a binding into the file is `medium`.
fn collect_dynamic_include(
    path: &str,
    includer: &FileFacts,
    include_by_exact: &HashMap<&std::path::Path, &FileFacts>,
    include_by_last: &IncludeByLast<'_>,
    direct_imports: &mut HashMap<String, Vec<String>>,
    closure: &mut IncludeClosure,
) {
    let path = std::path::Path::new(path);
    let near = includer
        .path
        .ancestors()
        .skip(1)
        .find_map(|d| include_by_exact.get(d.join(path).as_path()));
    let targets: Vec<&FileFacts> = match near {
        Some(f) => vec![f],
        None => path
            .file_name()
            .and_then(|last| include_by_last.get(last))
            .into_iter()
            .flatten()
            .filter(|f| f.path.ends_with(path))
            .copied()
            .collect(),
    };
    if targets.len() > DEFAULT_FANOUT_CAP {
        return;
    }
    let outer = std::mem::replace(&mut closure.guessing, true);
    for target in targets {
        expand_include(
            target,
            include_by_exact,
            include_by_last,
            direct_imports,
            SOURCE_DEPTH,
            closure,
        );
    }
    closure.guessing = outer;
}

/// Collect definitions from an included header file and add them as
/// direct imports. Transitively follows `#include` directives in the
/// header up to `depth` levels.
fn collect_include_defs(
    include_path: &str,
    includer_facts: &FileFacts,
    include_by_exact: &HashMap<&std::path::Path, &FileFacts>,
    include_by_last: &IncludeByLast<'_>,
    direct_imports: &mut HashMap<String, Vec<String>>,
    depth: u8,
    // The best remaining depth each header has already been expanded
    // at, for *this* translation unit.
    //
    // Without any memo the walk is exponential: a C include graph is a
    // diamond, so `a.h` reached by four paths was expanded four times
    // and each of its own includes four times again. On Erlang/OTP's
    // `erts/emulator/beam` — 25 includes in `erl_process.h`, depth 8 —
    // that is 25^8 in the limit, recomputed per file. cgg did not finish
    // the directory in an hour; memoized it takes under a second.
    //
    // Why a depth map and not a plain visited set: `depth` counts down,
    // so a header first reached by a *long* path has little budget left
    // and stops early. A plain set would then refuse to re-expand it
    // when a *short* path arrives with budget to spare, silently losing
    // the deeper definitions — and which ones would depend on include
    // order. Re-expanding only on a strictly larger budget keeps the
    // result identical to the exhaustive walk while bounding the work at
    // O(headers x depth).
    //
    // The dedup is also correct on its own terms: the same definition
    // pushed N times inflated `direct_imports`, and step 1d rejects a
    // name with more than three candidates — so a diamond could push a
    // genuinely unique symbol over the cap and stop it resolving at all.
    closure: &mut IncludeClosure,
) {
    if depth == 0 {
        return;
    }
    // Resolve the include path relative to the includer's directory.
    let includer_dir = includer_facts
        .path
        .parent()
        .unwrap_or(std::path::Path::new(""));
    // Lexically normalised: `#include "../common/util.h"` joined onto
    // `src/net` is `src/net/../common/util.h`, which matches no indexed
    // path exactly, and the suffix fallback cannot match `../` either.
    // Only a path with a `.`/`..` segment needs it: this runs once per
    // include/require edge of the transitive closure, and allocating a
    // normalised copy of every path cost 1.1s on Metabase's Clojure
    // `require` graph.
    let dotted = has_dot_segment(include_path);
    let joined = includer_dir.join(include_path);
    let resolved = if dotted {
        normalize_lexically(&joined)
    } else {
        joined
    };
    // Find the matching FileFacts by path suffix (handles both
    // absolute and relative paths in the index).
    //
    // The pick must be deterministic. A `HashMap`'s iteration order is
    // randomly seeded per process, so taking the first `.find()` match
    // made the `#include` closure — and therefore the emitted edge set
    // — vary between runs whenever more than one file matched the
    // suffix. That is routine in C/C++, where many directories hold
    // their own `common.h`. An exact path match is unique, so it
    // short-circuits, and it is the common case: scanning unconditionally
    // cost ~6% on include-heavy C/C++ trees. The suffix fallback scans
    // only the few files sharing the include's last segment.
    //
    // The C family picks one suffix match the way a compiler's include
    // path would, nearest include root first ([`nearest_include_root`]:
    // production before test and mock copies, a shared copy before one
    // in another program's directory, an ancestor root before the rest).
    // Only a sole match or a sole best ancestor root is certain; any
    // other pick among several copies is a guess, marked uncertain. A
    // root an earlier include of this translation unit resolved under
    // breaks a tie. Learned roots only break ties: cgg evaluates no
    // `#if`, so an include inside `#ifdef _WIN32` would otherwise steer
    // every later include of the unit to the Windows copy of a header.
    //
    // Outside the C family (WS19) a suffix several files share is not
    // resolved to one of them: the include could name any, so each is
    // expanded and marked uncertain, and a binding into one is a guess.
    let c_family = cgg_core::same_family(&includer_facts.language, "c");
    let mut guess = false;
    let targets: Vec<&FileFacts> = match include_by_exact.get(resolved.as_path()) {
        Some(f) => vec![*f],
        None => {
            let Some(candidates) = std::path::Path::new(include_path)
                .file_name()
                .and_then(|last| include_by_last.get(last))
            else {
                return;
            };
            // `Path::ends_with` never matches a `..` component, so the
            // suffix is the include path with its leading `./`/`../`s off.
            let stripped: Option<std::path::PathBuf> = dotted.then(|| {
                std::path::Path::new(include_path)
                    .components()
                    .skip_while(|c| {
                        matches!(
                            c,
                            std::path::Component::CurDir
                                | std::path::Component::ParentDir
                        )
                    })
                    .collect()
            });
            let suffix = stripped
                .as_deref()
                .unwrap_or(std::path::Path::new(include_path));
            let matching: Vec<&FileFacts> = candidates
                .iter()
                .filter(|f| f.path.ends_with(suffix))
                .copied()
                .collect();
            // A suffix that a crowd of files shares (CMake's `CMakeLists.txt`
            // fallback) names none of them in particular: the lowest-id one
            // is expanded, as before, but still uncertain.
            if c_family {
                let Some((root, file, certain)) = nearest_include_root(
                    includer_facts,
                    includer_dir,
                    suffix,
                    &matching,
                    &closure.learned_dirs,
                    include_by_last,
                ) else {
                    return;
                };
                guess = !certain;
                if !closure.learned_dirs.iter().any(|d| d == root) {
                    closure.learned_dirs.push(root.to_path_buf());
                }
                vec![file]
            } else if matching.len() > DEFAULT_FANOUT_CAP {
                closure.uncertain.extend(matching.first().map(|f| f.file));
                matching.into_iter().take(1).collect()
            } else {
                matching
            }
        }
    };
    let uncertain = targets.len() > 1;
    // A C-family guess makes everything reached through it a guess too
    // (`erl_nif.h` picked among copies, then the `erl_nif_api_funcs.h`
    // beside it), unless a certain path reaches the same file.
    let outer_guessing = closure.guessing;
    closure.guessing |= guess;
    for target in targets {
        if uncertain {
            closure.uncertain.insert(target.file);
        }
        expand_include(
            target,
            include_by_exact,
            include_by_last,
            direct_imports,
            depth,
            closure,
        );
    }
    closure.guessing = outer_guessing;
}

/// The files a calling file's include-style imports reach (see
/// [`collect_include_defs`]).
#[derive(Default)]
struct IncludeClosure {
    /// File → the best remaining depth it was expanded at.
    visited: HashMap<FileId, u8>,
    /// Files reached only through a path suffix several files share
    /// (outside the C family), or, in it, through a suffix several
    /// files hold where the pick was not a sole best ancestor root.
    uncertain: std::collections::HashSet<FileId>,
    /// C family: the include roots a suffix match resolved under, in the
    /// order they were learned. Between two roots equally near a later
    /// include, the learned one is picked, as under a compiler's `-I`.
    learned_dirs: Vec<std::path::PathBuf>,
    /// C family: whether the include being expanded was reached through
    /// an uncertain pick ([`nearest_include_root`]).
    guessing: bool,
    /// C family: files reached through an uncertain pick, and files
    /// reached without one; [`IncludeClosure::take_uncertain`] makes the
    /// first set minus the second uncertain.
    guessed: std::collections::HashSet<FileId>,
    certain: std::collections::HashSet<FileId>,
    /// Only the files are wanted ([`c_include_closures`]): no definition
    /// is collected.
    files_only: bool,
}

impl IncludeClosure {
    /// The files a binding into is a guess: those [`Self::uncertain`]
    /// names, and those reached only through an uncertain C-family pick.
    fn take_uncertain(&mut self) -> std::collections::HashSet<FileId> {
        let mut out = std::mem::take(&mut self.uncertain);
        out.extend(self.guessed.difference(&self.certain).copied());
        out
    }
}

/// QL import scope (PR #31). A QL import is re-exported, so a file sees
/// the classless predicates of every file its imports reach, transitively.
/// Materialising that set per file (the include walk the C family uses)
/// costs the closure's size once per importing file, and every query in
/// a CodeQL pack imports the whole language library: quadratic, minutes
/// on `github/codeql`. Instead each file's reachable files are one bitset,
/// computed once per strongly connected component of the import graph,
/// and a bare call looks its name up in `by_simple` and keeps the
/// definitions in a reachable file.
#[derive(Default)]
pub(crate) struct QlScope {
    index: HashMap<FileId, usize>,
    closure: Vec<Vec<u64>>,
    /// `class A = M::B;` → (declaring file, `B`), by alias name.
    aliases: HashMap<String, Vec<(FileId, String)>>,
    /// Per file, the files its file-level imports name.
    direct: Vec<Vec<usize>>,
    /// Per file, its imports written inside a `module M { … }`, each
    /// with the span it is in scope in and the files it names. They are
    /// the module's, not the file's: not followed by the files importing
    /// it at file level, and seen by bare calls only inside the module.
    scoped: HashMap<FileId, Vec<QlScopedImport>>,
}

/// A QL import written inside a module: the span it is in scope in, and
/// the files (by `QlScope` index) it names.
type QlScopedImport = ((u32, u32), Vec<usize>);

impl QlScope {
    pub(crate) fn build(
        facts: &[FileFacts],
        include_by_last: &IncludeByLast<'_>,
    ) -> Self {
        let ql: Vec<&FileFacts> = facts.iter().filter(|f| f.language == "ql").collect();
        if ql.is_empty() {
            return QlScope::default();
        }
        let index: HashMap<FileId, usize> =
            ql.iter().enumerate().map(|(i, f)| (f.file, i)).collect();
        let by_path: HashMap<&std::path::Path, usize> = ql
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.as_path(), i))
            .collect();
        // Components every QL path shares (the analyzed root): a suffix
        // match that shares no more than that with its importer is in
        // another pack, never a nearer one.
        let root_len = ql
            .iter()
            .map(|f| f.path.components().collect::<Vec<_>>())
            .reduce(|a, b| {
                a.into_iter()
                    .zip(b)
                    .take_while(|(x, y)| x == y)
                    .map(|(x, _)| x)
                    .collect()
            })
            .map_or(0, |c| c.len());
        // Every module name a QL file declares.
        let modules: std::collections::HashSet<&str> = ql
            .iter()
            .flat_map(|f| f.packages.iter().map(String::as_str))
            .collect();
        // Import edges, in import order.
        let mut scoped: HashMap<FileId, Vec<QlScopedImport>> = HashMap::new();
        let edges: Vec<Vec<usize>> = ql
            .iter()
            .map(|f| {
                let mut out: Vec<usize> = Vec::new();
                for imp in f.imports.iter().filter(|i| i.kind == "include") {
                    let raw = imp.path.trim();
                    let path = raw.split_once("::").map_or(raw, |(p, _)| p);
                    let targets = ql_import_targets(
                        f,
                        path,
                        &by_path,
                        include_by_last,
                        &index,
                        root_len,
                        &modules,
                    );
                    if let Some(span) = imp.scope {
                        scoped.entry(f.file).or_default().push((span, targets));
                        continue;
                    }
                    for t in targets {
                        if !out.contains(&t) {
                            out.push(t);
                        }
                    }
                }
                out
            })
            .collect();
        // Every import, scoped or not, makes a file reachable: a name
        // an import inside `module M { … }` brings is reached as
        // `M::name`, and a class's bases and members through it. A bare
        // classless call sees less of its own file: its file-level
        // imports and the module imports around the call, each followed
        // through everything the file it names reaches (`sees_bare`;
        // importing a file or module brings what its modules import).
        let mut all_edges = edges.clone();
        for (f, v) in &scoped {
            if let Some(&i) = index.get(f) {
                for (_, targets) in v {
                    for &t in targets {
                        if !all_edges[i].contains(&t) {
                            all_edges[i].push(t);
                        }
                    }
                }
            }
        }
        let mut aliases: HashMap<String, Vec<(FileId, String)>> = HashMap::new();
        for f in &ql {
            for a in &f.type_aliases {
                let t = a.replacement.split('<').next().unwrap_or(&a.replacement);
                let t = t.rsplit("::").next().unwrap_or(t).trim();
                if !t.is_empty() && t != a.name {
                    aliases
                        .entry(a.name.clone())
                        .or_default()
                        .push((f.file, t.to_string()));
                }
            }
        }
        let closure = ql_closure(&all_edges);
        QlScope {
            index,
            closure,
            aliases,
            direct: edges,
            scoped,
        }
    }

    /// The types the alias `name` stands for, from the aliases `from`'s
    /// imports reach (one level: an alias of an alias is read again by
    /// the caller).
    pub(crate) fn alias_targets(&self, from: FileId, name: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for (file, target) in self.aliases.get(name).into_iter().flatten() {
            if self.sees(from, *file) && !out.contains(&target.as_str()) {
                out.push(target);
            }
        }
        out
    }

    /// Whether `from`'s imports reach `to` (a file reaches itself).
    pub(crate) fn sees(&self, from: FileId, to: FileId) -> bool {
        match (self.index.get(&from), self.index.get(&to)) {
            (Some(&a), Some(&b)) => bit(&self.closure[a], b),
            _ => false,
        }
    }

    /// Whether a bare call at byte `site` of `from` reaches `to`: through
    /// the file-level imports, and those of the modules around the site.
    pub(crate) fn sees_bare(&self, from: FileId, site: u32, to: FileId) -> bool {
        let (Some(&a), Some(&b)) = (self.index.get(&from), self.index.get(&to)) else {
            return false;
        };
        a == b
            || self.direct[a].iter().any(|&t| bit(&self.closure[t], b))
            || self.scoped.get(&from).is_some_and(|v| {
                v.iter().any(|((s, e), targets)| {
                    *s <= site
                        && site < *e
                        && targets.iter().any(|&t| bit(&self.closure[t], b))
                })
            })
    }
}

fn bit(set: &[u64], b: usize) -> bool {
    set.get(b / 64).is_some_and(|w| w & (1 << (b % 64)) != 0)
}

/// The transitive closure of a QL import graph, one bitset per file:
/// computed once per strongly connected component (Tarjan, iteratively;
/// components come out in reverse topological order, so every component
/// a component imports is finished before it).
fn ql_closure(edges: &[Vec<usize>]) -> Vec<Vec<u64>> {
    let n = edges.len();
    let words = n.div_ceil(64);
    let mut closure: Vec<Vec<u64>> = vec![Vec::new(); n];
    // Tarjan's SCCs, iteratively; components come out in reverse
    // topological order, so every component a component imports is
    // finished before it.
    let mut idx = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0usize;
    for root in 0..n {
        if idx[root] != usize::MAX {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        idx[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&(v, ei)) = work.last() {
            if ei < edges[v].len() {
                work.last_mut().unwrap().1 += 1;
                let w = edges[v][ei];
                if idx[w] == usize::MAX {
                    idx[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(idx[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == idx[v] {
                let mut members: Vec<usize> = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    members.push(w);
                    if w == v {
                        break;
                    }
                }
                let mut bits = vec![0u64; words];
                for &m in &members {
                    bits[m / 64] |= 1 << (m % 64);
                }
                for &m in &members {
                    for &t in &edges[m] {
                        if !closure[t].is_empty() {
                            for (b, c) in bits.iter_mut().zip(&closure[t]) {
                                *b |= *c;
                            }
                        }
                    }
                }
                for &m in &members {
                    closure[m] = bits.clone();
                }
            }
        }
    }
    closure
}

/// The files `import a.b.C` (path `a/b/C.qll`) names: the file beside
/// the importer, else every file whose path ends with it, narrowed to
/// those sharing the longest directory prefix with the importer (the
/// importer's own pack before another language's copy).
fn ql_import_targets(
    importer: &FileFacts,
    path: &str,
    by_path: &HashMap<&std::path::Path, usize>,
    include_by_last: &IncludeByLast<'_>,
    index: &HashMap<FileId, usize>,
    root_len: usize,
    modules: &std::collections::HashSet<&str>,
) -> Vec<usize> {
    if path.is_empty() {
        return Vec::new();
    }
    let dir = importer.path.parent().unwrap_or(std::path::Path::new(""));
    if let Some(&i) = by_path.get(dir.join(path).as_path()) {
        return vec![i];
    }
    let suffix = std::path::Path::new(path);
    let Some(candidates) = suffix.file_name().and_then(|l| include_by_last.get(l)) else {
        return Vec::new();
    };
    let matching: Vec<&&FileFacts> = candidates
        .iter()
        .filter(|f| f.language == "ql" && f.path.ends_with(suffix))
        .collect();
    let shared = |f: &FileFacts| {
        f.path
            .components()
            .zip(importer.path.components())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let best = matching.iter().map(|f| shared(f)).max().unwrap_or(0);
    // Several copies none of which is nearer than the tree root (a module
    // parameter `import Config` matching every language's `Config.qll`):
    // the import names none of them.
    // A one-segment `import X` that is not beside its importer, where some
    // file declares a module `X`, is that module (`import Aliases` of a
    // module an imported file declares): a file of that name in another
    // pack is not it.
    let stem = path.trim_end_matches(".qll");
    let module_named = !stem.contains('/') && modules.contains(stem);
    if (matching.len() > 1 || module_named) && best <= root_len {
        return Vec::new();
    }
    matching
        .into_iter()
        .filter(|f| shared(f) == best)
        .filter_map(|f| index.get(&f.file).copied())
        .collect()
}

/// The files of a run bucketed by last path segment, for the `#include`
/// suffix fallback, plus the directories that hold a C-family program's
/// own sources (a non-header file defining `main`).
#[derive(Default)]
pub(crate) struct IncludeByLast<'a> {
    by_last: HashMap<&'a std::ffi::OsStr, Vec<&'a FileFacts>>,
    program_dirs: std::collections::HashSet<&'a std::path::Path>,
}

impl<'a> IncludeByLast<'a> {
    /// Index `f`, in walk order (see the bucket-order note where the
    /// index is built).
    fn add(&mut self, f: &'a FileFacts) {
        if let Some(name) = f.path.file_name() {
            self.by_last.entry(name).or_default().push(f);
        }
        if cgg_core::same_family(&f.language, "c")
            && !is_c_header(&f.path)
            && f.definitions.iter().any(|d| {
                d.variant == cgg_core::DefVariant::FreeFunction
                    && matches!(
                        d.simple_name.as_str(),
                        "main" | "wmain" | "WinMain" | "wWinMain"
                    )
            })
            && let Some(dir) = f.path.parent()
        {
            self.program_dirs.insert(dir);
        }
    }

    fn get(&self, last: &std::ffi::OsStr) -> Option<&Vec<&'a FileFacts>> {
        self.by_last.get(last)
    }
}

/// A C-family header by extension (`.h`, `.hpp`, `.cuh`, ...).
fn is_c_header(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "h" | "hh" | "hpp" | "hxx" | "h++" | "inl" | "ipp" | "tpp" | "cuh"
        )
    })
}

/// Test or mock code by path: [`cgg_core::classify_test_file`], or a
/// directory whose name has a `test`/`tests`/`unittest(s)`/`mock(s)` word
/// (`unit_tests`, `mock_include`), the C conventions that classifier's
/// generic directory list does not hold.
fn is_test_like_path(path: &std::path::Path, language: &str) -> bool {
    if cgg_core::classify_test_file(path, language).is_some() {
        return true;
    }
    let Some(dir) = path.parent() else {
        return false;
    };
    dir.components().any(|c| {
        c.as_os_str()
            .to_string_lossy()
            .split(['_', '-', '.'])
            .any(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "test" | "tests" | "unittest" | "unittests" | "mock" | "mocks"
                )
            })
    })
}

/// Of the files a C-family `#include` suffix matched, the one under the
/// best include root for `includer`, with that root and whether the pick
/// is certain. A root is the match's path with the suffix taken off
/// (`lib/include` for `foo/a.h` at `lib/include/foo/a.h`). Roots rank, in
/// order:
///
/// 1. a copy outside test and mock code first ([`is_test_like_path`],
///    read below the directory the includer and every match share): a
///    unit test's `mock_include/utils.h` is never the production
///    `utils.h`, nor one test's data another test's header. Only test
///    code keeps its own mocks, those below its directory or under an
///    ancestor root;
/// 2. from a program's own source directory (one holding a `main`), a
///    copy outside another program's directory first: a sibling sample's
///    private copy of a shared header is not what the others include;
/// 3. an ancestor of the includer's directory (an `-I` at a project root:
///    `bar.hpp` from `include/modules` is `include/bar.hpp`, not
///    `include/modules/sway/bar.hpp`) first, the nearest one first;
/// 4. the (directories climbed, directories descended) pair from the
///    includer's directory, smaller first (CodeQL's build-free C/C++
///    extractor ranks roots the same way, `infer_include_path`);
/// 5. a root in `learned`, then the lowest path.
///
/// Only one match, or a sole best ancestor root, is certain: a pick among
/// several copies by any other rule is a guess, never `high`. `None` when
/// nothing matched.
fn nearest_include_root<'f>(
    includer: &FileFacts,
    includer_dir: &std::path::Path,
    suffix: &std::path::Path,
    matching: &[&'f FileFacts],
    learned: &[std::path::PathBuf],
    index: &IncludeByLast<'_>,
) -> Option<(&'f std::path::Path, &'f FileFacts, bool)> {
    let depth = suffix.components().count();
    let distance = |root: &std::path::Path| {
        let common = includer_dir
            .components()
            .zip(root.components())
            .take_while(|(a, b)| a == b)
            .count();
        (
            includer_dir.components().count() - common,
            root.components().count() - common,
        )
    };
    // Test-ness is read below the directory the includer and every match
    // share, so nothing above the tree (a checkout under `/src/tests/`)
    // makes all of them look like test code.
    let base: std::path::PathBuf = {
        let mut base: Vec<std::path::Component<'_>> = includer_dir.components().collect();
        for f in matching {
            let shared = f.path.parent().map_or(0, |d| {
                d.components()
                    .zip(base.iter())
                    .take_while(|(a, b)| a == *b)
                    .count()
            });
            base.truncate(shared);
        }
        base.iter().collect()
    };
    let test_like = |f: &FileFacts| {
        is_test_like_path(f.path.strip_prefix(&base).unwrap_or(&f.path), &f.language)
    };
    let production = matching.len() > 1 && !test_like(includer);
    // One program's sources never include another program's private
    // headers; a library directory with a stray `main` stays eligible
    // for code that is not a program directory itself.
    let from_program = matching.len() > 1 && index.program_dirs.contains(includer_dir);
    // (test penalty, program penalty, not an ancestor, distance).
    type Rank = (bool, bool, bool, (usize, usize));
    let mut ranked: Vec<(Rank, bool, &std::path::Path, &FileFacts)> = matching
        .iter()
        .filter_map(|f| {
            let root = f.path.ancestors().nth(depth)?;
            let (climbed, descended) = distance(root);
            // A test's own mocks (below its directory, or under an
            // ancestor) stand in for production headers; another test's
            // data never does.
            let own_mock = !production && (climbed == 0 || descended == 0);
            let test = matching.len() > 1 && !own_mock && test_like(f);
            let program = from_program
                && descended > 0
                && f.path
                    .parent()
                    .is_some_and(|d| index.program_dirs.contains(d));
            let unlearned = !learned.iter().any(|d| d == root);
            Some((
                (test, program, descended > 0, (climbed, descended)),
                unlearned,
                root,
                *f,
            ))
        })
        .collect();
    ranked.sort_unstable_by(|a, b| {
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then_with(|| a.3.path.cmp(&b.3.path))
    });
    let (best, _, root, file) = *ranked.first()?;
    let tied = ranked.get(1).is_some_and(|next| next.0 == best);
    let certain = ranked.len() == 1 || (!tied && !best.2);
    Some((root, file, certain))
}

/// Per C-family file (C, C++, Objective-C) that `want` selects: the files
/// its `#include`/`#import` closure reaches (depth 8, the walk
/// [`collect_include_defs`] makes for resolution), itself excluded.
pub(crate) fn c_include_closures(
    facts: &[FileFacts],
    want: &dyn Fn(&FileFacts) -> bool,
) -> HashMap<FileId, Vec<FileId>> {
    let mut include_by_exact: HashMap<&std::path::Path, &FileFacts> = HashMap::new();
    let mut include_by_last = IncludeByLast::default();
    for f in facts {
        include_by_exact.entry(f.path.as_path()).or_insert(f);
        include_by_last.add(f);
    }
    let mut out = HashMap::new();
    let mut scratch: HashMap<String, Vec<String>> = HashMap::new();
    for f in facts {
        if !matches!(f.language.as_str(), "c" | "cpp" | "objc") || !want(f) {
            continue;
        }
        let mut closure = IncludeClosure {
            files_only: true,
            ..Default::default()
        };
        for imp in &f.imports {
            if imp.kind == "include"
                || (imp.kind == "system-include" && !is_platform_header(imp.path.trim()))
            {
                collect_include_defs(
                    imp.path.trim(),
                    f,
                    &include_by_exact,
                    &include_by_last,
                    &mut scratch,
                    8,
                    &mut closure,
                );
            }
        }
        let mut files: Vec<FileId> = closure
            .visited
            .into_keys()
            .filter(|id| *id != f.file)
            .collect();
        files.sort_unstable_by_key(|id| id.as_u32());
        out.insert(f.file, files);
    }
    out
}

/// [`collect_include_defs`] for one file the include resolved to.
fn expand_include(
    target: &FileFacts,
    include_by_exact: &HashMap<&std::path::Path, &FileFacts>,
    include_by_last: &IncludeByLast<'_>,
    direct_imports: &mut HashMap<String, Vec<String>>,
    depth: u8,
    closure: &mut IncludeClosure,
) {
    // Expand a header again only when this path has more budget left
    // than the one that reached it first.
    // A file first reached through a guess is walked again when a
    // certain path reaches it, so what it includes is certain too.
    let promoted = !closure.guessing
        && closure.certain.insert(target.file)
        && closure.guessed.contains(&target.file);
    if closure.guessing {
        closure.guessed.insert(target.file);
    }
    match closure.visited.get(&target.file) {
        Some(&best) if best >= depth && !promoted => return,
        _ => {
            closure.visited.insert(target.file, depth);
        }
    }
    // Import all definitions from the target, plus the C++ declarations
    // it made whose prototypes were merged into a body elsewhere — the
    // header still declares them, so an includer still sees them.
    let defs: &[cgg_core::DefRecord] = if closure.files_only {
        &[]
    } else {
        &target.definitions
    };
    let unified: &[cgg_core::UnifiedDecl] = if closure.files_only {
        &[]
    } else {
        &target.unified_decls
    };
    for d in defs {
        // Lua: a `local function` is private to its file; requiring the
        // file never puts it in the caller's scope (WS19 — a caller's own
        // `local log = ngx.log` was bound to a required module's private
        // `log`). Table members stay: `local feed = n.feed` at module
        // level is the idiom that calls them by bare name.
        if target.language == "lua" && d.signature_hint.starts_with("local ") {
            continue;
        }
        // QL: an import makes the module's classless predicates callable
        // by name; a member or characteristic predicate is reached through
        // a receiver (or `this`), never by bare name from another class.
        if target.language == "ql" && d.variant != cgg_core::DefVariant::FreeFunction {
            continue;
        }
        direct_imports
            .entry(d.simple_name.clone())
            .or_default()
            .push(d.qualified_name.clone());
    }
    for (i, d) in unified.iter().enumerate() {
        // Overloads merged into different bodies are one entry each; the
        // name is declared once.
        if unified[..i].iter().any(|e| {
            e.simple_name == d.simple_name && e.qualified_name == d.qualified_name
        }) {
            continue;
        }
        direct_imports
            .entry(d.simple_name.clone())
            .or_default()
            .push(d.qualified_name.clone());
    }
    // Transitively follow includes in the target.
    for imp in &target.imports {
        if imp.kind == "include"
            || (imp.kind == "system-include" && !is_platform_header(imp.path.trim()))
        {
            collect_include_defs(
                imp.path.trim(),
                target,
                include_by_exact,
                include_by_last,
                direct_imports,
                depth - 1,
                closure,
            );
        }
    }
}

/// Kotlin extension functions, indexed for [`kotlin_extension_in_scope`]
/// and [`KotlinExtensions::receiver_call_target`].
#[derive(Default)]
pub(crate) struct KotlinExtensions {
    /// (declaring file, simple name) → extensions, in graph order.
    by_file: HashMap<(FileId, String), Vec<CallableId>>,
    ids: std::collections::HashSet<CallableId>,
    /// Top-level extensions → the package that declares them.
    top_level_pkg: HashMap<CallableId, String>,
    /// Top-level Kotlin functions that are not extensions. The plugin
    /// files them as methods once the file has a package, so they are
    /// told apart by their qualified name (`<package>.<name>`).
    top_level_fns: std::collections::HashSet<CallableId>,
    /// Classes declared outside any other: what `Foo()` constructs.
    top_level_classes: std::collections::HashSet<CallableId>,
    /// Kotlin file → (its package, its import paths).
    file_scope: HashMap<FileId, (String, std::collections::HashSet<String>)>,
    /// Classes and what they inherit, by path.
    pub(crate) scopes: crate::kotlin_scope::KotlinScopes,
    /// The sites whose receiver type propagation rewrote to a value's type.
    typed_sites: std::collections::HashSet<(FileId, u32)>,
    /// The files importing with `*` a package outside the tree that may
    /// hold Kotlin functions: one may be an overload of any name.
    open_star: std::collections::HashSet<FileId>,
}

impl KotlinExtensions {
    /// Whether `cid` can be what a Kotlin receiver call (`x.f()`) from
    /// `caller_file` reaches. Only a member or an extension is ever called
    /// through a receiver, so a top-level function that is not an extension
    /// never is. An extension is, only where Kotlin resolves it: declared
    /// in the calling file, imported by name, or top-level in the caller's
    /// own package or one it imports with `*` — a test helper `fun
    /// List<LikeModel>.isEqualTo(…)` in a package the caller never imports
    /// is not a candidate for `assertThat(x).isEqualTo(y)`.
    fn receiver_call_target(
        &self,
        graph: &Graph,
        cid: CallableId,
        caller_file: FileId,
        direct_imports: &HashMap<String, Vec<String>>,
    ) -> bool {
        if !self.ids.contains(&cid) {
            return !self.top_level_fns.contains(&cid);
        }
        let Some(c) = graph.callables.get(&cid) else {
            return true;
        };
        if c.file == caller_file {
            return true;
        }
        if !crate::kotlin_scope::seen_from_other_files(graph, c) {
            return false;
        }
        if direct_imports.get(&c.simple_name).is_some_and(|qns| {
            qns.iter()
                .any(|q| kotlin_import_path(q) == c.qualified_name)
        }) {
            return true;
        }
        let Some(pkg) = self.top_level_pkg.get(&cid) else {
            return false;
        };
        self.file_scope
            .get(&caller_file)
            .is_some_and(|(own, imports)| own == pkg || imports.contains(pkg))
    }
}

impl KotlinExtensions {
    /// The package a top-level Kotlin function, extension or class `cid`
    /// is declared in; `None` for anything else (a member, a local).
    fn top_level_package<'a>(
        &'a self,
        graph: &'a Graph,
        cid: CallableId,
    ) -> Option<&'a str> {
        if let Some(p) = self.top_level_pkg.get(&cid) {
            return Some(p.as_str());
        }
        if !self.top_level_fns.contains(&cid) && !self.top_level_classes.contains(&cid) {
            return None;
        }
        let c = graph.callables.get(&cid)?;
        Some(self.file_scope.get(&c.file).map_or("", |(p, _)| p.as_str()))
    }

    /// Whether `cid` is a top-level class or function (not an extension,
    /// which needs a receiver) of the package `caller_file` declares, in another
    /// file: what a bare call reaches with no import.
    fn same_package_top_level(
        &self,
        graph: &Graph,
        cid: CallableId,
        caller_file: FileId,
    ) -> bool {
        if !self.top_level_fns.contains(&cid) && !self.top_level_classes.contains(&cid) {
            return false;
        }
        let Some(c) = graph.callables.get(&cid) else {
            return false;
        };
        if c.file == caller_file || !crate::kotlin_scope::seen_from_other_files(graph, c)
        {
            return false;
        }
        let (Some((own, _)), Some((theirs, _))) = (
            self.file_scope.get(&caller_file),
            self.file_scope.get(&c.file),
        ) else {
            return false;
        };
        own == theirs
    }

    /// Whether `cid` is a top-level class or function of a package
    /// `caller_file` imports with `*`.
    fn star_imported_top_level(
        &self,
        graph: &Graph,
        cid: CallableId,
        caller_file: FileId,
    ) -> bool {
        !self.ids.contains(&cid)
            && self.top_level_package(graph, cid).is_some_and(|pkg| {
                self.file_scope
                    .get(&caller_file)
                    .is_some_and(|(_, imports)| imports.contains(pkg))
            })
            && graph
                .callables
                .get(&cid)
                .is_some_and(|c| crate::kotlin_scope::seen_from_other_files(graph, c))
    }

    /// Whether a bare call in `caller_file` can reach `cid`: anything but
    /// a top-level function, extension or class can (a member is judged
    /// elsewhere); one of those only when it is declared in the calling
    /// file or its package, imported by name, or its package imported
    /// whole.
    fn top_level_in_scope(
        &self,
        graph: &Graph,
        cid: CallableId,
        caller_file: FileId,
        direct_imports: &HashMap<String, Vec<String>>,
    ) -> bool {
        let Some(pkg) = self.top_level_package(graph, cid) else {
            return true;
        };
        let Some(c) = graph.callables.get(&cid) else {
            return true;
        };
        if c.file == caller_file {
            return true;
        }
        if !crate::kotlin_scope::seen_from_other_files(graph, c) {
            return false;
        }
        // `import p.Obj.f`, with an `Obj` that did not parse as a whole: its
        // members are read as the package's.
        let without_owner = |q: &str| {
            let mut p = q.rsplitn(3, '.');
            let (f, _, rest) = (p.next()?, p.next()?, p.next()?);
            Some(format!("{rest}.{f}"))
        };
        if direct_imports.get(&c.simple_name).is_some_and(|qns| {
            qns.iter().any(|q| {
                kotlin_import_path(q) == c.qualified_name
                    || without_owner(q).is_some_and(|q| q == c.qualified_name)
            })
        }) {
            return true;
        }
        self.file_scope
            .get(&caller_file)
            .is_none_or(|(own, imports)| own == pkg || imports.contains(pkg))
    }
}

impl KotlinExtensions {
    /// The type of `r`'s receiver: a class name (`type_hints` wrote it),
    /// a string literal, or `this`.
    pub(crate) fn receiver_type(
        &self,
        caller: &cgg_core::graph::CallableNode,
        r: &cgg_core::RefRecord,
    ) -> Named {
        let rh = r.receiver_hint.trim();
        if rh == "\"\"" {
            return Named::Std("String".to_string());
        }
        let last = rh.rsplit('.').next().unwrap_or(rh);
        // `Foo.ext()` is on `Foo`'s companion, unless `Foo` was a value's
        // type: a name the call wrote is no value.
        if !last.starts_with(char::is_uppercase) {
            return Named::Unknown;
        }
        self.scopes.named(
            caller.file,
            caller
                .qualified_name
                .rsplit_once('.')
                .map_or("", |(p, _)| p),
            rh,
        )
    }

    /// Whether the receiver of `r` is known to be a value of a type: one
    /// built in place, or a variable whose declaration in scope types it.
    fn receiver_is_typed(&self, caller_file: FileId, r: &cgg_core::RefRecord) -> bool {
        !r.weak_receiver_type
            && (r.typed_receiver
                || r.receiver_hint == "\"\""
                || self.typed_sites.contains(&(caller_file, r.site_byte)))
    }

    /// Whether the receiver of `r` tells the overload `x` from `c`, the one
    /// its type picked: extensions on two types share a name, no more.
    fn takes_alike(
        &self,
        graph: &Graph,
        caller: Option<CallableId>,
        r: &cgg_core::RefRecord,
        c: CallableId,
        x: CallableId,
    ) -> bool {
        if r.receiver_hint.is_empty() || !self.ids.contains(&c) || !self.ids.contains(&x)
        {
            return true;
        }
        let get = |id: &CallableId| graph.callables.get(id);
        let (Some(caller), Some(c), Some(x)) =
            (caller.as_ref().and_then(get), get(&c), get(&x))
        else {
            return true;
        };
        let ty = self.receiver_type(caller, r);
        ty == Named::Unknown
            || self.scopes.extension_takes(c, &ty) == self.scopes.extension_takes(x, &ty)
    }

    /// How near the calling file's scopes put the extension `c`: declared
    /// around the caller or imported by name, of the package, or brought
    /// by a star import.
    fn extension_rank(
        &self,
        graph: &Graph,
        c: &cgg_core::graph::CallableNode,
        caller_file: FileId,
        direct_imports: &HashMap<String, Vec<String>>,
    ) -> u8 {
        let named = |qns: &Vec<String>| {
            qns.iter()
                .any(|q| kotlin_import_path(q) == c.qualified_name)
        };
        if !self.top_level_pkg.contains_key(&c.id)
            || direct_imports.get(&c.simple_name).is_some_and(named)
        {
            0
        } else if c.file == caller_file
            || self.file_scope.get(&caller_file).is_some_and(|(own, _)| {
                Some(own.as_str()) == self.top_level_package(graph, c.id)
            })
        {
            1
        } else {
            2
        }
    }

    /// The extensions among `cids` a value of type `ty` takes from
    /// `caller_file`, of the nearest scope that has one: those on `ty`
    /// itself, else those on a supertype. The flag says one callable, on
    /// `ty` itself, and no other that near might take the value.
    pub(crate) fn on_type(
        &self,
        graph: &Graph,
        ty: &Named,
        cids: &[CallableId],
        caller_file: FileId,
        direct_imports: &HashMap<String, Vec<String>>,
        fit: &OverloadFit<'_>,
    ) -> Option<(Vec<CallableId>, bool)> {
        // By rank: on the type, on a supertype, not known.
        let mut found: [(Vec<CallableId>, Vec<CallableId>, bool); 3] = Default::default();
        for &c in cids {
            if !self.ids.contains(&c)
                || !self.receiver_call_target(graph, c, caller_file, direct_imports)
                || !fit.any_fits(graph, &[c])
            {
                continue;
            }
            let Some(n) = graph.callables.get(&c) else {
                continue;
            };
            let rank = self.extension_rank(graph, n, caller_file, direct_imports);
            let (exact, wider, maybe) = &mut found[rank as usize];
            match self.scopes.extension_takes(n, ty) {
                Takes::Exactly => exact.push(c),
                Takes::Supertype => wider.push(c),
                Takes::Maybe => *maybe = true,
                Takes::Never => {}
            }
        }
        let mut doubt = false;
        for (exact, wider, maybe) in found {
            doubt |= maybe;
            if exact.is_empty() {
                if !wider.is_empty() {
                    return Some((wider, false));
                }
                continue;
            }
            let exact = crate::dispatch::without_kotlin_actuals(graph, exact);
            let one = exact.len() == 1 && !doubt;
            return Some((exact, one));
        }
        None
    }
}

/// Whether a Kotlin declaration's signature declares an extension:
/// `fun Foo.ext(`, `private fun <T> List<T>.ext(`, `suspend fun
/// CoroutineScope.ext(` — a receiver type and a `.` in front of the name.
pub(crate) fn is_kotlin_extension(sig: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    // Annotations come first in the signature; the declaration starts
    // at the `fun` keyword.
    let Some(fun_at) = sig.match_indices("fun").map(|(i, _)| i).find(|&i| {
        let before = sig[..i].chars().next_back();
        let after = sig[i + 3..].chars().next();
        before.is_none_or(|c| c.is_whitespace())
            && after.is_some_and(|c| c.is_whitespace() || c == '<')
    }) else {
        return false;
    };
    let decl = &sig[fun_at + 3..];
    let Some(at) = decl.find(&format!("{name}(")) else {
        return false;
    };
    decl[..at].trim_end().ends_with('.')
}

/// Step 0b of `try_resolve_ref`: the Kotlin extension functions named
/// `r.name` that are in scope at the call — declared in the calling file,
/// or bound by an explicit import of that name — unless the receiver is a
/// type the workspace declares a member of that name on.
fn kotlin_extension_in_scope(
    r: &cgg_core::RefRecord,
    caller_file: FileId,
    ext: &KotlinExtensions,
    direct_imports: &HashMap<String, Vec<String>>,
    by_qn: &HashMap<(String, String), CallableId>,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Option<Vec<CallableId>> {
    if ext.ids.is_empty() {
        return None;
    }
    let rh = r.receiver_hint.trim();
    let owner = rh.rsplit('.').next().unwrap_or(rh);
    if owner.starts_with(char::is_uppercase)
        && by_owner_method
            .get(&("kotlin".to_string(), owner.to_string(), r.name.clone()))
            .is_some_and(|c| !c.is_empty())
    {
        return None;
    }
    let mut out: Vec<CallableId> = ext
        .by_file
        .get(&(caller_file, r.name.clone()))
        .cloned()
        .unwrap_or_default();
    for qn in direct_imports.get(&r.name).into_iter().flatten() {
        if let Some(cid) = by_qn.get(&("kotlin".to_string(), kotlin_import_path(qn)))
            && ext.ids.contains(cid)
            && !out.contains(cid)
        {
            out.push(*cid);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// An imported Kotlin path as the plugin names the callable it denotes.
/// A member of a class's default companion object is imported through it
/// (`okhttp3.HttpUrl.Companion.toHttpUrl`) but extracted without it
/// (`okhttp3.HttpUrl.toHttpUrl`): the plugin gives a companion object no
/// scope of its own.
fn kotlin_import_path(path: &str) -> String {
    path.replace(".Companion.", ".")
}

/// Whether a receiver is Python's `super()` / Ruby's bare `super`.
///
/// It reaches the resolver verbatim, and `super()` starts with a
/// lowercase letter — so the duck-typing step read it as a variable name
/// and fanned out over every callable with that method name, the calling
/// class's own override included.
fn is_super_receiver(lang: &str, rh: &str) -> bool {
    let rh = rh.trim();
    rh == "super"
        || rh == "super()"
        || rh.starts_with("super(")
        || (lang == "ql" && super_qualifier(rh).is_some())
}

/// `X.super.m()` — the explicit base qualifier of a super call. QL
/// writes the base before `super` to pick it out when several bases (or
/// copies of one short name) exist.
fn super_qualifier(rh: &str) -> Option<&str> {
    rh.trim()
        .strip_suffix(".super")
        .map(str::trim)
        .filter(|q| !q.is_empty())
}

/// Whether a qualified name's owner path is `q` or below it, with `::`
/// and `.` read alike.
fn path_ends_with(path: &str, q: &str) -> bool {
    let p = path.replace('.', "::");
    let q = q.replace('.', "::");
    p == q || p.ends_with(&format!("::{q}"))
}

/// QL classes with the bases each declares as written, for a qualified
/// `X.super.m()` or a path-qualified receiver. `by_last` keys every class
/// by its path's last segment, so the classes a written name can mean are
/// found without a scan, in path then file order (deterministic).
#[derive(Default)]
struct QlBasePaths {
    classes: Vec<QlClass>,
    by_last: HashMap<(String, String), Vec<usize>>,
}

struct QlClass {
    path: String,
    bases: Vec<String>,
    file: FileId,
}

impl QlBasePaths {
    fn insert(&mut self, lang: &str, path: &str, bases: &[String], file: FileId) {
        self.by_last
            .entry((lang.to_string(), last_path_segment(path)))
            .or_default()
            .push(self.classes.len());
        self.classes.push(QlClass {
            path: path.to_string(),
            bases: bases.to_vec(),
            file,
        });
    }

    fn finish(&mut self) {
        let classes = &self.classes;
        for idx in self.by_last.values_mut() {
            idx.sort_by(|a, b| {
                (&classes[*a].path, classes[*a].file)
                    .cmp(&(&classes[*b].path, classes[*b].file))
            });
        }
    }

    /// The classes a type written `q` in `written_in` can be: those at
    /// exactly that path, else those whose path ends with it; the ones
    /// `written_in` declares when there are any (QL's lexical scope).
    fn classes_named(&self, lang: &str, q: &str, written_in: FileId) -> Vec<&QlClass> {
        let Some(idx) = self.by_last.get(&(lang.to_string(), last_path_segment(q)))
        else {
            return Vec::new();
        };
        let all: Vec<&QlClass> = idx.iter().map(|i| &self.classes[*i]).collect();
        let exact: Vec<&QlClass> = all.iter().copied().filter(|c| c.path == q).collect();
        let named = if exact.is_empty() {
            all.into_iter()
                .filter(|c| path_ends_with(&c.path, q))
                .collect()
        } else {
            exact
        };
        let local: Vec<&QlClass> = named
            .iter()
            .copied()
            .filter(|c| c.file == written_in)
            .collect();
        if local.is_empty() { named } else { local }
    }
}

/// The last `::`/`.` segment of a path.
fn last_path_segment(path: &str) -> String {
    let p = path.replace('.', "::");
    p.rsplit("::").next().unwrap_or(&p).trim().to_string()
}

/// `X.super.m()`: the first `m` up the named base's chain. Only classes
/// declared at `q`'s path (or below it) can be the base — the short-name
/// index alone would take any same-named class.
#[allow(clippy::too_many_arguments)]
fn resolve_qualified_super(
    lang: &str,
    caller_file: FileId,
    q: &str,
    method: &str,
    graph: &Graph,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    base_paths_by_owner: &QlBasePaths,
    module_aliases: &HashMap<String, String>,
) -> Option<Vec<CallableId>> {
    let q = q.trim();
    // `module Impl = Make<Input>;` / `import X as D`: the written head is
    // an alias, not the module's own name.
    let aliased;
    let q = match q.split_once("::") {
        Some((head, rest)) => match module_aliases.get(head) {
            Some(target) => {
                aliased = format!("{target}::{rest}");
                aliased.as_str()
            }
            None => q,
        },
        None => match module_aliases.get(q) {
            Some(target) => {
                aliased = target.clone();
                aliased.as_str()
            }
            None => q,
        },
    };
    // The named base itself, not its short name, is the anchor: a
    // candidate must be declared under that path, so a same-named copy
    // elsewhere cannot answer. `B.super.m()` is `m` as `B` sees it: `B`'s
    // own definition first, then up `B`'s chain. Each name is read in the
    // file that writes it (the caller's for `B`, a class's own for its
    // bases), so a short name the file declares is that file's class.
    let members = |class: &QlClass| -> Vec<CallableId> {
        let last = last_path_segment(&class.path);
        by_owner_method
            .get(&(lang.to_string(), last, method.to_string()))
            .map(|cids| {
                cids.iter()
                    .copied()
                    .filter(|c| {
                        graph.callables.get(c).is_some_and(|n| {
                            n.file == class.file
                                && crate::names::split_last_segment(&n.qualified_name)
                                    .is_some_and(|(p, _)| p == class.path)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut frontier: Vec<(String, FileId)> = vec![(q.to_string(), caller_file)];
    let mut out: Vec<CallableId> = Vec::new();
    let mut seen: std::collections::BTreeSet<(String, FileId)> =
        std::collections::BTreeSet::new();
    let mut first = true;
    for _ in 0..8 {
        let mut next: Vec<(String, FileId)> = Vec::new();
        for (t, written_in) in std::mem::take(&mut frontier) {
            let classes = base_paths_by_owner.classes_named(lang, &t, written_in);
            if classes.is_empty() && first {
                // A type cgg records no class for (an alias it cannot
                // follow): its members by path, as written.
                let last = last_path_segment(&t);
                for c in by_owner_method
                    .get(&(lang.to_string(), last, method.to_string()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                {
                    let under = graph.callables.get(c).and_then(|n| {
                        crate::names::split_last_segment(&n.qualified_name)
                            .map(|(p, _)| p)
                    });
                    if under.is_some_and(|p| path_ends_with(p, &t)) && !out.contains(c) {
                        out.push(*c);
                    }
                }
            }
            for class in classes {
                if !seen.insert((class.path.clone(), class.file)) {
                    continue;
                }
                let found = members(class);
                if found.is_empty() {
                    next.extend(class.bases.iter().map(|b| (b.clone(), class.file)));
                }
                for c in found {
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
        }
        first = false;
        if !out.is_empty() || next.is_empty() {
            break;
        }
        frontier = next;
    }
    (!out.is_empty()).then_some(out)
}

/// Drop the calling class's own methods from a `super()` candidate set.
///
/// `super().m()` means *explicitly not* this class's `m`. Resolving to it
/// produced a false edge and, where the subclass method also called the
/// one containing the `super()` call, a phantom cycle that reads as
/// infinite recursion. When the base is outside the analyzed tree this
/// leaves nothing, which is the correct answer — §8: never manufacture
/// an edge.
fn without_own_class(
    graph: &Graph,
    lang: &str,
    method: &str,
    caller_qn: Option<&str>,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    cids: Vec<CallableId>,
) -> Option<Vec<CallableId>> {
    // Compare the full owner path, not the bare name. QL's explicit
    // form can name a base whose short name IS the calling class's
    // (`class Container extends Impl::Container` calling
    // `Impl::Container.super.toString()`): a bare-name test dropped the
    // only candidate as "its own" method.
    let own = caller_qn.and_then(crate::names::owner_from_qn)?;
    let mine =
        by_owner_method.get(&(lang.to_string(), own.to_string(), method.to_string()));
    let Some(_mine) = mine else { return Some(cids) };
    if lang != "ql" {
        // Released behaviour: a bare owner name. Only QL needs the full
        // path, for `class C extends Impl::C`.
        let kept: Vec<CallableId> = cids
            .into_iter()
            .filter(|c| !mine.is_some_and(|m| m.contains(c)))
            .collect();
        return if kept.is_empty() { None } else { Some(kept) };
    }
    let (own_path, _) = crate::names::split_last_segment(caller_qn?)?;
    let own_path = own_path.replace('.', "::");
    let kept: Vec<CallableId> = cids
        .into_iter()
        .filter(|c| {
            let theirs = graph
                .callables
                .get(c)
                .and_then(|n| crate::names::split_last_segment(&n.qualified_name))
                .map(|(p, _)| p.replace('.', "::"));
            theirs.as_deref() != Some(own_path.as_str())
        })
        .collect();
    if kept.is_empty() { None } else { Some(kept) }
}

/// Whether a Rust candidate turned up by the step-1d global by-simple-name
/// fallback or the step-5 duck-typed fan-out is actually reachable from
/// the caller, under Rust's own visibility rule. Neither fan-out consults
/// `visibility` today, so both were free to point at a private helper in
/// an unrelated file — measured at 797 medium edges on cgg-self, of
/// which 550 land in another file's `mod tests` (VERIFIED.md §1d).
///
/// A private (`visibility` empty) item is visible only within its own
/// file or from a *descendant* module of the one that declares it —
/// i.e. the candidate's module path must be an ancestor of (or equal
/// to) the caller's. `mod tests` is stricter still: even a `pub` helper
/// living under a `::tests::` segment is written for that module's own
/// use, so it is dropped unless the caller's own qualified name shares
/// that exact `::tests::` prefix.
///
/// A concrete trait-impl method (`<Type as Trait>::method`) is exempt
/// from both rules — its callability follows the trait it implements,
/// not the enclosing module, and cgg has no separate model for that.
/// So is a `macro_rules!` item: `rust.rs`'s `record_macro` (~758-785)
/// files it as `Vis::Private` with no real module-privacy meaning — a
/// macro is either exported (`#[macro_export]`, crate-global) or reached
/// through the `use` that brought it into scope, never through the
/// module-nesting rule an ordinary item follows — and marks it with the
/// `"macro"` attribute for exactly this kind of downstream distinction.
/// Whether a Rust function's signature (`fn m(&mut self, x: u32)`) takes
/// a `self` receiver — `self`, `mut self`, `&self`, `&'a mut self`,
/// `self: Box<Self>` — first: `Some(true)`, `Some(false)` for any other
/// parameter list, `None` when the signature cannot be read (no `fn`, no
/// parameter list), which no caller may read as either.
pub(crate) fn rust_takes_self(sig: &str) -> Option<bool> {
    // `fn` as a word, then the name, then generics, then `(`.
    let at = sig.match_indices("fn").find(|(i, _)| {
        let before = sig[..*i].chars().next_back();
        let after = sig[i + 2..].chars().next();
        before.is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
            && after.is_some_and(char::is_whitespace)
    })?;
    let rest = &sig[at.0 + 2..];
    let bytes = rest.as_bytes();
    let mut depth = 0i32;
    let mut open = None;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' => depth += 1,
            // `->` inside a bound (`F: Fn(u32) -> u32`) closes nothing.
            b'>' if i == 0 || bytes[i - 1] != b'-' => depth -= 1,
            b'(' if depth == 0 => {
                open = Some(i);
                break;
            }
            b'{' | b';' => return None,
            _ => {}
        }
    }
    let params = &rest[open? + 1..];
    // The first parameter: up to a `,` or `)` outside any bracket.
    let mut depth = 0i32;
    let mut end = None;
    let pb = params.as_bytes();
    for (i, &b) in pb.iter().enumerate() {
        match b {
            b'(' | b'[' | b'<' => depth += 1,
            b'>' if i > 0 && pb[i - 1] == b'-' => {}
            b')' | b']' | b'>' if depth > 0 => depth -= 1,
            b',' | b')' if depth == 0 => {
                end = Some(i);
                break;
            }
            _ => {}
        }
    }
    let first = params[..end?].trim();
    let first = first.strip_prefix('&').unwrap_or(first).trim_start();
    // A lifetime (`&'a self`).
    let first = match first.strip_prefix('\'') {
        Some(l) => l
            .trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
            .trim_start(),
        None => first,
    };
    let first = first
        .strip_prefix("mut")
        .filter(|r| r.starts_with(char::is_whitespace))
        .map_or(first, str::trim_start);
    Some(
        first.strip_prefix("self").is_some_and(|r| {
            r.trim_start().is_empty() || r.trim_start().starts_with(':')
        }),
    )
}

/// The candidates a bare Rust name can mean by the `use`s in effect: a
/// name of another module needs one. A glob naming a candidate's module
/// picks it; with no glob at all, only the caller's own and enclosing
/// modules are left. A glob of anything else may re-export any of them.
fn rust_bare_in_scope(
    graph: &Graph,
    cids: Vec<CallableId>,
    name: &str,
    caller: Option<&cgg_core::graph::CallableNode>,
    direct_imports: &HashMap<String, Vec<String>>,
) -> Vec<CallableId> {
    let Some(caller) = caller else { return cids };
    if direct_imports.contains_key(name)
        || !crate::rust_modules::scoped_by_module(&caller.attributes)
    {
        return cids;
    }
    let globs: Vec<&str> = direct_imports
        .get("*")
        .into_iter()
        .flatten()
        .filter_map(|g| g.strip_suffix("::*").or(g.strip_suffix('*')))
        .collect();
    let module = |c: &CallableId| {
        let n = graph.callables.get(c)?;
        (crate::rust_modules::scoped_by_module(&n.attributes)
            && !n.qualified_name.contains('<'))
        .then(|| n.qualified_name.rsplit_once("::").map_or("", |(m, _)| m))
    };
    let opened = |m: &str| {
        globs.iter().any(|g| {
            let mut path = *g;
            while let Some(rest) = ["crate::", "self::", "super::"]
                .iter()
                .find_map(|h| path.strip_prefix(h))
            {
                path = rest;
            }
            !matches!(path, "" | "crate" | "self" | "super")
                && m.strip_suffix(path)
                    .is_some_and(|r| r.is_empty() || r.ends_with("::"))
        })
    };
    let named: Vec<CallableId> = cids
        .iter()
        .copied()
        .filter(|c| module(c).is_some_and(opened))
        .collect();
    if !named.is_empty() {
        return named;
    }
    if !globs.is_empty() {
        return cids;
    }
    let around = |m: &str| {
        caller
            .qualified_name
            .strip_prefix(m)
            .is_some_and(|r| m.is_empty() || r.starts_with("::"))
    };
    cids.into_iter()
        .filter(|c| module(c).is_none_or(around))
        .collect()
}

/// Whether a value of the builtin type `ty` may have the method `c`: not
/// an impl for another type, nor an inherent method (no crate but `core`
/// writes one on a builtin). A type parameter's impl may be its own.
fn rust_builtin_has(c: &cgg_core::graph::CallableNode, ty: &str) -> bool {
    let Some(target) = c
        .qualified_name
        .rsplit_once(" as ")
        .and_then(|(l, _)| l.rsplit_once('<'))
        .map(|(_, t)| t.trim_start_matches('&').trim())
    else {
        // A trait's own items are written without one.
        return c.kind != CallableKind::Method || c.visibility.is_empty();
    };
    target == ty
        || ty == "String" && target == "str"
        || target.len() == 1
        || target.contains(['>', '['])
}

fn rust_candidate_reachable(
    graph: &Graph,
    cid: CallableId,
    caller_file: FileId,
    caller_qn: Option<&str>,
    direct_imports: &HashMap<String, Vec<String>>,
) -> bool {
    let Some(c) = graph.callables.get(&cid) else {
        return true;
    };
    if c.qualified_name.contains('<') && c.qualified_name.contains(" as ") {
        return true;
    }
    if c.attributes.iter().any(|a| a == "macro") {
        return true;
    }
    if let Some(cut) = c.qualified_name.find("::tests::") {
        let prefix = &c.qualified_name[..cut + "::tests::".len()];
        let caller_shares = caller_qn.is_some_and(|q| q.starts_with(prefix));
        // A glob (`use a::b::tests::*;`) or an exact single-item import
        // (`use a::b::tests::name;`) of this candidate's own tests
        // module makes it legitimately callable even from a file whose
        // own qualified name shares none of that prefix — the `::tests`
        // rule exists to catch an *accidental* same-simple-name fan-out,
        // not to override an import the caller wrote on purpose.
        let glob = format!("{prefix}*");
        // An import path is stored verbatim (`cross_file.rs`'s "use" arm
        // does not resolve `crate::`), so `use crate::builder::tests::*;`
        // is recorded as literally `"crate::builder::tests::*"` while the
        // candidate's own qualified name carries the *resolved* crate
        // root (`"vmm::builder::tests::..."`). Rewrite a leading `crate`
        // segment with the caller's own crate root (its qualified name's
        // first segment) before comparing, or this glob never matches —
        // measured on llmitm-v5: `default_kernel_cmdline` stayed short 4
        // of 17 edges until this rewrite, all four from files that
        // `use crate::builder::tests::*;`.
        let crate_root = caller_qn.and_then(|q| q.split("::").next());
        let imported = direct_imports.values().flatten().any(|p| {
            let rewritten = match (crate_root, p.as_str()) {
                (Some(root), "crate") => root.to_string(),
                (Some(root), rest) if rest.starts_with("crate::") => {
                    format!("{root}{}", &rest["crate".len()..])
                }
                _ => p.clone(),
            };
            rewritten == c.qualified_name || rewritten == glob
        });
        if !caller_shares && !imported {
            return false;
        }
    }
    // The normalized `vis` enum, not the raw `visibility` string: a
    // trait item's `visibility` is empty whether it is truly private or
    // merely inherited from a trait declared elsewhere, and the two
    // must not be conflated. `rust.rs` (~514-528) records `Vis::Unknown`
    // — deliberately, "an absent token here means inherited, not
    // private" — for exactly this case, so only `Vis::Private` is the
    // signal this rule may act on. `Vis::Unknown` (trait items) and
    // `Vis::Internal` (`pub(crate)`) both stay reachable.
    if c.vis == cgg_core::Vis::Private && c.file != caller_file {
        let candidate_module = c
            .qualified_name
            .rfind("::")
            .map(|i| &c.qualified_name[..i])
            .unwrap_or("");
        let caller_module = caller_qn
            .and_then(|q| q.rfind("::").map(|i| &q[..i]))
            .unwrap_or("");
        let is_ancestor = candidate_module.is_empty()
            || caller_module == candidate_module
            || caller_module.starts_with(&format!("{candidate_module}::"));
        if !is_ancestor {
            return false;
        }
    }
    true
}

/// Callables sharing one qualified name across several files — copies
/// (an Erlang module vendored in test data, a Zig `assert` repeated in a
/// test case, OCaml locals named alike) — narrowed by evidence to one: the
/// copy in the module the file imports (its path, segment-aligned), else
/// the caller's own file, else the one in its directory. `None`: copies
/// with no evidence singling one out — ambiguous, so nothing binds. Candidates under
/// distinct qualified names pass through; when some candidate sits in an
/// imported module exactly, only those stay.
fn narrow_copies(
    graph: &Graph,
    cids: &[CallableId],
    caller_file: FileId,
    module_files: &[String],
    exact_only: bool,
) -> Option<Vec<CallableId>> {
    let mut uniq: Vec<CallableId> = Vec::new();
    for c in cids {
        if !uniq.contains(c) {
            uniq.push(*c);
        }
    }
    let path_of = |c: &CallableId| {
        graph
            .callables
            .get(c)
            .and_then(|n| graph.files.get(&n.file))
            .map(|f| f.path.to_string_lossy().to_ascii_lowercase())
    };
    let in_module = |c: &CallableId| {
        path_of(c).is_some_and(|p| {
            let stem = match p.rsplit_once('.') {
                Some((st, ext)) if !ext.contains('/') => st,
                _ => p.as_str(),
            };
            module_files.iter().any(|m| {
                [stem, p.as_str()]
                    .iter()
                    .any(|x| *x == m || x.ends_with(&format!("/{m}")))
            })
        })
    };
    let exact: Vec<CallableId> = uniq.iter().copied().filter(in_module).collect();
    // Copies of the very module the call names (`cerl:f` in three
    // `cerl.erl` files), as opposed to same-named callables elsewhere.
    let module_copies = !exact.is_empty();
    if !exact.is_empty() || exact_only {
        uniq = exact;
    }
    let caller_dir = graph
        .files
        .get(&caller_file)
        .and_then(|f| f.path.parent().map(|p| p.to_path_buf()));
    let mut out: Vec<CallableId> = Vec::new();
    let mut seen_qn: Vec<&str> = Vec::new();
    for c in &uniq {
        let Some(n) = graph.callables.get(c) else {
            continue;
        };
        let qn = n.qualified_name.as_str();
        if seen_qn.contains(&qn) {
            continue;
        }
        seen_qn.push(qn);
        let group: Vec<CallableId> = uniq
            .iter()
            .copied()
            .filter(|x| {
                graph
                    .callables
                    .get(x)
                    .is_some_and(|m| m.qualified_name == qn)
            })
            .collect();
        if group.len() == 1 {
            out.push(group[0]);
            continue;
        }
        // A copy is a file: the callables one file declares under the
        // name (overloads, clauses of one function) stay together.
        let file_of = |x: &CallableId| graph.callables.get(x).map(|m| m.file);
        let mut files: Vec<FileId> = Vec::new();
        for f in group.iter().filter_map(file_of) {
            if !files.contains(&f) {
                files.push(f);
            }
        }
        let near: Vec<FileId> = files
            .iter()
            .copied()
            .filter(|f| {
                graph
                    .files
                    .get(f)
                    .and_then(|f| f.path.parent())
                    .map(|p| p.to_path_buf())
                    == caller_dir
            })
            .collect();
        // A copy kept as test data (`test/…_SUITE_data/src/cerl.erl`) is
        // called from beside it, which `near` covers; from anywhere else,
        // the one copy that is not test code.
        let is_test =
            |f: &FileId| graph.files.get(f).is_some_and(|f| f.test_role.is_some());
        let shipped: Vec<FileId> = if module_copies {
            files.iter().copied().filter(|f| !is_test(f)).collect()
        } else {
            Vec::new()
        };
        // One copy the evidence singles out; several in the caller's own
        // directory are as ambiguous as several anywhere, and stay unbound.
        let chosen = if let [one] = files.as_slice() {
            Some(*one)
        } else if files.contains(&caller_file) {
            Some(caller_file)
        } else if let [one] = near.as_slice() {
            Some(*one)
        } else if let [one] = shipped.as_slice() {
            Some(*one)
        } else {
            None
        };
        if let Some(f) = chosen {
            out.extend(group.iter().copied().filter(|x| file_of(x) == Some(f)));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A lookup by a bare qualified name (`f` for a language whose qualified
/// names carry no module).
enum BareQn {
    Found(Vec<CallableId>),
    /// Several callables carry the name and nothing tells them apart.
    Ambiguous,
    Missing,
}

/// The bare-name fallback through a module alias. One callable carrying
/// the name binds as before; several are copies, narrowed by the aliased
/// module's path, the caller's file and directory (`narrow_copies`) —
/// never picked by the order they were indexed in.
#[allow(clippy::too_many_arguments)]
fn bare_qn_lookup(
    graph: &Graph,
    lang: &str,
    name: &str,
    modules: &[&str],
    caller_file: FileId,
    by_qn: &HashMap<(String, String), CallableId>,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    reexports: &HashMap<(String, String), String>,
    qn_collisions: &std::collections::HashSet<(String, String)>,
) -> BareQn {
    if !qn_collisions.contains(&(lang.to_string(), name.to_string())) {
        return match lookup_with_reexports(lang, name, by_qn, reexports) {
            Some(cid) => BareQn::Found(vec![cid]),
            None => BareQn::Missing,
        };
    }
    let copies: Vec<CallableId> = by_simple
        .get(&(lang.to_string(), name.to_string()))
        .map(|v| {
            v.iter()
                .copied()
                .filter(|c| {
                    graph
                        .callables
                        .get(c)
                        .is_some_and(|n| n.qualified_name == name)
                })
                .collect()
        })
        .unwrap_or_default();
    let mut module_files: Vec<String> = Vec::new();
    for m in modules {
        let m = m.trim().to_ascii_lowercase();
        if !m.is_empty() {
            module_files.push(m.replace('.', "/"));
            module_files.push(m);
        }
    }
    match narrow_copies(graph, &copies, caller_file, &module_files, false) {
        Some(cids) => BareQn::Found(cids),
        None => BareQn::Ambiguous,
    }
}

/// What a bare call's scope is judged by: the call, where it is written,
/// and the calling file's import tables.
#[derive(Clone, Copy)]
struct BareScope<'s> {
    r: &'s cgg_core::RefRecord,
    caller: Option<CallableId>,
    caller_file: FileId,
    caller_qn: Option<&'s str>,
    module_aliases: &'s HashMap<String, String>,
    direct_imports: &'s HashMap<String, Vec<String>>,
    unqualified_prefixes: &'s [String],
    bases_by_owner: &'s HashMap<(String, String), Vec<String>>,
    /// Scala: the objects the file wildcard-imports, with their bases
    /// (computed once per file).
    scala_wild: &'s std::collections::BTreeSet<String>,
}

/// Languages besides Python whose definition found by name alone (step
/// 1d) is `high` only when an import of the name names its qualified
/// path ([`import_names_callee`]): an import that names something else
/// (`use ext::helper`, `import static lib.Util.helper`) vouches for
/// nothing found under the name elsewhere.
const IMPORT_NAMED_BY_NAME_LANGS: &[&str] = &[
    "typescript",
    "javascript",
    "rust",
    "kotlin",
    "groovy",
    "java",
    "scala",
    "dart",
    "swift",
    "csharp",
    "go",
    "php",
];

/// PHP: the one method of the tree an untyped receiver's call can name
/// (`$helper->describe()`, `$row->owner->label()`), as a guess by name.
///
/// PHP programs hold more objects of their libraries' classes than most,
/// so several same-named methods bind nothing: only a name one class of
/// the tree declares, callable from here (never another class's `private`
/// or `protected` method), and not one PHP's own classes answer
/// (`stdlib::PHP_UNTYPED_BUILTIN_METHODS`). The caller rules out a
/// receiver whose declared type the tree does not know.
fn php_lone_method(
    graph: &Graph,
    r: &cgg_core::RefRecord,
    caller_qn: Option<&str>,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    stub_ids: &std::collections::HashSet<CallableId>,
) -> Option<CallableId> {
    let path = r.receiver_hint.strip_prefix('$')?;
    if r.value_ref
        || r.typed_receiver
        || !path
            .split("->")
            .map(|s| s.trim_end_matches('?'))
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'))
        || cgg_core::stdlib::PHP_UNTYPED_BUILTIN_METHODS
            .contains(&r.name.to_ascii_lowercase().as_str())
    {
        return None;
    }
    let caller_owner = caller_qn.and_then(owner_from_qn);
    let methods: Vec<CallableId> = by_simple
        .get(&("php".to_string(), r.name.clone()))?
        .iter()
        .copied()
        .filter(|c| {
            graph.callables.get(c).is_some_and(|n| {
                let owner = owner_from_qn(&n.qualified_name);
                owner.is_some()
                    && (owner == caller_owner
                        || !n
                            .signature_hint
                            .split('(')
                            .next()
                            .unwrap_or("")
                            .split_whitespace()
                            .any(|w| matches!(w, "private" | "protected")))
            })
        })
        .collect();
    match methods.as_slice() {
        [one] => Some(*one),
        _ => {
            // An interface's declaration beside its one implementation.
            let mut bodies = methods.iter().filter(|c| !stub_ids.contains(c));
            bodies.next().copied().filter(|_| bodies.next().is_none())
        }
    }
}

/// Whether a Ruby class and everything it inherits or mixes in is
/// declared in the tree.
fn ruby_chain_in_tree(
    class: &str,
    ruby_classes: &std::collections::HashSet<&str>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> bool {
    let class = crate::names::split_last_segment(class).map_or(class, |(_, c)| c);
    with_ancestors("ruby", vec![class.to_string()], bases_by_owner)
        .iter()
        .all(|c| ruby_classes.contains(c.as_str()))
}

/// Whether an import the file writes for `name` vouches for `callee`,
/// a definition found by name alone: it names the callee's qualified
/// path ([`import_names_callee`]); in Rust, it is a path of the caller's
/// or the callee's crate (`use crate::util::f` re-exporting
/// `other_crate::future::f`, a `pub use` the lookup did not follow), or
/// names the callee's module or a module above it;
/// in JavaScript and TypeScript, whose qualified names carry no module,
/// it names the callee's file (`import f from "@scope/lib/f"` for
/// `packages/lib/f.ts`).
fn import_vouches(
    graph: &Graph,
    callee: &cgg_core::graph::CallableNode,
    paths: Option<&Vec<String>>,
    name: &str,
    caller_qn: Option<&str>,
    rust_heads: &RustPathVocab,
    caller_file: &cgg_core::FileId,
) -> bool {
    if import_names_callee(paths, name, &callee.qualified_name) {
        return true;
    }
    let Some(paths) = paths else {
        return false;
    };
    match callee.language.as_str() {
        "rust" => {
            let q: Vec<&str> = callee.qualified_name.split("::").collect();
            if q.last() != Some(&name) || q.len() < 2 {
                return false;
            }
            let module = &q[..q.len() - 1];
            let caller_crate = caller_qn.and_then(|c| c.split("::").next());
            let own_module: Option<String> =
                graph.files.get(&callee.file).and_then(|f| {
                    let tree = f.path_in_tree();
                    let path = std::path::Path::new(tree.as_ref());
                    let name = match path.file_stem()?.to_str()? {
                        "mod" | "lib" | "main" => path.parent()?.file_name()?.to_str()?,
                        stem => stem,
                    };
                    Some(name.to_string())
                });
            paths.iter().any(|p| {
                let segs: Vec<&str> = p.split("::").filter(|s| !s.is_empty()).collect();
                if segs.last() != Some(&name) || segs.len() < 2 {
                    return false;
                }
                // A path a crate of the workspace or a module in the
                // caller's scope heads (`crate::`, `self::`, `super::`, a
                // workspace crate's name, `mod m;` then `m::f`) names a
                // definition of the workspace: the compiler found the
                // name there, and the lookup found exactly one callable
                // of it, through a `pub use` or a module path it did not
                // follow. Only an import of a crate outside the tree
                // (`use ext::helper`) vouches for nothing.
                let head = segs[0];
                if matches!(head, "crate" | "self" | "super")
                    || Some(head) == caller_crate
                    || head == q[0]
                    || rust_heads.crate_roots.contains(head)
                    || rust_module_head_path(head, caller_qn, rust_heads).is_some()
                {
                    return true;
                }
                let want = &segs[..segs.len() - 1];
                // The import's module, as a whole-segment run of the
                // callee's module path (whole, or below a crate head the
                // qualified name spells otherwise: a `[lib] name`), or
                // the callee's own module, named by its file (`m.rs`,
                // `m/mod.rs`).
                let below_head = &want[1..];
                module.windows(want.len()).any(|w| w == want)
                    || (!below_head.is_empty()
                        && module.windows(below_head.len()).any(|w| w == below_head))
                    || want.last() == module.last()
                    || want
                        .last()
                        .is_some_and(|m| own_module.as_deref() == Some(*m))
            })
        }
        "javascript" | "typescript" => {
            let Some(file) = graph.files.get(&callee.file) else {
                return false;
            };
            let file = file.path_in_tree();
            let strip_ext = |s: &str| -> String {
                match s.rsplit_once('.') {
                    Some((
                        stem,
                        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts",
                    )) => stem.to_string(),
                    _ => s.to_string(),
                }
            };
            let mut f: Vec<String> = file.split('/').map(strip_ext).collect();
            if f.last().is_some_and(|l| l == "index") {
                f.pop();
            }
            paths.iter().any(|p| {
                // A default import is recorded as `<module>.default`, a
                // named one as `<module>.<name>`.
                let module = p
                    .strip_suffix(".default")
                    .or_else(|| p.strip_suffix(&format!(".{name}")))
                    .unwrap_or(p);
                let mut m: Vec<String> = module
                    .split('/')
                    .enumerate()
                    .filter(|(i, s)| {
                        !(s.is_empty()
                            || matches!(*s, "." | ".." | "~")
                            || *i == 0 && s.starts_with('@'))
                    })
                    .map(|(_, s)| strip_ext(s))
                    .collect();
                if m.last().is_some_and(|l| l == "index") {
                    m.pop();
                }
                // A relative import names one file: the one below the
                // importer's directory (`import f from "./index"`).
                if module == "."
                    || module == ".."
                    || module.starts_with("./")
                    || module.starts_with("../")
                {
                    let Some(from) = graph.files.get(caller_file) else {
                        return false;
                    };
                    let from = from.path_in_tree();
                    let mut dir: Vec<&str> = from.split('/').collect();
                    dir.pop();
                    for seg in module.split('/') {
                        match seg {
                            "" | "." => {}
                            ".." => {
                                dir.pop();
                            }
                            s => dir.push(s),
                        }
                    }
                    let mut want: Vec<String> = dir.into_iter().map(strip_ext).collect();
                    if want.last().is_some_and(|l| l == "index") {
                        want.pop();
                    }
                    return want == f;
                }
                !m.is_empty() && f.len() >= m.len() && f[f.len() - m.len()..] == m[..]
            })
        }
        _ => false,
    }
}

/// Whether every import of a name is a Rust path headed by a crate
/// outside the tree: `std`/`core`/`alloc`, or a dependency the caller's
/// manifest declares, and never `crate`/`self`/`super`, a crate root or a
/// module of the tree. Positive evidence only: a head that is none of
/// these (a module the index names differently, `mod utils;` in a test
/// target) keeps its reading. No import at all is not such a path.
fn rust_imports_only_outside(
    name: &str,
    imports: &HashMap<String, Vec<String>>,
    vocab: &RustPathVocab,
    deps: Option<&cgg_core::ManifestDeps>,
) -> bool {
    let Some(paths) = imports.get(name).filter(|p| !p.is_empty()) else {
        return false;
    };
    let declared = |head: &str| {
        // A dependency goes by the name the manifest gives it.
        let head = match imports.get(head).map(Vec::as_slice) {
            Some([package]) if !package.contains("::") => package.as_str(),
            _ => head,
        };
        deps.is_some_and(|d| {
            d.normal
                .iter()
                .chain(&d.dev)
                .chain(&d.build)
                .any(|n| n.replace('-', "_") == head)
        })
    };
    paths.iter().all(|p| {
        let head = p
            .trim_start_matches("::")
            .split("::")
            .next()
            .unwrap_or("")
            .replace('-', "_");
        !head.is_empty()
            && !vocab.crate_roots.contains(&head)
            && !vocab.module_names.contains(&head)
            && (matches!(head.as_str(), "std" | "core" | "alloc") || declared(&head))
    })
}

/// Whether an import the file writes for `name` names `qn`: read with
/// `.`, `::`, `/` and `\\` as one separator, without relative heads
/// (`.`, `..`, `crate`, `self`, `super`), path aliases (`@app`, `~`) or
/// Kotlin `Companion` segments, one of the import path (or the path with
/// `name` appended) and `qn` (or `qn` without its last segment, a class
/// import naming its constructor) ends with the other on whole segments
/// (`from pkg.utils import trans` and `src.pkg.utils.trans`; a qualified
/// name rooted below the package, `_env_filters.include_object`). A
/// definition found by name alone whose qualified name the import does not
/// name (`from pkg import config`, `config` a module, and some other
/// file's `config`; `from flask import redirect` and a test's `redirect`)
/// is a guess.
fn import_names_callee(paths: Option<&Vec<String>>, name: &str, qn: &str) -> bool {
    fn segs(s: &str) -> Vec<&str> {
        s.split(['.', ':', '/', '\\'])
            .filter(|p| {
                !p.is_empty()
                    && !matches!(
                        *p,
                        ".." | "crate" | "self" | "super" | "Companion" | "~"
                    )
                    && !p.starts_with('@')
            })
            .collect()
    }
    fn agree(a: &[&str], b: &[&str]) -> bool {
        let n = a.len().min(b.len());
        n > 0 && a[a.len() - n..] == b[b.len() - n..]
    }
    let Some(paths) = paths else {
        return false;
    };
    let q = segs(qn);
    if q.last() != Some(&name) && q.len() < 2 {
        return false;
    }
    let owner = &q[..q.len().saturating_sub(1)];
    paths.iter().any(|p| {
        let mut p = segs(p);
        // A member import read as a `from` import repeats the name
        // (Groovy `import static a.C.m` as `a.C.m` + `m`).
        if p.len() >= 2 && p[p.len() - 1] == name && p[p.len() - 2] == name {
            p.pop();
        }
        let mut with_name = p.clone();
        if p.last() != Some(&name) {
            with_name.push(name);
        }
        // The callee's own name must be the import's last segment, or
        // the import names its class (a constructor).
        agree(&q, &with_name) && (q.len() >= 2 || p.len() <= 1 || p.last() == Some(&name))
            || !owner.is_empty() && p.last() == owner.last() && agree(owner, &p)
            // A renamed import (`use a::f as g`, `from a import f as g`,
            // Kotlin `import a.f as g`): the path names the callee itself.
            || p.len() >= 2 && p.last() == q.last() && p.last() != Some(&name) && agree(&q, &p)
    })
}

/// The type a C# extension method extends, from its signature
/// (`static Box<P> Wrap(this P _)` → `P`), bare of namespace and
/// type arguments, and whether that type is one of the method's own type
/// parameters (`static T Or<T>(this T x, …)` extends every type).
/// `None` for a method whose first parameter is not `this`.
fn csharp_extension_target(sig: &str) -> Option<(String, bool)> {
    // The parameter list's `(`: not one inside the method's type
    // parameter list, whose attributes take arguments
    // (`M<T, [DynamicallyAccessedMembers(…)] U>(this X x)`).
    let mut depth = 0i32;
    let open = sig.char_indices().find_map(|(i, c)| {
        match c {
            '<' | '[' => depth += 1,
            '>' | ']' => depth -= 1,
            '(' if depth <= 0 => return Some(i),
            _ => {}
        }
        None
    })?;
    let rest = sig[open + 1..].trim_start().strip_prefix("this ")?;
    let ty = rest.trim_start();
    let end = ty
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(c, '<' | '[' | '?' | ',' | ')'))
        .map_or(ty.len(), |(i, _)| i);
    let ty = &ty[..end];
    let bare = ty.rsplit('.').next().unwrap_or(ty).to_string();
    if bare.is_empty() {
        return None;
    }
    // The method's own type parameters: `Name<T, U>(` just before `(`.
    let head = &sig[..open];
    let generic = head.ends_with('>')
        && head.rfind('<').is_some_and(|lt| {
            head[lt + 1..head.len() - 1]
                .split(',')
                .any(|p| p.trim() == bare)
        });
    Some((bare, generic))
}

/// `start` and every type it inherits from through recorded bases (bare/// `start` and every type it inherits from through recorded bases (bare
/// names, depth 8).
fn with_ancestors(
    lang: &str,
    start: Vec<String>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> std::collections::BTreeSet<String> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut frontier = start;
    for _ in 0..8 {
        let mut next = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            if let Some(bases) = bases_by_owner.get(&(lang.to_string(), t)) {
                next.extend(bases.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    seen
}

/// FINDINGS A6. Whether a bare call — no receiver, no `this`/`self::`
/// qualifier — written inside `caller_qn` can name `cand` unqualified.
///
/// * Python, Rust, Go, JS/TS, PHP, F# have no implicit-receiver call
///   form: a bare name reaches functions, never a method (`collect()` is
///   not `Dates::collect`; an F# static member needs its type).
/// * Perl resolves a bare sub name in the caller's own package; another
///   package's sub needs a qualifier or an import (`via_import`: the
///   candidate came from a module the file imports, Exporter's way in).
/// * Go resolves a bare name in the calling package — the files of its
///   directory — unless the file dot-imports another package.
/// * Java, C#: a bare name reaches constructors, members a static import
///   names, and the members of the calling class, the classes enclosing
///   it, their recorded bases, and — by dispatch — the overrides in
///   classes derived from them; never a method of an unrelated class.
///   Scala the same (WS14), with an object's members also reached through
///   `import a.Owner._` / `import a.Owner.m` (its qualified names carry
///   no package, so the owner is matched by its name).
/// * Unchanged where the bare-name scope depends on types cgg does not
///   have: Kotlin (a lambda with receiver, `apply {}`/`with(x) {}`),
///   Groovy (closure delegates — the Gradle DSL, Spock), C++
///   (argument-dependent lookup; namespace
///   functions are recorded like members); and Swift, Objective-C,
///   whose plugins record no base types, so an inherited member cannot be
///   told from an unrelated one.
/// * Dart, Ruby (WS8): a bare name reaches library-level / top-level
///   functions and the members of the calling class and the types it
///   inherits or mixes in (the bases its methods record); never a method
///   of an unrelated class.
///
/// A call written with a dot whose receiver the plugin could not capture
/// (`dot_call`) is not a bare call. Every other language is unchanged.
fn bare_call_reaches(
    graph: &Graph,
    lang: &str,
    scope: &BareScope<'_>,
    cand: CallableId,
    via_import: bool,
) -> bool {
    let BareScope {
        r,
        caller,
        caller_file,
        caller_qn,
        module_aliases,
        direct_imports,
        unqualified_prefixes,
        bases_by_owner,
        scala_wild,
    } = *scope;
    if r.dot_call {
        return true;
    }
    let Some(c) = graph.callables.get(&cand) else {
        return true;
    };
    // A definition nested in the calling function is in its lexical
    // scope, whatever its qualified name says (a Rust `fn` inside a
    // method is named under the method's type).
    if let Some(outer) = caller.and_then(|id| graph.callables.get(&id))
        && c.file == outer.file
        && outer.start_byte <= c.start_byte
        && c.end_byte <= outer.end_byte
    {
        return true;
    }
    // A constructor is not a member call: `new Foo(…)` / `Foo(…)` names
    // its class, and the candidates here carry the call's name.
    let member = matches!(
        c.kind,
        CallableKind::Method | CallableKind::Destructor | CallableKind::Property
    ) || (lang == "rust" && rust_type_owned(&c.qualified_name));
    match lang {
        "python" | "rust" | "javascript" | "typescript" | "php" | "fsharp" | "lua"
        | "powershell" | "objc" => !member,
        // Zig: the calling file's own declarations are `intra_file`'s to
        // weigh (it judges by container span; a qualified name carries
        // no container); another file's function keeps the by-name
        // reading (a `const f = @import("x.zig").f;` alias).
        "zig" => via_import || caller_file != c.file,
        // Fortran: a module procedure is named bare inside its module
        // (and the procedures it contains), or where the module is
        // `use`d.
        // A module procedure of the calling file is `intra_file`'s to
        // weigh; another file's keeps the by-name reading, since a `use`d
        // module may re-export what other modules declare.
        "fortran" if caller_file != c.file => true,
        "fortran" => match crate::names::split_last_segment(&c.qualified_name) {
            None => true,
            Some((owner, _)) => {
                via_import
                    || caller_qn.is_some_and(|q| {
                        q.len() > owner.len()
                            && q[..owner.len()].eq_ignore_ascii_case(owner)
                            && q[owner.len()..].starts_with("::")
                    })
                    || unqualified_prefixes
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(owner))
            }
        },
        // Dart: a bare call is a library-level function, or (implicit
        // `this`) a member of the calling class or a type it inherits —
        // never a method of an unrelated class. Ruby the same: a bare
        // `helper` / `helper(x)` is `self`'s method — the class's, a
        // superclass's or an included module's — or a top-level one.
        "dart" | "ruby" => match owner_from_qn(&c.qualified_name) {
            // A top-level definition (Ruby records `def` as a method
            // whatever its scope).
            None => true,
            Some(_) if !member => true,
            Some(co) => caller_qn.and_then(owner_from_qn).is_some_and(|own| {
                with_ancestors(lang, vec![own.to_string()], bases_by_owner).contains(co)
            }),
        },
        "go" => {
            let dir = |f: &FileId| graph.files.get(f).and_then(|r| r.path.parent());
            !member
                && (module_aliases.contains_key(".") || dir(&c.file) == dir(&caller_file))
        }
        "perl" => {
            via_import
                || perl_package(&c.qualified_name) == caller_qn.map_or("", perl_package)
        }
        // Elixir (WS14): a bare call reaches the calling module's own
        // functions and those of a module it `import`s or `use`s — never
        // another module's function that happens to share the name
        // (`from` under `import Ecto.Query` is not a workspace `from`).
        "elixir" => {
            let module = |qn: &str| qn.rsplit_once("::").map(|(m, _)| m.to_string());
            let Some(target) = module(&c.qualified_name) else {
                return true;
            };
            caller_qn.and_then(module).as_deref() == Some(target.as_str())
                || unqualified_prefixes.contains(&target)
                // Written in a `quote`: it runs in the module the macro
                // expands into, which the defining module cannot tell.
                || r.loose_self
        }
        "java" | "csharp" | "scala" | "apex" | "swift" | "solidity" | "ql" => {
            // Scala records every `def` as a function; a member is one
            // with an owner in its qualified name (`Owner::m`).
            let member = if lang == "scala" {
                c.qualified_name.contains("::")
            } else {
                member && !c.attributes.iter().any(|a| a == cgg_core::FRIEND_ATTR)
            };
            if !member {
                // Scala 2 has no top-level `def`: one with no owner is a
                // package object's member (in a `package.scala`, reached
                // through an import of its package) or a member the
                // grammar lost its class for (a parse error), never
                // visible tree-wide.
                return lang != "scala"
                    || via_import
                        && graph.files.get(&c.file).is_some_and(|f| {
                            f.path.file_stem().is_some_and(|s| s == "package")
                        });
            }
            // Named by the file's static imports: `import static a.b.C.m;`,
            // `import static a.b.C.*;`, C# `using static A.C;`, a Kotlin
            // import of an object member.
            if direct_imports
                .get(&r.name)
                .is_some_and(|v| v.contains(&c.qualified_name))
                || crate::names::split_last_segment(&c.qualified_name).is_some_and(
                    |(owner, _)| unqualified_prefixes.iter().any(|p| p == owner),
                )
            {
                return true;
            }
            // Scala: `import a.b.Owner._` / `import a.b.Owner.m` brings an
            // object's members into scope; its qualified names carry no
            // package (`Owner::m`), so the owner is matched by name.
            if lang == "scala"
                && let Some(owner) = owner_from_qn(&c.qualified_name)
            {
                let owner_last = owner.rsplit("::").next().unwrap_or(owner);
                // The objects the file imports members of, and every type
                // they inherit from: `import DataTypeErrors.toSQLType`
                // reaches the `toSQLType` its trait `DataTypeErrorsBase`
                // declares.
                let mut direct: Vec<String> = Vec::new();
                if let Some(v) = direct_imports.get(&r.name) {
                    for path in v {
                        if let Some(o) = path
                            .rsplit_once('.')
                            .and_then(|(o, _)| o.rsplit('.').next())
                        {
                            direct.push(o.to_string());
                        }
                    }
                }
                let seen = if direct.is_empty() {
                    std::collections::BTreeSet::new()
                } else {
                    with_ancestors(lang, direct, bases_by_owner)
                };
                if scala_wild.contains(owner_last) {
                    return true;
                }
                if seen.contains(owner_last) {
                    return true;
                }
            }
            let Some(caller) = caller_qn else {
                return false;
            };
            // A caller whose name carries no type: a top-level function,
            // or a method whose type the grammar lost. Java, C# and Scala
            // have no top-level methods; the others cannot tell the two
            // apart, so the by-name reading (never `high`) stands.
            if !matches!(lang, "java" | "apex" | "csharp" | "scala")
                && crate::names::split_last_segment(caller).is_none()
            {
                return true;
            }
            let Some((owner_path, _)) =
                crate::names::split_last_segment(&c.qualified_name)
            else {
                return true;
            };
            // The calling class or one enclosing it, or a local function
            // of the caller itself.
            if caller == owner_path
                || caller
                    .strip_prefix(owner_path)
                    .is_some_and(|r| r.starts_with('.') || r.starts_with("::"))
            {
                return true;
            }
            // A base of the calling class (or of an enclosing one).
            let Some(target) = owner_from_qn(&c.qualified_name) else {
                return true;
            };
            // The calling class by its bare name is NOT enough: a partial
            // class split across files keeps its qualified name (matched
            // above), while another class of the same bare name — every
            // generated `_Fields` — is unrelated (FINDINGS R17). Below, a
            // class counts only when reached through a recorded base.
            let mut enclosing: Vec<String> = Vec::new();
            let mut cut = caller;
            while let Some((prefix, _)) = crate::names::split_last_segment(cut) {
                if let Some(o) = owner_from_qn(cut) {
                    enclosing.push(o.to_string());
                }
                cut = prefix;
            }
            // The classes reached from `start` through at least one
            // recorded base (bare names, depth 8). A start class is in the
            // result only if a base chain leads back to it.
            let ancestors = |start: Vec<String>| {
                let mut seen: std::collections::BTreeSet<String> =
                    std::collections::BTreeSet::new();
                let mut reached: std::collections::BTreeSet<String> =
                    std::collections::BTreeSet::new();
                let mut frontier = start;
                for _ in 0..8 {
                    let mut next = Vec::new();
                    for t in std::mem::take(&mut frontier) {
                        if !seen.insert(t.clone()) {
                            continue;
                        }
                        if let Some(bases) = bases_by_owner.get(&(lang.to_string(), t)) {
                            for b in bases {
                                reached.insert(b.clone());
                                next.push(b.clone());
                            }
                        }
                    }
                    if next.is_empty() {
                        break;
                    }
                    frontier = next;
                }
                reached
            };
            // Inherited: the candidate's class is a base of the caller's
            // class or of an enclosing one.
            if ancestors(enclosing.clone()).contains(target) {
                return true;
            }
            // Dispatched: the candidate's class derives from the caller's
            // (or an enclosing) class, so the bare call — to a method the
            // base declares, often abstractly — reaches the override.
            let below = ancestors(vec![target.to_string()]);
            enclosing.iter().any(|e| below.contains(e))
        }
        _ => true,
    }
}

/// A Rust qualified name whose owner is a type (`Type::f`, `<T as
/// Trait>::f`) rather than a module (`krate::module::f`).
fn rust_type_owned(qn: &str) -> bool {
    let Some((prefix, _)) = crate::names::split_last_segment(qn) else {
        return false;
    };
    prefix.ends_with('>')
        || prefix
            .rsplit("::")
            .next()
            .is_some_and(|o| o.starts_with(|c: char| c.is_uppercase()))
}

/// A typed owner lookup that reached several template specializations of
/// one owner (`TypeOf<A>::type`, `TypeOf<B>::type`, …, all indexed under
/// the bare `TypeOf`). A receiver that writes one of them exactly
/// (`TypeOf<A>::type()`) binds to it; otherwise every specialization is a
/// candidate, and like any other fan-out the set is refused when more
/// owners than `--fanout-cap` are involved (`capped` records the
/// candidate count, so the site is reported as `fanout-cap-exceeded`). An
/// owner without specializations — overloads of one class, copies of it
/// in several files, a Rust type's trait impls (`<T as From<U>>`) — is
/// returned unchanged.
/// Rust: a receiver typed by a path (`kb_common::ConfigSource`, a
/// parameter or a `let` that wrote the crate) is looked up by the type's
/// bare name, which every crate's same-named type shares. The candidates
/// declared in the crate the path starts with are the ones it names;
/// when none is, the set stands (an alias or re-export the path cannot
/// show).
fn narrow_rust_crate_head(
    graph: &Graph,
    cids: &[CallableId],
    rh: &str,
) -> Vec<CallableId> {
    let Some((head, _)) = rh.split_once("::") else {
        return cids.to_vec();
    };
    let head = head.trim();
    if cids.len() < 2
        || head.is_empty()
        || matches!(head, "crate" | "self" | "super" | "Self")
        || head.starts_with('<')
    {
        return cids.to_vec();
    }
    let same: Vec<CallableId> = cids
        .iter()
        .copied()
        .filter(|c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| n.qualified_name.split("::").next() == Some(head))
        })
        .collect();
    if same.is_empty() { cids.to_vec() } else { same }
}

/// Rust: a type written bare (`Writer`, `BrotliEncoder<Writer>`'s
/// argument) is the one in scope where it is written; when the calling
/// file itself has candidates of that type, another crate's same-named
/// type is not it. A path-written type is left to
/// [`narrow_rust_crate_head`].
fn narrow_rust_own_file(
    graph: &Graph,
    cids: &[CallableId],
    written: &str,
    caller_file: FileId,
) -> Vec<CallableId> {
    let bare = written.split('<').next().unwrap_or(written).trim();
    if cids.len() < 2 || bare.contains("::") {
        return cids.to_vec();
    }
    let own: Vec<CallableId> = cids
        .iter()
        .copied()
        .filter(|c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| n.file == caller_file)
        })
        .collect();
    if own.is_empty() { cids.to_vec() } else { own }
}

/// Owner names (by language, as [`owner_from_qn`] reduces them) that one
/// declaration site owns in the whole tree, so a lookup by that bare name
/// cannot have meant another type. What counts as one site depends on
/// what the language's qualified names carry:
///
/// * the full owner path where it includes the module or package —
///   JVM languages, Python, C++, Ruby, Objective-C (a C++ class defined
///   across a header and its `.cpp`, or a Ruby class reopened in several
///   files, is still one path);
/// * Rust: the crate (inherent and trait impls of one type live in
///   several modules of its crate, each with its own path);
/// * Go and C#: the owner path in one directory (a package's files, a
///   `partial` class beside its other parts) — their qualified names
///   carry the package name or no namespace at all;
/// * everywhere else (Dart, Scala, Swift, PHP, JS/TS, Lua, …), whose
///   qualified names carry no module: the owner path in one file.
///
/// Two types sharing a bare name anywhere in the tree make it ambiguous:
/// a lookup by it could have reached the wrong one, so a binding through
/// it is never `high` (`binding_certain`).
#[cfg(test)]
fn unique_owner_names(graph: &Graph) -> std::collections::HashSet<(String, String)> {
    unique_owner_names_with(graph, &[])
}

/// The languages whose member-less classes [`unique_owner_names_with`]
/// reads from class declarations: from `ClassDecl` records, or from
/// `class-bases` view refs (`cgg_lang::plugins::CLASS_BASES_KIND`, simple
/// names, a Swift full path). Scala's come from its type spans.
const MEMBERLESS_CLASS_DECL_LANGS: &[&str] =
    &["java", "apex", "csharp", "kotlin", "python", "cpp"];
const MEMBERLESS_CLASS_VIEW_LANGS: &[&str] =
    &["javascript", "typescript", "dart", "swift"];

/// [`unique_owner_names`], counting also the declaration sites of the
/// classes `facts` declare with no callable of their own in that file (a
/// member-less `class Mid extends Base {}`): such a class is one type of
/// its name only when nothing else of the name is declared elsewhere, and
/// a receiver typed by it reaches an inherited member as certainly as
/// through a class with members (`Mid x; x.m()` for `Base.m`).
fn unique_owner_names_with(
    graph: &Graph,
    facts: &[FileFacts],
) -> std::collections::HashSet<(String, String)> {
    // One declaration site: an owner path, and the file or directory
    // where the language needs one (see above).
    type Site<'g> = (std::borrow::Cow<'g, str>, Option<&'g std::path::Path>);
    fn site_of<'g>(
        graph: &'g Graph,
        lang: &str,
        path: &'g str,
        file: FileId,
    ) -> Site<'g> {
        let file_path = || graph.files.get(&file).map(|f| f.path.as_path());
        match lang {
            // An out-of-line member spells its class's template arguments
            // (`Box<T>::get`), the class itself does not.
            "cpp" if path.contains('<') => {
                (crate::cpp_scope::without_template_args(path).into(), None)
            }
            "java" | "apex" | "kotlin" | "groovy" | "python" | "cpp" | "ruby"
            | "objc" => (path.into(), None),
            "go" | "csharp" => (path.into(), file_path().and_then(|p| p.parent())),
            _ => (path.into(), file_path()),
        }
    }
    fn note<'g>(
        seen: &mut HashMap<(&'g str, &'g str), Option<Site<'g>>>,
        lang: &'g str,
        owner: &'g str,
        site: Site<'g>,
    ) {
        match seen.entry((lang, owner)) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(Some(site));
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                if o.get().as_ref().is_some_and(|s| *s != site) {
                    o.insert(None);
                }
            }
        }
    }
    let mut seen: HashMap<(&str, &str), Option<Site<'_>>> = HashMap::new();
    let mut owned_in_file: std::collections::HashSet<(FileId, &str)> =
        std::collections::HashSet::new();
    for c in graph.callables.values() {
        let Some(owner) = owner_from_qn(&c.qualified_name) else {
            continue;
        };
        let lang = c.language.as_str();
        owned_in_file.insert((c.file, owner));
        let path =
            crate::names::split_last_segment(&c.qualified_name).map_or("", |(p, _)| p);
        let site: Site<'_> = if lang == "rust" {
            (
                c.qualified_name.split("::").next().unwrap_or("").into(),
                None,
            )
        } else {
            site_of(graph, lang, path, c.file)
        };
        note(&mut seen, lang, owner, site);
    }
    for f in facts {
        let lang = f.language.as_str();
        let decls: Vec<&str> = if MEMBERLESS_CLASS_DECL_LANGS.contains(&lang) {
            f.classes.iter().map(|c| c.class_qn.as_str()).collect()
        } else if MEMBERLESS_CLASS_VIEW_LANGS.contains(&lang) {
            f.view_refs
                .iter()
                .filter(|v| v.kind == cgg_lang::plugins::CLASS_BASES_KIND)
                .map(|v| v.name.as_str())
                .collect()
        } else if lang == "scala" {
            f.type_spans
                .iter()
                .filter(|t| !t.name.is_empty())
                .map(|t| t.name.as_str())
                .collect()
        } else {
            continue;
        };
        for path in decls {
            let owner = if lang == "cpp" {
                cpp_class_name(path)
            } else {
                path.rsplit(['.', ':']).next().unwrap_or(path)
            };
            if owner.is_empty() || owned_in_file.contains(&(f.file, owner)) {
                continue;
            }
            note(&mut seen, lang, owner, site_of(graph, lang, path, f.file));
        }
    }
    seen.into_iter()
        .filter(|(_, v)| v.is_some())
        .map(|((l, o), _)| (l.to_string(), o.to_string()))
        .collect()
}

/// A call written with a name and nothing before it.
fn is_bare_call(r: &cgg_core::RefRecord) -> bool {
    r.receiver_hint.is_empty() && !r.dot_call && !r.value_ref && !r.path_receiver
}

/// The name of a C++ class as its members' owner reads
/// (`names::owner_from_qn`): the last segment of its path, template
/// arguments dropped (`a::Box<b::T>` → `Box`).
pub(crate) fn cpp_class_name(class_qn: &str) -> &str {
    let mut depth = 0usize;
    let mut start = 0;
    let mut end = class_qn.len();
    for (i, c) in class_qn.char_indices() {
        match c {
            '<' => {
                if depth == 0 {
                    end = i;
                }
                depth += 1;
            }
            '>' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                start = i + 1;
                end = class_qn.len();
            }
            _ => {}
        }
    }
    class_qn[start..end].trim()
}

/// What the tree says about owners (types, classes, modules), for judging
/// whether a binding through one is certain (`CertainCtx`).
struct OwnerFacts {
    /// See [`unique_owner_names`].
    unique: std::collections::HashSet<(String, String)>,
    /// Every owner path some callable is declared under, by language
    /// (`com.a.Store`, `shop.store.Store`): whether an imported class is
    /// one the tree declares.
    paths: std::collections::HashSet<(String, String)>,
    /// `(file, bare owner)` for every owner a file declares a callable of.
    in_file: std::collections::HashSet<(FileId, String)>,
}

impl OwnerFacts {
    fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut paths = std::collections::HashSet::new();
        let mut in_file = std::collections::HashSet::new();
        for c in graph.callables.values() {
            if let Some((p, _)) = crate::names::split_last_segment(&c.qualified_name) {
                paths.insert((c.language.clone(), p.to_string()));
            }
            if let Some(o) = owner_from_qn(&c.qualified_name) {
                in_file.insert((c.file, o.to_string()));
            }
        }
        Self {
            unique: unique_owner_names_with(graph, facts),
            paths,
            in_file,
        }
    }
}

/// What makes a single-candidate binding structurally certain (`high`).
/// See [`CertainCtx::path`] and [`CertainCtx::owner`].
struct CertainCtx<'a> {
    graph: &'a Graph,
    unique_owners: &'a OwnerFacts,
    qn_collisions: &'a std::collections::HashSet<(String, String)>,
    /// The collisions carried in more than one file.
    multi_file_qns: &'a std::collections::HashSet<(String, String)>,
    /// The call's argument count is known in an overloading language: the
    /// caller reads a lookup's whole overload set and narrows it by the
    /// count, so one survivor is the one overload that can take it.
    arity_picks_overload: bool,
    /// The receiver's type was a guess (`RefRecord::weak_receiver_type`),
    /// or the receiver was recovered from a macro's token tree.
    weak_receiver: bool,
    /// The calling file and its by-name imports, for [`Self::anchored`].
    lang: &'a str,
    caller_file: FileId,
    direct_imports: &'a HashMap<String, Vec<String>>,
}

impl CertainCtx<'_> {
    /// A lookup by a full path the call wrote or an import anchored (an
    /// exact qualified name, after re-exports) is certain when exactly
    /// one callable carries that name — copies of it (a vendored module,
    /// `#[cfg]` twins, a test stub) leave the choice open.
    fn path(&self, cids: &[CallableId]) -> bool {
        !self.weak_receiver && self.path_even_weak(cids)
    }

    /// [`Self::path`] without the weak-receiver gate: a written
    /// path anchor (`X::m`, `B::Container.super.m`) is exact even on a
    /// receiver the type pass only guessed at.
    fn path_even_weak(&self, cids: &[CallableId]) -> bool {
        !self.minified_caller()
            && cids.iter().all(|c| {
                self.graph.callables.get(c).is_some_and(|n| {
                    let key = (n.language.clone(), n.qualified_name.clone());
                    // An overload set (one file) is one callee when the
                    // argument count picks among it (WS28).
                    !self.qn_collisions.contains(&key)
                        || (self.arity_picks_overload
                            && !self.multi_file_qns.contains(&key))
                })
            })
    }

    /// A lookup by a bare type name (a receiver's type, a written `Type.m`,
    /// a base found by name) is certain when, besides [`Self::path`], only
    /// one declaration site in the tree owns that name
    /// ([`unique_owner_names`]).
    fn owner(&self, cids: &[CallableId]) -> bool {
        self.path(cids)
            && cids.iter().all(|c| {
                self.graph.callables.get(c).is_some_and(|n| {
                    owner_from_qn(&n.qualified_name).is_some_and(|o| {
                        self.unique_owners
                            .unique
                            .contains(&(n.language.clone(), o.to_string()))
                    })
                })
            })
    }

    /// Whether a base a class names by its bare name (`TestCase`,
    /// `Column`) is a type of the tree rather than a dependency's type of
    /// the same name. Bases are recorded bare (`tables.Column` is
    /// `Column`), so the calling file's imports decide: imported by name,
    /// the import must name a class the tree declares; otherwise, in
    /// Python, the file must declare it itself (anything else came in
    /// through a module), and elsewhere it is the caller's package's or a
    /// wildcard import's.
    fn base_anchored(&self, base: &str) -> bool {
        let base = crate::names::normalize_owner(base);
        match self.direct_imports.get(base) {
            Some(ps) if !ps.is_empty() => ps.iter().any(|p| {
                self.unique_owners
                    .paths
                    .contains(&(self.lang.to_string(), p.clone()))
            }),
            _ if self.lang == "python" => self
                .unique_owners
                .in_file
                .contains(&(self.caller_file, base.to_string())),
            _ => true,
        }
    }

    /// A calling file that is minified (average line over 1,000 bytes, as
    /// a bundle's is): its one-letter class and variable names are the
    /// bundler's, recorded and matched like any other, and a binding
    /// among them is never reported as certain.
    fn minified_caller(&self) -> bool {
        self.graph
            .files
            .get(&self.caller_file)
            .is_some_and(|f| f.size_bytes > 1_000 * u64::from(f.lines.max(1)))
    }

    /// [`Self::base_anchored`] for every base `owner` declares, read
    /// against the calling file's imports — so only for a class the
    /// calling file declares (its own class, for `super` and bare calls).
    fn bases_anchored(
        &self,
        owner: &str,
        bases_by_owner: &HashMap<(String, String), Vec<String>>,
    ) -> bool {
        bases_by_owner
            .get(&(self.lang.to_string(), owner.to_string()))
            .is_none_or(|bs| bs.iter().all(|b| self.base_anchored(b)))
    }

    /// Whether the bare owner name `owner` belongs to one declaration site.
    fn owner_name(&self, lang: &str, owner: &str) -> bool {
        self.unique_owners
            .unique
            .contains(&(lang.to_string(), owner.to_string()))
    }

    /// Whether a type the call names by its bare name `ty` (a receiver's
    /// type, a written `Type.m`) is the one the candidates are declared on
    /// as far as the calling file's imports can tell. Some plugins record
    /// a type without the module it was reached through (Python's
    /// `pd.Series(…)` and `x: mod.Foo` are both `Series`/`Foo`; a JS/TS
    /// type is matched by name, not through the module its import names),
    /// so there the type must be declared in the calling file or imported
    /// by name from the candidates' own package. Elsewhere a by-name
    /// import of the type that names another path is a different type
    /// (Java/Kotlin `import x.y.T`, Scala `import pkg.T`).
    fn anchored(&self, written: &str, cids: &[CallableId]) -> bool {
        let written = written.trim();
        let ty = crate::names::normalize_owner(
            written.rsplit([':', '.']).next().unwrap_or(written),
        );
        let nodes: Vec<&cgg_core::graph::CallableNode> = cids
            .iter()
            .filter_map(|c| self.graph.callables.get(c))
            .collect();
        if nodes.len() != cids.len() {
            return false;
        }
        let in_caller_file = nodes.iter().all(|n| n.file == self.caller_file);
        let imports = self
            .direct_imports
            .get(ty)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let owner_path = |n: &cgg_core::graph::CallableNode| {
            crate::names::split_last_segment(&n.qualified_name)
                .map_or(String::new(), |(p, _)| p.to_string())
        };
        match self.lang {
            "javascript" | "typescript" => in_caller_file,
            // A dotted type (`pd.Series(…)`, `models.Foo`) names its module
            // by the alias written: anchored only when the candidates'
            // owner path ends with it.
            "python" if written.contains('.') => nodes.iter().all(|n| {
                let path = owner_path(n);
                path == written || path.ends_with(&format!(".{written}"))
            }),
            "python" => {
                in_caller_file
                    || imports.iter().any(|p| {
                        p.contains('.')
                            && p.rsplit('.').next() == Some(ty)
                            && nodes.iter().all(|n| {
                                n.qualified_name.split('.').next() == p.split('.').next()
                            })
                    })
            }
            "java" | "kotlin" | "groovy" => {
                imports.is_empty()
                    || nodes.iter().all(|n| imports.contains(&owner_path(n)))
            }
            "scala" => {
                imports.is_empty()
                    || nodes.iter().all(|n| {
                        let file = self
                            .graph
                            .files
                            .get(&n.file)
                            .map(|f| f.path_in_tree().to_ascii_lowercase())
                            .unwrap_or_default();
                        imports.iter().any(|p| {
                            p.rsplit_once('.').is_some_and(|(pkg, _)| {
                                file.contains(&pkg.replace('.', "/").to_ascii_lowercase())
                            })
                        })
                    })
            }
            _ => true,
        }
    }
}

/// Whether exactly one type among `owner`'s ancestors (its recorded
/// bases, transitively, depth 8) declares `method`. Only then is the
/// inherited member the call reaches certain whatever order the language
/// searches its bases in (Dart mixins and Scala traits last-first, Python
/// left to right): with two declaring ancestors the first one the walk
/// meets is a guess at the linearization.
fn one_declaring_ancestor(
    lang: &str,
    owner: &str,
    method: &str,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
) -> bool {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut frontier: Vec<String> = vec![owner.to_string()];
    let mut declaring = 0usize;
    for _ in 0..8 {
        let mut next: Vec<String> = Vec::new();
        for t in std::mem::take(&mut frontier) {
            if !seen.insert(t.clone()) {
                continue;
            }
            if t != owner
                && by_owner_method
                    .get(&(lang.to_string(), t.clone(), method.to_string()))
                    .is_some_and(|v| !v.is_empty())
            {
                declaring += 1;
                if declaring > 1 {
                    return false;
                }
            }
            if let Some(bases) = bases_by_owner.get(&(lang.to_string(), t)) {
                next.extend(bases.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    declaring == 1
}

/// Languages where `super` inside an anonymous class or object expression
/// is recorded against the enclosing named class (Scala `new T { … }`,
/// Kotlin `object : T()`, Groovy anonymous classes): the class whose bases
/// the walk starts from may not be the one `super` names, so a binding
/// through it is never certain.
fn super_owner_may_be_anonymous(lang: &str) -> bool {
    matches!(lang, "scala" | "kotlin" | "groovy")
}

/// Rust: whether a typed owner lookup's result is the type the receiver
/// names. The lookup is by the type's bare name, which several crates may
/// share, so the candidates must sit in the crate the receiver anchors:
///
/// * a path receiver (`nkb_dream::Registry::with_store`, `crate::x::T` as
///   rewritten) whose head is that crate, or a module or type the file
///   `use`s from it;
/// * a bare type name the file `use`s from that crate;
/// * otherwise a type of the caller's own crate, when no other crate
///   declares a type of that name.
///
/// A receiver typed by a guess (`CertainCtx::weak_receiver`) never is.
fn rust_owner_certain(
    graph: &Graph,
    cids: &[CallableId],
    rh: &str,
    caller_qn: Option<&str>,
    direct_imports: &HashMap<String, Vec<String>>,
    cert: &CertainCtx<'_>,
) -> bool {
    if !cert.path(cids) {
        return false;
    }
    let crate_of = |qn: &str| {
        qn.split("::")
            .next()
            .unwrap_or("")
            .trim_start_matches('<')
            .to_string()
    };
    let Some(krate) = cids
        .iter()
        .filter_map(|c| graph.callables.get(c))
        .map(|n| crate_of(&n.qualified_name))
        .reduce(|a, b| if a == b { a } else { String::new() })
        .filter(|k| !k.is_empty())
    else {
        return false;
    };
    let imported_from_crate = |name: &str| {
        direct_imports
            .get(name)
            .is_some_and(|ps| ps.len() == 1 && crate_of(&ps[0]) == krate)
    };
    let rh = rh.trim();
    if let Some((head, _)) = rh.split_once("::") {
        let head = head.trim();
        return head == krate || imported_from_crate(head);
    }
    let bare = crate::names::normalize_owner(rh);
    if direct_imports.contains_key(bare) {
        return imported_from_crate(bare);
    }
    // A type the calling module itself declares, before any of that name
    // elsewhere in the crate.
    let own_module = cids.iter().all(|c| {
        graph.callables.get(c).is_some_and(|n| {
            n.file == cert.caller_file
                && crate::names::split_last_segment(&n.qualified_name)
                    .and_then(|(owner, _)| crate::names::split_last_segment(owner))
                    .and_then(|(module, _)| {
                        caller_qn?.strip_prefix(module)?.strip_prefix("::")
                    })
                    .is_some_and(|rest| {
                        !rest.contains("::")
                            || rest.starts_with(|c: char| c == '<' || c.is_uppercase())
                    })
        })
    });
    if own_module {
        return true;
    }
    caller_qn.is_some_and(|q| crate_of(q) == krate)
        && cids.iter().all(|c| {
            graph.callables.get(c).is_some_and(|n| {
                owner_from_qn(&n.qualified_name)
                    .is_some_and(|o| cert.owner_name("rust", o))
            })
        })
}

/// Whether a receiver is written as a path (`a::b`, `a.b`) rather than a
/// single name.
fn rh_is_path(rh: &str) -> bool {
    rh.contains("::") || rh.contains('.')
}

/// Languages whose qualified names carry the module or package, so an
/// exact lookup of a multi-segment path is anchored by it (see
/// [`unique_owner_names`]).
fn qn_carries_module(lang: &str) -> bool {
    matches!(
        lang,
        "java"
            | "apex"
            | "kotlin"
            | "groovy"
            | "python"
            | "cpp"
            | "ruby"
            | "objc"
            | "rust"
    )
}

/// Whether every candidate is one method's overloads: an overloading
/// language, one file, one qualified name. The callee is then certain and
/// only the overload is open, so the fan-out cap — which bounds guesses
/// among distinct targets — does not apply, except under `--fanout-cap 0`
/// (never guess). Same-named definitions in a language without
/// overloading (JS/Zig functions sharing a name), in several files
/// (copies of a class), or a clause language's arities are distinct
/// callees and stay capped.
pub(crate) fn one_method(graph: &Graph, cids: &[CallableId], fanout_cap: usize) -> bool {
    if fanout_cap == 0 || cids.len() < 2 {
        return false;
    }
    let mut it = cids.iter().map(|c| graph.callables.get(c));
    let Some(Some(first)) = it.next() else {
        return false;
    };
    crate::intra_file::binds_same_name_set(&first.language)
        && !crate::intra_file::is_clause_language(&first.language)
        && it.all(|n| {
            n.is_some_and(|n| {
                n.language == first.language
                    && n.file == first.file
                    && n.qualified_name == first.qualified_name
            })
        })
}

/// Lean's import graph: each `.lean` file's module name (its path, `/`
/// as `.`, less `.lean`) and the files its `import`s name, a module
/// matched as a suffix of a path on a segment boundary (the package root
/// is not read).
#[derive(Default)]
struct LeanImports {
    modules: HashMap<FileId, String>,
    edges: HashMap<FileId, Vec<FileId>>,
}

impl LeanImports {
    fn build(facts: &[FileFacts]) -> Self {
        let lean: Vec<&FileFacts> =
            facts.iter().filter(|f| f.language == "lean").collect();
        let mut out = Self::default();
        if lean.is_empty() {
            return out;
        }
        let mut by_suffix: HashMap<String, Vec<FileId>> = HashMap::new();
        for f in &lean {
            let stem = f.path.with_extension("");
            let segs: Vec<String> = stem
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => {
                        Some(s.to_string_lossy().into_owned())
                    }
                    _ => None,
                })
                .collect();
            for i in 0..segs.len() {
                by_suffix
                    .entry(segs[i..].join("."))
                    .or_default()
                    .push(f.file);
            }
            out.modules.insert(f.file, segs.join("."));
        }
        for f in &lean {
            let mut to: Vec<FileId> = f
                .imports
                .iter()
                .filter(|i| i.kind == "import")
                .flat_map(|i| by_suffix.get(i.path.trim()).into_iter().flatten().copied())
                .collect();
            to.sort();
            to.dedup();
            out.edges.insert(f.file, to);
        }
        out
    }

    /// `file` and every file its imports reach.
    fn reach(&self, file: FileId) -> std::collections::HashSet<FileId> {
        let mut seen = std::collections::HashSet::from([file]);
        let mut stack = vec![file];
        while let Some(f) = stack.pop() {
            for &g in self.edges.get(&f).map(Vec::as_slice).unwrap_or(&[]) {
                if seen.insert(g) {
                    stack.push(g);
                }
            }
        }
        seen
    }

    fn module_of(&self, file: FileId) -> Option<String> {
        self.modules.get(&file).cloned()
    }
}

/// What a module lets an importing file see, read run-wide: Perl
/// packages' `@EXPORT`/`@EXPORT_OK`, PowerShell modules'
/// `Export-ModuleMember` functions.
#[derive(Default)]
struct ExportLists {
    /// Perl package -> (`@EXPORT`, `@EXPORT_OK`).
    perl: HashMap<String, (Vec<String>, Vec<String>)>,
    /// PowerShell module file -> (its module name, the names and patterns
    /// it exports).
    powershell: HashMap<FileId, (String, Vec<String>)>,
}

impl ExportLists {
    fn build(facts: &[FileFacts]) -> Self {
        let mut out = Self::default();
        for f in facts {
            for e in &f.exports {
                if e.kind == cgg_lang::plugins::perl::PERL_EXPORT_KIND {
                    out.perl
                        .entry(e.target.clone())
                        .or_default()
                        .0
                        .push(e.name.clone());
                } else if e.kind == cgg_lang::plugins::perl::PERL_EXPORT_OK_KIND {
                    out.perl
                        .entry(e.target.clone())
                        .or_default()
                        .1
                        .push(e.name.clone());
                } else if e.kind == cgg_lang::plugins::powershell::PS_EXPORT_KIND
                    && f.path
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("psm1"))
                {
                    let v = out.powershell.entry(f.file).or_insert_with(|| {
                        let stem = f.path.file_stem().map_or_else(String::new, |s| {
                            s.to_string_lossy().into_owned()
                        });
                        (stem, Vec::new())
                    });
                    if !e.name.is_empty() {
                        v.1.push(e.name.clone());
                    }
                }
            }
        }
        out
    }

    /// The module the calling file reaches the callable `n` through, when
    /// none of its imports of that module brings `n`'s name in: the call
    /// is not `n`. `None` when some import brings it (or nothing says).
    fn hidden_from(
        &self,
        facts: &FileFacts,
        r: &cgg_core::RefRecord,
        n: &cgg_core::graph::CallableNode,
    ) -> Option<String> {
        if n.file == facts.file {
            return None;
        }
        let lang = facts.language.as_str();
        if lang == "powershell" {
            let (module, exported) = self.powershell.get(&n.file)?;
            let name = n.simple_name.as_str();
            let visible = exported
                .iter()
                .any(|p| cgg_lang::plugins::powershell::wildcard_matches(p, name));
            return (!visible).then(|| module.clone());
        }
        let sep = if lang == "haskell" { "." } else { "::" };
        let (module, name) = n.qualified_name.rsplit_once(sep)?;
        let fold = lang == "fortran";
        let same = |a: &str, b: &str| {
            if fold {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        };
        // Called under another name: a rename (`use m, x => f`) brought it
        // in, which no list takes away.
        if !same(&r.name, name) {
            return None;
        }
        let perl = (lang == "perl").then(|| self.perl.get(module)).flatten();
        if lang == "perl" && perl.is_none() {
            return None;
        }
        let mut imported = false;
        for imp in facts
            .imports
            .iter()
            .filter(|i| i.visible_at(r.site_byte) && same(i.path.trim(), module))
        {
            match (lang, imp.kind.as_str()) {
                ("haskell", "import") | ("fortran" | "perl", "use") => {}
                // `import qualified M`: no bare name of `M`.
                ("haskell", "import qualified") => {
                    imported = true;
                    continue;
                }
                _ => continue,
            }
            imported = true;
            let list = facts
                .import_lists
                .iter()
                .find(|l| l.site_byte == imp.site_byte && same(&l.path, module));
            let admitted = match (list, perl) {
                // Perl: a `:tag` may take any exportable name.
                (Some(l), Some((ex, ok))) => {
                    l.admits(name, false)
                        || (l.names.iter().any(|t| t.starts_with(':'))
                            && ex.iter().chain(ok).any(|e| e == name))
                }
                (Some(l), None) => l.admits(name, fold),
                (None, Some((ex, _))) => ex.iter().any(|e| e == name),
                (None, None) => true,
            };
            if admitted {
                return None;
            }
        }
        if !imported {
            return None;
        }
        // Another import may bring the name in re-exported. Fortran: a
        // module re-exports what it uses unless it says otherwise, so any
        // other module used without an `only` list (an intrinsic module
        // aside), or one whose list names the name, may. Haskell: an
        // import listing the name, or an open import of an enclosing
        // module (`Text.Pandoc.Parsing` re-exporting
        // `Text.Pandoc.Parsing.General`), may.
        let reexported = facts.imports.iter().any(|imp| {
            let path = imp.path.trim();
            if !imp.visible_at(r.site_byte) || same(path, module) {
                return false;
            }
            let list = facts
                .import_lists
                .iter()
                .find(|l| l.site_byte == imp.site_byte && same(&l.path, path));
            match (lang, imp.kind.as_str()) {
                ("fortran", "use") => match list {
                    Some(l) if !l.hiding => l.admits(name, true),
                    _ => !is_fortran_intrinsic_module(path),
                },
                ("haskell", "import") => match list {
                    Some(l) if !l.hiding => l.admits(name, false),
                    _ => module
                        .strip_prefix(path)
                        .is_some_and(|rest| rest.starts_with('.')),
                },
                _ => false,
            }
        });
        (!reexported).then(|| module.to_string())
    }
}

/// Fortran's intrinsic modules, which re-export nothing of the tree.
fn is_fortran_intrinsic_module(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    matches!(
        p.as_str(),
        "iso_c_binding" | "iso_fortran_env" | "omp_lib" | "omp_lib_kinds"
    ) || p.starts_with("ieee_")
}

/// Lua: the host global a call's receiver is headed by, and the member
/// path it is written through (`kong.db.users` for
/// `kong.db.users:select()`, `_G.` dropped), when the head is one of
/// [`cgg_core::stdlib::LUA_HOST_GLOBALS`] the file does not rebind: no
/// local (a cached `local ngx = ngx` is not one) and no `require` names it.
fn lua_host_receiver(
    r: &cgg_core::RefRecord,
    heads: &crate::heads::FileHeads,
    file_mods: &crate::modules::FileModules,
) -> Option<(String, String)> {
    let rh = r.receiver_hint.trim();
    if rh.is_empty() || r.value_ref || rh == cgg_core::STRING_REF_HINT {
        return None;
    }
    let bare = format!("{rh}.x");
    let path = cgg_lang::plugins::lua::host_global_path(&bare)?;
    let path = path.strip_suffix(".x")?.to_string();
    let host = path.split('.').next()?.to_string();
    let written_head = rh.split(['.', ':']).next().unwrap_or("").trim();
    if heads.locals.shadows_receiver_head(r) || file_mods.binds_lua(written_head) {
        return None;
    }
    Some((host, path))
}

/// The lexically scoped languages whose nested functions
/// [`nested_function_ids`] reads off the spans. Not Scala, Swift or Dart:
/// their member names carry their type, not the function a definition sits
/// in, and a span a parse recovered past would make a type's members look
/// nested in the method before them. Kotlin's and Rust's plugins say which
/// they are ([`FileFacts::local_functions`]).
const NESTED_SCOPE_LANGS: &[&str] = &[
    "python",
    "go",
    "javascript",
    "typescript",
    "lua",
    "ocaml",
    "fsharp",
    "haskell",
    "julia",
    "nix",
    "starlark",
    "r",
];

/// The functions (and named closures) defined inside another function or
/// method of the same file, in [`NESTED_SCOPE_LANGS`]: a Haskell `where`
/// helper, a Python nested `def`, a Go `name := func…`. Methods nested in
/// a type declared inside a function are not functions and stay.
pub(crate) fn nested_function_ids(
    graph: &Graph,
) -> std::collections::HashSet<CallableId> {
    use cgg_core::graph::CallableKind as K;
    let mut by_file: HashMap<FileId, Vec<&cgg_core::graph::CallableNode>> =
        HashMap::new();
    for c in graph.callables.values() {
        if !c.synthetic && NESTED_SCOPE_LANGS.contains(&c.language.as_str()) {
            by_file.entry(c.file).or_default().push(c);
        }
    }
    let mut out = std::collections::HashSet::new();
    // Lua: a `local function f` (or `local f = function … end`) is private
    // to its file, wherever in it it sits; no other file names it.
    out.extend(
        graph
            .callables
            .values()
            .filter(|c| {
                !c.synthetic
                    && c.language == "lua"
                    && c.signature_hint.trim_start().starts_with("local ")
            })
            .map(|c| c.id),
    );
    // Clojure (WS37): a `letfn` function is local to its form, wherever
    // the form sits; no other Clojure definition nests.
    out.extend(
        graph
            .callables
            .values()
            .filter(|c| {
                !c.synthetic
                    && c.language == "clojure"
                    && c.attributes
                        .iter()
                        .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
            })
            .map(|c| c.id),
    );
    for v in by_file.values_mut() {
        v.sort_by(|a, b| {
            a.start_byte
                .cmp(&b.start_byte)
                .then(b.end_byte.cmp(&a.end_byte))
        });
        let mut stack: Vec<&cgg_core::graph::CallableNode> = Vec::new();
        for c in v.iter() {
            while stack.last().is_some_and(|t| t.end_byte <= c.start_byte) {
                stack.pop();
            }
            if let Some(p) = stack.last()
                && c.end_byte <= p.end_byte
                && (p.start_byte, p.end_byte) != (c.start_byte, c.end_byte)
                && matches!(p.kind, K::Function | K::Method | K::Closure)
                && matches!(c.kind, K::Function | K::Closure)
            {
                out.insert(c.id);
            }
            stack.push(c);
        }
    }
    out
}

/// The constructors of the class an Apex `new Name(…)` or `new
/// Outer.Name(…)` names: one nested in a class around the caller, else the
/// top-level class (Apex has no packages or imports).
fn apex_constructors(
    graph: &Graph,
    name: &str,
    caller_qn: Option<&str>,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
) -> Option<Vec<CallableId>> {
    let simple = name.rsplit('.').next().unwrap_or(name);
    let named = by_simple.get(&("apex".to_string(), simple.to_string()))?;
    let of = |class: &str| -> Vec<CallableId> {
        named
            .iter()
            .copied()
            .filter(|c| {
                graph.callables.get(c).is_some_and(|n| {
                    n.kind == CallableKind::Constructor
                        && crate::names::split_last_segment(&n.qualified_name)
                            .is_some_and(|(owner, _)| owner == class)
                })
            })
            .collect()
    };
    let mut around = caller_qn;
    while let Some((outer, _)) = around.and_then(crate::names::split_last_segment) {
        let nested = of(&format!("{outer}.{name}"));
        if !nested.is_empty() {
            return Some(nested);
        }
        around = Some(outer);
    }
    Some(of(name)).filter(|v| !v.is_empty())
}

/// Overloading languages: the candidates whose declared parameter list can
/// take the call's argument count. One-sided — a candidate whose list is
/// unreadable stays, and a filter that would empty the set leaves it as it
/// was — so it only ever removes an overload the call cannot be to.
pub(crate) fn narrow_by_arity(
    graph: &Graph,
    lang: &str,
    arity: Option<u32>,
    cids: Vec<CallableId>,
    // Signatures read in place of a callable's own (`resolve`'s
    // `signatures`: a C-family body's merged prototype with defaults).
    signatures: &HashMap<CallableId, &str>,
) -> Vec<CallableId> {
    let Some(n) = arity else { return cids };
    if cids.len() < 2 || !crate::type_hints::OVERLOAD_ARITY_LANGS.contains(&lang) {
        return cids;
    }
    let fits: Vec<CallableId> = cids
        .iter()
        .copied()
        .filter(|c| {
            graph.callables.get(c).is_none_or(|node| {
                let sig = signatures
                    .get(c)
                    .copied()
                    .unwrap_or(node.signature_hint.as_str());
                crate::type_hints::accepts_arity(sig, n) != Some(false)
            })
        })
        .collect();
    if fits.is_empty() { cids } else { fits }
}

/// Swift, Kotlin: the candidates whose parameters can take the call's
/// argument labels ([`crate::type_hints::accepts_labels`]).
/// One-sided like [`narrow_by_arity`]: a list that cannot be read stays,
/// and a filter that would empty the set leaves it as it was.
pub(crate) fn narrow_by_labels(
    graph: &Graph,
    lang: &str,
    labels: &[String],
    cids: Vec<CallableId>,
) -> Vec<CallableId> {
    if labels.is_empty()
        || cids.len() < 2
        || !crate::type_hints::LABEL_LANGS.contains(&lang)
    {
        return cids;
    }
    let fits: Vec<CallableId> = cids
        .iter()
        .copied()
        .filter(|c| {
            graph.callables.get(c).is_none_or(|node| {
                crate::type_hints::accepts_labels(lang, &node.signature_hint, labels)
                    != Some(false)
            })
        })
        .collect();
    if fits.is_empty() { cids } else { fits }
}

/// A JVM import registers the last segment of what precedes the
/// imported name as a module alias: a package (`import a.gui.prefs.P;`
/// → `prefs`) or, for a nested type, its enclosing class
/// (`import a.Tracker.Stat;` → `Tracker`). Java, Kotlin and Groovy never
/// call through a package segment, so a receiver spelled like one
/// (`prefs.get()`) is a variable, and the alias says nothing about what
/// it reaches; a call through the class (`Tracker.track()`) is a member
/// of that class. A call through the alias is certain only when the
/// callable's owner is the alias target itself. Other languages' module
/// aliases name the module the call is written through.
fn alias_owns_callee(lang: &str, target: &str, qn: &str) -> bool {
    !matches!(lang, "java" | "kotlin" | "groovy")
        || crate::names::split_last_segment(qn).is_some_and(|(owner, _)| owner == target)
}

/// JVM languages and Ruby: a typed receiver's owner is looked up by its bare name,
/// so `Response.Builder` reaches every class named `Builder`. Several
/// distinct owners narrow, one-sidedly, to the one the receiver names: the
/// owners whose path ends with the qualifier as written (`Response.Builder`
/// is `okhttp3.Response.Builder`, not `OkHttpClient.Builder`), else — for a
/// name written bare — the owner nested in the caller's own enclosing
/// scopes, innermost first (a member type shadows a same-named type
/// declared elsewhere). Neither applies: the set stands.
fn narrow_owner_paths(
    graph: &Graph,
    lang: &str,
    cids: &[CallableId],
    rh: &str,
    caller_qn: Option<&str>,
) -> Vec<CallableId> {
    if cids.len() < 2
        || !matches!(
            lang,
            "java" | "apex" | "kotlin" | "scala" | "groovy" | "ruby" | "csharp"
        )
    {
        return cids.to_vec();
    }
    let segs = |p: &str| -> Vec<String> {
        p.split("::")
            .flat_map(|x| x.split('.'))
            .filter(|x| !x.is_empty())
            .map(|x| x.split('<').next().unwrap_or(x).trim().to_string())
            .collect()
    };
    let owner_of = |c: &CallableId| -> Option<Vec<String>> {
        let n = graph.callables.get(c)?;
        let (owner, _) = crate::names::split_last_segment(&n.qualified_name)?;
        Some(segs(owner))
    };
    let owners: Vec<Option<Vec<String>>> = cids.iter().map(owner_of).collect();
    let distinct: std::collections::BTreeSet<&Vec<String>> =
        owners.iter().flatten().collect();
    if distinct.len() < 2 {
        return cids.to_vec();
    }
    let written = segs(rh);
    if written.len() > 1 {
        let hit: Vec<CallableId> = cids
            .iter()
            .zip(&owners)
            .filter(|(_, o)| o.as_ref().is_some_and(|o| o.ends_with(&written)))
            .map(|(c, _)| *c)
            .collect();
        if !hit.is_empty() {
            return hit;
        }
        return cids.to_vec();
    }
    // Written bare: the owner declared inside the caller's enclosing
    // scopes, by the longest enclosing prefix.
    let Some(caller) = caller_qn.map(segs) else {
        return cids.to_vec();
    };
    let score = |o: &Vec<String>| -> usize {
        let parent = &o[..o.len().saturating_sub(1)];
        if !parent.is_empty() && caller.len() > parent.len() && caller.starts_with(parent)
        {
            parent.len()
        } else {
            0
        }
    };
    let best = owners.iter().flatten().map(score).max().unwrap_or(0);
    if best == 0 {
        return cids.to_vec();
    }
    cids.iter()
        .zip(&owners)
        .filter(|(_, o)| o.as_ref().is_some_and(|o| score(o) == best))
        .map(|(c, _)| *c)
        .collect()
}

/// The fields each class (Rust struct, Go struct, …) holds, by bare owner
/// name, for the facade/delegatee narrowing: type -> the field names that
/// hold it. Read from [`FileFacts::field_types`] and the per-method
/// `self.<field>` / `this.<field>` local types the plugins record, which
/// carry inherited fields too (`type_hints::inherit_member_fields` runs
/// before this pass).
struct MemberFieldTypes {
    by_owner:
        HashMap<(String, String), HashMap<String, std::collections::HashSet<String>>>,
}

impl MemberFieldTypes {
    fn bare(t: &str) -> String {
        let t = t.trim().trim_start_matches(['&', '*', '?']);
        let t = t.strip_prefix("mut ").unwrap_or(t);
        let t = t.split('<').next().unwrap_or(t);
        let t = t.split('[').next().unwrap_or(t);
        t.rsplit(['.', ':', '\\'])
            .next()
            .unwrap_or(t)
            .trim()
            .trim_end_matches(['?', '!'])
            .to_string()
    }

    /// The receiver prefix a language's per-method field entries carry.
    fn field_prefix(lang: &str) -> Option<&'static str> {
        match lang {
            "rust" | "python" | "swift" | "lua" => Some("self."),
            "javascript" | "typescript" | "dart" | "groovy" => Some("this."),
            "php" => Some("$this->"),
            "cpp" => Some("this->"),
            _ => None,
        }
    }

    fn build(facts: &[FileFacts]) -> Self {
        let mut by_owner: HashMap<
            (String, String),
            HashMap<String, std::collections::HashSet<String>>,
        > = HashMap::new();
        let mut add = |lang: &str, owner: &str, field: &str, ty: &str| {
            let (o, t) = (Self::bare(owner), Self::bare(ty));
            if !o.is_empty() && !t.is_empty() && o != t {
                by_owner
                    .entry((lang.to_string(), o))
                    .or_default()
                    .entry(t)
                    .or_default()
                    .insert(receiver_word(field));
            }
        };
        for f in facts {
            let lang = f.language.as_str();
            if !RECEIVER_METHOD_LANGS.contains(&lang) {
                continue;
            }
            for ft in &f.field_types {
                let field = ft
                    .field
                    .strip_suffix(cgg_core::DEREF_SUFFIX)
                    .unwrap_or(&ft.field);
                add(lang, &ft.owner, field, &ft.type_name);
            }
            let Some(prefix) = Self::field_prefix(lang) else {
                continue;
            };
            // Outside Rust the entries sit at their method's start.
            let starts: HashMap<u32, &cgg_core::DefRecord> = if lang == "rust" {
                HashMap::new()
            } else {
                f.definitions.iter().map(|d| (d.start_byte, d)).collect()
            };
            for lt in &f.local_types {
                let Some(field) = lt.var_name.strip_prefix(prefix) else {
                    continue;
                };
                if field.is_empty()
                    || field.contains(['.', '#', '>', '-'])
                    || lt.type_name.is_empty()
                    || lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX)
                {
                    continue;
                }
                let def = if lang == "rust" {
                    // The innermost definition holding the entry's scope.
                    f.definitions
                        .iter()
                        .filter(|d| {
                            d.start_byte <= lt.scope_byte && lt.scope_byte < d.end_byte
                        })
                        .min_by_key(|d| d.end_byte - d.start_byte)
                } else {
                    starts.get(&lt.scope_byte).copied()
                };
                if let Some(o) = def.and_then(|d| owner_from_qn(&d.qualified_name)) {
                    add(lang, o, field, &lt.type_name);
                }
            }
        }
        Self { by_owner }
    }

    /// The (normalized) names of the fields through which `owner` holds a
    /// `held`.
    fn fields(
        &self,
        lang: &str,
        owner: &str,
        held: &str,
    ) -> Option<&std::collections::HashSet<String>> {
        self.by_owner
            .get(&(lang.to_string(), owner.to_string()))
            .and_then(|m| m.get(held))
    }
}

/// A receiver or field name reduced for comparison: its last segment,
/// lowercased, with sigils, underscores and a C++ `m_` prefix dropped
/// (`self._client` -> `client`, `$this->repo` -> `repo`).
fn receiver_word(s: &str) -> String {
    let s = s.trim().trim_end_matches(['?', '!', ')', '(']);
    let last = s.rsplit(['.', '>', ':']).next().unwrap_or(s);
    let last = last
        .strip_prefix("m_")
        .filter(|r| !r.is_empty())
        .unwrap_or(last);
    last.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a receiver word names a class: the class name itself, its
/// last words (`manager` for `EntityManager`), the class name with a
/// prefix (`userRepository` for `Repository`), or a shortening of its
/// last word (`userRepo` for `UserRepository`).
fn receiver_names_class(word: &str, recv_raw: &str, class: &str) -> bool {
    let c: String = class
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if word.len() < 3 || c.is_empty() {
        return false;
    }
    if word == c {
        return true;
    }
    if word.len() >= 4 && (c.ends_with(word) || word.ends_with(&c)) {
        return true;
    }
    // The receiver's last camel/snake word, a prefix of the class's.
    let last_word = |s: &str| -> String {
        let s = s.rsplit(['.', '>', ':']).next().unwrap_or(s);
        let mut start = 0;
        let chars: Vec<(usize, char)> = s.char_indices().collect();
        for w in chars.windows(2) {
            let ((_, a), (i, b)) = (w[0], w[1]);
            if (a.is_lowercase() && b.is_uppercase()) || a == '_' {
                start = i;
            }
        }
        s[start..]
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let (rw, cw) = (last_word(recv_raw), last_word(class));
    rw.len() >= 4 && cw.len() > rw.len() && cw.starts_with(&rw)
}

/// The exemptions from the facade/delegatee narrowing: when a facade
/// candidate's body calls a delegatee candidate, the delegatee still
/// keeps its edge for the site when the receiver may hold the
/// delegatee's type itself.
struct DelegateeKeep<'a> {
    graph: &'a Graph,
    holds: &'a MemberFieldTypes,
    bases_by_owner: &'a HashMap<(String, String), Vec<String>>,
    derived_by_base: &'a HashMap<(String, String), Vec<String>>,
    by_owner_method: &'a HashMap<(String, String, String), Vec<CallableId>>,
}

impl DelegateeKeep<'_> {
    fn stays(
        &self,
        facade: CallableId,
        delegatee: CallableId,
        name: &str,
        receiver: &str,
    ) -> bool {
        let (Some(fa), Some(de)) = (
            self.graph.callables.get(&facade),
            self.graph.callables.get(&delegatee),
        ) else {
            return false;
        };
        if fa.language != de.language {
            return false;
        }
        let lang = de.language.as_str();
        let (Some(a), Some(b)) = (
            owner_from_qn(&fa.qualified_name).map(MemberFieldTypes::bare),
            owner_from_qn(&de.qualified_name).map(MemberFieldTypes::bare),
        ) else {
            return false;
        };
        if a == b {
            return false;
        }
        let rust = lang == "rust";
        let fields = self.holds.fields(lang, &a, &b);
        // Rust: a wrapper holding the delegatee's type as a field
        // (`struct Store { inner: Core }`, `Store::start` calling
        // `self.inner.start()`) forwards; a receiver may hold either type,
        // so the delegatee keeps its edge.
        if rust && fields.is_some() {
            return true;
        }
        // Elsewhere, and for every inherited delegatee, the receiver must
        // name the delegatee's side and not the facade's class: a newtype
        // wrapper and a controller holding a collaborator look alike (a
        // test gesture holding a pointer, a repository holding an entity
        // manager), and so do a mixin a pointer never mixes in and one
        // its receiver's class does. `gesture.up()` stays on
        // `TestGesture.up`; `pointer.up()` may run either.
        let word = receiver_word(receiver);
        if word.is_empty() || receiver_names_class(&word, receiver, &a) {
            return false;
        }
        // The field the facade holds the delegatee in
        // (`this.repo.save()` beside `Service.save` calling
        // `this.repo.save()`), or the delegatee's class
        // (`repository.save()`, `dataSource.manager.save()`).
        if !rust
            && let Some(fields) = fields
            && (fields.contains(&word) || receiver_names_class(&word, receiver, &b))
        {
            return true;
        }
        // The facade calls `super.m()` and another class inherits `m`
        // unchanged (a Dart mixin used twice, a Python base class): a
        // receiver named for the delegatee's class or that inheritor
        // (`script.log_info()` for a `Script(BaseScript)`) runs the
        // delegatee itself.
        self.inherited_unchanged(lang, &a, &b, name)
            .is_some_and(|heirs| {
                receiver_names_class(&word, receiver, &b)
                    || heirs
                        .iter()
                        .any(|c| receiver_names_class(&word, receiver, c))
            })
    }

    /// Whether the delegatee's class is an ancestor of the facade's (the
    /// facade calls `super.m()`), and another class inherits `m` from it
    /// without overriding it (a Dart mixin, a Python mixin or base class
    /// used by several classes): a receiver of that class runs the
    /// delegatee itself.
    fn inherited_unchanged<'s>(
        &'s self,
        lang: &str,
        facade: &str,
        delegatee: &str,
        m: &str,
    ) -> Option<Vec<&'s str>> {
        let key = |o: &str| (lang.to_string(), o.to_string());
        let declares = |o: &str| {
            self.by_owner_method.contains_key(&(
                lang.to_string(),
                o.to_string(),
                m.to_string(),
            ))
        };
        // The delegatee's class among the facade's ancestors (depth 8).
        let mut seen: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut frontier = vec![facade.to_string()];
        let mut found = false;
        for _ in 0..8 {
            let mut next = Vec::new();
            for o in &frontier {
                for b in self.bases_by_owner.get(&key(o)).into_iter().flatten() {
                    if b == delegatee {
                        found = true;
                    }
                    if seen.insert(b.clone()) {
                        next.push(b.clone());
                    }
                }
            }
            if found || next.is_empty() {
                break;
            }
            frontier = next;
        }
        if !found {
            return None;
        }
        let heirs: Vec<&str> = self
            .derived_by_base
            .get(&key(delegatee))
            .into_iter()
            .flatten()
            .filter(|c| {
                c.as_str() != facade
                    && !declares(c)
                    // No other direct base of `c` declares `m` itself.
                    && self
                        .bases_by_owner
                        .get(&key(c))
                        .into_iter()
                        .flatten()
                        .all(|o| o == delegatee || !declares(o))
            })
            .map(String::as_str)
            .collect();
        (!heirs.is_empty()).then_some(heirs)
    }
}

/// Languages where a call through a value (`obj.m()`, `$o->m()`,
/// `x.M()`) reaches only methods: a module-level function of the same
/// name is unreachable through a receiver, and the plugin labels the two
/// apart (`CallableKind::Method` vs `Function`). In these the duck-typed
/// fan-out keeps the methods of a mixed set, and records the set for the
/// facade/delegatee narrowing. Not Ruby (top-level `def`s are labelled
/// methods), Scala (class members are labelled functions) or Perl (no
/// method/function distinction); not Kotlin, which has its own extension
/// filter; not Java/C#, where everything is a method.
const RECEIVER_METHOD_LANGS: &[&str] = &[
    "python",
    "javascript",
    "typescript",
    "go",
    "rust",
    "cpp",
    "swift",
    "dart",
    "groovy",
    "php",
    "lua",
];

/// Languages whose typed-owner lookups are capped when they land on
/// several same-named classes (see the step 4 caller).
const SAME_NAME_OWNER_CAP_LANGS: &[&str] = &[
    "java",
    "apex",
    "csharp",
    "dart",
    "groovy",
    "go",
    "javascript",
    "typescript",
];

/// How many distinct owner paths (classes) the candidates are declared on.
fn distinct_owner_paths(graph: &Graph, cids: &[CallableId]) -> usize {
    cids.iter()
        .filter_map(|c| graph.callables.get(c))
        .filter_map(|n| {
            crate::names::split_last_segment(&n.qualified_name).map(|(o, _)| o)
        })
        .collect::<std::collections::BTreeSet<&str>>()
        .len()
}

fn narrow_specializations(
    graph: &Graph,
    cids: &[CallableId],
    rh: &str,
    fanout_cap: usize,
    capped: &mut u32,
) -> Option<Vec<CallableId>> {
    // Fast path: no candidate's qualified name carries a template
    // argument list, so there is nothing to narrow.
    if cids.len() < 2
        || !cids.iter().any(|c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| n.qualified_name.contains('<'))
        })
    {
        return Some(cids.to_vec());
    }
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    let spec = |c: &CallableId| {
        graph
            .callables
            .get(c)
            .and_then(|n| crate::names::raw_owner(&n.qualified_name))
            .map(compact)
    };
    // Trait-impl wrappers (`<T as Trait>`) are impls of the type itself,
    // not specializations of it.
    let owners: std::collections::BTreeSet<String> = cids
        .iter()
        .filter_map(spec)
        .filter(|o| !o.starts_with('<'))
        .collect();
    if owners.len() < 2 || !owners.iter().any(|o| o.contains('<')) {
        return Some(cids.to_vec());
    }
    // The receiver's last path segment, `::` inside template arguments
    // ignored.
    let mut depth = 0i32;
    let mut cut = 0;
    let b = rh.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' => depth -= 1,
            b':' if depth == 0 && b.get(i + 1) == Some(&b':') => cut = i + 2,
            _ => {}
        }
    }
    let written = compact(&rh[cut.min(rh.len())..]);
    // Only a receiver written with template arguments names one
    // specialization; a bare `Server` is the generic `Server<A>` too.
    let exact: Vec<CallableId> = if written.contains('<') {
        cids.iter()
            .copied()
            .filter(|c| spec(c).as_deref() == Some(written.as_str()))
            .collect()
    } else {
        Vec::new()
    };
    if !exact.is_empty() {
        return Some(exact);
    }
    // The cap counts the specializations, not the overloads each one
    // declares.
    if owners.len() > fanout_cap {
        *capped = cids.len() as u32;
        return None;
    }
    Some(cids.to_vec())
}

/// The `<Owner as Trait<Args>>` parts of a Rust trait-impl callable's
/// qualified name: (owner, trait path without arguments, arguments as
/// written). `None` for anything else.
fn rust_impl_parts(qn: &str) -> Option<(String, String, String)> {
    let (prefix, _) = crate::names::split_last_segment(qn)?;
    let (_, wrapper) = crate::names::split_last_segment(prefix)?;
    let inner = wrapper.trim().strip_prefix('<')?.strip_suffix('>')?;
    let (owner, tr) = inner.split_once(" as ")?;
    let (path, args) = match tr.find('<') {
        Some(i) => (&tr[..i], tr[i..].trim()),
        None => (tr, ""),
    };
    let compact = |t: &str| t.split_whitespace().collect::<String>();
    Some((compact(owner), compact(path), args.to_string()))
}

/// A trait argument list as written (`<&'static str>`) compared with a
/// call's [`cgg_core::RefRecord::arg_type`] (`&str`): lifetimes and
/// whitespace ignored; a sized byte array matches a byte-slice literal.
fn trait_arg_matches(args: &str, arg_type: &str) -> bool {
    let Some(inner) = args.strip_prefix('<').and_then(|a| a.strip_suffix('>')) else {
        return false;
    };
    let mut t = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            // A lifetime: skip its name.
            while chars
                .peek()
                .is_some_and(|n| n.is_alphanumeric() || *n == '_')
            {
                chars.next();
            }
            continue;
        }
        if !c.is_whitespace() {
            t.push(c);
        }
    }
    let t = t.replace("&mut", "&");
    if t == arg_type {
        return true;
    }
    arg_type == "&[u8]" && t.starts_with("&[u8;")
}

/// Narrow a Rust typed lookup that landed on several implementations of
/// one generic trait for one type — `<Bytes as From<&str>>::from`,
/// `<Bytes as From<u8>>::from`, … — which are not alternatives the
/// receiver leaves open but overloads its argument selects.
///
/// * The call's argument type ([`cgg_core::RefRecord::arg_type`]) picks
///   the one implementation it names, when exactly one does.
/// * Otherwise more implementations than `--fanout-cap` are not drawn as
///   edges to all of them (all but one are wrong): a workspace trait with
///   exactly one declaration in the graph binds to that declaration —
///   the dispatch surface, as `homogeneous_trait_declaration` does for a
///   duck-typed receiver — and anything else (a std trait such as
///   `From`, with no declaration node) is refused as
///   `fanout-cap-exceeded`, the count recorded.
/// * Within the cap, or for any other candidate set, nothing changes.
fn narrow_trait_overloads(
    graph: &Graph,
    cids: &[CallableId],
    r: &cgg_core::RefRecord,
    fanout_cap: usize,
    capped: &mut u32,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
) -> Option<Vec<CallableId>> {
    if cids.len() < 2 {
        return Some(cids.to_vec());
    }
    let mut parts: Vec<(CallableId, String)> = Vec::with_capacity(cids.len());
    let mut group: Option<(String, String)> = None;
    for c in cids {
        let Some((owner, path, args)) = graph
            .callables
            .get(c)
            .and_then(|n| rust_impl_parts(&n.qualified_name))
        else {
            return Some(cids.to_vec());
        };
        match &group {
            None => group = Some((owner, path)),
            Some(g) if g.0 == owner && g.1 == path => {}
            Some(_) => return Some(cids.to_vec()),
        }
        parts.push((*c, args));
    }
    let distinct: std::collections::BTreeSet<&str> =
        parts.iter().map(|(_, a)| a.as_str()).collect();
    if distinct.len() < 2 {
        return Some(cids.to_vec());
    }
    if let Some(at) = r.arg_type.as_deref() {
        let picked: Vec<CallableId> = parts
            .iter()
            .filter(|(_, a)| trait_arg_matches(a, at))
            .map(|(c, _)| *c)
            .collect();
        if !picked.is_empty() {
            return Some(picked);
        }
    }
    if cids.len() <= fanout_cap {
        return Some(cids.to_vec());
    }
    let (_, path) = group?;
    let trait_last = path.rsplit("::").next().unwrap_or(&path).to_string();
    let decls: Vec<CallableId> = by_owner_method
        .get(&("rust".to_string(), trait_last, r.name.clone()))
        .map(|v| {
            v.iter()
                .copied()
                .filter(|c| {
                    graph.callables.get(c).is_some_and(|n| {
                        !n.qualified_name.contains(" as ")
                            && n.trait_impl_target.is_none()
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if let [d] = decls.as_slice() {
        return Some(vec![*d]);
    }
    *capped = cids.len() as u32;
    None
}

/// The package a Perl sub belongs to: its qualified name minus the sub,
/// with the implicit `main` spelled as the empty package.
fn perl_package(qn: &str) -> &str {
    match qn.rsplit_once("::") {
        Some(("main", _)) | None => "",
        Some((p, _)) => p,
    }
}

/// Separates a Haskell alias from the number of a further module imported
/// under it in a file's module-alias map (`U\u{1f}1`): no written name
/// holds it, so no other reader of the map ever matches such a key.
const HASKELL_ALIAS_SEP: char = '\u{1f}';

/// Record Haskell's `import … as alias` of `path`. Several imports may
/// share one alias (`import qualified B as U`, `import qualified C as
/// U`): the first keeps the plain key, the others numbered keys.
fn insert_haskell_alias(aliases: &mut HashMap<String, String>, alias: &str, path: &str) {
    match aliases.get(alias) {
        None => {
            aliases.insert(alias.to_string(), path.to_string());
        }
        Some(m) if m == path => {}
        Some(_) => {
            for n in 1.. {
                let key = format!("{alias}{HASKELL_ALIAS_SEP}{n}");
                match aliases.get(&key) {
                    Some(m) if m == path => return,
                    Some(_) => {}
                    None => {
                        aliases.insert(key, path.to_string());
                        return;
                    }
                }
            }
        }
    }
}

fn try_resolve_ref(
    graph: &Graph,
    caller_file: FileId,
    lang: &str,
    r: &cgg_core::RefRecord,
    // The calling file's import bindings judged against the workspace
    // (FINDINGS A1). `external_out` is set when the call is refused
    // because it is written through a dependency.
    heads: &crate::heads::FileHeads,
    vocab: &crate::heads::WorkspaceVocab,
    external_out: &mut Option<String>,
    direct_imports: &HashMap<String, Vec<String>>,
    module_aliases: &HashMap<String, String>,
    unqualified_prefixes: &[String],
    // The file has imports scoped to a function or block, and this view
    // of it holds only those visible at `r` (`scoped_import_views`):
    // step 1d's "the file imports something" gate still reads the file.
    file_has_scoped: bool,
    scoped_simple: &ScopedSimple<'_>,
    // The imported modules as path forms (see `narrow_copies`).
    module_files: &[String],
    by_qn: &HashMap<(String, String), CallableId>,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    by_full_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    std_owner_trait_impls: &HashMap<(String, String, String), Vec<CallableId>>,
    reexports: &HashMap<(String, String), String>,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    // Class path -> bases as written, for a qualified `X.super.m()`.
    base_paths_by_owner: &QlBasePaths,
    // QL import reach, for a bare predicate call (see `QlScope`).
    ql_scope: &QlScope,
    // The reverse of `bases_by_owner` (see `derived_index`).
    derived_by_base: &HashMap<(String, String), Vec<String>>,
    // The names a Zig `@import("name")` of a package can resolve to in the
    // tree: every Zig file's stem and every directory holding Zig files.
    zig_packages: &std::collections::HashSet<String>,
    known_owners: &std::collections::HashSet<(String, String)>,
    stub_ids: &std::collections::HashSet<CallableId>,
    signatures: &HashMap<CallableId, &str>,
    var_types: &HashMap<String, String>,
    caller_qn: Option<&str>,
    // The callable the call is written in.
    caller_id: Option<CallableId>,
    fanout_cap: usize,
    // First path segments seen in Rust qualified names (see its
    // construction in `resolve`) — used to tell an unresolved workspace
    // path from an external crate before falling into step 5's fan-out.
    rust_path_heads: &RustPathVocab,
    workspace_owner_names: &std::collections::HashSet<String>,
    // Languages that record every class declaration (see its
    // construction in `resolve`).
    class_record_langs: &std::collections::BTreeSet<String>,
    // A Java anonymous class method's bases, which are not its owner's.
    own_bases: &HashMap<CallableId, Vec<String>>,
    // Every class of the languages recording no `ClassDecl` (see
    // `SuperChains`).
    super_chains: &SuperChains,
    kotlin_extensions: &KotlinExtensions,
    // Module-scoped resolution (FINDINGS A4/A5): the run's import→file
    // index and the calling file's module bindings.
    modix: &crate::modules::ModuleIndex<'_>,
    file_mods: &crate::modules::FileModules,
    // Library scope for languages whose imports name files (WS14).
    libix: &crate::libscope::LibIndex<'_>,
    // PHP namespaces and `use` tables (WS14).
    phpix: &crate::libscope::PhpIndex,
    // C#: which type a written name means where it is written.
    cs_types: &crate::cs_types::CsTypes<'_>,
    // Scala: wildcard-imported objects and their bases (WS14).
    scala_wild: &std::collections::BTreeSet<String>,
    // Qualified names more than one callable carries; see `resolve`.
    qn_collisions: &std::collections::HashSet<(String, String)>,
    // Those of them carried in more than one file (not an overload set).
    multi_file_qns: &std::collections::HashSet<(String, String)>,
    // The package or namespace each file declares first (`FileFacts::packages`).
    file_pkgs: &HashMap<FileId, String>,
    php_pkgs: &HashMap<CallableId, &str>,
    // `(file, qualified name)` → the overload set it declares.
    overloads: &HashMap<(FileId, &str), Vec<CallableId>>,
    // Owner names one declaration site owns (see `unique_owner_names`).
    unique_owners: &OwnerFacts,
    // Set when the call goes through a workspace module that provides
    // nothing it can name: the import as written.
    refused_module: &mut Option<String>,
    // Set when the binding is structurally certain: an exact lookup inside
    // the module the call is written through, an exact path the call or
    // an import anchors, or a known type that one declaration site owns
    // (see `CertainCtx`). The caller reports a single such binding `high`.
    module_certain: &mut bool,
    // Set to the candidate count when the fan-out cap rejected a
    // non-empty set, so the caller can record the drop instead of
    // leaving the site looking uncalled.
    capped: &mut u32,
    // Set when the call names a class cgg knows but that declares no
    // initializer, so the caller can say that rather than "no candidate".
    no_ctor: &mut bool,
    // Set to the Python duck-typed candidate set when the fan-out
    // produced it, for the post-resolution facade/delegatee narrowing
    // (fork.5).
    fanout_rec: &mut Option<Vec<CallableId>>,
    // See `resolve`.
    components: &crate::components::ComponentRoots,
    // Set when the global by-name fallback (step 1d) bound the call.
    by_name: &mut bool,
    // Set when the call bound through the type of a module-level
    // instance that may be written again (a Python module global).
    instance_guess: &mut bool,
) -> Option<Vec<CallableId>> {
    let copy_scope = CopyScope {
        caller_file,
        file_pkgs,
        php_pkgs,
        direct_imports,
        unqualified_prefixes,
        fanout_cap,
    };
    let cert = CertainCtx {
        graph,
        unique_owners,
        qn_collisions,
        multi_file_qns,
        arity_picks_overload: r.arity.is_some()
            && crate::type_hints::OVERLOAD_ARITY_LANGS.contains(&lang),
        weak_receiver: r.weak_receiver_type || r.from_macro_arg,
        lang,
        caller_file,
        direct_imports,
    };
    // A paren-less member site (`b.size`) binds only through a receiver
    // typed by `type_hints` (rewritten to a type name), `this`/`super`, or
    // as a bare name; through an untyped value nothing can bind it (it is
    // never fanned out by name), so it is not looked up at all.
    if r.paren_less {
        let rh = r.receiver_hint.trim();
        if !rh.is_empty()
            && !matches!(rh, "this" | "super" | "self")
            && !rh.starts_with(char::is_uppercase)
            && !r.typed_receiver
        {
            return None;
        }
    }
    // Descriptor / interface-definition languages (Smithy, Protobuf,
    // GraphQL). Their references are shape/message/type names that are
    // effectively unique identifiers within the model, so a global
    // by-simple-name match is both safe and the right resolution — it
    // links references across files in the same namespace/package (and
    // same-file edges already emitted by the intra-file linker are
    // deduplicated by the caller). Bounded to ≤4 candidates to stay
    // conservative if a name genuinely collides.
    if matches!(
        lang,
        "smithy" | "proto" | "graphql" | "openapi" | "asyncapi"
    ) {
        if let Some(cids) = by_simple.get(&(lang.to_string(), r.name.clone()))
            && !cids.is_empty()
            && cids.len() <= 4
        {
            return Some(cids.clone());
        }
        return None;
    }

    // `super.m()` / `super().m()` names the caller's base types, nothing
    // else. When the caller's class declares its bases, the call is the
    // first `m` up that chain (`resolve_via_bases` never looks at the
    // class itself). Where the plugin records every class, a chain that
    // finds none has left the tree (`super.onCreate()` in a class
    // extending a framework type): the call is into the dependency,
    // refused and recorded by the caller as `super-base-out-of-graph`,
    // where name matching bound it to every unrelated `onCreate` in the
    // workspace. Elsewhere a miss, and a class with no recorded bases,
    // keep the name-matching reading below.
    if lang == "ql"
        && let Some(q) = super_qualifier(&r.receiver_hint)
        && caller_qn.and_then(owner_from_qn).is_some()
    {
        // `X.super.m()`: the named base's chain only, even when the
        // base's short name is also the caller's own (`class Container
        // extends Impl::Container`).
        let found = resolve_qualified_super(
            lang,
            caller_file,
            q,
            &r.name,
            graph,
            by_owner_method,
            base_paths_by_owner,
            module_aliases,
        );
        if let Some(cids) = &found {
            if cids.len() > fanout_cap && !one_method(graph, cids, fanout_cap) {
                *capped = cids.len() as u32;
                return None;
            }
            *module_certain = cids.len() == 1 && cert.path_even_weak(cids);
        }
        if found.is_some() || class_record_langs.contains(lang) {
            return found;
        }
    }
    if is_super_receiver(lang, &r.receiver_hint)
        && let Some(own) = caller_qn.and_then(owner_from_qn)
    {
        let own = own.split('<').next().unwrap_or(own).trim();
        // In an anonymous class body `super` is the anonymous class's
        // base: its own member, or one that base inherits.
        if let Some(bases) = caller_id.and_then(|c| own_bases.get(&c)) {
            for b in bases {
                if let Some(cids) = by_owner_method
                    .get(&(lang.to_string(), b.clone(), r.name.clone()))
                    .filter(|v| !v.is_empty())
                {
                    return Some(cids.clone());
                }
                if let Some(cids) =
                    resolve_via_bases(lang, b, &r.name, by_owner_method, bases_by_owner)
                {
                    return Some(cids);
                }
            }
            return None;
        }
        match bases_by_owner.get(&(lang.to_string(), own.to_string())) {
            Some(b) if !b.is_empty() => {
                // QL: an unqualified `super.m()` with two bases declaring
                // `m` is ambiguous (QL asks for `B.super.m()`); every
                // declaring base of the nearest level is a candidate.
                let found = if lang == "ql" {
                    resolve_via_bases_all(
                        graph,
                        lang,
                        own,
                        &r.name,
                        by_owner_method,
                        bases_by_owner,
                    )
                } else {
                    resolve_via_bases(lang, own, &r.name, by_owner_method, bases_by_owner)
                };
                // A C++ member initializer calls a base's constructor or
                // initializes a data member: a base's same-named method
                // (`value(nullptr)` beside a base's `value()`) is neither.
                let found = if lang == "cpp" {
                    found
                        .map(|cids| {
                            cids.into_iter()
                                .filter(|c| {
                                    graph.callables.get(c).is_some_and(|n| {
                                        n.kind == CallableKind::Constructor
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .filter(|cids| !cids.is_empty())
                } else {
                    found
                };
                // A base constructor (`super(…)`, `: base(…)`) is the base
                // class's own: bases are recorded by bare name, so the chain
                // reaches every class of that name. The copy the calling
                // file declares (a nested `Inner` base in each of
                // many generated files), else the one nearest the caller,
                // is the base.
                let found = found.map(|cids| {
                    let all_ctors = cids.iter().all(|c| {
                        graph
                            .callables
                            .get(c)
                            .is_some_and(|n| n.kind == CallableKind::Constructor)
                    });
                    if !all_ctors || cids.len() < 2 {
                        return cids;
                    }
                    let own_file: Vec<CallableId> = cids
                        .iter()
                        .copied()
                        .filter(|c| {
                            graph
                                .callables
                                .get(c)
                                .is_some_and(|n| n.file == caller_file)
                        })
                        .collect();
                    if !own_file.is_empty() {
                        return own_file;
                    }
                    nearest_class_copies(graph, &cids, caller_file).unwrap_or(cids)
                });
                if found.is_some() || class_record_langs.contains(lang) {
                    // The caller's class and the base the chain found are
                    // each the only type of their name.
                    *module_certain = (lang == "ql"
                        && found.as_deref().is_some_and(|f| {
                            f.len() == 1
                                && cert.owner_name(lang, own)
                                && cert.path_even_weak(f)
                        }))
                        || (lang != "ql"
                            && !super_owner_may_be_anonymous(lang)
                            && found.as_deref().is_some_and(|f| {
                                cert.owner_name(lang, own)
                                    && cert.owner(f)
                                    && cert.bases_anchored(own, bases_by_owner)
                                    && one_declaring_ancestor(
                                        lang,
                                        own,
                                        &r.name,
                                        by_owner_method,
                                        bases_by_owner,
                                    )
                            }));
                    return found;
                }
            }
            // A recorded class that names no base extends the language's
            // root type (`Object`, `object`): nothing in the tree.
            Some(_) if class_record_langs.contains(lang) => return None,
            _ => {}
        }
        // JS/TS, Dart, Swift, Objective-C: the chain read off the class
        // declarations themselves, empty classes included. A chain that
        // reaches no `m` and leaves the tree only through plain base
        // names is a call into a base outside the tree
        // (`super.componentDidMount()`, `super.dispose()`,
        // `[super setUp]`), refused as `super-base-out-of-graph`.
        // Not in a minified bundle, whose one-letter class names the
        // bundler reuses for unrelated classes.
        let walked = if cert.minified_caller() {
            SuperWalk::Unknown
        } else {
            super_chains.walk(lang, own, &r.name, by_owner_method, bases_by_owner)
        };
        match walked {
            SuperWalk::Found(cids) => {
                // Same-named bases in several files (copies, minified
                // bundles naming every class `E`): the caller's own file's,
                // else the nearest copies; over the cap, refused.
                let own_file: Vec<CallableId> = cids
                    .iter()
                    .copied()
                    .filter(|c| {
                        graph
                            .callables
                            .get(c)
                            .is_some_and(|n| n.file == caller_file)
                    })
                    .collect();
                let cids = if !own_file.is_empty() {
                    own_file
                } else {
                    nearest_class_copies(graph, &cids, caller_file).unwrap_or(cids)
                };
                if cids.len() > fanout_cap && !one_method(graph, &cids, fanout_cap) {
                    *capped = cids.len() as u32;
                    return None;
                }
                return Some(cids);
            }
            SuperWalk::LeavesTree => return None,
            SuperWalk::Unknown => {}
        }
    }
    // A base constructor (`super(…)`), Ruby's bare `super` and a C++
    // base initializer name exactly a base's member: when the chain does
    // not reach one, it is outside the tree, never a same-named member
    // elsewhere.
    if is_super_receiver(lang, &r.receiver_hint)
        && (constructor_names(lang).contains(&r.name.as_str())
            || matches!(lang, "ruby" | "cpp"))
    {
        return None;
    }

    // Step 0b: a Kotlin extension function in scope. A receiver whose type
    // is known picks among those declared on it or a supertype, a member of
    // the type first.
    if lang == "kotlin"
        && !r.receiver_hint.is_empty()
        && !is_super_receiver(lang, &r.receiver_hint)
    {
        let ty = match caller_id.and_then(|c| graph.callables.get(&c)) {
            Some(caller) => kotlin_extensions.receiver_type(caller, r),
            None => Named::Unknown,
        };
        if ty != Named::Unknown
            && let Some(cids) = by_simple.get(&(lang.to_string(), r.name.clone()))
            && cids.iter().any(|c| kotlin_extensions.ids.contains(c))
        {
            let fit = OverloadFit::new(lang, r.arity, signatures).labelled(&r.arg_labels);
            let member = match &ty {
                Named::Class(c) => kotlin_extensions
                    .scopes
                    .member(c, &r.name, &|v| fit.any_fits(graph, v)),
                Named::Std(t) if cgg_core::stdlib::kotlin_builtin_member(t, &r.name) => {
                    Reach::Open
                }
                _ => Reach::Closed,
            };
            if !matches!(member, Reach::Declares { .. })
                && let Some((found, exact)) = kotlin_extensions.on_type(
                    graph,
                    &ty,
                    cids,
                    caller_file,
                    direct_imports,
                    &fit,
                )
            {
                *module_certain =
                    exact && member == Reach::Closed && !r.weak_receiver_type;
                return Some(found);
            }
            // A check may have narrowed the value (`if (x is W) x.f()`): the
            // extensions in scope that would take it then.
            if member == Reach::Closed
                && kotlin_extensions.receiver_is_typed(caller_file, r)
            {
                let maybe: Vec<CallableId> = cids
                    .iter()
                    .copied()
                    .filter(|&c| {
                        kotlin_extensions.ids.contains(&c)
                            && kotlin_extensions.receiver_call_target(
                                graph,
                                c,
                                caller_file,
                                direct_imports,
                            )
                            && fit.any_fits(graph, &[c])
                            && graph.callables.get(&c).is_some_and(|n| {
                                kotlin_extensions.scopes.extension_takes(n, &ty)
                                    == Takes::Maybe
                            })
                    })
                    .collect();
                if !maybe.is_empty() && maybe.len() <= fanout_cap {
                    *by_name = true;
                    return Some(maybe);
                }
            }
        }
        // `expr.ext()` calls an extension declared in the calling file or
        // brought in by `import pkg.ext`, whatever the receiver expression
        // is: its type, where cgg does not know it, only decides between
        // the extension and a member of the same name. One that cannot take
        // a value of the known type is not the callee.
        if let Some(mut cids) = kotlin_extension_in_scope(
            r,
            caller_file,
            kotlin_extensions,
            direct_imports,
            by_qn,
            by_owner_method,
        ) {
            if ty != Named::Unknown && kotlin_extensions.receiver_is_typed(caller_file, r)
            {
                cids.retain(|c| {
                    graph.callables.get(c).is_none_or(|n| {
                        kotlin_extensions.scopes.extension_takes(n, &ty) != Takes::Never
                    })
                });
            }
            if !cids.is_empty() {
                return Some(cids);
            }
        }
    }

    // Step 0: a call written through a dependency — a module, package,
    // namespace or class the file imports from outside the tree, or a
    // bare name imported from one (`external_out` says which). Every step below would match it by
    // NAME against the workspace (`requests.post` -> `app.util.post`,
    // `StringUtils.isBlank` -> a local `StringUtils`), which is a
    // coincidence of spelling, not a call. The exact-path steps cannot
    // succeed for it either: nothing in the tree lives under that path.
    if let Some(module) = heads.external_head(lang, r, vocab) {
        // C++: a namespace opened through a macro (`namespace
        // KWSYS_NAMESPACE {`, `ASMJIT_BEGIN_SUB_NAMESPACE(a64)`) never
        // appears in a qualified name, so its head looks undeclared. A name
        // the file's in-tree include closure declares may be that
        // namespace's member, and keeps the reading cgg had before.
        let declared_by_include = lang == "cpp" && direct_imports.contains_key(&r.name);
        // Java/Kotlin/C# resolve a bare name to a member of the calling
        // class (or an inherited one) before any import, so a static or
        // function import of the same name does not reach it there — and
        // the call is that member, not whatever else carries the name.
        let member_of_caller = if r.receiver_hint.is_empty()
            && matches!(lang, "java" | "kotlin" | "scala" | "csharp")
        {
            caller_qn.and_then(owner_from_qn).and_then(|own| {
                by_owner_method
                    .get(&(lang.to_string(), own.to_string(), r.name.clone()))
                    .filter(|v| !v.is_empty())
                    .cloned()
                    .or_else(|| {
                        resolve_via_bases(
                            lang,
                            own,
                            &r.name,
                            by_owner_method,
                            bases_by_owner,
                        )
                    })
            })
        } else {
            None
        };
        // A Kotlin package is no class: its functions do not come before
        // an import.
        let member_of_caller = member_of_caller.filter(|cids| {
            lang != "kotlin"
                || !cids
                    .iter()
                    .all(|c| kotlin_extensions.top_level_package(graph, *c).is_some())
        });
        if member_of_caller.is_some() {
            return member_of_caller;
        }
        // TypeScript: a member an in-tree module augmentation declares on
        // the dependency's type (`declare module 'lib' { interface
        // Router { mountAll(): void } }`) is the tree's, reached through
        // a receiver typed with that type (`this.router.mountAll()`).
        if lang == "typescript" && !r.receiver_hint.is_empty() {
            let owner = r
                .receiver_hint
                .rsplit('.')
                .next()
                .unwrap_or(&r.receiver_hint);
            let marker = format!("ts-augments:{module}");
            let augmented: Vec<CallableId> = by_owner_method
                .get(&(lang.to_string(), owner.to_string(), r.name.clone()))
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|c| {
                            graph
                                .callables
                                .get(c)
                                .is_some_and(|n| n.attributes.contains(&marker))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !augmented.is_empty() {
                *module_certain = augmented.len() == 1;
                return Some(augmented);
            }
        }
        if !declared_by_include {
            *external_out = Some(module);
            return None;
        }
    }

    // Lua: a call through a global the host program installs (`ngx.say()`,
    // `love.graphics.draw()`, `vim.api.nvim_create_autocmd()`) is the
    // host's. The tree's own definition of that very member (a patch,
    // `function ngx.req.set_body_data(…)`, or a stub) is what it reaches;
    // where the tree writes into that part of the table (`kong.db = …`,
    // a `vim/lsp.lua` module) the call keeps its reading below; anything
    // else is external, never a same-named function of the tree.
    if lang == "lua"
        && let Some((host, path)) = lua_host_receiver(r, heads, file_mods)
    {
        let want = format!("{path}.{}", r.name);
        let exact: Vec<CallableId> = by_simple
            .get(&(lang.to_string(), r.name.clone()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|c| {
                graph.callables.get(c).is_some_and(|n| {
                    cgg_lang::plugins::lua::host_global_path(&n.qualified_name).as_deref()
                        == Some(want.as_str())
                })
            })
            .collect();
        // A test's stand-in for a host function (`_G.ngx.log = function`
        // in a spec) is the host's function to tests only: production
        // code calls the host's own.
        let in_test = |f: FileId| {
            graph
                .files
                .get(&f)
                .is_some_and(|rec| rec.test_role.is_some())
        };
        let stubbed = !exact.is_empty();
        let exact: Vec<CallableId> = if in_test(caller_file) {
            exact
        } else {
            exact
                .into_iter()
                .filter(|c| graph.callables.get(c).is_some_and(|n| !in_test(n.file)))
                .collect()
        };
        if !exact.is_empty() {
            return Some(exact);
        }
        if stubbed || !vocab.lua_host_supplies(&path) {
            *external_out = Some(host);
            return None;
        }
    }

    // Step 0c: a call written through an import of a workspace module
    // (`svc.f()`, `legacy.run()`, `helpers.f()`, `pkg.mod.Cls().m()`,
    // `jobs.NewRunner().M()`) is looked up in the file that module is,
    // through its re-exports — never by name across the tree. A module
    // that provides nothing the call can name is a refusal, recorded by
    // the caller; it does not fall through to the name matching below.
    if matches!(lang, "javascript" | "typescript" | "python" | "go" | "lua")
        && !heads.locals.shadows_receiver_head(r)
        && let Some(scoped) = file_mods.resolve(
            modix,
            lang,
            caller_file,
            r,
            caller_id
                .and_then(|id| graph.callables.get(&id))
                .map(|c| c.signature_hint.as_str()),
            constructor_names(lang),
            &|owner: &str, method: &str| {
                resolve_via_bases(lang, owner, method, by_owner_method, bases_by_owner)
            },
        )
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, certain } => {
                *module_certain = certain;
                // Lua `local log = require("log")` then `log()`: a function
                // of the module's file found by name (the table's
                // `__call` may delegate to it), not one the import names.
                if lang == "lua" && r.receiver_hint.is_empty() && !certain {
                    *by_name = true;
                }
                return Some(cids);
            }
            crate::modules::Scoped::Instance { cids, certain } => {
                *module_certain = certain && cids.len() == 1;
                *instance_guess = !certain;
                return Some(cids);
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous => return None,
            crate::modules::Scoped::NoCtor => {
                *no_ctor = true;
                return None;
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
        }
    }
    // WS14: a Dart call through the library scope — the file's own
    // library, its imports' exported namespaces (`show`/`hide`), an
    // import prefix — binds there, or is refused / external; never
    // matched by name across the tree.
    if lang == "dart"
        && !heads.locals.shadows_receiver_head(r)
        && let Some(scoped) = libix.resolve_dart(caller_file, r, caller_qn)
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, certain }
            | crate::modules::Scoped::Instance { cids, certain } => {
                *module_certain = certain && cids.len() == 1;
                return Some(cids);
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous => return None,
            crate::modules::Scoped::NoCtor => {
                *no_ctor = true;
                return None;
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
        }
    }
    // WS14: a Zig call through file-level `@import`s and aliases
    // (`std.debug.print()`) is the function the file the path ends in
    // declares; through a dependency, external.
    if lang == "zig"
        && !heads.locals.shadows_receiver_head(r)
        && let Some(scoped) = libix.resolve_zig(caller_file, r)
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, certain }
            | crate::modules::Scoped::Instance { cids, certain } => {
                *module_certain = certain && cids.len() == 1;
                return Some(cids);
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous => return None,
            crate::modules::Scoped::NoCtor => return None,
        }
    }
    // A Zig value through a module, a type or `Self` names that
    // container's declaration: what the module lookup above did not bind
    // (`constants.verify` a constant, not a function) binds nothing — never
    // a same-named function elsewhere.
    if lang == "zig" && r.value_ref && !r.receiver_hint.is_empty() {
        return None;
    }
    // WS14b: a Perl method call on the caller's invocant (`$self->m()`)
    // is the caller's package's `m` or one it inherits; inherited from a
    // base outside the tree, external.
    if lang == "perl"
        && let Some(scoped) = libix.resolve_perl(r, caller_qn)
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, certain }
            | crate::modules::Scoped::Instance { cids, certain } => {
                *module_certain = certain && cids.len() == 1;
                return Some(cids);
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous | crate::modules::Scoped::NoCtor => {
                return None;
            }
        }
    }
    // WS14: PHP namespaces and `use` imports. `X::m()` is the method of
    // the class `X` names through them (a dependency's class is
    // external); `parent::m()` the caller's base's; `f()` the namespace's
    // function, else the global one.
    if lang == "php"
        && let Some(scoped) = phpix.resolve(caller_file, r, caller_qn)
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, certain }
            | crate::modules::Scoped::Instance { cids, certain } => {
                *module_certain = certain && cids.len() == 1;
                return Some(cids);
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous => return None,
            crate::modules::Scoped::NoCtor => return None,
        }
    }
    // Objective-C `@selector(tap:)`: the method of that selector on every
    // class declaring one — the receiver is chosen at run time. One class
    // is certain; several are a fan-out, refused over the cap.
    if lang == "objc" && r.receiver_hint == cgg_core::OBJC_SELECTOR_RECEIVER {
        let cands: Vec<CallableId> = by_simple
            .get(&(lang.to_string(), r.name.clone()))
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|c| {
                        graph
                            .callables
                            .get(c)
                            .is_some_and(|n| n.qualified_name.contains("::"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if cands.is_empty() {
            return None;
        }
        if cands.len() > fanout_cap {
            *capped = cands.len() as u32;
            return None;
        }
        *module_certain = cands.len() == 1;
        return Some(cands);
    }
    // Clojure `alias/f` / `a.b.ns/f`: the function `f` of the namespace
    // the file's `(:require [a.b.ns :as alias])` names — its exact
    // qualified name, `a.b.ns/f` — never a same-named function of another
    // namespace. A namespace the tree does not define is left as it was.
    if lang == "clojure"
        && let Some((ns, f)) = r.name.split_once('/')
        && !ns.is_empty()
        && !f.is_empty()
    {
        let ns = module_aliases.get(ns).map_or(ns, String::as_str);
        if let Some(cid) = by_qn.get(&(lang.to_string(), format!("{ns}/{f}"))) {
            *module_certain = true;
            return Some(vec![*cid]);
        }
        return None;
    }
    // Haskell `U.helper` / `Data.Map.lookup`: the function of the module
    // the file imports under that name (an `as` alias, or the module's
    // own name), its exact qualified name — never another module's
    // same-named function. A module the file does not import, or one that
    // does not declare the name, binds nothing.
    if lang == "haskell" && !r.receiver_hint.is_empty() {
        let rh = r.receiver_hint.as_str();
        // Every module imported under the alias (`import qualified B as
        // U` and `import qualified C as U` both answer `U.f`).
        let mut modules: Vec<&str> = module_aliases
            .get(rh)
            .map(String::as_str)
            .into_iter()
            .chain(
                (1..)
                    .map_while(|n| {
                        module_aliases.get(&format!("{rh}{HASKELL_ALIAS_SEP}{n}"))
                    })
                    .map(String::as_str),
            )
            .collect();
        if modules.is_empty() {
            modules.extend(
                unqualified_prefixes
                    .iter()
                    .chain(module_aliases.values())
                    .find(|m| m.as_str() == rh)
                    .map(String::as_str),
            );
        }
        let mut found: Vec<CallableId> = modules
            .iter()
            .filter_map(|m| by_qn.get(&(lang.to_string(), format!("{m}.{}", r.name))))
            .copied()
            .collect();
        found.sort_unstable();
        found.dedup();
        // Several modules under one alias declaring the name: a class
        // method and an instance body (both recorded as functions), or a
        // name GHC would call ambiguous. Each is a candidate, none certain.
        match found.len() {
            0 => return None,
            1 => {
                *module_certain = true;
                return Some(found);
            }
            _ => return Some(found),
        }
    }
    // WS34: F# `Mod.f` through the module path the file can see.
    if lang == "fsharp"
        && let Some(cids) = libix.resolve_fsharp(caller_file, r)
    {
        *module_certain = cids.len() == 1;
        return Some(cids);
    }
    // WS12b: Elixir `Mod.f()` / `&Mod.f/1` / `__MODULE__.f()` / `:m.f()`
    // name module `Mod` through the file's aliases: its `f` of the call's
    // arity, never another module's `f`.
    if lang == "elixir"
        && let Some(scoped) = libix.resolve_elixir(caller_file, caller_qn, r)
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, .. }
            | crate::modules::Scoped::Instance { cids, .. } => {
                let found =
                    crate::intra_file::first_clause_per_arity(graph, &cids, r.arity);
                *module_certain = found.len() == 1;
                // No function of the module takes the call's arity.
                return (!found.is_empty()).then_some(found);
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous | crate::modules::Scoped::NoCtor => {
                return None;
            }
        }
    }
    // Scala: `Util.f()` through `import p.Util` is `p.Util`'s `f` — Scala
    // qualified names carry no package, so the by-name and owner lookups
    // below cannot tell it from a same-named `q.Util`.
    if lang == "scala"
        && !r.receiver_hint.is_empty()
        && !heads.locals.shadows_receiver_head(r)
        && let Some(scoped) = libix.resolve_scala_receiver(caller_file, r)
    {
        match scoped {
            crate::modules::Scoped::Bound { cids, certain }
            | crate::modules::Scoped::Instance { cids, certain } => {
                *module_certain = certain
                    && (cids.len() == 1 || one_method(graph, &cids, fanout_cap.max(1)));
                return Some(cids);
            }
            crate::modules::Scoped::External(module) => {
                *external_out = Some(module);
                return None;
            }
            crate::modules::Scoped::Refused(module) => {
                *refused_module = Some(module);
                return None;
            }
            crate::modules::Scoped::Ambiguous | crate::modules::Scoped::NoCtor => {
                return None;
            }
        }
    }
    // Erlang `m:f(…)` names module `m` (FINDINGS R14): its `f`, the copy
    // the evidence singles out when the module is vendored more than once
    // — never another module's `f`.
    if lang == "erlang" && !r.receiver_hint.trim().is_empty() {
        let m = r.receiver_hint.trim();
        let simple = r.name.rsplit(':').next().unwrap_or(&r.name);
        if m.chars().all(|c| c.is_alphanumeric() || c == '_') {
            let qn = format!("{m}:{simple}");
            let exact: Vec<CallableId> = by_simple
                .get(&(lang.to_string(), simple.to_string()))
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|c| {
                            graph
                                .callables
                                .get(c)
                                .is_some_and(|n| n.qualified_name == qn)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if exact.is_empty() {
                return None;
            }
            let found = narrow_copies(
                graph,
                &exact,
                caller_file,
                &[m.to_ascii_lowercase()],
                false,
            )?;
            // One function per arity: the call's argument count picks it,
            // and the first clause stands for the function.
            let found = crate::intra_file::first_clause_per_arity(graph, &found, r.arity);
            *module_certain = found.len() == 1;
            return (!found.is_empty()).then_some(found);
        }
    }
    // JS/TS qualified names carry no module (`spawnJob`, `Runner.start`):
    // every lookup of one below by exact name is a lookup by bare name,
    // answered by whichever same-named callable was indexed last.
    let bare_qns = matches!(lang, "javascript" | "typescript");

    // WS14b: a Scala bare call is a member of the type around it or one
    // it inherits, its bases resolved through the declaring file's
    // imports and package (not by simple name); a companion object's
    // members are not the class's.
    if lang == "scala"
        && (r.receiver_hint.is_empty() || r.receiver_hint == "this")
        && !r.dot_call
    {
        let fit = OverloadFit::new(lang, r.arity, signatures).labelled(&r.arg_labels);
        match libix.resolve_scala_bare(caller_file, r, &|v| fit.any_fits(graph, v)) {
            Some(crate::modules::Scoped::Bound { cids, certain }) => {
                *module_certain = certain;
                return Some(cids);
            }
            Some(crate::modules::Scoped::External(module))
                if r.receiver_hint.is_empty() =>
            {
                *external_out = Some(module);
                return None;
            }
            _ => {}
        }
    }
    // `self.m()` / `this.m()` the intra-file linker left (the calling
    // class does not declare `m` in its file): a member of the calling
    // class or one it inherits, found through the declared base chain
    // across files — never another class's `m` matched by name. Nothing
    // found there falls through (a base outside the tree).
    let fit = OverloadFit::new(lang, r.arity, signatures).labelled(&r.arg_labels);
    if crate::intra_file::self_receiver_reaches_bases(lang, &r.receiver_hint)
        && let Some(caller) = caller_qn
        && let Some(member) = member_of_calling_class(
            graph,
            lang,
            &r.name,
            caller,
            caller_file,
            by_owner_method,
            bases_by_owner,
            derived_by_base,
            fanout_cap,
            capped,
            &cert,
            module_certain,
            &fit,
        )
    {
        return member;
    }
    // Step 1: direct import match — `foo()` where `foo` was
    // imported.
    if r.receiver_hint.is_empty() {
        let bare_scope = BareScope {
            r,
            caller: caller_id,
            caller_file,
            caller_qn,
            module_aliases,
            direct_imports,
            unqualified_prefixes,
            bases_by_owner,
            scala_wild,
        };
        // Java/C#: a bare name is a member of the calling class or one it
        // inherits before any static import (see `member_of_calling_class`).
        // Ruby (WS8): a bare `helper` is `self`'s — the class's, a
        // superclass's or an included module's.
        // Kotlin, Groovy and Swift: only the call none of the
        // calling class's own overloads can take, which an inherited one
        // can (the intra-file linker left it): a bare name there may also
        // be a top-level function, so nothing else is claimed.
        if (matches!(lang, "java" | "apex" | "csharp" | "ruby" | "ql")
            || matches!(lang, "kotlin" | "groovy" | "swift")
                && caller_qn.is_some_and(|c| {
                    inherited_overload_only(
                        graph,
                        lang,
                        &r.name,
                        c,
                        by_owner_method,
                        bases_by_owner,
                        &fit,
                    )
                }))
            && let Some(caller) = caller_qn
            && let Some(member) = member_of_calling_class(
                graph,
                lang,
                &r.name,
                caller,
                caller_file,
                by_owner_method,
                bases_by_owner,
                derived_by_base,
                fanout_cap,
                capped,
                &cert,
                module_certain,
                &fit,
            )
        {
            return member;
        }
        // Kotlin: a member the calling class inherits, or an extension's
        // receiver has, comes before every import and the package.
        let implicit = if lang == "kotlin"
            && !r.dot_call
            && !r.paren_less
            && let Some(caller) = caller_id.and_then(|c| graph.callables.get(&c))
        {
            kotlin_extensions
                .scopes
                .implicit_member(caller, &r.name, &|v| fit.any_fits(graph, v))
        } else {
            Reach::Open
        };
        if let Reach::Declares {
            class,
            members,
            certain,
        } = &implicit
        {
            let owner = class.rsplit('.').next().unwrap_or(class);
            let own = caller_qn.and_then(owner_from_qn).unwrap_or(owner);
            let mut set = members.clone();
            for c in overrides_seen_from(
                graph,
                caller_file,
                overrides_below(lang, &[own], &r.name, by_owner_method, derived_by_base),
            ) {
                if !set.contains(&c) {
                    set.push(c);
                }
            }
            let set = crate::dispatch::without_kotlin_actuals(graph, set);
            if set.len() > fanout_cap && !one_method(graph, &set, fanout_cap) {
                *capped = set.len() as u32;
                return None;
            }
            *module_certain = *certain
                && set.len() == members.len()
                && !r.loose_self
                && cert.path(&set);
            return Some(set);
        }
        // Kotlin: no member claims the name, so an explicit import does,
        // whatever member of the name the file itself declares elsewhere.
        if lang == "kotlin"
            && !r.dot_call
            && let Some((module, true, _)) = heads.binding(&r.name)
        {
            *external_out = Some(module.to_string());
            return None;
        }
        if lang == "apex"
            && let Some(ctors) = apex_constructors(graph, &r.name, caller_qn, by_simple)
        {
            let ctors = nearest_class_copies(graph, &ctors, caller_file)?;
            *module_certain = cert.path(&ctors);
            return Some(ctors);
        }
        // An exact Java/C# lookup reaches the overload set it lands in, a
        // Rust one every `#[cfg]` twin.
        let with_overloads = |cid: CallableId| -> Vec<CallableId> {
            if lang == "rust" {
                return rust_cfg_twins(graph, cid, by_full_owner_method);
            }
            if !matches!(lang, "java" | "csharp") {
                return vec![cid];
            }
            graph
                .callables
                .get(&cid)
                .and_then(|c| overloads.get(&(c.file, c.qualified_name.as_str())))
                .cloned()
                .unwrap_or_else(|| vec![cid])
        };
        // Solidity: a bare call inside a contract or library that declares
        // the name is one of its own functions (overloads resolve among
        // the scope's declarations); an imported file's same-named function
        // is not visible past them. Intra-file refused the own set only
        // when it is over the cap, so it is refused here too.
        if lang == "solidity"
            && r.receiver_hint.is_empty()
            && let Some(own) = caller_qn.and_then(owner_from_qn)
            && let Some(mine) = by_owner_method
                .get(&(lang.to_string(), own.to_string(), r.name.clone()))
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|c| {
                            graph
                                .callables
                                .get(c)
                                .is_some_and(|n| n.file == caller_file)
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
        {
            if mine.len() > fanout_cap && !one_method(graph, &mine, fanout_cap) {
                *capped = mine.len() as u32;
                return None;
            }
            return Some(mine);
        }
        // QL: a bare `p()` is a classless predicate of a file the
        // caller's imports reach (see `QlScope`): one declared at the top
        // of its file, or in a module an `import M::Inner` names. A member
        // predicate is reached through a receiver or the calling class.
        if lang == "ql" && !r.dot_call {
            let inner: Vec<&str> = module_aliases.values().map(String::as_str).collect();
            let mut cids: Vec<CallableId> = by_simple
                .get(&(lang.to_string(), r.name.clone()))
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|c| {
                            graph.callables.get(c).is_some_and(|n| {
                                n.kind == CallableKind::Function
                                    && ql_scope.sees_bare(
                                        caller_file,
                                        r.site_byte,
                                        n.file,
                                    )
                                    && crate::names::split_last_segment(&n.qualified_name)
                                        .is_some_and(|(path, _)| {
                                            !path.contains("::") || inner.contains(&path)
                                        })
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            cids.sort_by_key(|c| c.as_u64());
            cids.dedup();
            if cids.is_empty() {
                return None;
            }
            if cids.len() > fanout_cap && !one_method(graph, &cids, fanout_cap) {
                *capped = cids.len() as u32;
                return None;
            }
            // One predicate, or one file's arity overloads of it (the
            // count narrows them after this).
            *module_certain = (cids.len() == 1 || one_method(graph, &cids, fanout_cap))
                && cert.path(&cids);
            return Some(cids);
        }
        if let Some(qns) = direct_imports.get(&r.name) {
            let mut cids: Vec<CallableId> = Vec::new();
            let c_family = cgg_core::same_family(lang, "c");
            // The include closure pushes a name once per header declaring
            // it; each distinct qualified name is looked up once.
            let mut seen_qns: Vec<&str> = Vec::new();
            for qn in qns {
                if seen_qns.contains(&qn.as_str()) {
                    continue;
                }
                seen_qns.push(qn.as_str());
                // C family: several definitions carry the name the include
                // closure declares (a `#define ASSERT` per test program, a
                // stub beside the real function). The one the call reaches
                // is in the calling file or a file its closure includes;
                // `by_qn` keeps an arbitrary one of them.
                if c_family
                    && let Some(scoped) = c_include_copies(
                        graph,
                        lang,
                        &r.name,
                        qn,
                        caller_file,
                        by_simple,
                        qn_collisions,
                        file_mods,
                    )
                {
                    for c in scoped {
                        if !cids.contains(&c) {
                            cids.push(c);
                        }
                    }
                    continue;
                }
                // Every other include-style language the same (WS19): a
                // Bash `source`, Ruby `require`, R `source()`, PowerShell
                // dot-source, Solidity `import`, Starlark `load` or CMake
                // `include` names the file whose definition the call
                // reaches; `by_qn` keeps an arbitrary same-named copy.
                if !c_family
                    && let Some(scoped) = included_copies(
                        graph,
                        lang,
                        &r.name,
                        qn,
                        caller_file,
                        by_simple,
                        file_mods,
                    )
                {
                    if scoped.len() > fanout_cap {
                        *capped = scoped.len() as u32;
                        return None;
                    }
                    for c in scoped {
                        if !cids.contains(&c) {
                            cids.push(c);
                        }
                    }
                    continue;
                }
                // Java `new Tool()` under `import a.Tool`: the constructor
                // is `a.Tool.Tool`.
                let hit =
                    lookup_with_reexports(lang, qn, by_qn, reexports).or_else(|| {
                        (lang == "java" && qn.rsplit('.').next() == Some(r.name.as_str()))
                            .then(|| format!("{qn}.{}", r.name))
                            .and_then(|ctor| {
                                lookup_with_reexports(lang, &ctor, by_qn, reexports)
                            })
                    });
                if let Some(cid) = hit {
                    for c in with_overloads(cid) {
                        if !cids.contains(&c) {
                            cids.push(c);
                        }
                    }
                }
            }
            // QL: same-named classless predicates in several imported
            // modules (`getAPredecessor` of each language's library) are
            // one name-matched set, capped like any other.
            if lang == "ql"
                && cids.len() > fanout_cap
                && !one_method(graph, &cids, fanout_cap)
            {
                *capped = cids.len() as u32;
                return None;
            }
            if !cids.is_empty() {
                return Some(cids);
            }
        }
        // Also check module_aliases for bare calls — handles
        // Kotlin/Java `import com.example.Foo` + `Foo()` constructor
        // and `import com.example.helper` + `helper()` top-level fn.
        if let Some(target) = module_aliases.get(&r.name) {
            // Zig `const config = @import("config.zig");` then `config()`:
            // the name is the file's container type, which is not
            // callable. No function of another file is what it calls; a
            // file outside the tree is a dependency's.
            if lang == "zig"
                && let Some(stem) = target.strip_suffix(".zig")
            {
                let base = stem.rsplit('/').next().unwrap_or(stem);
                if zig_packages.contains(base) {
                    *refused_module = Some(target.clone());
                } else {
                    *external_out = Some(target.clone());
                }
                return None;
            }
            // Try target.name (the full path IS the callable)
            if let Some(cid) = lookup_with_reexports(lang, target, by_qn, reexports) {
                // The import names the callable's full path; copies of it
                // in several files narrow to the nearest, a tie refused.
                let near = qn_copies_near(
                    graph,
                    cid,
                    multi_file_qns,
                    by_full_owner_method,
                    &copy_scope,
                )?;
                *module_certain =
                    !bare_qns && qn_carries_module(lang) && cert.path(&near);
                return Some(near);
            }
            // Zig `const assert = std.debug.assert;` (FINDINGS R19): the
            // alias names a declaration of a module, followed through the
            // file's other aliases to its `@import`. The declaration found
            // in that module's file is the call, at the confidence of an
            // exact lookup. A module the tree does not hold (`std` outside
            // the Zig repository itself) is a dependency: the call is
            // external, never matched by name to a workspace `assert`.
            if lang == "zig"
                && let Some((path, member)) = target.rsplit_once('.')
            {
                let mut full = path.to_string();
                for _ in 0..4 {
                    let head = full.split('.').next().unwrap_or("").to_string();
                    match module_aliases.get(&head) {
                        Some(m) if m.split('.').next() != Some(head.as_str()) => {
                            full = format!("{m}{}", &full[head.len()..]);
                        }
                        _ => break,
                    }
                }
                let head = full.split('.').next().unwrap_or("");
                let lower = full.to_ascii_lowercase();
                let files = [lower.replace('.', "/"), lower.clone()];
                let same: Vec<CallableId> = by_simple
                    .get(&(lang.to_string(), member.to_string()))
                    .map(|v| {
                        v.iter()
                            .copied()
                            .filter(|c| {
                                graph
                                    .callables
                                    .get(c)
                                    .is_some_and(|n| n.qualified_name == member)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(found) =
                    narrow_copies(graph, &same, caller_file, &files, true)
                {
                    *module_certain = true;
                    return Some(found);
                }
                if let Some(import) = module_aliases.get(head) {
                    let base = import.strip_suffix(".zig").unwrap_or(import);
                    let base = base.rsplit('/').next().unwrap_or(base);
                    if !zig_packages.contains(base) {
                        *external_out = Some(import.clone());
                        return None;
                    }
                }
                // A value through an alias whose module declares no such
                // function (`const replica = fixtures.replica;`, a
                // constant) names nothing — never a same-named function
                // elsewhere.
                if r.value_ref {
                    return None;
                }
            }
            // Try just the name itself as a qualified name. Several
            // callables carrying it are narrowed by evidence (see
            // `narrow_copies`), never picked by order.
            // Zig `const f = link.g;`: `g` in the file `link` aliases
            // (`const link = @import("link.zig")`).
            let (name, module): (&str, String) = match (lang, target.rsplit_once('.')) {
                ("zig", Some((path, member))) => {
                    let head = path.split('.').next().unwrap_or(path);
                    let expanded = module_aliases
                        .get(head)
                        .map(|m| format!("{m}{}", &path[head.len()..]))
                        .unwrap_or_else(|| path.to_string());
                    (member, expanded)
                }
                _ => (r.name.as_str(), target.clone()),
            };
            if !bare_qns {
                match bare_qn_lookup(
                    graph,
                    lang,
                    name,
                    &[target.as_str(), module.as_str()],
                    caller_file,
                    by_qn,
                    by_simple,
                    reexports,
                    qn_collisions,
                ) {
                    BareQn::Found(cids) => return Some(cids),
                    BareQn::Ambiguous => return None,
                    BareQn::Missing => {}
                }
            }
        }
        // Scala (WS14): `import a.b.Obj.m` / `import a.b.Obj._` bring an
        // object's members — declared on it or inherited from its traits —
        // into scope. Scala qualified names carry no package (`Obj::m`), so
        // the object is found by its name and its member by the owner
        // index, then up its declared bases.
        if lang == "scala" {
            // A member the calling class declares or inherits outranks a
            // wildcard or explicit import of the name (SLS 2: inherited
            // definitions bind before imports): `get(p)` inside a `Params`
            // subclass is `Params.get`, not an imported `functions.get`.
            if let Some(own) = caller_qn.and_then(owner_from_qn) {
                let own_last = own.rsplit("::").next().unwrap_or(own);
                let inherited = by_owner_method
                    .get(&(lang.to_string(), own_last.to_string(), r.name.clone()))
                    .filter(|v| !v.is_empty())
                    .cloned()
                    .or_else(|| {
                        resolve_via_bases(
                            lang,
                            own_last,
                            &r.name,
                            by_owner_method,
                            bases_by_owner,
                        )
                    });
                if let Some(ids) = inherited {
                    return Some(ids);
                }
            }
            // `(object, the package it is imported from, the member)`: the
            // member an import renames (`import a.F.{s => t}`) is the one
            // its path names.
            let mut owners: Vec<(&str, &str, &str)> = Vec::new();
            if let Some(paths) = direct_imports.get(&r.name) {
                for path in paths {
                    if let Some((obj_path, member)) = path.rsplit_once('.')
                        && let Some((pkg, o)) = obj_path.rsplit_once('.')
                    {
                        owners.push((o, pkg, member));
                    }
                }
            }
            let explicit = owners.len();
            for p in unqualified_prefixes {
                if let Some((pkg, o)) = p.rsplit_once('.') {
                    owners.push((o, pkg, &r.name));
                }
            }
            let mut found: Vec<CallableId> = Vec::new();
            for (i, (o, pkg, member)) in owners.into_iter().enumerate() {
                // An explicit import hides what a wildcard one brings.
                if i >= explicit && !found.is_empty() {
                    break;
                }
                // The object the import names lives in that package: a
                // same-named class elsewhere (`case class Cast` beside
                // `object Cast`) is not it.
                // The tree's declaration of `pkg.o` says which files it is
                // in; only a path the tree does not declare falls back to
                // the directory spelling of the package.
                let declared = libix.scala_type_files(&format!("{pkg}.{o}"));
                let dir = pkg.replace('.', "/").to_ascii_lowercase();
                let in_pkg = |c: &CallableId| {
                    graph.callables.get(c).is_some_and(|n| match &declared {
                        Some(files) => files.contains(&n.file),
                        // Inside the tree: a directory it sits in is
                        // not the package's.
                        None => graph.files.get(&n.file).is_some_and(|f| {
                            f.path_in_tree().to_ascii_lowercase().contains(&dir)
                        }),
                    })
                };
                let ids = by_owner_method
                    .get(&(lang.to_string(), o.to_string(), member.to_string()))
                    .map(|v| v.iter().copied().filter(in_pkg).collect::<Vec<_>>())
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        resolve_via_bases(
                            lang,
                            o,
                            member,
                            by_owner_method,
                            bases_by_owner,
                        )
                    })
                    .unwrap_or_default();
                for id in ids {
                    if !found.contains(&id) {
                        found.push(id);
                    }
                }
            }
            if !found.is_empty()
                && (found.len() <= fanout_cap.max(1)
                    || one_method(graph, &found, fanout_cap))
            {
                return Some(found);
            }
        }
        // Step 1a-kotlin: a bare call to a top-level function of the
        // caller's own package, which Kotlin reaches with no import (the
        // file may import nothing at all). Same-file definitions were
        // `intra_file`'s to weigh.
        if lang == "kotlin"
            && !r.dot_call
            && !r.paren_less
            && let Some(cids) = by_simple.get(&(lang.to_string(), r.name.clone()))
        {
            let same: Vec<CallableId> = cids
                .iter()
                .copied()
                .filter(|c| {
                    kotlin_extensions.same_package_top_level(graph, *c, caller_file)
                })
                .collect();
            let same = crate::dispatch::without_kotlin_actuals(graph, same);
            // One a star import brings takes the arguments these cannot.
            let star: Vec<CallableId> = cids
                .iter()
                .copied()
                .filter(|c| {
                    kotlin_extensions.star_imported_top_level(graph, *c, caller_file)
                })
                .collect();
            let star = crate::dispatch::without_kotlin_actuals(graph, star);
            let star_only = !fit.any_fits(graph, &same)
                && !star.is_empty()
                && fit.any_fits(graph, &star);
            if !same.is_empty()
                && !star_only
                && (same.len() <= fanout_cap.max(1)
                    || one_method(graph, &same, fanout_cap))
            {
                // Nothing nearer has the name: no implicit receiver's
                // member (`Reach::Closed`), no import of it, and, inside a
                // lambda, whose receiver the source may not show, no
                // member of any class of the tree.
                *module_certain = implicit == Reach::Closed
                    && (same.len() == 1 || one_method(graph, &same, fanout_cap))
                    && fit.any_fits(graph, &same)
                    && !direct_imports.contains_key(&r.name)
                    && !(r.loose_self && kotlin_extensions.scopes.some_member(&r.name))
                    && cert.path(&same);
                return Some(same);
            }
            // No function of the name: an extension on an implicit
            // receiver (`fun W.g() { ext() }`).
            if let Some(caller) = caller_id.and_then(|c| graph.callables.get(&c)) {
                for ty in kotlin_extensions.scopes.implicit_types(caller) {
                    if let Some((found, exact)) = kotlin_extensions.on_type(
                        graph,
                        &ty,
                        cids,
                        caller_file,
                        direct_imports,
                        &fit,
                    ) {
                        *module_certain =
                            exact && implicit == Reach::Closed && !r.loose_self;
                        return Some(found);
                    }
                }
            }
            // Star imports come after the package.
            if !star.is_empty()
                && (star.len() <= fanout_cap.max(1)
                    || one_method(graph, &star, fanout_cap))
            {
                *module_certain = implicit == Reach::Closed
                    && same.is_empty()
                    && (star.len() == 1 || one_method(graph, &star, fanout_cap))
                    && fit.any_fits(graph, &star)
                    && !(r.loose_self && kotlin_extensions.scopes.some_member(&r.name))
                    && !kotlin_extensions.open_star.contains(&caller_file)
                    && cert.path(&star);
                *by_name = !*module_certain;
                return Some(star);
            }
        }
        // Step 1b: bare-name lookup via unqualified-import prefixes
        // (Haskell `import Data.Map` + `lookup`, OCaml `open Foo` + `bar`,
        // Elixir `import Foo` + `bar`, F# `open System.IO` + `File`, …).
        // Clojure joins a namespace and a var with `/`.
        let joiners: &[&str] = if lang == "clojure" {
            &["/"]
        } else {
            &[".", "::"]
        };
        for prefix in unqualified_prefixes {
            for &joiner in joiners {
                let qn = format!("{prefix}{joiner}{}", r.name);
                if let Some(cid) = lookup_with_reexports(lang, &qn, by_qn, reexports) {
                    // Certain when no other opened module or namespace
                    // declares the name too: the first one listed is not
                    // a reason to prefer it.
                    let mut hits: Vec<CallableId> = Vec::new();
                    for p in unqualified_prefixes {
                        for &j in joiners {
                            if let Some(c) = lookup_with_reexports(
                                lang,
                                &format!("{p}{j}{}", r.name),
                                by_qn,
                                reexports,
                            ) && !hits.contains(&c)
                            {
                                hits.push(c);
                            }
                        }
                    }
                    *module_certain = hits.len() == 1 && cert.path(&hits);
                    return Some(with_overloads(cid));
                }
            }
        }
        // Clojure: a bare symbol is a var of the caller's namespace (the
        // intra-file pass), one it `:refer`s (step 1) or one of a namespace
        // it refers or `:use`s whole (step 1b) — otherwise `clojure.core`'s
        // or a local's, never another namespace's same-named var.
        if lang == "clojure" {
            return None;
        }
        // Nix: a bare name is a binding of its own file (the intra-file
        // pass) or an attribute a `with` or an `inherit` of an imported
        // file brings into scope (step 1) — never another file's
        // attribute found by name, imported or not.
        if lang == "nix" {
            return None;
        }
        // A Zig value named bare is a declaration of its own file (bound
        // intra-file) or one a file-level alias imports (step 1) — never
        // another file's same-named function found by name.
        if lang == "zig" && r.value_ref {
            return None;
        }
        // Zig resolves a bare name in the file's own containers first; a
        // name the file declares is never another file's (FINDINGS R13).
        if lang == "zig"
            && by_simple
                .get(&(lang.to_string(), r.name.clone()))
                .is_some_and(|v| {
                    v.iter().any(|c| {
                        graph
                            .callables
                            .get(c)
                            .is_some_and(|n| n.file == caller_file)
                    })
                })
        {
            return None;
        }
        // Step 1c: scoped by-simple lookup — restricted to callables
        // defined in files whose path matches one of this file's
        // import prefixes. This carries Haskell/OCaml/Dart over the
        // gap where the plugin omits the module prefix from
        // qualified_name. Cap candidates at 8 callees to bound noise
        // (an overload set is one).
        // In an overloading language one qualified name in one file is one
        // callee however many overloads it has (`one_method`); a clause
        // language's clauses and every other language's definitions count
        // one each, as before: there the cap is what keeps a bare name off
        // same-named helpers of every module an import prefix covers.
        let overloads = crate::intra_file::binds_same_name_set(lang)
            && !crate::intra_file::is_clause_language(lang);
        if let Some(cids) = scoped_simple.get_capped_by(&r.name, 8, |c| {
            if overloads {
                graph.callables.get(&c).map(|n| n.qualified_name.clone())
            } else {
                None
            }
        }) {
            // FINDINGS A6: only what a bare name can reach from here.
            let reach: Vec<CallableId> = cids
                .iter()
                .copied()
                .filter(|c| bare_call_reaches(graph, lang, &bare_scope, *c, true))
                // An import of one name opens nothing else of its file.
                .filter(|c| {
                    lang != "kotlin"
                        || kotlin_extensions.top_level_in_scope(
                            graph,
                            *c,
                            caller_file,
                            direct_imports,
                        )
                })
                .collect();
            let reach = if lang == "rust" && !r.from_macro_arg {
                let caller = caller_id.and_then(|c| graph.callables.get(&c));
                rust_bare_in_scope(graph, reach, &r.name, caller, direct_imports)
            } else {
                reach
            };
            if !reach.is_empty() {
                // Copies of one qualified name in several matched files are
                // narrowed by evidence, never all bound; with none, the call
                // is ambiguous and refused (recorded by the caller). Dart
                // imports name files, so only a candidate in one of them
                // counts (FINDINGS R16).
                return narrow_copies(
                    graph,
                    &reach,
                    caller_file,
                    module_files,
                    lang == "dart",
                );
            }
        }
        // Step 1d: global by-simple fallback. Last resort — only when
        // the file has at least one import and the simple name is
        // unique-ish (≤3 candidates). Skip stdlib-ish names.
        // A CMake function is global once defined, whichever file
        // defined it: a subdirectory's `CMakeLists.txt` calls the helpers
        // its parent `include()`d without an import of its own.
        let has_imports = file_has_scoped
            || !direct_imports.is_empty()
            || !module_aliases.is_empty()
            || !unqualified_prefixes.is_empty()
            || lang == "cmake";
        // Bash, PowerShell: a function of a file nothing here is seen to
        // source (a plugin its host sources, a module loading every script
        // of a directory) is called by name. Only the tree's one function
        // of a name no program would have, and never a test's stand-in from
        // production code.
        let sourced_elsewhere = !has_imports
            && match lang {
                "bash" => r.name.contains(['_', ':']),
                "powershell" => {
                    r.name.contains('-') && !r.name.contains(['.', '\\', '/'])
                }
                _ => false,
            }
            && by_simple
                .get(&(lang.to_string(), r.name.clone()))
                .is_some_and(|c| {
                    c.len() == 1
                        && overrides_seen_from(graph, caller_file, c.clone()).len() == 1
                });
        if (has_imports || sourced_elsewhere) && !r.paren_less {
            let is_stdlib = cgg_core::stdlib::stdlib_names(lang)
                .is_some_and(|s| s.contains(r.name.as_str()));
            // Kotlin Multiplatform: one `expect` declaration and its
            // platforms' `actual`s, all of one qualified name, are one
            // callee, the declaration (the actuals hang off it by
            // dispatch).
            let collapsed = by_simple
                .get(&(lang.to_string(), r.name.clone()))
                .and_then(|cids| crate::dispatch::kotlin_expect_of(graph, lang, cids));
            if !is_stdlib
                && let Some(cids) = collapsed
                    .as_ref()
                    .or_else(|| by_simple.get(&(lang.to_string(), r.name.clone())))
                && !cids.is_empty()
                && cids.len() <= 3
            {
                let cids: Vec<CallableId> = if lang == "rust" {
                    let caller = caller_id.and_then(|c| graph.callables.get(&c));
                    let cids = if r.from_macro_arg {
                        cids.clone()
                    } else {
                        rust_bare_in_scope(
                            graph,
                            cids.clone(),
                            &r.name,
                            caller,
                            direct_imports,
                        )
                    };
                    cids.iter()
                        .copied()
                        .filter(|c| {
                            rust_candidate_reachable(
                                graph,
                                *c,
                                caller_file,
                                caller_qn,
                                direct_imports,
                            )
                        })
                        .collect()
                } else {
                    cids.clone()
                };
                // FINDINGS A6: a bare name never reaches a method of an
                // unrelated type, nor another Perl package's sub. Decided
                // after the ≤3 test, which stays a property of the name.
                let cids: Vec<CallableId> = cids
                    .into_iter()
                    .filter(|c| bare_call_reaches(graph, lang, &bare_scope, *c, false))
                    // Kotlin: a top-level function of another package is
                    // reached only through an import of it or its package.
                    .filter(|c| {
                        lang != "kotlin"
                            || kotlin_extensions.top_level_in_scope(
                                graph,
                                *c,
                                caller_file,
                                direct_imports,
                            )
                    })
                    .collect();
                // A shell test file redefines the commands it mocks.
                let cids = if matches!(lang, "bash" | "powershell") {
                    overrides_seen_from(graph, caller_file, cids)
                } else {
                    cids
                };
                let cids = if cgg_core::same_family(lang, "c") {
                    let cids = c_declared_bodies_only(
                        graph,
                        &r.name,
                        caller_file,
                        direct_imports,
                        file_mods,
                        cids,
                    );
                    c_by_name_copies(graph, caller_file, file_mods, cids, components)
                } else {
                    cids
                };
                if !cids.is_empty() {
                    *by_name = true;
                    return Some(cids);
                }
            }
        }
    } else {
        // Step 1z: C#, a receiver that names a type — the one the name
        // means where it is written, not every type of the bare name.
        let cs_named = (lang == "csharp"
            && !r.retyped_receiver
            && (r.typed_receiver
                || r.receiver_hint.trim().starts_with(char::is_uppercase)
                || r.receiver_hint.contains(['.', ':']))
            && !heads.locals.shadows_receiver_head(r))
        .then(|| cs_types.named(caller_file, r.site_byte, caller_qn, &r.receiver_hint));
        if let Some(crate::cs_types::Named::One { path, others }) = &cs_named {
            // Its own member, else the nearest inherited one.
            let members = |ty: &str| -> Vec<CallableId> {
                let bare = ty.rsplit('.').next().unwrap_or(ty);
                by_owner_method
                    .get(&(lang.to_string(), bare.to_string(), r.name.clone()))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|c| {
                        graph.callables.get(c).is_some_and(|n| {
                            cs_types.owner_path(n.file, &n.qualified_name).as_deref()
                                == Some(ty)
                        })
                    })
                    .collect()
            };
            // Copies of one type (a sample's per project) are several
            // files' declarations of one path: the calling file's own, or
            // the nearest; none when two are equally near.
            let in_caller_file = |cids: &[CallableId]| {
                cids.iter().all(|c| {
                    graph
                        .callables
                        .get(c)
                        .is_some_and(|n| n.file == caller_file)
                })
            };
            let nearest = |ty: &str, cids: Vec<CallableId>| -> Vec<CallableId> {
                if cs_types.one_site(ty) {
                    return cids;
                }
                let own: Vec<CallableId> = cids
                    .iter()
                    .copied()
                    .filter(|c| in_caller_file(&[*c]))
                    .collect();
                if !own.is_empty() {
                    return own;
                }
                nearest_class_copies(graph, &cids, caller_file).unwrap_or_default()
            };
            // One type, declared in one place, whose member one file
            // carries.
            let certain = |ty: &str, cids: &[CallableId]| {
                others.is_empty()
                    && !cert.weak_receiver
                    && !cert.minified_caller()
                    && (cs_types.one_site(ty) || in_caller_file(cids))
                    && (cids.len() == 1
                        || cert.arity_picks_overload
                            && one_method(graph, cids, usize::MAX))
            };
            let all = members(path);
            if !all.is_empty() {
                let own = nearest(path, all);
                *module_certain = !own.is_empty() && certain(path, &own);
                return (!own.is_empty()).then_some(own);
            }
            let mut declaring = cs_types
                .ancestors(path)
                .into_iter()
                .map(|a| (a, members(a)))
                .filter(|(_, m)| !m.is_empty());
            if let Some((base, cids)) = declaring.next() {
                let cids = nearest(base, cids);
                *module_certain = declaring.next().is_none()
                    && !cs_types.bases_open(path)
                    && cs_types.one_site(path)
                    && !cids.is_empty()
                    && certain(base, &cids);
                return (!cids.is_empty()).then_some(cids);
            }
            // Nothing there by that name: the next scope's type may be the
            // one written (`T` beside `T<U>`), a guess.
            if let Some(cids) = others
                .iter()
                .map(|o| nearest(o, members(o)))
                .find(|m| !m.is_empty())
            {
                return Some(cids);
            }
        }
        // What the name means is settled, or it is no type in scope: the
        // lookups by spelling below (a qualified name leaves out a
        // file-scoped namespace) say nothing more.
        let cs_settled = match &cs_named {
            Some(crate::cs_types::Named::Unknown) => {
                !r.receiver_hint.contains(['.', ':'])
            }
            Some(_) => true,
            None => {
                lang == "csharp"
                    && r.retyped_receiver
                    && multi_file_qns.contains(&(
                        lang.to_string(),
                        format!("{}.{}", r.receiver_hint.trim(), r.name),
                    ))
            }
        };
        // Step 2: attribute call `mod.fn()` where `mod` is aliased.
        // receiver_hint is the full receiver expression (e.g., "mod"
        // or "mod.sub"). Take its first segment to match module alias.
        let first = r.receiver_hint.split(['.', ':']).next().unwrap_or("");
        if let Some(module) = module_aliases
            .get(first)
            .filter(|_| !cs_settled && !heads.locals.shadows_receiver_head(r))
        {
            // Rebuild the full target path. For `mod.fn()` with alias
            // `mod=helpers` -> `helpers.fn`. For `mod.sub.fn()` ->
            // `helpers.sub.fn`.
            let rest = r.receiver_hint.strip_prefix(first).unwrap_or("");
            let qn = format!("{module}{rest}.{}", r.name);
            // Rust path joiner.
            let qn2 = format!("{module}{}::{}", rest.replace('.', "::"), r.name);
            if let Some(cid) = lookup_with_reexports(lang, &qn, by_qn, reexports)
                .or_else(|| lookup_with_reexports(lang, &qn2, by_qn, reexports))
            {
                // The exact path the module alias anchors; copies of it in
                // several files narrow to the nearest, a tie refused.
                let near = qn_copies_near(
                    graph,
                    cid,
                    multi_file_qns,
                    by_full_owner_method,
                    &copy_scope,
                )?;
                *module_certain = cert.path(&near);
                return Some(near);
            }
            // Definitions in some languages don't carry a module prefix,
            // so try the bare name — only when exactly one callable
            // carries it. Several is a choice `by_qn` would make by
            // indexing order (a decoy in `src/zzz/` won). JS/TS module
            // bindings were settled by step 0c.
            if !bare_qns {
                let path = format!("{module}{rest}");
                match bare_qn_lookup(
                    graph,
                    lang,
                    &r.name,
                    &[module.as_str(), path.as_str()],
                    caller_file,
                    by_qn,
                    by_simple,
                    reexports,
                    qn_collisions,
                ) {
                    BareQn::Found(cids) => return Some(cids),
                    BareQn::Ambiguous => return None,
                    BareQn::Missing => {}
                }
            }
        }

        // Step 3: qualified-path call `foo::bar::baz()` (Rust) or
        // `foo.bar.baz()` (Python / Go / C#). The receiver_hint is
        // already the joined path. Try both the Rust and the dotted
        // form.
        let mut rh_buf = r.receiver_hint.trim().to_string();
        let rh = rh_buf.as_str();
        // An exact lookup of the receiver as written (or as typed): a path
        // that carries its module is anchored by it; a bare type name is
        // certain only when one declaration site owns it.
        let written_path = |cid: CallableId| {
            let rh = r.receiver_hint.trim();
            if qn_carries_module(lang) && rh_is_path(rh) {
                cert.path(&[cid])
            } else {
                // A bare owner: a type, never a Go package (a Go free
                // function's qualified name is `package.F`, and `form.F()`
                // through a local named like the caller's own package is
                // not `package form`'s `F` — Go never qualifies its own
                // package, and an imported one was settled by step 0c).
                !(lang == "go"
                    && graph
                        .callables
                        .get(&cid)
                        .is_some_and(|n| n.kind == CallableKind::Function))
                    && cert.owner(&[cid])
                    && cert.anchored(rh, &[cid])
            }
        };
        if !rh.is_empty() && !bare_qns && !cs_settled {
            // Direct paths in both joiners.
            let direct_dot = format!("{rh}.{}", r.name);
            if let Some(cid) = lookup_with_reexports(lang, &direct_dot, by_qn, reexports)
            {
                // Copies of the path in several files: the nearest, a
                // tie refused, never the copy indexed last.
                let near = qn_copies_near(
                    graph,
                    cid,
                    multi_file_qns,
                    by_full_owner_method,
                    &copy_scope,
                )?;
                *module_certain = near.len() == 1 && written_path(near[0]);
                return Some(near);
            }
            let direct = format!("{rh}::{}", r.name);
            if let Some(cid) = lookup_with_reexports(lang, &direct, by_qn, reexports) {
                // `by_qn` keeps one callable per qualified name. C++
                // often has two: the real definition and a test stub,
                // or two overloads the signature key did not separate.
                // A typed call `kernel->add_module` must reach every
                // one of them; step 4's owner-method index has the full
                // set. Returning the single `by_qn` survivor here would
                // send every such call at whichever file was indexed
                // last.
                let several = lang == "cpp"
                    && by_owner_method
                        .get(&(lang.to_string(), rh.to_string(), r.name.clone()))
                        .is_some_and(|v| v.len() > 1);
                if !several {
                    let mut near = qn_copies_near(
                        graph,
                        cid,
                        multi_file_qns,
                        by_full_owner_method,
                        &copy_scope,
                    )?;
                    if let [one] = near[..] {
                        near = rust_cfg_twins(graph, one, by_full_owner_method);
                    }
                    *module_certain = near.len() == 1 && written_path(near[0]);
                    return Some(near);
                }
            }
            // Step 3b: Rust intra-crate retry — when `mod::fn()` lives
            // inside `crate::other::Type::method`, the qualified name
            // we want is `crate::mod::fn`. Walk every prefix of the
            // caller's qualified name, prepending it to `<rh>::<name>`,
            // until we hit a match. Shortest prefix first (just the
            // crate) is the most common hit. Limit to `::` joiner —
            // dot-joined languages don't have this resolution rule.
            //
            // A head the file's own `use` names is that item: the import
            // step below binds it, never a same-named one of this crate.
            // One of a crate outside the tree is no item of this crate.
            let head_imported = lang == "rust"
                && rh.split("::").next().is_some_and(|first| {
                    direct_imports.get(first).is_some_and(|qns| {
                        let rest = rh.strip_prefix(first).unwrap_or("");
                        qns.iter().any(|base| {
                            let path = format!("{base}{rest}::{}", r.name);
                            lookup_with_reexports(lang, &path, by_qn, reexports).is_some()
                        })
                    }) || rust_external_import(
                        first,
                        rust_path_heads,
                        workspace_owner_names,
                        direct_imports,
                        module_aliases,
                        caller_qn,
                    )
                    .is_some()
                });
            if lang == "rust"
                && !head_imported
                && let Some(qn) = caller_qn
            {
                let segs: Vec<&str> = qn.split("::").collect();
                // Try crate-only first, then progressively longer
                // prefixes. Stop before the last segment (that's
                // the callable's own name).
                let found_at = |i: usize| {
                    let prefix = segs[..i].join("::");
                    let candidate = format!("{prefix}::{rh}::{}", r.name);
                    lookup_with_reexports(lang, &candidate, by_qn, reexports)
                };
                for i in 1..segs.len() {
                    if let Some(cid) = found_at(i) {
                        // Certain when no other enclosing module of the
                        // caller holds the same relative path: the
                        // shortest prefix is tried first, not because it
                        // is the one `rustc` would pick.
                        let twins = rust_cfg_twins(graph, cid, by_full_owner_method);
                        *module_certain = twins.len() == 1
                            && cert.path(&[cid])
                            && (i + 1..segs.len())
                                .all(|j| found_at(j).is_none_or(|c| c == cid));
                        return Some(twins);
                    }
                }
            }
            // If the head segment is imported as something else, rewrite.
            // e.g., `use foo as f; f::bar()` -> receiver=f, name=bar -> foo::bar.
            if let Some(first) = rh.split(['.', ':']).next()
                && let Some(qns) = direct_imports.get(first)
            {
                // The one path the file imports the head by, looked up
                // exactly: what the import names, not a match by name.
                // Rust: a file and a block of it may both `use` one item.
                let rest = rh.strip_prefix(first).unwrap_or("");
                let one_import = qns.len() == 1
                    || lang == "rust" && {
                        let mut hits = qns.iter().map(|base| {
                            let path = format!("{base}{rest}::{}", r.name);
                            lookup_with_reexports(lang, &path, by_qn, reexports)
                        });
                        let one = hits.next().flatten();
                        one.is_some() && hits.all(|h| h == one)
                    };
                for base in qns {
                    let rewritten_colon =
                        format!("{base}{}::{}", rest.replace('.', "::"), r.name);
                    let rewritten_dot = format!("{base}{rest}.{}", r.name);
                    if let Some(cid) =
                        lookup_with_reexports(lang, &rewritten_colon, by_qn, reexports)
                            .or_else(|| {
                                lookup_with_reexports(
                                    lang,
                                    &rewritten_dot,
                                    by_qn,
                                    reexports,
                                )
                            })
                    {
                        // Copies of the imported path in several files
                        // narrow to the nearest, a tie refused.
                        let mut near = qn_copies_near(
                            graph,
                            cid,
                            multi_file_qns,
                            by_full_owner_method,
                            &copy_scope,
                        )?;
                        if let [one] = near[..] {
                            near = rust_cfg_twins(graph, one, by_full_owner_method);
                        }
                        *module_certain =
                            one_import && near.len() == 1 && cert.path(&near);
                        return Some(near);
                    }
                }
            }
        }

        // Step 3c: path-headed receivers (Rust only). A leading
        // `crate`/`super`/`self` segment is never rewritten above — step
        // 3's direct lookup and step 3b's prefix-prepend both leave the
        // keyword embedded literally in the candidate qualified name
        // (`crate::x::y` is not how anything is keyed in `by_qn`), so a
        // call written relative to the caller's own module never
        // resolves. Resolve the head against the caller's own qualified
        // name and retry the exact lookup; if that still misses, keep
        // the rewritten path so steps 4 and 5 below reason about it
        // rather than the keyword.
        //
        // Gated on `rh_buf.contains("::")` — a BARE `self` (no `::` at
        // all) is `self.method()`, the ordinary field-expression method
        // receiver, not a `self::`-relative module path, and must reach
        // step 4/5 completely untouched: rewriting it here (as an
        // earlier version of this fix did) turns it into a lowercase
        // non-"self" path, which both silences the `rh != "self"` guards
        // below and sends every `self.foo()` call in an `impl Trait for
        // T` block into step 5's fan-out. Measured false-positive: 88 of
        // 218 edges added on llmitm-v5 were exactly this — e.g.
        // `vmm/src/devices/virtio/rng/event_handler.rs:99`, base leaves
        // `self.method()` unresolved, this bug bound it to an unrelated
        // same-named method on another type. A bare `crate`/`super`
        // receiver has no such collision (`crate.x`/`super.x` are not
        // valid Rust), but SPECS.md scopes this whole step to
        // `receiver_hint contains "::"` and that is honoured uniformly
        // here rather than special-cased per keyword.
        if lang == "rust" && rh_buf.contains("::") {
            let head = rh_buf.split("::").next().unwrap_or("").to_string();
            let rewritten_head = caller_qn.and_then(|qn| {
                let segs: Vec<&str> = qn.split("::").collect();
                match head.as_str() {
                    // `crate::x` -> `<crate_root>::x`.
                    "crate" => segs.first().map(|s| (*s).to_string()),
                    // `self::x` -> `<caller's own module>::x`.
                    "self" if segs.len() >= 2 => Some(segs[..segs.len() - 1].join("::")),
                    // `super::x` -> `<caller's module, one level up>::x`.
                    "super" if segs.len() >= 3 => Some(segs[..segs.len() - 2].join("::")),
                    _ => None,
                }
            });
            if let Some(new_head) = rewritten_head {
                let rest = rh_buf.strip_prefix(head.as_str()).unwrap_or("").to_string();
                let rewritten = format!("{new_head}{rest}");
                let candidate = format!("{rewritten}::{}", r.name);
                if let Some(cid) =
                    lookup_with_reexports(lang, &candidate, by_qn, reexports)
                {
                    // `crate::`/`self::`/`super::` anchor the path.
                    let twins = rust_cfg_twins(graph, cid, by_full_owner_method);
                    *module_certain = twins.len() == 1 && cert.path(&[cid]);
                    return Some(twins);
                }
                rh_buf = rewritten;
            }
        }
        let rh = rh_buf.as_str();
        // `State<AppState>` (see `deref_wrapper_split`): steps 4/4c judge
        // the wrapper; its argument is tried only after the wrapper misses.
        let deref_inner = if lang == "rust" {
            cgg_core::rust_types::deref_wrapper_split(rh)
        } else {
            None
        };
        let rh = deref_inner.map_or(rh, |(outer, _)| outer);

        // Step 4: Type-qualified method call (Issue 2).
        // When receiver_hint is a type name (e.g. "MermaidFormatter"),
        // look the owning type up directly in the (owner, method) index —
        // O(1) — instead of scanning every qualified name. `type_hints`
        // rewrites a typed local/param receiver to its type name before
        // this runs, so `reg.commit()` with `reg: Registry` arrives here
        // as receiver_hint = "Registry". A path-headed receiver
        // (`rh.contains("::")`) is tried here too, regardless of case:
        // `cgg_format::NodeIds` starts lowercase but its LAST segment,
        // tried as `owner` below, is the type that matters.
        //
        // Deliberately NOT gated on `is_external_rust_head` for ENTRY —
        // that was tried and measured wrong: `kvm_bindings::CpuId::try_from(..)`
        // (`vcpu.rs:218`) has an external HEAD (`kvm_bindings` is a real
        // external crate) but its owner, `CpuId`, is a type THIS crate
        // implements `TryFrom` for locally — `<kvm_bindings::CpuId as
        // TryFrom<Cpuid>>::try_from`. Blocking step 4 outright for an
        // external head loses this legitimate case. But a bare-owner
        // match (`CpuId`, ignoring the `kvm_bindings::` head) is exactly
        // how `kvm_ioctls::Kvm::new()` — a DIFFERENT external crate's
        // constructor — wrongly bound to a local, unrelated
        // `vmm::vstate::kvm::Kvm::new`: two types named `Kvm` sharing a
        // bare owner is a coincidence, not a call. The rule below (last
        // amendment): when the head is external, only a FULL-PATH owner
        // match counts — the candidate's qualified name must contain
        // the receiver's exact path as its owner
        // (`by_full_owner_method`, keyed unreduced). No bare-owner
        // fan-out, no base-class search: an external head's only
        // legitimate match is a local trait impl written for that exact
        // external type. An in-workspace head keeps every existing
        // owner-list trick (last segment, import-aliased owner, base
        // classes) unchanged.
        let relaxed_path_headed = lang == "rust" && rh.contains("::");
        if !rh.is_empty()
            && rh != "self"
            && rh != "Self"
            && rh != "cls"
            && (relaxed_path_headed
                // A receiver the plugin or type propagation read as a type
                // (a cast, a construction, a typed value) is one whatever
                // its case: Go's `&server{}`, a lowercase C struct.
                || r.typed_receiver
                // A PEP 8 private class (`_CollectErrors`) is still a
                // type: the plugin types `x = _CollectErrors()` as one,
                // and rejecting it here left the call bound to nothing.
                || (if lang == "python" { rh.trim_start_matches('_') } else { rh })
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_uppercase()))
        {
            // A bare type name the file `use`s from a crate outside the
            // workspace (`use actix_web::web::Data;`), as the full path it
            // was imported by.
            let owner_rh = crate::names::normalize_owner(rh);
            let imported_external_type = (lang == "rust" && !rh.contains("::"))
                .then(|| {
                    rust_external_import(
                        owner_rh,
                        rust_path_heads,
                        workspace_owner_names,
                        direct_imports,
                        module_aliases,
                        caller_qn,
                    )
                })
                .flatten();
            let external = lang == "rust"
                && rh.contains("::")
                && is_external_rust_head(
                    rh.split("::").next().unwrap_or(""),
                    rust_path_heads,
                    workspace_owner_names,
                    direct_imports,
                    module_aliases,
                    caller_qn,
                );
            if external {
                if let Some(cids) = by_full_owner_method.get(&(
                    lang.to_string(),
                    rh.to_string(),
                    r.name.clone(),
                )) && !cids.is_empty()
                {
                    return Some(cids.clone());
                }
            } else if let Some(path) = imported_external_type {
                // A type the file imports from another crate is not a
                // same-named workspace type. No crate but the type's own
                // can write an inherent `impl` for it, so only a trait
                // implementation (`<T as Trait>::m`, which a workspace
                // crate may write for a foreign type) can be the callee.
                let impls: Vec<CallableId> = by_owner_method
                    .get(&(lang.to_string(), owner_rh.to_string(), r.name.clone()))
                    .map(|v| {
                        v.iter()
                            .copied()
                            .filter(|c| {
                                graph.callables.get(c).is_some_and(|n| {
                                    n.trait_impl_target.is_some()
                                        || n.qualified_name.contains(" as ")
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !impls.is_empty() {
                    return Some(impls);
                }
                // A wrapper with a type argument still reaches it (step
                // 4b); anything else is the foreign type's own method.
                if deref_inner.is_none() {
                    *external_out = Some(path);
                    return None;
                }
            } else {
                // The owner key in the index is the *bare* type name. A
                // receiver can arrive as a multi-segment path (`Utils::Platforms`,
                // `a.b.Thing`), so also try its last segment as the owner —
                // this is what the previous suffix-scan matched and must not
                // regress. Additionally canonicalize an aliased receiver type
                // through the file's import map (Issue 7): `use a::b::Engine as
                // Motor` means a receiver typed `Motor` owns whatever `Engine`
                // owns, so try the alias target's bare type name too.
                let mut owners: Vec<&str> = vec![rh];
                // Normalised so a generic owner written at the call site
                // (`AddressSpace::<T>::new_memory`, turbofish) is tried as
                // its bare type name, matching how `by_owner_method`'s own
                // keys are normalised (`owner_from_qn` -> `normalize_owner`).
                let last_seg = rh
                    .rsplit([':', '.'])
                    .next()
                    .map(crate::names::normalize_owner)
                    .filter(|s| !s.is_empty());
                if let Some(last) = last_seg
                    && last != rh
                {
                    owners.push(last);
                }
                if let Some(paths) = direct_imports.get(rh) {
                    for p in paths {
                        let last = p.rsplit("::").next().unwrap_or(p);
                        if last != rh {
                            owners.push(last);
                        }
                    }
                }
                // QL `module N = Make<Cfg>;` then `N::p()`: the members of
                // `N` are the instantiated module's.
                if lang == "ql"
                    && let Some(target) = module_aliases.get(rh)
                {
                    let last = target.rsplit("::").next().unwrap_or(target);
                    if !last.is_empty() && !owners.contains(&last) {
                        owners.push(last);
                    }
                }
                // QL `class A = B;`: a receiver typed `A` owns `B`'s
                // members, through the aliases the caller's imports reach
                // (short names repeat across packs, so never run-wide).
                if lang == "ql" {
                    let short = last_seg.unwrap_or(rh);
                    for t in ql_scope.alias_targets(caller_file, short) {
                        if !owners.contains(&t) {
                            owners.push(t);
                        }
                    }
                }
                // c12: an enum-variant (or associated-const) receiver arrives
                // as one path — `TrustKind::Network` — and the tries above
                // both target `Network`, the variant, which owns no methods.
                // The real owner is the receiver's OWN prefix: strip the last
                // `::`-segment off and try that. If the remaining prefix is
                // itself multi-segment (`a::b::Type::Variant` -> `a::b::Type`),
                // also try its bare last segment (`Type`) — mirroring the
                // rh/last_seg pair above, one level in. Rust-only: dot-joined
                // languages don't have this shape, and PHP shares the `::`
                // joiner but not the enum-variant idiom, so it is gated on
                // the language rather than the joiner.
                if lang == "rust"
                    && let Some(idx) = rh.rfind("::")
                {
                    let owner_prefix = &rh[..idx];
                    if !owner_prefix.is_empty() {
                        owners.push(owner_prefix);
                        if let Some(last) = owner_prefix.rsplit("::").next()
                            && last != owner_prefix
                        {
                            owners.push(last);
                        }
                    }
                }
                // C#: a bare type name (`Path`, or a local typed `Path`)
                // reaches only types in namespaces the file can see — its
                // own and enclosing ones, its `using`s, every `global
                // using`. A same-named class elsewhere in the tree that the
                // file never imports is not the callee: `Path.Combine`
                // under `using System.IO` is `System.IO.Path`'s.
                let cs_scoped = lang == "csharp" && !rh.contains('.');
                let mut cs_hidden = false;
                // The types step 1z leaves open: none when the name means
                // one type, whose members and bases were read there.
                let cs_one = match &cs_named {
                    Some(crate::cs_types::Named::One { path, .. }) => Some(path.as_str()),
                    _ => None,
                };
                let cs_admits = |n: &cgg_core::graph::CallableNode| match &cs_named {
                    Some(crate::cs_types::Named::Several(paths)) => cs_types
                        .owner_path(n.file, &n.qualified_name)
                        .is_some_and(|p| paths.contains(&p)),
                    _ => heads.cs_candidate_visible(vocab, n.file, &n.qualified_name),
                };
                // The type a lookup starts from is one declaration site's.
                let owner_known = |o: &str| {
                    let last = o.rsplit([':', '.']).next().unwrap_or(o);
                    cert.owner_name(lang, crate::names::normalize_owner(last))
                };
                // An inherited method is declared on a base, not on the
                // class the receiver names. Tried after every direct owner
                // match below, so a subclass override always wins.
                for owner in &owners {
                    if cs_one.is_none_or(|t| cs_types.bases_open(t))
                        && by_owner_method
                            .get(&(
                                lang.to_string(),
                                (*owner).to_string(),
                                r.name.clone(),
                            ))
                            .is_none_or(|c| c.is_empty())
                        && let Some(cids) = if lang == "ql" && rh.contains("::") {
                            // The receiver names one copy of a short-named
                            // type; walk that copy's bases, not the union.
                            resolve_qualified_super(
                                lang,
                                caller_file,
                                rh,
                                &r.name,
                                graph,
                                by_owner_method,
                                base_paths_by_owner,
                                module_aliases,
                            )
                        } else {
                            resolve_via_bases(
                                lang,
                                owner,
                                &r.name,
                                by_owner_method,
                                bases_by_owner,
                            )
                        }
                    {
                        // Bases are recorded by bare name, so the base a
                        // chain reaches may be one of many same-named
                        // copies (a sample's generated `ICalculator`, once
                        // per sample). The copy the file can see, nearest
                        // the caller, is the one it derives from.
                        let cids: Vec<CallableId> = if cs_scoped {
                            let seen: Vec<CallableId> = cids
                                .iter()
                                .copied()
                                .filter(|c| {
                                    graph.callables.get(c).is_none_or(|n| {
                                        heads.cs_candidate_visible(
                                            vocab,
                                            n.file,
                                            &n.qualified_name,
                                        )
                                    })
                                })
                                .collect();
                            if seen.is_empty() { cids } else { seen }
                        } else {
                            cids
                        };
                        let cids = nearest_class_copies(graph, &cids, caller_file)
                            .unwrap_or(cids);
                        // The receiver's type and the base the chain found
                        // are each the only type of their name, and no
                        // other ancestor declares the member.
                        // Python records bases bare, so the chain can only
                        // be read against the imports of the file that
                        // declares the receiver's class: the caller's own.
                        *module_certain = if lang == "ql" && rh.contains("::") {
                            // The path already chose one copy, so the
                            // bare-name ancestor test would conflate it
                            // with the other copy's chain.
                            cids.len() == 1 && cert.path_even_weak(&cids)
                        } else {
                            owner_known(owner)
                                && cert.owner(&cids)
                                // The member's own class is not the one
                                // imported: the receiver's is.
                                && (cert.anchored(rh, &cids)
                                    || matches!(lang, "java" | "kotlin" | "groovy")
                                        && cert.base_anchored(rh))
                                && (lang != "python"
                                    || heads.own_classes.contains(*owner)
                                        && cert.bases_anchored(owner, bases_by_owner))
                                && one_declaring_ancestor(
                                    lang,
                                    owner,
                                    &r.name,
                                    by_owner_method,
                                    bases_by_owner,
                                )
                        };
                        return Some(cids);
                    }
                }
                // A class the calling file declares is the one a receiver
                // of that name means there (a test's local `TestScript`),
                // never a same-named class of another file. Python only:
                // its classes are declared whole in one file (a C#
                // `partial` class or a Rust type's `impl` blocks span
                // files), and its receiver types keep the qualifier they
                // were written with — a Java local `ObjectNode.Builder b`
                // is recorded as a bare `Builder`, which a file's own
                // nested `Builder` would wrongly claim.
                let own_file_class = lang == "python";
                let mut own_class_miss = false;
                for owner in owners.iter().filter(|_| cs_one.is_none()) {
                    if let Some(cids) = by_owner_method.get(&(
                        lang.to_string(),
                        (*owner).to_string(),
                        r.name.clone(),
                    )) && !cids.is_empty()
                    {
                        // A path-qualified receiver (`B::Container`) with
                        // copies of the short name: only the copy under
                        // the written path answers.
                        let cids: Vec<CallableId> = if lang == "ql" && rh.contains("::") {
                            cids.iter()
                                .copied()
                                .filter(|c| {
                                    graph
                                        .callables
                                        .get(c)
                                        .and_then(|n| {
                                            crate::names::split_last_segment(
                                                &n.qualified_name,
                                            )
                                        })
                                        .is_some_and(|(p, _)| path_ends_with(p, rh))
                                })
                                .collect()
                        } else {
                            cids.clone()
                        };
                        if cids.is_empty() {
                            continue;
                        }
                        let cids = &cids;
                        // Only for a type written unqualified: `ObjectNode.Builder`
                        // names another class's `Builder`, whatever the
                        // calling file's own `Builder` is.
                        if own_file_class
                            && *owner == rh
                            && heads.own_classes.contains(*owner)
                            && !cids.iter().any(|c| {
                                graph
                                    .callables
                                    .get(c)
                                    .is_some_and(|n| n.file == caller_file)
                            })
                        {
                            // The file's own class does not declare it: an
                            // inherited member, or nothing the tree has.
                            if let Some(inherited) = resolve_via_bases(
                                lang,
                                owner,
                                &r.name,
                                by_owner_method,
                                bases_by_owner,
                            ) {
                                *module_certain = owner_known(owner)
                                    && cert.owner(&inherited)
                                    && cert.bases_anchored(owner, bases_by_owner)
                                    && one_declaring_ancestor(
                                        lang,
                                        owner,
                                        &r.name,
                                        by_owner_method,
                                        bases_by_owner,
                                    );
                                return Some(inherited);
                            }
                            own_class_miss = true;
                            continue;
                        }
                        if cs_scoped {
                            let seen: Vec<CallableId> = cids
                                .iter()
                                .copied()
                                .filter(|c| graph.callables.get(c).is_none_or(&cs_admits))
                                .collect();
                            if seen.is_empty() {
                                cs_hidden = true;
                                continue;
                            }
                            let found = narrow_specializations(
                                graph, &seen, rh, fanout_cap, capped,
                            );
                            // A name no scope of the site declares may be a
                            // type outside the tree.
                            *module_certain = cs_named.is_none()
                                && found.as_deref().is_some_and(|f| {
                                    cert.owner(f) && cert.anchored(rh, f)
                                });
                            return found;
                        }
                        if lang == "rust" {
                            let cids = narrow_rust_crate_head(graph, cids, rh);
                            let cids =
                                narrow_rust_own_file(graph, &cids, rh, caller_file);
                            let found = narrow_trait_overloads(
                                graph,
                                &cids,
                                r,
                                fanout_cap,
                                capped,
                                by_owner_method,
                            );
                            *module_certain = found.as_deref().is_some_and(|f| {
                                rust_owner_certain(
                                    graph,
                                    f,
                                    rh,
                                    caller_qn,
                                    direct_imports,
                                    &cert,
                                )
                            });
                            return found;
                        }
                        let cids = narrow_owner_paths(graph, lang, cids, rh, caller_qn);
                        // Go (WS23): a type written without a package is the
                        // caller's package's — its directory. A same-named
                        // type of another package is never it; only when the
                        // directory declares none (a dot-import) does the
                        // name reach further.
                        let mut go_same_pkg = false;
                        let cids = if lang == "go" && !rh.contains('.') {
                            let dir_of = |f: FileId| {
                                graph.files.get(&f).and_then(|r| r.path.parent())
                            };
                            let here = dir_of(caller_file);
                            let same: Vec<CallableId> = cids
                                .iter()
                                .copied()
                                .filter(|c| {
                                    graph
                                        .callables
                                        .get(c)
                                        .is_some_and(|n| dir_of(n.file) == here)
                                })
                                .collect();
                            go_same_pkg = !same.is_empty();
                            if same.is_empty() { cids } else { same }
                        } else {
                            cids
                        };
                        // Python: a receiver typed from a module-qualified
                        // constructor (`sampler = pkg.samplers.Sampler(...)`
                        // carries the qualifier) names the class where that
                        // module says it lives. Same-named classes pool into
                        // one bare-owner bucket (`nodes.Sampler` beside
                        // `pkg.samplers.Sampler`); the qualifier rules out
                        // every copy whose file the written path cannot mean.
                        // A qualifier that matches nothing (an aliased import,
                        // a relocated tree) keeps every candidate.
                        let cids = if lang == "python"
                            && cids.len() > 1
                            && let Some(q) = r.receiver_module.as_deref()
                        {
                            // Written through an import alias (`import
                            // p.m as mm`, `from p import m as m2`): the
                            // module the alias binds.
                            let q_abs = file_mods.py_expand(q);
                            let hit: Vec<CallableId> = cids
                                .iter()
                                .copied()
                                .filter(|c| {
                                    graph.callables.get(c).is_some_and(|n| {
                                        let mods = modix.py_file_modules(n.file);
                                        mods.iter().any(|m| {
                                            m == q || q_abs.as_deref() == Some(m.as_str())
                                        })
                                    })
                                })
                                .collect();
                            if !hit.is_empty() && hit.len() < cids.len() {
                                hit
                            } else {
                                cids
                            }
                        } else {
                            cids
                        };
                        // Several distinct classes sharing the receiver type's
                        // bare name (a `Builder` nested in each of forty
                        // classes) are a guess among them, bounded by the
                        // cap like any other fan-out (WS23) — in the
                        // languages whose receivers WS23 types.
                        // Copies of one class narrow to the copy nearest the
                        // caller first (`nearest_class_copies`, as Java/C#
                        // bare calls do); only a tie, or a nearest group
                        // still over the cap, is refused.
                        let cids = if SAME_NAME_OWNER_CAP_LANGS.contains(&lang)
                            && cids.len() > fanout_cap
                            && !one_method(graph, &cids, fanout_cap)
                            && distinct_owner_paths(graph, &cids) > 1
                        {
                            // Copies of one class (a sample duplicated per
                            // directory) are declared in same-named files;
                            // distinct classes sharing a bare name (each
                            // outer class's own `Builder`) are not, and the
                            // nearest of those is no more the callee than any
                            // other.
                            let copies = cids
                                .iter()
                                .filter_map(|c| graph.callables.get(c))
                                .filter_map(|n| graph.files.get(&n.file))
                                .filter_map(|f| f.path.file_name())
                                .collect::<std::collections::BTreeSet<_>>()
                                .len()
                                == 1;
                            match copies
                                .then(|| nearest_class_copies(graph, &cids, caller_file))
                                .flatten()
                            {
                                Some(near)
                                    if near.len() <= fanout_cap
                                        || one_method(graph, &near, fanout_cap) =>
                                {
                                    near
                                }
                                _ => {
                                    *capped = cids.len() as u32;
                                    return None;
                                }
                            }
                        } else {
                            cids
                        };
                        let found =
                            narrow_specializations(graph, &cids, rh, fanout_cap, capped);
                        // A package declares a type once: one method of it,
                        // carried by one callable (no build-tag twin), is
                        // the callee whatever other packages declare.
                        *module_certain = found.as_deref().is_some_and(|f| {
                            cert.owner(f) && cert.anchored(rh, f)
                                || go_same_pkg && f.len() == 1 && cert.path(f)
                        });
                        return found;
                    }
                }
                if cs_hidden {
                    *external_out = Some(rh.to_string());
                    return None;
                }
                if own_class_miss {
                    return None;
                }
                if lang == "rust"
                    && !r.path_receiver
                    && !cgg_core::stdlib::stdlib_names(lang)
                        .is_some_and(|std| std.contains(r.name.as_str()))
                    && let Some(cids) = std_owner_trait_impls.get(&(
                        lang.to_string(),
                        crate::names::normalize_owner(rh).to_string(),
                        r.name.clone(),
                    ))
                    && !cids.is_empty()
                {
                    return Some(cids.clone());
                }
            }
        }

        // Step 4a: Rust `self.m()` the intra-file linker could not place —
        // the method lives in another `impl` block of the caller's own
        // type, in another file. An exact owner lookup on that type (and
        // its traits' defaults), never a name match: impl blocks live in
        // the type's crate, so only that crate's `Owner::m` qualifies.
        if lang == "rust"
            && rh == "self"
            && let Some(cq) = caller_qn
            && let Some(owner) = owner_from_qn(cq)
        {
            let owner = owner.split('<').next().unwrap_or(owner).trim();
            let krate = cq.split("::").next().unwrap_or("");
            let same_crate = |c: &CallableId| {
                graph
                    .callables
                    .get(c)
                    .is_some_and(|n| n.qualified_name.split("::").next() == Some(krate))
            };
            let own: Vec<CallableId> = by_owner_method
                .get(&(lang.to_string(), owner.to_string(), r.name.clone()))
                .map(|v| v.iter().copied().filter(same_crate).collect())
                .unwrap_or_default();
            if !own.is_empty() {
                // The caller's own type, in its own crate.
                *module_certain = cert.path(&own);
                return Some(own);
            }
            if let Some(cids) =
                resolve_via_bases(lang, owner, &r.name, by_owner_method, bases_by_owner)
            {
                return Some(cids);
            }
            return None;
        }

        // Step 4b: an external wrapper with one type argument — axum's
        // `State<AppState>`, actix's `web::Data<AppState>` — dereferences
        // to it, so a method the wrapper lacks is the argument's. Still a
        // typed lookup (the owner index), never name matching, and never
        // when the wrapper is a workspace type cgg can see the methods of.
        if let Some((outer, inner)) = deref_inner {
            let outer_last = outer.rsplit("::").next().unwrap_or(outer);
            let inner_last = inner.rsplit("::").next().unwrap_or(inner);
            // A workspace wrapper qualifies when it declares `Deref` to its
            // own type argument (`impl<T> Deref for Cfg<T> { type Target = T }`).
            let derefs_to_arg = bases_by_owner
                .get(&(lang.to_string(), outer_last.to_string()))
                .is_some_and(|b| b.iter().any(|x| x == DEREF_TO_ARG));
            let outer_foreign = lang == "rust"
                && !outer.contains("::")
                && rust_external_import(
                    outer_last,
                    rust_path_heads,
                    workspace_owner_names,
                    direct_imports,
                    module_aliases,
                    caller_qn,
                )
                .is_some();
            if (!workspace_owner_names.contains(outer_last)
                || derefs_to_arg
                || outer_foreign)
                && let Some(cids) = by_owner_method.get(&(
                    lang.to_string(),
                    inner_last.to_string(),
                    r.name.clone(),
                ))
                && !cids.is_empty()
            {
                if lang == "rust" {
                    return Some(narrow_rust_own_file(graph, cids, inner, caller_file));
                }
                return Some(cids.clone());
            }
        }

        // Step 4c: an unresolved path-headed receiver (Rust) whose head
        // names no crate cgg ever indexed — after substituting through
        // this file's own imports, and always for `std`/`core`/`alloc` —
        // cannot be a local call: `serde_json::de::from_str`,
        // `toml::from_str`, `std::io::Error::from`. Left alone, step 5
        // below treats the lowercase head as if it were a local variable
        // name and fans out to any same-named method in the workspace
        // (`RollupLevel::from_str`), which is how a call into an
        // external crate becomes a false cross-file edge. A receiver
        // whose head IS in the workspace vocabulary (a `super`/`self`/
        // `crate` path step 3c could not fully resolve, e.g. because
        // `caller_qn` was unknown) still falls through to step 5
        // unchanged.
        //
        // A one-segment path receiver (`serde_json::from_str`, receiver
        // `serde_json`) carries no `::` of its own; `path_receiver` is
        // what tells it apart from a variable (`parser.from_str`). Left
        // to step 5 it fanned out to every workspace `from_str`.
        //
        // A file outside any Cargo crate has crate root `crate`: with no
        // manifest there is no crate graph to judge a one-segment head by.
        if lang == "rust"
            && (rh.contains("::")
                || r.path_receiver
                    && !matches!(rh, "self" | "super" | "crate")
                    && !caller_qn.is_some_and(|q| q.starts_with("crate::")))
            && is_external_rust_head(
                rh.split("::").next().unwrap_or(""),
                rust_path_heads,
                workspace_owner_names,
                direct_imports,
                module_aliases,
                caller_qn,
            )
        {
            return None;
        }

        // Step 4d (C#, WS8): `x.M()` on a receiver typed `T` — a variable
        // of that type, or a construction `new T()` — that neither `T`
        // nor its bases declare is an extension method: a static
        // `M(this U …)` whose extended type `U` is `T`, a base of `T`, or
        // a type parameter of `M`. Without this a typed receiver lost
        // every extension call it makes.
        if lang == "csharp"
            && !r.paren_less
            && (rh.starts_with(char::is_uppercase) || r.typed_receiver)
        {
            let recv = rh.rsplit('.').next().unwrap_or(rh);
            let recv = recv.split('<').next().unwrap_or(recv).trim();
            let family = with_ancestors(lang, vec![recv.to_string()], bases_by_owner);
            if let Some(cids) = by_simple.get(&(lang.to_string(), r.name.clone())) {
                let ext: Vec<CallableId> = cids
                    .iter()
                    .copied()
                    .filter(|c| {
                        signatures
                            .get(c)
                            .and_then(|sig| csharp_extension_target(sig))
                            .is_some_and(|(t, generic)| generic || family.contains(&t))
                    })
                    .collect();
                // An extension method is called through a `using` of its
                // class's namespace.
                let opened: Vec<CallableId> = ext
                    .iter()
                    .copied()
                    .filter(|c| {
                        graph.callables.get(c).is_some_and(|n| {
                            heads.cs_candidate_visible(vocab, n.file, &n.qualified_name)
                        })
                    })
                    .collect();
                let ext = if opened.is_empty() { ext } else { opened };
                if !ext.is_empty()
                    && (ext.len() <= fanout_cap || one_method(graph, &ext, fanout_cap))
                {
                    return Some(ext);
                }
            }
        }

        // Step 4e (Solidity): `x.f()` on a receiver typed `T` that `T`
        // does not declare — a library function attached by `using L for
        // T;` (or `using L for *;`) in the calling file: `L.f(x)`.
        // Without this a typed receiver lost every library call it makes,
        // which an untyped one only reached by name fan-out.
        if lang == "solidity"
            && !r.paren_less
            && (rh.starts_with(char::is_uppercase) || r.typed_receiver)
        {
            let recv = rh.rsplit('.').next().unwrap_or(rh).trim();
            let mut lib_fns: Vec<CallableId> = Vec::new();
            for lib in heads.libraries_for(recv) {
                if let Some(cids) = by_owner_method.get(&(
                    lang.to_string(),
                    lib.to_string(),
                    r.name.clone(),
                )) {
                    for c in cids {
                        if !lib_fns.contains(c) {
                            lib_fns.push(*c);
                        }
                    }
                }
            }
            if !lib_fns.is_empty()
                && (lib_fns.len() <= fanout_cap
                    || one_method(graph, &lib_fns, fanout_cap))
            {
                return Some(lib_fns);
            }
        }

        // Step 5: Trait/interface method dispatch.
        // When receiver_hint is a variable name (lowercase) and the method
        // name exists on definitions in other files, find all callables
        // with that simple_name. This handles `formatter.render()` where
        // formatter is a trait object — we emit edges to all implementors.
        // Only applies when the method name is NOT a common stdlib method
        // (to avoid matching `vec.is_empty()` to `WalkOutcome::is_empty`).
        // A paren-less site (`b.size`) through an untyped receiver is a
        // field read far more often than a parameterless method: it binds
        // only where the receiver is typed, never by name fan-out.
        if !rh.is_empty()
            && !r.paren_less
            // A Go method value (`s.handle` passed or stored) through an
            // untyped variable is a field read far more often than a
            // method, and a Kotlin `x::m` or a Swift or Dart `x.m` value as
            // often a property: each binds only through a typed receiver
            // (WS26).
            // A C# method group through a variable (`Create(_svc.M)`)
            // binds only through the variable's declared type too.
            && (!r.value_ref
                || !(matches!(
                    lang,
                    "go" | "kotlin" | "swift" | "dart" | "scala" | "lua" | "zig" | "groovy"
                ) || (lang == "csharp" && rh != "this")))
            // A typed receiver is never fanned out by name: its type's
            // own lookup (step 4) was the answer, hit or miss.
            && !r.typed_receiver
            && rh != "self"
            && rh != "Self"
            && rh != "cls"
            && rh.chars().next().is_some_and(|c| c.is_lowercase())
        {
            // Skip if the method name is in the stdlib manifest for this language
            let _sp_fan = cgg_core::profile::span("xfile::fanout");
            let is_stdlib_method = cgg_core::stdlib::stdlib_names(lang)
                .is_some_and(|std| std.contains(r.name.as_str()))
                || lang == "rust"
                    && cgg_core::stdlib::RUST_UNTYPED_ADAPTER_METHODS
                        .contains(&r.name.as_str());
            if !is_stdlib_method
                && let Some(cids) = by_simple.get(&(lang.to_string(), r.name.clone()))
                && !cids.is_empty()
            {
                // Above the cap the fan-out is too speculative to emit.
                // The caller records *that* it was dropped, with the
                // count — silence here reads as "no call at this site",
                // which understates the caller set rather than widening
                // it, and that is the failure mode impact analysis
                // cannot tolerate.
                // Prefer concrete implementations. A Protocol member
                // or an @abstractmethod is a declaration, not a target.
                // The calling callable itself is no survivor: its
                // self-edge is never drawn, so a set narrowed to it alone
                // would leave the site with no edge and no record.
                let concrete: Vec<CallableId> = cids
                    .iter()
                    .copied()
                    .filter(|c| !stub_ids.contains(c))
                    .collect();
                // Nor is one the call's argument count rules out, which
                // the arity narrowing after this step drops: a set whose
                // only concrete survivors are those keeps its declarations.
                let viable = |c: &CallableId| {
                    Some(*c) != caller_id
                        && !(r.arity.is_some()
                            && crate::type_hints::OVERLOAD_ARITY_LANGS.contains(&lang)
                            && signatures.get(c).is_some_and(|sig| {
                                r.arity.and_then(|n| {
                                    crate::type_hints::accepts_arity(sig, n)
                                }) == Some(false)
                            }))
                };
                let concrete = if concrete.iter().any(viable) {
                    concrete
                } else {
                    Vec::new()
                };
                let cids = if concrete.is_empty() {
                    cids.clone()
                } else {
                    concrete
                };
                // Drop candidates whose signature cannot accept this
                // call's keywords. One-sided and evidence-based: only a
                // keyword that is provably not a parameter eliminates a
                // candidate, so narrowing fan-out can never turn a real
                // edge into a missing one.
                let fits: Vec<CallableId> = cids
                    .iter()
                    .copied()
                    .filter(|c| {
                        signatures
                            .get(c)
                            .is_none_or(|sig| signature_accepts(sig, &r.kwargs))
                    })
                    .collect();
                let cids = if fits.is_empty() { cids } else { fits };
                // Over the cap, a set that is entirely one workspace trait's
                // implementations is not a guess among unrelated methods:
                // it is a dispatch through that trait, and the call's
                // target is the trait's declaration. Bind there (one
                // edge; `--dynamic-dispatch` carries it on to the impls)
                // rather than drop the site — dropping left the
                // declaration in-degree 0 however many sites called it.
                //
                // Only for a receiver that is a variable or a field path
                // (`src`, `s.vec_index`): the result of a call chain
                // (`s.parse().context(..)`) has a type cgg never saw, and
                // the method is as likely an external extension trait's
                // (anyhow's `Context`) as the workspace trait's.
                if lang == "rust"
                    && cids.len() > fanout_cap
                    && rh
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
                    && let Some(decl) = homogeneous_trait_declaration(
                        graph,
                        &cids,
                        &r.name,
                        by_owner_method,
                    )
                {
                    return Some(vec![decl]);
                }
                // A receiver recovered from a macro token tree is one the
                // extractor could not type the way it does an ordinary
                // call. Measured: every false addition from this path sat
                // on a multi-destination site (13 of 15 sampled) and every
                // single-destination one was right (85 of 85), so it binds
                // only when exactly one candidate remains.
                if r.from_macro_arg && cids.len() > 1 {
                    // One narrowing first: a trait's own declaration
                    // (`Trait::m`, bodiless) never outranks an impl of
                    // that same trait (`<T as Trait>::m`) among the
                    // candidates — measured, 20 of 47 two-way sites here
                    // were exactly that pair, and the impl was the call.
                    let impl_traits: Vec<String> = cids
                        .iter()
                        .filter_map(|c| graph.callables.get(c))
                        .filter_map(|c| trait_of_impl_qn(&c.qualified_name))
                        .collect();
                    let narrowed: Vec<CallableId> = cids
                        .iter()
                        .copied()
                        .filter(|c| {
                            graph.callables.get(c).is_none_or(|n| {
                                !is_trait_declaration_of(&n.qualified_name, &impl_traits)
                            })
                        })
                        .collect();
                    if narrowed.len() == 1 {
                        return Some(narrowed);
                    }
                    *capped = cids.len() as u32;
                    return None;
                }
                // The cap is decided on this set — exactly as base does —
                // *before* the visibility filter runs. A set base would
                // have suppressed as over-cap must stay suppressed: it
                // must never shrink into an under-cap set that fans out
                // to survivors, which are wrong for the same reason the
                // ones filtered away are. The filter is only ever allowed
                // to narrow a set base was already going to emit.
                if cids.len() > fanout_cap && !one_method(graph, &cids, fanout_cap) {
                    *capped = cids.len() as u32;
                    return None;
                }
                // Drop a Rust candidate this fan-out cannot actually
                // reach: a private item outside the caller's module tree,
                // or a `mod tests` helper the caller does not share.
                let builtin = rust_path_heads
                    .builtin_receivers
                    .get(&(caller_file, r.site_byte));
                let cids: Vec<CallableId> = if lang == "rust" {
                    cids.into_iter()
                        .filter(|c| {
                            builtin.is_none_or(|ty| {
                                graph
                                    .callables
                                    .get(c)
                                    .is_none_or(|n| rust_builtin_has(n, ty))
                            })
                        })
                        .filter(|c| {
                            rust_candidate_reachable(
                                graph,
                                *c,
                                caller_file,
                                caller_qn,
                                direct_imports,
                            )
                        })
                        .collect()
                } else if lang == "kotlin" {
                    // Likewise a Kotlin candidate the call cannot reach: an
                    // extension out of the caller's scope, or a top-level
                    // function that is not an extension at all.
                    cids.into_iter()
                        .filter(|c| {
                            kotlin_extensions.receiver_call_target(
                                graph,
                                *c,
                                caller_file,
                                direct_imports,
                            )
                        })
                        .collect()
                } else {
                    cids
                };
                // Rust: `x.m()` is a method call, and a method call runs a
                // method taking `self` — never a free function or an
                // associated function without a receiver (`async fn`
                // methods are labelled functions, so the signature is read
                // rather than the kind). A candidate whose signature cannot
                // be read is kept. Unlike the mixed-set rule below, an
                // all-function set is no target either: no Rust value
                // holds a module.
                let cids: Vec<CallableId> = if lang == "rust"
                    && !r.path_receiver
                    && !r.from_macro_arg
                    && !rh.contains("::")
                {
                    let methods: Vec<CallableId> = cids
                        .into_iter()
                        .filter(|c| {
                            graph.callables.get(c).is_none_or(|n| {
                                rust_takes_self(&n.signature_hint) != Some(false)
                            })
                        })
                        .collect();
                    // Narrowed facade/delegatee-wise afterwards, as in the
                    // other receiver-method languages (see below).
                    *fanout_rec = Some(methods.clone());
                    methods
                } else if lang != "rust" && RECEIVER_METHOD_LANGS.contains(&lang) {
                    // An attribute call through a value (`demo.load_model()`)
                    // can only dispatch to something owned by the value's
                    // type. A module-level function of the same name is
                    // unreachable through the receiver, and on cgg's corpora
                    // it was exactly the false partner this fan-out dragged
                    // in beside the right method (kimodo's `demo.load_model`
                    // bound beside `kimodo/model/load_model.py::load_model`).
                    // When the name match mixes methods and free functions,
                    // keep the methods; an all-function set keeps today's
                    // reading (the receiver may legitimately hold a module
                    // object passed in as a value).
                    let methods: Vec<CallableId> = cids
                        .iter()
                        .copied()
                        .filter(|c| {
                            graph.callables.get(c).is_some_and(|n| {
                                matches!(
                                    n.kind,
                                    CallableKind::Method
                                        | CallableKind::Constructor
                                        | CallableKind::Property
                                )
                            })
                        })
                        .collect();
                    let cids = if !methods.is_empty() && methods.len() < cids.len() {
                        methods
                    } else {
                        cids
                    };
                    // The set is recorded and narrowed
                    // in a post-pass — when one candidate's body calls
                    // another, the pair is a facade and the method it
                    // delegates to, and the delegatee is reached THROUGH
                    // the facade, not directly by this call. The narrowing
                    // waits for the merged output because the delegating
                    // edge itself may be minted in this same pass. Sibling
                    // candidates stay: an untyped receiver may hold any
                    // of them, and the same-name set is where calls like
                    // `host.route_error()` across a host protocol live.
                    *fanout_rec = Some(cids.clone());
                    cids
                } else {
                    cids
                };
                if !cids.is_empty() {
                    return Some(cids);
                }
            }
        }
    }

    // Step 6: instantiation — `Widget(3)` enters `Widget.__init__`.
    // Last, so a function of the same name always wins. When the
    // class declares no initializer, an inherited one still counts.
    if r.receiver_hint.is_empty() {
        for ctor in constructor_names(lang) {
            if let Some(cids) = by_owner_method.get(&(
                lang.to_string(),
                r.name.clone(),
                (*ctor).to_string(),
            )) && !cids.is_empty()
            {
                return Some(cids.clone());
            }
            if let Some(cids) =
                resolve_via_bases(lang, &r.name, ctor, by_owner_method, bases_by_owner)
            {
                return Some(cids);
            }
        }
        // A known class with no initializer of its own: there is no
        // callable to point at, which is a different fact from "cgg
        // has never heard of this name".
        if !constructor_names(lang).is_empty()
            && known_owners.contains(&(lang.to_string(), r.name.clone()))
        {
            *no_ctor = true;
        }

        // Step 7: calling an instance — `agent("prompt")` where
        // `agent` is an object enters `type(agent).__call__`. In the
        // audited service this was the single most load-bearing edge
        // in the system and it was invisible.
        if let Some(ty) = var_types.get(&r.name) {
            for call_op in call_operator_names(lang) {
                if let Some(cids) = by_owner_method.get(&(
                    lang.to_string(),
                    ty.clone(),
                    (*call_op).to_string(),
                )) && !cids.is_empty()
                {
                    return Some(cids.clone());
                }
                if let Some(cids) =
                    resolve_via_bases(lang, ty, call_op, by_owner_method, bases_by_owner)
                {
                    return Some(cids);
                }
            }
        }
    }

    // c3 amendment: a macro-argument reference's `receiver_hint` — when
    // set — came from raw token-tree adjacency (`refs_from_token_tree`),
    // not a typed expression: a type alias's bare name
    // (`type Limiter = DefaultLogRateLimiter; limiter.check(..)` inside
    // `assert!`), a file-wide `var_types` guess keyed on a common bare
    // name that resolved to the wrong binding, or similar. When every
    // qualified step above found nothing, base's plain bare-name path
    // (no receiver_hint at all, since it never attached one) would still
    // have found these through step 1d's global fallback. Retry the same
    // way, but stricter — a crate-wide UNIQUE simple name, not step 1d's
    // ≤3 — since throwing away receiver information entirely is a bigger
    // uncertainty jump than an ordinary bare call ever risks.
    if r.from_macro_arg && !r.receiver_hint.is_empty() {
        let is_stdlib = cgg_core::stdlib::stdlib_names(lang)
            .is_some_and(|s| s.contains(r.name.as_str()));
        if !is_stdlib
            && let Some(cids) = by_simple.get(&(lang.to_string(), r.name.clone()))
            && cids.len() == 1
        {
            return Some(cids.clone());
        }
    }

    None
}

/// Resolve a receiver's head segment to the crate it actually names,
/// substituting through the file's own `use` imports first.
/// `arg_parser::Arguments` in a file with `use utils::arg_parser;` names
/// the crate `utils`, not a (nonexistent) crate literally called
/// `arg_parser` — `arg_parser` is a nested module, never the first
/// segment of any qualified name in `by_qn`. This is the file-scoped,
/// well-defined alternative to indexing every segment of every
/// qualified name globally (reverted: that approach could not tell a
/// module/type segment from text INSIDE a trait-impl wrapper's generic
/// argument — see `rust_path_heads`'s doc comment).
fn workspace_head<'a>(
    head: &'a str,
    direct_imports: &'a HashMap<String, Vec<String>>,
    module_aliases: &'a HashMap<String, String>,
) -> &'a str {
    if let Some(target) = module_aliases.get(head) {
        return target.split("::").next().unwrap_or(target);
    }
    if let Some(targets) = direct_imports.get(head)
        && let Some(first) = targets.first()
    {
        return first.split("::").next().unwrap_or(first);
    }
    head
}

/// A Rust path-headed receiver's head is external — cannot be a local
/// call — when, after `workspace_head` substitution, it is `std`/
/// `core`/`alloc` or is not the first segment of any Rust `by_qn` key
/// (a crate cgg actually indexed). Shared by step 4's relaxed owner
/// lookup and step 4c so both apply the identical rule.
fn is_external_rust_head(
    raw_head: &str,
    rust_path_heads: &RustPathVocab,
    workspace_owner_names: &std::collections::HashSet<String>,
    direct_imports: &HashMap<String, Vec<String>>,
    module_aliases: &HashMap<String, String>,
    caller_qn: Option<&str>,
) -> bool {
    let head = crate::names::normalize_owner(raw_head);
    let effective = crate::names::normalize_owner(workspace_head(
        head,
        direct_imports,
        module_aliases,
    ));
    if matches!(effective, "std" | "core" | "alloc") {
        return true;
    }
    // `use crate::channel::pool;` makes `pool`'s effective head `crate`
    // — relative path keywords are in-workspace by definition.
    if matches!(effective, "crate" | "self" | "super") {
        return false;
    }
    // A receiver's first segment is not always a crate: an enum-variant
    // or associated-const receiver leads with the TYPE (`TrustKind` in
    // `TrustKind::Network`). Such a head is in-workspace whenever the
    // workspace declares a type by that name, and treating it as
    // external would refuse the prefix-owner tries that resolve it.
    // `use a::b::*;` makes every child of `a::b` nameable bare.
    let via_glob = || {
        direct_imports.get("*").is_some_and(|globs| {
            globs.iter().any(|g| {
                g.strip_suffix("::*").is_some_and(|base| {
                    rust_path_heads
                        .module_paths
                        .contains(&format!("{base}::{head}"))
                })
            })
        })
    };
    !rust_path_heads.crate_roots.contains(effective)
        && !workspace_owner_names.contains(effective)
        && rust_module_head_path(head, caller_qn, rust_path_heads).is_none()
        && !via_glob()
}

/// The path a bare Rust type name was imported by, when the file `use`s
/// it from a crate outside the workspace (`use actix_web::web::Data;`
/// makes `Data` `actix_web::web::Data`). `None` for a name the file does
/// not import by `use`, or imports from the workspace.
fn rust_external_import(
    name: &str,
    rust_path_heads: &RustPathVocab,
    workspace_owner_names: &std::collections::HashSet<String>,
    direct_imports: &HashMap<String, Vec<String>>,
    module_aliases: &HashMap<String, String>,
    caller_qn: Option<&str>,
) -> Option<String> {
    let paths = direct_imports.get(name)?;
    let first = paths.first()?;
    // Every import of the name must agree; a `use` that renames a
    // workspace type into this name keeps the workspace reading.
    if !first.contains("::")
        || paths
            .iter()
            .any(|p| p.split("::").next() != first.split("::").next())
    {
        return None;
    }
    // Judged by the path's own head: `use reporter::Trait;` names a child
    // module of the caller's crate, `use actix_web::web::Data;` a crate.
    is_external_rust_head(
        first.split("::").next().unwrap_or(first),
        rust_path_heads,
        workspace_owner_names,
        direct_imports,
        module_aliases,
        caller_qn,
    )
    .then(|| first.clone())
}

/// What cgg knows about Rust path vocabulary in this workspace: the
/// crate roots it indexed and every module path beneath them. Built
/// sorted-insensitive (a set, only ever probed), so `--jobs` cannot
/// change an answer.
#[derive(Default)]
struct RustPathVocab {
    crate_roots: std::collections::HashSet<String>,
    module_paths: std::collections::HashSet<String>,
    /// The last segment of every module path: a `use` head naming one
    /// may be a module in scope rather than a crate.
    module_names: std::collections::HashSet<String>,
    /// [`FileFacts::rust_builtin_receivers`] of every file.
    builtin_receivers: HashMap<(FileId, u32), String>,
}

/// The `::`-segments of a Rust qualified name up to (not including) the
/// first one carrying `<` — a generic owner (`Type<T>`) or a trait-impl
/// wrapper (`<A as b::Trait>`), whose embedded paths are not modules.
fn rust_plain_segments(qn: &str) -> Vec<&str> {
    qn.split("::").take_while(|s| !s.contains('<')).collect()
}

/// The full module path a relative one-segment `head` names from inside
/// `caller_qn`, when the caller's module or one of its ancestors
/// declares a child by that name. Innermost first: that is the scope
/// rustc consults.
fn rust_module_head_path(
    head: &str,
    caller_qn: Option<&str>,
    vocab: &RustPathVocab,
) -> Option<String> {
    if head.is_empty() || matches!(head, "self" | "super" | "crate" | "Self") {
        return None;
    }
    let segs = rust_plain_segments(caller_qn?);
    (1..segs.len()).rev().find_map(|i| {
        let candidate = format!("{}::{head}", segs[..i].join("::"));
        vocab.module_paths.contains(&candidate).then_some(candidate)
    })
}

/// Look up `qn` in the callable index, following Rust `pub use`
/// re-export chains up to a small depth cap so malformed graphs can't
/// loop.
///
/// A miss in the caller's language retries the qualified name under
/// each sibling in [`cgg_core::language_family`]. That is how a C++
/// file `#include`ing a C header reaches the `.c` definition: the
/// include records the name, and the only copy of it is indexed under
/// `"c"`. The same-language entry wins when both exist, and it is the
/// single `(language, qualified_name)` slot — the later callable, the
/// same one a same-language lookup would return. Simple-name fan-out
/// is not consulted here; widening that index mixes every C function
/// into every C++ duck-typed call.
/// C family: when more than one callable of the family carries `qn`, the
/// copies a call through the `#include` closure can reach — those in the
/// calling file or a file the closure includes (empty when none is). `None`
/// when the name is unique, so the exact lookup stands.
#[allow(clippy::too_many_arguments)]
fn c_include_copies(
    graph: &Graph,
    lang: &str,
    name: &str,
    qn: &str,
    caller_file: FileId,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    qn_collisions: &std::collections::HashSet<(String, String)>,
    file_mods: &crate::modules::FileModules,
) -> Option<Vec<CallableId>> {
    let family = cgg_core::language_family(lang);
    let langs: Vec<&str> = if family.is_empty() {
        vec![lang]
    } else {
        family.to_vec()
    };
    let copies: Vec<CallableId> = langs
        .iter()
        .filter_map(|l| by_simple.get(&((*l).to_string(), name.to_string())))
        .flatten()
        .copied()
        .filter(|c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| n.qualified_name == qn)
        })
        .collect();
    let collides = copies.len() > 1
        || langs
            .iter()
            .any(|l| qn_collisions.contains(&((*l).to_string(), qn.to_string())));
    if !collides {
        return None;
    }
    let (inside, outside): (Vec<CallableId>, Vec<CallableId>) =
        copies.into_iter().partition(|c| {
            graph.callables.get(c).is_some_and(|n| {
                n.file == caller_file || file_mods.includes.contains_key(&n.file)
            })
        });
    // A prototype the closure declares (`int f(int);`, its text ending at
    // the `;`) is defined in some translation unit of its own: the one
    // body elsewhere that carries the name, when there is exactly one.
    // A function-like macro whose replacement ends in `;`
    // (`#define CAPTURE(x) DOCTEST_CAPTURE(x);`) is a definition, not one.
    let prototype = |c: &CallableId| {
        graph.callables.get(c).is_some_and(|n| {
            n.signature_hint.trim_end().ends_with(';')
                && !n.attributes.iter().any(|a| a == "macro")
        })
    };
    // A macro the closure defines beside the prototype is the other
    // branch of an `#if` (`#ifdef X` prototype, `#else #define f(…)`):
    // the call reaches the body and the macro.
    let is_macro = |c: &CallableId| {
        graph
            .callables
            .get(c)
            .is_some_and(|n| n.attributes.iter().any(|a| a == "macro"))
    };
    // The declarations the closure holds of `qn` that were merged into
    // bodies elsewhere (`FileFacts::unified_decls`): each says which body
    // it means.
    let declared: &[crate::modules::DeclaredBodies] =
        file_mods.declared.get(qn).map_or(&[], Vec::as_slice);
    // The last of `cids` when they all sit in one file: that file's
    // preprocessor alternatives (`#ifdef _WIN32 … #elif …`), one callee
    // whichever is configured, bound once.
    let one_file_last = |cids: &[CallableId]| -> Option<CallableId> {
        let mut files = cids
            .iter()
            .filter_map(|c| graph.callables.get(c))
            .map(|n| n.file);
        let f = files.next()?;
        if !files.all(|g| g == f) {
            return None;
        }
        cids.iter()
            .copied()
            .max_by_key(|c| graph.callables.get(c).map_or(0, |n| n.start_byte))
    };
    // Of `bodies`, copies of the name in several files outside the
    // closure, the ones the closure's merged declarations mean: each
    // declaration's own body, when it vouches for one
    // (`declared_body_near`: beside the caller or beside the declaring
    // file). Overloads declared in the closure and merged into bodies in
    // different files are each kept; the call's argument count narrows
    // them afterwards. `None` when no declaration vouches for any of
    // `bodies` — the old reading stands — and then a body of another
    // signature beside the caller is still a candidate.
    let declared_pick = |bodies: &[CallableId]| -> Option<Vec<CallableId>> {
        let mut out: Vec<CallableId> = Vec::new();
        for d in declared {
            let mine: Vec<CallableId> = bodies
                .iter()
                .copied()
                .filter(|c| d.bodies.contains(c))
                .collect();
            if let Some(near) = declared_body_near(graph, d, &mine, caller_file)
                && let Some(last) = one_file_last(&near)
                && !out.contains(&last)
            {
                out.push(last);
            }
        }
        (!out.is_empty()).then_some(out)
    };
    if inside.iter().any(prototype) && inside.iter().all(|c| prototype(c) || is_macro(c))
    {
        let bodies: Vec<CallableId> = outside
            .iter()
            .copied()
            .filter(|c| !prototype(c) && !is_macro(c))
            .collect();
        let macros = inside.iter().copied().filter(is_macro);
        if let [one] = bodies.as_slice() {
            return Some(std::iter::once(*one).chain(macros).collect());
        }
        if let Some(near) = bodies_beside_caller(graph, &bodies, caller_file) {
            return Some(near.into_iter().chain(macros).collect());
        }
    }
    // Nothing in the closure defines it: the closure only declared it, and
    // that declaration was merged into its bodies elsewhere
    // (`FileFacts::unified_decls`). Bodies all in ONE file are that file's
    // preprocessor alternatives, one callee; bodies in several files are
    // separate programs, or overloads in different files, and the body
    // the closure's declaration was merged into is the call's when the
    // declaration vouches for it; otherwise the copy beside the caller.
    if inside.is_empty() {
        if let Some(last) = one_file_last(&outside) {
            return Some(vec![last]);
        }
        if let Some(picked) = declared_pick(&outside) {
            return Some(picked);
        }
        if let Some(near) = bodies_beside_caller(graph, &outside, caller_file) {
            return Some(near);
        }
    }
    // The closure defines only function-like macros of the name, each in
    // another branch of a chain holding a declaration that was merged into
    // its body elsewhere (`#ifdef X` prototype, `#else #define f(…)`,
    // `UnifiedDecl::macro_alternative`): the call reaches the body or the
    // macro, whichever the configuration compiles. Both are bound; the
    // edges say `preprocessor` (`c_preproc_alternatives`).
    let alternative_macro = |c: &CallableId| {
        is_macro(c)
            && graph.callables.get(c).is_some_and(|n| {
                declared
                    .iter()
                    .any(|d| d.file == n.file && d.macro_alternative)
            })
    };
    if !inside.is_empty() && inside.iter().all(alternative_macro) {
        let alternative_body = |c: &CallableId| {
            declared
                .iter()
                .any(|d| d.macro_alternative && d.bodies.contains(c))
        };
        // The body as a closure that declares nothing else would reach it:
        // the one file outside it that carries the name, else the
        // declaration's body beside the caller.
        let picked = match one_file_last(&outside) {
            Some(last) if alternative_body(&last) => vec![last],
            Some(_) => Vec::new(),
            None => {
                let bodies: Vec<CallableId> =
                    outside.iter().copied().filter(alternative_body).collect();
                declared_pick(&bodies).unwrap_or_default()
            }
        };
        if !picked.is_empty() {
            let mut macros: Vec<(FileId, CallableId, u32)> = Vec::new();
            for c in &inside {
                let Some(n) = graph.callables.get(c) else {
                    continue;
                };
                match macros.iter_mut().find(|(f, _, _)| *f == n.file) {
                    Some(slot) if n.start_byte >= slot.2 => {
                        *slot = (n.file, *c, n.start_byte)
                    }
                    Some(_) => {}
                    None => macros.push((n.file, *c, n.start_byte)),
                }
            }
            return Some(
                picked
                    .into_iter()
                    .chain(macros.into_iter().map(|(_, c, _)| c))
                    .collect(),
            );
        }
    }
    // Several definitions in ONE file are its preprocessor alternatives
    // (`#ifdef DEBUG #define ASSERT … #else #define ASSERT …`): one
    // callee whichever is configured, bound once — the last, which is
    // the one a by-name lookup always kept.
    let mut per_file: Vec<(FileId, CallableId, u32)> = Vec::new();
    for c in inside {
        let Some(n) = graph.callables.get(&c) else {
            continue;
        };
        match per_file.iter_mut().find(|(f, _, _)| *f == n.file) {
            Some(slot) if n.start_byte >= slot.2 => *slot = (n.file, c, n.start_byte),
            Some(_) => {}
            None => per_file.push((n.file, c, n.start_byte)),
        }
    }
    Some(per_file.into_iter().map(|(_, c, _)| c).collect())
}

/// Bodies of a name the include closure only declares, in several files:
/// the ones in the calling file's own directory, when they are the
/// nearest copies and all in one file. A file compiled beside the caller
/// is its translation-unit partner (a host `x.cpp` declaring `extern "C"
/// void init(…)` defined in `x_kernel.cu`); bodies farther off belong to
/// other programs, and two files beside the caller, each defining its
/// own overload, are not told apart here: `c_include_copies` first asks
/// which body the closure's declaration was merged into.
fn bodies_beside_caller(
    graph: &Graph,
    bodies: &[CallableId],
    caller_file: FileId,
) -> Option<Vec<CallableId>> {
    let dir_of = |f: FileId| graph.files.get(&f).and_then(|r| r.path.parent());
    let caller_dir = dir_of(caller_file)?;
    let near = nearest_class_copies(graph, bodies, caller_file)?;
    let file = graph.callables.get(near.first()?)?.file;
    near.iter()
        .all(|c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| n.file == file && dir_of(n.file) == Some(caller_dir))
        })
        .then_some(near)
}

/// A bare call through a file-scope member alias (`local a = m.b`, see
/// `FileFacts::member_aliases`) that is the binding in scope at the site:
/// the call `m.b(…)`, resolved by the module pass. `None` when no such
/// alias is in scope or the module pass binds nothing — the shadowing
/// refusal then stands. Lua's table semantics: a member read resolves
/// through the module of the head. Python's aliases (`x = a.b.c`,
/// fork.5) are rewritten to that member call before resolution and go
/// through the full ref pipeline instead, so this stays Lua-only.
fn member_alias_call(
    graph: &Graph,
    facts: &FileFacts,
    r: &cgg_core::RefRecord,
    locals: &crate::scope::FileLocals,
    modix: &crate::modules::ModuleIndex<'_>,
    file_mods: &crate::modules::FileModules,
    enclosing: Option<CallableId>,
) -> Option<(Vec<CallableId>, Confidence)> {
    if facts.language != "lua" {
        return None;
    }
    if facts.member_aliases.is_empty() {
        return None;
    }
    let binding = locals.binding_decl_at(&r.name, r.site_byte)?;
    let alias = facts
        .member_aliases
        .iter()
        .find(|a| a.name == r.name && a.decl_byte == binding.decl)?;
    let call = cgg_core::RefRecord {
        name: alias.member.clone(),
        receiver_hint: alias.head.clone(),
        dot_call: true,
        ..r.clone()
    };
    let sig = enclosing
        .and_then(|id| graph.callables.get(&id))
        .map(|c| c.signature_hint.as_str());
    match file_mods.resolve(
        modix,
        &facts.language,
        facts.file,
        &call,
        sig,
        constructor_names(&facts.language),
        &|_, _| None,
    )? {
        crate::modules::Scoped::Bound { cids, certain } if !cids.is_empty() => {
            let confidence = if cids.len() == 1 && certain && !r.weak_receiver_type {
                Confidence::High
            } else {
                Confidence::Medium
            };
            Some((cids, confidence))
        }
        _ => None,
    }
}

/// C family, step 1d: when every declaration of `name` the include
/// closure holds was merged into bodies elsewhere
/// (`FileModules::declared`) and vouches for one of them
/// (`declared_body_near`), only those bodies of `cids`: a same-named body
/// of another signature is not what the closure declares (in C++ it is
/// another overload, in C another program's function). `cids` as they
/// are when the closure declares the name otherwise, or not at all.
fn c_declared_bodies_only(
    graph: &Graph,
    name: &str,
    caller_file: FileId,
    direct_imports: &HashMap<String, Vec<String>>,
    file_mods: &crate::modules::FileModules,
    cids: Vec<CallableId>,
) -> Vec<CallableId> {
    let Some(qns) = direct_imports.get(name).filter(|q| !q.is_empty()) else {
        return cids;
    };
    let mut declared: Vec<CallableId> = Vec::new();
    for qn in qns {
        let bodies: Vec<CallableId> = file_mods
            .declared
            .get(qn)
            .into_iter()
            .flatten()
            .filter_map(|d| declared_body_near(graph, d, &d.bodies, caller_file))
            .flatten()
            .collect();
        if bodies.is_empty() {
            return cids;
        }
        declared.extend(bodies);
    }
    cids.into_iter().filter(|c| declared.contains(c)).collect()
}

/// C family: of `bodies`, the ones a declaration merged into them
/// (`FileModules::declared`) vouches for: the nearest copies, all in one
/// file, in the calling file's directory or else in the declaring
/// file's (a header beside its source, a source beside its
/// translation-unit partner). A body farther from both matched the
/// declaration's text only — another program's function spelled the
/// same way (one program writes `real`, its copy `float`) — and the
/// declaration says nothing about it. `None` when it vouches for none.
fn declared_body_near(
    graph: &Graph,
    d: &crate::modules::DeclaredBodies,
    bodies: &[CallableId],
    caller_file: FileId,
) -> Option<Vec<CallableId>> {
    if bodies.is_empty() {
        return None;
    }
    bodies_beside_caller(graph, bodies, caller_file).or_else(|| {
        (d.file != caller_file)
            .then(|| bodies_beside_caller(graph, bodies, d.file))
            .flatten()
    })
}

/// C family, step 1d: the by-name candidates a bare call the include
/// closure declares nothing for can mean. A definition in a separately
/// licensed component beside the caller's (a sibling library the tree
/// carries, `ComponentRoots::apart`) is another program's, never this
/// one's, unless the caller's include closure reaches a header of that
/// component (the library it links); of the rest, when they are copies of one qualified name, the
/// copies sharing the most directories with the caller (a library's own
/// `sem_init`, not a vendored or stub copy elsewhere). Empty when every
/// candidate is apart.
fn c_by_name_copies(
    graph: &Graph,
    caller_file: FileId,
    file_mods: &crate::modules::FileModules,
    cids: Vec<CallableId>,
    components: &crate::components::ComponentRoots,
) -> Vec<CallableId> {
    let Some(caller) = graph.files.get(&caller_file).map(|f| f.path.as_path()) else {
        return cids;
    };
    let caller_dir = caller.parent().unwrap_or(std::path::Path::new(""));
    let path_of = |c: &CallableId| {
        graph
            .callables
            .get(c)
            .and_then(|n| graph.files.get(&n.file))
            .map(|f| f.path.as_path())
    };
    let shared = |c: &CallableId| {
        path_of(c).and_then(std::path::Path::parent).map_or(0, |d| {
            d.components()
                .zip(caller_dir.components())
                .take_while(|(a, b)| a == b)
                .count()
        })
    };
    let kept: Vec<CallableId> = cids
        .into_iter()
        .filter(|c| {
            path_of(c).is_none_or(|p| {
                !components.apart(caller, p)
                    || file_mods.includes.keys().any(|inc| {
                        graph
                            .files
                            .get(inc)
                            .is_some_and(|f| components.within(p, &f.path))
                    })
            })
        })
        .collect();
    // Only copies of one qualified name are narrowed: different
    // definitions that share a simple name stay as they are.
    let qn = |c: &CallableId| graph.callables.get(c).map(|n| n.qualified_name.as_str());
    if kept.iter().any(|c| qn(c) != kept.first().and_then(qn)) {
        return kept;
    }
    let best = kept.iter().map(shared).max().unwrap_or(0);
    kept.into_iter().filter(|c| shared(c) == best).collect()
}

/// Whether a binding through an import, include or alias table names its
/// callable unambiguously: no callable in another file carries its
/// qualified name (one file's overloads of it are one method, narrowed
/// by the call's arity before this), or the copy bound is the one in the
/// calling file or a file its include closure certainly reaches.
fn import_binding_certain(
    graph: &Graph,
    cid: CallableId,
    caller_file: FileId,
    qn_collisions: &std::collections::HashSet<(String, String)>,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    file_mods: &crate::modules::FileModules,
) -> bool {
    graph.callables.get(&cid).is_some_and(|n| {
        let in_closure =
            n.file == caller_file || file_mods.includes.contains_key(&n.file);
        let copied_elsewhere = || {
            qn_collisions.contains(&(n.language.clone(), n.qualified_name.clone()))
                && by_simple
                    .get(&(n.language.clone(), n.simple_name.clone()))
                    .is_some_and(|v| {
                        v.iter().filter_map(|c| graph.callables.get(c)).any(|o| {
                            o.file != n.file && o.qualified_name == n.qualified_name
                        })
                    })
        };
        // The C family narrows its copies itself (`c_include_copies`); a
        // body outside the closure is certain only when no other file
        // holds a body of the name (a prototype is not one), not when it
        // was chosen as the copy beside the caller or the one the
        // closure's declaration was merged into (in C, same-named bodies
        // of other signatures are other programs, which the caller may
        // belong to).
        // A body reached only because the caller's OWN prototype was
        // merged into it (`FileModules::declared`) is certain only where
        // that declaration vouches for it (`declared_body_near`: beside
        // the caller). A libc-style prototype the caller writes itself
        // (`void *memcpy(…);`) matched a far body's text alone — a bundled
        // libc elsewhere — and says nothing about which program it is.
        // A header's declaration names the library the caller includes,
        // and its body anywhere in the tree stays the callee.
        let declaration_vouches = || {
            let mut own = file_mods
                .declared
                .get(&n.qualified_name)
                .into_iter()
                .flatten()
                .filter(|d| d.bodies.contains(&cid))
                .peekable();
            if own.peek().is_none() {
                return true;
            }
            own.any(|d| {
                d.file != caller_file
                    || declared_body_near(graph, d, &[cid], caller_file).is_some()
            })
        };
        // A bodiless prototype the closure declares stands for the body
        // some translation unit defines; when several files define one
        // (a program's own `malloc` and a test double, two platform
        // ports), the prototype is one of several readings.
        let c_family = cgg_core::same_family(&n.language, "c");
        let open_prototype = || {
            c_family
                && n.signature_hint.trim_end().ends_with(';')
                && !n.attributes.iter().any(|a| a == "macro")
                && c_external_bodies_compete(graph, n, by_simple)
        };
        !file_mods.uncertain_includes.contains(&n.file)
            && ((in_closure && !open_prototype())
                || (c_family
                    && !c_body_elsewhere(graph, n, by_simple)
                    && declaration_vouches())
                || (!cgg_core::same_family(&n.language, "c") && !copied_elsewhere()))
    })
}

/// C++: whether a bare call written in `caller_qn` can name the method
/// `method_qn` unqualified: the caller is written inside the method's
/// class, or inside a class whose in-tree bases reach it (the caller's
/// own class and every class enclosing it, by last name segment, a type
/// alias read as every type it names, depth 8). A free function names
/// no member bare.
fn c_member_in_scope(
    lang: &str,
    caller_qn: Option<&str>,
    method_qn: &str,
    bases_by_owner: &HashMap<(String, String), Vec<String>>,
    aliases: &HashMap<String, Vec<String>>,
) -> bool {
    let bare = |o: &str| -> String {
        let o = o.split('<').next().unwrap_or(o).trim();
        o.rsplit("::").next().unwrap_or(o).to_string()
    };
    let Some(target) = owner_from_qn(method_qn).map(bare) else {
        return true;
    };
    let Some((caller_path, _)) = caller_qn.and_then(crate::names::split_last_segment)
    else {
        return false;
    };
    let mut frontier: Vec<String> = caller_path.split("::").map(bare).collect();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for _ in 0..9 {
        let mut next: Vec<String> = Vec::new();
        for owner in std::mem::take(&mut frontier) {
            if owner == target {
                return true;
            }
            if !seen.insert(owner.clone()) {
                continue;
            }
            if let Some(targets) = aliases.get(&owner) {
                next.extend(targets.iter().cloned());
            }
            if let Some(bases) = bases_by_owner.get(&(lang.to_string(), owner)) {
                next.extend(bases.iter().cloned());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    false
}

/// C family: whether bodies of `n`'s qualified name with external
/// linkage (any C-family language, never a prototype, macro or `static`
/// function) sit in two or more files other than `n`'s own: which one a
/// program links is the build's choice, not the source's.
fn c_external_bodies_compete(
    graph: &Graph,
    n: &cgg_core::graph::CallableNode,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
) -> bool {
    let mut files: Vec<FileId> = cgg_core::language_family(&n.language)
        .iter()
        .filter_map(|l| by_simple.get(&((*l).to_string(), n.simple_name.clone())))
        .flatten()
        .filter_map(|c| graph.callables.get(c))
        .filter(|o| {
            o.file != n.file
                && o.qualified_name == n.qualified_name
                && !o.signature_hint.trim_end().ends_with(';')
                && !o.attributes.iter().any(|a| a == "macro")
                && !c_internal_linkage(o)
        })
        .map(|o| o.file)
        .collect();
    files.sort_unstable();
    files.dedup();
    files.len() > 1
}

/// C family: a `static` free function, visible only in its own
/// translation unit.
fn c_internal_linkage(n: &cgg_core::graph::CallableNode) -> bool {
    n.signature_hint
        .split('(')
        .next()
        .is_some_and(|head| head.split_whitespace().any(|w| w == "static"))
        && !n.qualified_name.contains("::")
}

/// C family: whether a file other than `n`'s holds a body or macro of
/// `n`'s qualified name in any language of the C family (a prototype is
/// not one). C, C++ and Objective-C link into one symbol namespace, so a
/// `memcpy` body in a `.cpp` beside a `.c` caller makes the `.c` copy one
/// of several just as a second `.c` body would.
fn c_body_elsewhere(
    graph: &Graph,
    n: &cgg_core::graph::CallableNode,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
) -> bool {
    let family = cgg_core::language_family(&n.language);
    let languages: Vec<&str> = if family.is_empty() {
        vec![n.language.as_str()]
    } else {
        family.to_vec()
    };
    languages.iter().any(|lang| {
        by_simple
            .get(&((*lang).to_string(), n.simple_name.clone()))
            .is_some_and(|v| {
                v.iter().filter_map(|c| graph.callables.get(c)).any(|o| {
                    o.file != n.file
                        && o.qualified_name == n.qualified_name
                        && (!o.signature_hint.trim_end().ends_with(';')
                            || o.attributes.iter().any(|a| a == "macro"))
                        // Another language of the family links with this
                        // one only through external names: its `static`
                        // functions are its own file's.
                        && (*lang == n.language || !c_internal_linkage(o))
                })
            })
    })
}

/// C family: whether `cids` are bodies a declaration of the include
/// closure was merged into and function-like macros of its name that
/// the declaring file defines in another branch of the chain holding the
/// declaration (`UnifiedDecl::macro_alternative`), at least one of each:
/// `#if` alternatives of one call, never compiled together.
fn c_preproc_alternatives(
    graph: &Graph,
    cids: &[CallableId],
    file_mods: &crate::modules::FileModules,
) -> bool {
    let (mut macros, mut bodies) = (0usize, 0usize);
    for c in cids {
        let Some(n) = graph.callables.get(c) else {
            return false;
        };
        let is_macro = n.attributes.iter().any(|a| a == "macro");
        let paired = file_mods.declared.get(&n.qualified_name).is_some_and(|ds| {
            ds.iter().any(|d| {
                d.macro_alternative
                    && if is_macro {
                        d.file == n.file
                    } else {
                        d.bodies.contains(c)
                    }
            })
        });
        if !paired {
            return false;
        }
        if is_macro {
            macros += 1;
        } else {
            bodies += 1;
        }
    }
    macros > 0 && bodies > 0
}

/// Outside the C family: when more than one callable carries `qn`, the
/// copies in the calling file or a file its include-style imports reach
/// (one per file — the last definition, which is the one a file sourced
/// or loaded twice leaves bound). `None` when the name is unique, or no
/// copy is in the closure, so the exact lookup stands.
fn included_copies(
    graph: &Graph,
    lang: &str,
    name: &str,
    qn: &str,
    caller_file: FileId,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    file_mods: &crate::modules::FileModules,
) -> Option<Vec<CallableId>> {
    if file_mods.includes.is_empty() {
        return None;
    }
    let copies: Vec<&cgg_core::graph::CallableNode> = by_simple
        .get(&(lang.to_string(), name.to_string()))?
        .iter()
        .filter_map(|c| graph.callables.get(c))
        .filter(|n| n.qualified_name == qn)
        .collect();
    if copies.len() < 2 {
        return None;
    }
    let mut per_file: Vec<(FileId, CallableId, u32)> = Vec::new();
    for n in copies {
        if n.file != caller_file && !file_mods.includes.contains_key(&n.file) {
            continue;
        }
        match per_file.iter_mut().find(|(f, _, _)| *f == n.file) {
            Some(slot) if n.start_byte >= slot.2 => *slot = (n.file, n.id, n.start_byte),
            Some(_) => {}
            None => per_file.push((n.file, n.id, n.start_byte)),
        }
    }
    (!per_file.is_empty()).then(|| per_file.into_iter().map(|(_, c, _)| c).collect())
}

/// Per JVM language, the package-qualified names a package import can
/// bring in: classes. Empty for a language no file of which imports a whole
/// package.
fn jvm_declared_names(facts: &[FileFacts]) -> HashMap<&str, HashSet<&str>> {
    let mut out: HashMap<&str, HashSet<&str>> = facts
        .iter()
        .filter(|f| !package_imports(f).is_empty())
        .map(|f| (f.language.as_str(), HashSet::new()))
        .collect();
    if out.is_empty() {
        return out;
    }
    for f in facts {
        let Some(names) = out.get_mut(f.language.as_str()) else {
            continue;
        };
        names.extend(f.classes.iter().map(|c| c.class_qn.as_str()));
        for d in &f.definitions {
            let qn = d.qualified_name.as_str();
            match qn.rsplit_once('.') {
                Some((owner, _)) if !f.packages.iter().any(|p| p == owner) => {
                    names.insert(owner);
                }
                // A Kotlin function gives way to a member of an implicit
                // receiver: `try_resolve_ref` weighs it (step 1a-kotlin).
                _ if f.language == "kotlin"
                    && d.variant != cgg_core::DefVariant::Constructor => {}
                _ => {
                    names.insert(qn);
                }
            }
        }
    }
    out
}

/// The packages a Java, Kotlin or Groovy file imports whole (`import
/// a.b.*`, recorded as path `a.b`). A Kotlin `import a.b.f` of a function
/// reads the same and names no package, so nothing is found under it.
fn package_imports(f: &FileFacts) -> Vec<&str> {
    if !matches!(f.language.as_str(), "java" | "kotlin" | "groovy") {
        return Vec::new();
    }
    f.imports
        .iter()
        .filter(|i| i.kind == "import")
        .filter_map(|i| {
            let path = i.path.trim().trim_end_matches(".*");
            let last = path.rsplit('.').next().unwrap_or(path);
            let alias = i.alias.trim();
            (!cgg_core::looks_like_type_name(last)
                && (alias.is_empty() || alias == last || alias == "*"))
                .then_some(path)
        })
        .collect()
}

/// `import a.b.*`: each name the file writes that the package `a.b`
/// declares is imported as `import a.b.Name` would import it. An explicit
/// import and the file's own package come first, and a name two imported
/// packages declare binds neither.
fn package_import_names(
    f: &FileFacts,
    declared: &HashMap<&str, HashSet<&str>>,
    direct_imports: &mut HashMap<String, Vec<String>>,
) {
    let packages = package_imports(f);
    let Some(declared) = declared.get(f.language.as_str()) else {
        return;
    };
    if packages.is_empty() || declared.is_empty() {
        return;
    }
    let head = |s: &str| -> usize {
        s.find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(s.len())
    };
    // A name some call writes after a receiver (`m.get(k)`) is that
    // value's member before it is an imported extension.
    let members: HashSet<&str> = f
        .references
        .iter()
        .filter(|r| {
            r.dot_call || !r.receiver_hint.is_empty() && r.name != r.receiver_hint
        })
        .map(|r| r.name.as_str())
        .collect();
    let mut written: Vec<&str> = f
        .references
        .iter()
        .flat_map(|r| {
            let h = r.receiver_hint.trim();
            [r.name.as_str(), &h[..head(h)]]
        })
        .filter(|n| cgg_core::looks_like_type_name(n) || !members.contains(n))
        .chain(f.field_types.iter().map(|t| {
            let t = t.type_name.trim();
            &t[..head(t)]
        }))
        .filter(|n| !n.is_empty())
        .collect();
    written.sort_unstable();
    written.dedup();
    for name in written {
        if direct_imports.contains_key(name)
            || f.packages
                .iter()
                .any(|p| declared.contains(format!("{p}.{name}").as_str()))
        {
            continue;
        }
        let mut found = packages
            .iter()
            .map(|p| format!("{p}.{name}"))
            .filter(|q| declared.contains(q.as_str()));
        if let (Some(q), None) = (found.next(), found.next()) {
            direct_imports.insert(name.to_string(), vec![q]);
        }
    }
}

fn lookup_with_reexports(
    lang: &str,
    qn: &str,
    by_qn: &HashMap<(String, String), CallableId>,
    reexports: &HashMap<(String, String), String>,
) -> Option<CallableId> {
    if let Some(cid) = lookup_in_language(lang, qn, by_qn, reexports) {
        return Some(cid);
    }
    for sib in cgg_core::language_family(lang) {
        if *sib == lang {
            continue;
        }
        if let Some(cid) = by_qn.get(&((*sib).to_string(), qn.to_string())).copied() {
            return Some(cid);
        }
    }
    None
}

fn lookup_in_language(
    lang: &str,
    qn: &str,
    by_qn: &HashMap<(String, String), CallableId>,
    reexports: &HashMap<(String, String), String>,
) -> Option<CallableId> {
    let mut current = qn.to_string();
    for _ in 0..8 {
        if let Some(cid) = by_qn.get(&(lang.to_string(), current.clone())).copied() {
            return Some(cid);
        }
        if let Some(next) = reexports.get(&(lang.to_string(), current.clone())) {
            current = next.clone();
            continue;
        }
        // A re-exported or aliased module heading the path:
        // `crate::llm::f` where `crate::llm` is `use llm_v2 as llm`.
        // Longest prefix first.
        let aliased = current.rmatch_indices("::").find_map(|(i, _)| {
            reexports
                .get(&(lang.to_string(), current[..i].to_string()))
                .map(|t| format!("{t}{}", &current[i..]))
        });
        match aliased {
            Some(next) if next != current => current = next,
            _ => return None,
        }
    }
    None
}

/// The innermost callable whose byte range contains `byte`.
///
/// `by_span` maps `(file, start_byte, end_byte)` to the callable id and
/// is built once per run. This used to finish with
/// `graph.callables.values().find(...)` — a scan of *every callable in
/// the graph*, per reference. On Zig's compiler that is 572,840
/// references against 344,808 callables, and it was 449s of a 128s
/// wall-clock run (the span nests across 8 threads). Nothing else in
/// the reference loop came close: the actual resolution was 1.8s.
pub(crate) fn enclosing_callable_id(
    by_span: &HashMap<(FileId, u32, u32), CallableId>,
    facts: &FileFacts,
    byte: u32,
) -> Option<CallableId> {
    let mut best: Option<(&cgg_core::DefRecord, u32)> = None;
    for d in &facts.definitions {
        if d.start_byte <= byte && byte < d.end_byte {
            let span = d.end_byte - d.start_byte;
            match best {
                None => best = Some((d, span)),
                Some((_, b)) if span < b => best = Some((d, span)),
                _ => {}
            }
        }
    }
    // Outside every definition: the module scope (`--module-scope-calls`),
    // when the file has one. Its span is empty, so it is never `best`.
    let d = match best {
        Some((d, _)) => d,
        None => facts.module_scope.as_ref()?,
    };
    by_span
        .get(&(facts.file, d.start_byte, d.end_byte))
        .copied()
}

/// The callable a bare value reference at module level of `facts` names:
/// the one free function among `cands` that the file declares outside
/// every other definition. `None` when there is not exactly one.
fn top_level_value_target(
    graph: &Graph,
    facts: &FileFacts,
    cands: Option<&Vec<CallableId>>,
) -> Option<CallableId> {
    let mut found = None;
    for id in cands? {
        let Some(c) = graph.callables.get(id) else {
            continue;
        };
        if c.file != facts.file || c.kind != CallableKind::Function || c.synthetic {
            continue;
        }
        let nested = facts.definitions.iter().any(|d| {
            d.start_byte <= c.start_byte
                && c.end_byte <= d.end_byte
                && (d.start_byte, d.end_byte) != (c.start_byte, c.end_byte)
        });
        if nested {
            continue;
        }
        if found.replace(*id).is_some() {
            return None;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    /// `resolve` at the default fan-out cap.
    fn resolve_default(g: &Graph, f: &[FileFacts]) -> CrossFileOutput {
        resolve(g, f, DEFAULT_FANOUT_CAP, false, false, &Default::default())
    }

    use super::*;

    /// Which Rust signatures take a `self` receiver first.
    #[test]
    fn rust_takes_self_reads_the_first_parameter() {
        for sig in [
            "fn a(&self)",
            "pub fn b(&mut self, x: u32) -> bool",
            "pub(crate) async fn c(self: Box<Self>)",
            "fn d<'a>(&'a mut self)",
            "fn e<F: Fn(u32) -> u32>(mut self, f: F)",
            "unsafe extern \"C\" fn f(self)",
        ] {
            assert_eq!(rust_takes_self(sig), Some(true), "{sig}");
        }
        for sig in [
            "fn g()",
            "pub fn h(x: u32, s: &Self) -> u32",
            "pub fn selfish(selfie: u32)",
            "fn i<T: Into<String>>(t: T)",
        ] {
            assert_eq!(rust_takes_self(sig), Some(false), "{sig}");
        }
        for sig in ["", "|x| x + 1", "macro_rules! m"] {
            assert_eq!(rust_takes_self(sig), None, "{sig:?}");
        }
    }

    /// A definition found by name alone is `high` only when an import of
    /// the name names it: the import path, a suffix of its qualified name
    /// (a class import naming its constructor, `src.`-layout prefixes).
    #[test]
    fn an_import_names_the_callee_only_by_its_path() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let utils = p(&["app.utils.trans"]);
        assert!(import_names_callee(
            Some(&utils),
            "trans",
            "src.app.utils.trans"
        ));
        let row = p(&["com.example.GenericRow"]);
        assert!(import_names_callee(
            Some(&row),
            "GenericRow",
            "com.example.GenericRow.GenericRow"
        ));
        let ts = p(&["./lib/utils"]);
        assert!(import_names_callee(Some(&ts), "f", "app.lib.utils.f"));
        let aliased = p(&["@components/MenuItem"]);
        assert!(import_names_callee(Some(&aliased), "MenuItem", "MenuItem"));
        let short = p(&["proj.persistence._env_filters.include_object"]);
        assert!(import_names_callee(
            Some(&short),
            "include_object",
            "_env_filters.include_object"
        ));
        let rust = p(&["crate::flags::parse::parse_low_raw"]);
        assert!(import_names_callee(
            Some(&rust),
            "parse_low_raw",
            "tool::core::flags::parse::parse_low_raw"
        ));
        let companion = p(&["okhttp3.Headers.Companion.headersOf"]);
        assert!(import_names_callee(
            Some(&companion),
            "headersOf",
            "okhttp3.Headers.headersOf"
        ));
        let groovy = p(&["a.f.Fix.autoJar.autoJar"]);
        assert!(import_names_callee(
            Some(&groovy),
            "autoJar",
            "a.f.Fix.autoJar"
        ));
        let flask = p(&["flask.redirect"]);
        assert!(!import_names_callee(
            Some(&flask),
            "redirect",
            "response_test.redirect"
        ));
        // Near misses: a module imported under the name, and another
        // file's same-named function; no import at all.
        let module = p(&["proj.config"]);
        assert!(!import_names_callee(
            Some(&module),
            "config",
            "proj.settings.config"
        ));
        assert!(!import_names_callee(None, "config", "proj.settings.config"));
    }
    use cgg_core::{
        DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord,
        graph::{CallableKind, CallableNode, FileRecord as GraphFileRecord},
    };
    use std::path::PathBuf;

    /// The lazy step-1c lookup answers exactly what the eager map it
    /// replaced held: every same-named definition in a file whose path
    /// contains a fragment, in file then declaration order, and nothing
    /// when there are none or more than the cap.
    #[test]
    fn scoped_lookup_matches_the_eager_scan() {
        let files: Vec<(FileId, String)> = vec![
            (FileId::new(0), "/r/text/pandoc.hs".into()),
            (FileId::new(1), "/r/other/x.hs".into()),
            (FileId::new(2), "/r/text/pandoc/shared.hs".into()),
        ];
        let c = |i: u32| CallableId::new(i);
        let mut def_cids: HashMap<FileId, Vec<(&str, CallableId)>> = HashMap::new();
        def_cids.insert(FileId::new(0), vec![("f", c(0)), ("g", c(1)), ("f", c(2))]);
        def_cids.insert(FileId::new(1), vec![("f", c(3))]);
        def_cids.insert(FileId::new(2), vec![("f", c(4)), ("h", c(5))]);
        let index = ScopedIndex::build(&files, &def_cids);
        let s = ScopedSimple::new(&index, vec!["text/pandoc".into()]);
        assert_eq!(s.get_capped("f", 8), Some(vec![c(0), c(2), c(4)]));
        assert_eq!(s.get_capped("h", 8), Some(vec![c(5)]));
        assert_eq!(s.get_capped("f", 2), None, "over the cap");
        assert_eq!(s.get_capped("missing", 8), None);
        assert_eq!(ScopedSimple::empty().get_capped("f", 8), None);
        let none = ScopedSimple::new(&index, Vec::new());
        assert_eq!(none.get_capped("f", 8), None, "no fragments, no scope");
    }

    fn mk_file(id: u32, path: &str, lang: &str) -> GraphFileRecord {
        GraphFileRecord {
            id: FileId::new(id),
            path: PathBuf::from(path),
            language: lang.into(),
            detected_via: "ext:.py".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.0,
            parse_status: "ok".into(),
            ..Default::default()
        }
    }

    fn mk_callable(
        id: u32,
        simple: &str,
        qn: &str,
        file: u32,
        lang: &str,
        byte_range: (u32, u32),
    ) -> CallableNode {
        CallableNode {
            id: CallableId::new(id),
            qualified_name: qn.into(),
            simple_name: simple.into(),
            kind: CallableKind::Function,
            language: lang.into(),
            file: FileId::new(file),
            start_line: 1,
            end_line: 1,
            start_byte: byte_range.0,
            end_byte: byte_range.1,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        }
    }

    fn mk_def(
        simple: &str,
        qn: &str,
        variant: DefVariant,
        byte_range: (u32, u32),
    ) -> DefRecord {
        DefRecord {
            simple_name: simple.into(),
            qualified_name: qn.into(),
            variant,
            start_line: 1,
            end_line: 1,
            start_byte: byte_range.0,
            end_byte: byte_range.1,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            ..Default::default()
        }
    }

    fn facts_for(
        file: u32,
        path: &str,
        lang: &str,
        defs: Vec<DefRecord>,
        refs: Vec<RefRecord>,
        imports: Vec<ImportRecord>,
    ) -> FileFacts {
        FileFacts {
            file: FileId::new(file),
            path: PathBuf::from(path),
            language: lang.into(),
            definitions: defs,
            references: refs,
            imports,
            local_types: Vec::new(),
            ..Default::default()
        }
    }

    /// A value reference sitting at module scope — `callback=handler`
    /// in a decorator, `event.listen(cls, "...", cls.hook)` — has no
    /// enclosing callable, so it cannot become an edge. It must still
    /// be recorded: dropping it silently let the *target* reach the
    /// `High` dead-code band with nothing on record to doubt it.
    #[test]
    fn module_scope_value_ref_is_recorded_not_dropped() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "cli.py", "python"));
        g.add_callable(mk_callable(
            0,
            "_validate_key",
            "cli._validate_key",
            0,
            "python",
            (0, 40),
        ));

        // The ref sits at byte 200, outside `_validate_key`'s (0, 40)
        // span and inside no other callable — i.e. module scope.
        let facts = facts_for(
            0,
            "cli.py",
            "python",
            vec![mk_def(
                "_validate_key",
                "cli._validate_key",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![RefRecord {
                name: "_validate_key".into(),
                receiver_hint: cgg_core::VALUE_REF_HINT.into(),
                site_line: 42,
                site_byte: 200,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, std::slice::from_ref(&facts));

        assert!(
            out.edges.is_empty(),
            "a module-scope ref has no source callable, so it must not \
             manufacture an edge"
        );
        assert_eq!(out.unresolved.len(), 1, "the ref must still be recorded");
        let u = &out.unresolved[0];
        assert_eq!(u.name, "_validate_key");
        // A value ref with no enclosing callable is a DIFFERENT fact from
        // an ordinary call site with no enclosing callable: overloading
        // `NoEnclosingCallable` for both drowned the metrics bucket in
        // argument-position value refs (VERIFIED.md §1a / §3.8).
        assert_eq!(u.reason, UnresolvedReason::ValueRefNoEnclosing);
        assert!(
            u.receiver_hint.is_empty(),
            "VALUE_REF_HINT is plumbing, not a receiver type — the \
             dead-code correlation reads this field as a type and would \
             reject the site"
        );
    }

    /// Python (fork.5): when one candidate's body calls another
    /// candidate, the pair is a facade and its delegatee. The call
    /// written against the receiver goes to the facade; the delegatee
    /// is reached THROUGH it and is dropped from the direct-caller set
    /// (a GUI app's `host.launch_worker` bound the controller beside the
    /// facade that delegates to it).
    #[test]
    fn python_delegatee_partner_is_dropped() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "staging.py", "python"));
        g.add_file(mk_file(1, "main_window.py", "python"));
        g.add_file(mk_file(2, "download.py", "python"));
        g.add_callable(mk_callable(
            0,
            "start_stage_download",
            "StagingController.start_stage_download",
            0,
            "python",
            (0, 60),
        ));
        g.add_callable(CallableNode {
            kind: CallableKind::Method,
            ..mk_callable(
                1,
                "launch_worker",
                "MainWindow.launch_worker",
                1,
                "python",
                (0, 60),
            )
        });
        g.add_callable(CallableNode {
            kind: CallableKind::Method,
            ..mk_callable(
                2,
                "launch_worker",
                "DownloadController.launch_worker",
                2,
                "python",
                (0, 60),
            )
        });
        // The facade's own body delegates to the controller (the
        // intra-file edge cross-file starts from).
        g.add_edge(CallEdge {
            src: CallableId::new(1),
            dst: CallableId::new(2),
            site_line: 3,
            site_byte: 90,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
        });
        let staging = facts_for(
            0,
            "staging.py",
            "python",
            vec![mk_def(
                "start_stage_download",
                "StagingController.start_stage_download",
                DefVariant::InherentMethod,
                (0, 60),
            )],
            vec![RefRecord {
                name: "launch_worker".into(),
                receiver_hint: "host".into(),
                dot_call: true,
                site_line: 2,
                site_byte: 30,
                ..Default::default()
            }],
            vec![],
        );
        let main_f = facts_for(
            1,
            "main_window.py",
            "python",
            vec![mk_def(
                "launch_worker",
                "MainWindow.launch_worker",
                DefVariant::InherentMethod,
                (0, 60),
            )],
            vec![],
            vec![],
        );
        let dl_f = facts_for(
            2,
            "download.py",
            "python",
            vec![mk_def(
                "launch_worker",
                "DownloadController.launch_worker",
                DefVariant::InherentMethod,
                (0, 60),
            )],
            vec![],
            vec![],
        );
        let out = resolve_default(&g, &[staging, main_f, dl_f]);
        assert_eq!(
            out.edges.len(),
            1,
            "the facade survives, its delegatee is dropped: {:?}",
            out.edges
        );
        assert_eq!(out.edges[0].dst, CallableId::new(1));
    }

    /// A wrapper method calling the same-named method on an inner object
    /// (`Worker.stop()` → `thread.stop()`) is delegation: the calling
    /// function is never the facade, so its delegatee keeps the edge.
    /// Reading the caller as the facade dropped 460 correct edges across
    /// 299 call sites of the corpus, every one of them a site left with
    /// no edge at all.
    #[test]
    fn python_wrapper_calling_its_delegatee_keeps_the_edge() {
        let mut g = Graph::new();
        g.add_file(mk_file(1, "worker.py", "python"));
        g.add_file(mk_file(2, "thread.py", "python"));
        g.add_callable(CallableNode {
            kind: CallableKind::Method,
            ..mk_callable(1, "stop", "Worker.stop", 1, "python", (0, 60))
        });
        g.add_callable(CallableNode {
            kind: CallableKind::Method,
            ..mk_callable(2, "stop", "ConsumerThread.stop", 2, "python", (0, 60))
        });
        // A certain edge from the wrapper to the thread's `stop`, from
        // another site of the same body.
        g.add_edge(CallEdge {
            src: CallableId::new(1),
            dst: CallableId::new(2),
            site_line: 4,
            site_byte: 50,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
        });
        let worker = facts_for(
            1,
            "worker.py",
            "python",
            vec![mk_def(
                "stop",
                "Worker.stop",
                DefVariant::InherentMethod,
                (0, 60),
            )],
            vec![RefRecord {
                name: "stop".into(),
                receiver_hint: "thread".into(),
                dot_call: true,
                site_line: 2,
                site_byte: 30,
                ..Default::default()
            }],
            vec![],
        );
        let thread = facts_for(
            2,
            "thread.py",
            "python",
            vec![mk_def(
                "stop",
                "ConsumerThread.stop",
                DefVariant::InherentMethod,
                (0, 60),
            )],
            vec![],
            vec![],
        );
        let out = resolve_default(&g, &[worker, thread]);
        assert!(
            out.edges.iter().any(|e| e.src == CallableId::new(1)
                && e.dst == CallableId::new(2)
                && e.site_byte == 30),
            "the wrapper's call reaches the delegatee: {:?}",
            out.edges
        );
    }

    /// Owners one derives from the other stay a virtual call: the
    /// fan-out is real dispatch, exactly what the set existed to bind.
    #[test]
    fn python_sibling_owner_fan_out_still_binds() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "use.py", "python"));
        g.add_file(mk_file(1, "base.py", "python"));
        g.add_file(mk_file(2, "derived.py", "python"));
        g.add_callable(mk_callable(0, "f", "f", 0, "python", (0, 60)));
        g.add_callable(CallableNode {
            kind: CallableKind::Method,
            ..mk_callable(1, "harvest_crop", "Base.harvest_crop", 1, "python", (0, 60))
        });
        g.add_callable(CallableNode {
            kind: CallableKind::Method,
            ..mk_callable(
                2,
                "harvest_crop",
                "Derived.harvest_crop",
                2,
                "python",
                (0, 60),
            )
        });
        let derived_def = DefRecord {
            base_types: vec!["Base".into()],
            ..mk_def(
                "harvest_crop",
                "Derived.harvest_crop",
                DefVariant::InherentMethod,
                (0, 60),
            )
        };
        let use_f = facts_for(
            0,
            "use.py",
            "python",
            vec![mk_def("f", "f", DefVariant::FreeFunction, (0, 60))],
            vec![RefRecord {
                name: "harvest_crop".into(),
                receiver_hint: "x".into(),
                dot_call: true,
                site_line: 2,
                site_byte: 30,
                ..Default::default()
            }],
            vec![],
        );
        let base_f = facts_for(
            1,
            "base.py",
            "python",
            vec![mk_def(
                "harvest_crop",
                "Base.harvest_crop",
                DefVariant::InherentMethod,
                (0, 60),
            )],
            vec![],
            vec![],
        );
        let derived_f =
            facts_for(2, "derived.py", "python", vec![derived_def], vec![], vec![]);
        // The base link lives on the class record, not the method.
        let mut derived_f = derived_f;
        derived_f.classes.push(cgg_core::ClassDecl {
            class_qn: "Derived".into(),
            base_types: vec!["Base".into()],
            line: 1,
        });
        let out = resolve_default(&g, &[use_f, base_f, derived_f]);
        assert_eq!(
            out.edges.len(),
            2,
            "a base/derive family still binds every body: edges {:?} unresolved {:?}",
            out.edges,
            out.unresolved
        );
    }

    /// Python (fork.5): `real_launch = window._download.launch_worker`
    /// then `real_launch(...)` — the ref is rewritten to the member
    /// call it names, and the dotted receiver types through the field
    /// table (`self._download = DownloadController(...)` declared in
    /// another file). A chain a declaration does not fully type stays
    /// as written.
    #[test]
    fn python_member_alias_rewrites_to_the_typed_member_call() {
        let mut f = facts_for(
            0,
            "test_x.py",
            "python",
            vec![mk_def(
                "test_it",
                "test_x.test_it",
                DefVariant::FreeFunction,
                (0, 200),
            )],
            vec![
                RefRecord {
                    name: "real_launch".into(),
                    receiver_hint: String::new(),
                    site_line: 4,
                    site_byte: 120,
                    ..Default::default()
                },
                RefRecord {
                    name: "probe".into(),
                    receiver_hint: String::new(),
                    site_line: 5,
                    site_byte: 170,
                    ..Default::default()
                },
            ],
            vec![],
        );
        f.local_types.push(cgg_core::LocalType {
            var_name: "window".into(),
            type_name: "MainWindow".into(),
            scope_byte: 60,
            type_module: String::new(),
        });
        f.field_types.push(cgg_core::FieldType {
            owner: "MainWindow".into(),
            field: "_download".into(),
            type_name: "DownloadController".into(),
        });
        f.member_aliases.push(cgg_core::MemberAlias {
            name: "real_launch".into(),
            head: "window._download".into(),
            member: "launch_worker".into(),
            decl_byte: 90,
        });
        f.member_aliases.push(cgg_core::MemberAlias {
            name: "probe".into(),
            head: "window._missing".into(),
            member: "ping".into(),
            decl_byte: 140,
        });
        f.locals.push(cgg_core::LocalBinding {
            name: "real_launch".into(),
            start_byte: 100,
            end_byte: 200,
            decl_byte: 90,
            param: false,
        });
        f.locals.push(cgg_core::LocalBinding {
            name: "probe".into(),
            start_byte: 150,
            end_byte: 200,
            decl_byte: 140,
            param: false,
        });
        let mut fields: HashMap<String, HashMap<String, String>> = HashMap::new();
        fields.insert(
            "MainWindow".to_string(),
            [("_download".to_string(), "DownloadController".to_string())]
                .into_iter()
                .collect(),
        );
        crate::type_hints::settle_python_member_refs(&mut f, &fields);
        let r = &f.references[0];
        assert_eq!(r.name, "launch_worker", "the alias becomes the member call");
        assert_eq!(
            r.receiver_hint, "DownloadController",
            "the chain types through the declared field"
        );
        assert!(r.typed_receiver);
        assert!(r.weak_receiver_type, "an inferred type is never certain");
        // A hop no declaration types leaves the ref as written.
        let r2 = &f.references[1];
        assert_eq!(r2.name, "ping");
        assert_eq!(r2.receiver_hint, "window._missing");
        assert!(!r2.typed_receiver);
    }

    /// The synthetic module-scope definition must never make a file's
    /// top-level functions read as *nested*: `nested_function_ids`
    /// stacks callables by byte containment, and before the module
    /// scope carried `synthetic` onto the graph, a whole-file module
    /// definition made every top-level def in its file "nested" —
    /// invisible to cross-file by-name binding (WS33). Found by the
    /// Python call-graph benchmark: a file with top-level calls stopped
    /// exporting its functions to every other file.
    #[test]
    fn module_scope_does_not_hide_its_files_functions() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "caller.py", "python"));
        g.add_file(mk_file(1, "lib.py", "python"));
        g.add_callable(mk_callable(
            0,
            "caller",
            "caller.caller",
            0,
            "python",
            (0, 20),
        ));
        g.add_callable(mk_callable(
            1,
            "helper",
            "lib.helper",
            1,
            "python",
            (100, 140),
        ));
        // The module scope as the driver mints it: synthetic, whole-file span.
        let mut module_node =
            mk_callable(2, "<module>", "<module>:./lib.py", 1, "python", (0, 200));
        module_node.synthetic = true;
        g.add_callable(module_node);

        let caller_facts = facts_for(
            0,
            "caller.py",
            "python",
            vec![mk_def(
                "caller",
                "caller.caller",
                DefVariant::FreeFunction,
                (0, 20),
            )],
            vec![RefRecord {
                name: "helper".into(),
                receiver_hint: String::new(),
                site_line: 2,
                site_byte: 10,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "from-import".into(),
                path: "lib".into(),
                alias: "helper".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        // lib.py carries the injected module-scope definition.
        let mut module_def = mk_def(
            "<module>",
            "<module>:./lib.py",
            DefVariant::FreeFunction,
            (0, 200),
        );
        module_def.attributes = vec![cgg_core::MODULE_SCOPE_ATTR.into()];
        let mut lib_facts = facts_for(
            1,
            "lib.py",
            "python",
            vec![mk_def(
                "helper",
                "lib.helper",
                DefVariant::FreeFunction,
                (100, 140),
            )],
            vec![],
            vec![],
        );
        lib_facts.module_scope = Some(module_def);

        let out = resolve_default(&g, &[caller_facts, lib_facts]);
        assert_eq!(
            out.edges.len(),
            1,
            "caller's call binds to lib.helper: the module scope must \
             not hide the file's functions"
        );
        assert_eq!(out.edges[0].src, CallableId::new(0));
        assert_eq!(out.edges[0].dst, CallableId::new(1));
    }

    /// A value ref with two same-name candidates in scope must land in
    /// the distinct `ValueRefAmbiguous` reason, not `AmbiguousInFile` —
    /// the latter is what every other consumer (the `ambiguous-in-file`
    /// metrics bucket, the dead-code correlation) reads as an ordinary
    /// ambiguous call. Measured on cgg's own corpus: 940 of 972
    /// `ambiguous-in-file` entries were value refs like this one.
    #[test]
    fn value_ref_with_two_candidates_gets_its_own_reason() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "app.py", "python"));
        g.add_callable(mk_callable(0, "caller", "app.caller", 0, "python", (0, 20)));
        g.add_callable(mk_callable(
            1,
            "handler",
            "app.handler",
            0,
            "python",
            (100, 140),
        ));
        g.add_callable(mk_callable(
            2,
            "handler",
            "app.Other.handler",
            0,
            "python",
            (200, 240),
        ));

        let facts = facts_for(
            0,
            "app.py",
            "python",
            vec![
                mk_def("caller", "app.caller", DefVariant::FreeFunction, (0, 20)),
                mk_def(
                    "handler",
                    "app.handler",
                    DefVariant::FreeFunction,
                    (100, 140),
                ),
                mk_def(
                    "handler",
                    "app.Other.handler",
                    DefVariant::InherentMethod,
                    (200, 240),
                ),
            ],
            vec![RefRecord {
                name: "handler".into(),
                receiver_hint: cgg_core::VALUE_REF_HINT.into(),
                site_line: 5,
                site_byte: 10,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, std::slice::from_ref(&facts));

        assert!(
            out.edges.is_empty(),
            "an ambiguous value ref must not manufacture an edge"
        );
        assert_eq!(out.unresolved.len(), 1);
        let u = &out.unresolved[0];
        assert_eq!(u.name, "handler");
        assert_eq!(
            u.reason,
            UnresolvedReason::ValueRefAmbiguous { candidates: 2 },
            "must NOT be AmbiguousInFile — that reason is read by other \
             consumers as an ordinary ambiguous call site"
        );
    }

    /// A value ref that uniquely names a *closure*, never a free
    /// function or method, must not become a `Via::Reference` edge.
    #[test]
    fn value_ref_to_a_closure_emits_no_edge() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "app.py", "python"));
        g.add_callable(mk_callable(0, "caller", "app.caller", 0, "python", (0, 20)));
        let mut closure =
            mk_callable(1, "on_click", "app.on_click", 0, "python", (100, 140));
        closure.kind = CallableKind::Closure;
        g.add_callable(closure);

        let facts = facts_for(
            0,
            "app.py",
            "python",
            vec![
                mk_def("caller", "app.caller", DefVariant::FreeFunction, (0, 20)),
                mk_def(
                    "on_click",
                    "app.on_click",
                    DefVariant::NamedClosure,
                    (100, 140),
                ),
            ],
            vec![RefRecord {
                name: "on_click".into(),
                receiver_hint: cgg_core::VALUE_REF_HINT.into(),
                site_line: 5,
                site_byte: 10,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, std::slice::from_ref(&facts));

        assert!(
            out.edges.is_empty(),
            "a value ref uniquely naming a closure must not become an edge"
        );
    }

    #[test]
    fn python_from_import_direct_call() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "helpers.py", "python"));
        g.add_file(mk_file(1, "main.py", "python"));
        g.add_callable(mk_callable(
            0,
            "greet",
            "helpers.greet",
            0,
            "python",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "process",
            "main.process",
            1,
            "python",
            (30, 120),
        ));

        let main_facts = facts_for(
            1,
            "main.py",
            "python",
            vec![mk_def(
                "process",
                "main.process",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "greet".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "from-import".into(),
                path: "helpers".into(),
                alias: "greet, compute".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let helpers_facts = facts_for(
            0,
            "helpers.py",
            "python",
            vec![mk_def(
                "greet",
                "helpers.greet",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[helpers_facts, main_facts]);
        assert_eq!(out.edges.len(), 1, "expected one cross-file edge");
        assert_eq!(out.edges[0].src, CallableId::new(1));
        assert_eq!(out.edges[0].dst, CallableId::new(0));
        // An unambiguous `from helpers import greet` binding is not a
        // guess — it scored `medium` until 0.6.6, which let a same-file
        // method with a colliding name outrank it at `high`.
        assert_eq!(out.edges[0].confidence, Confidence::High);
        assert_eq!(out.edges[0].resolver.as_str(), "cross-file:imports");
    }

    #[test]
    fn python_module_alias_attribute_call() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "helpers.py", "python"));
        g.add_file(mk_file(1, "main.py", "python"));
        g.add_callable(mk_callable(
            0,
            "compute",
            "helpers.compute",
            0,
            "python",
            (0, 40),
        ));
        g.add_callable(mk_callable(1, "top", "main.top", 1, "python", (30, 120)));

        let main_facts = facts_for(
            1,
            "main.py",
            "python",
            vec![mk_def(
                "top",
                "main.top",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "compute".into(),
                receiver_hint: "h".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "import".into(),
                path: "helpers".into(),
                alias: "h".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let mut helpers_facts = facts_for(
            0,
            "helpers.py",
            "python",
            vec![mk_def(
                "compute",
                "helpers.compute",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        // What every real Python file records: its importable module name.
        helpers_facts.packages = vec!["helpers".to_string()];

        let out = resolve_default(&g, &[helpers_facts, main_facts]);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    #[test]
    fn rust_use_direct_call() {
        // Callables are qualified with the REAL crate name a Cargo.toml
        // crate produces (`rust.rs`'s `rust_module_path`), never the
        // literal sentinel `crate`. `main.rs`'s `use crate::util::helper;`
        // still carries that literal sentinel, unrewritten, because the
        // Rust plugin emits `ImportRecord.path` verbatim — resolution is
        // this crate's job. Before the `crate::` substitution fix, this
        // failed: `direct_imports` held the literal string
        // `"crate::util::helper"`, which cannot match the callable's real
        // qualified name `"mycrate::util::helper"` in `by_qn`.
        //
        // Three decoy `helper`s elsewhere are load-bearing: with only one
        // candidate named `helper` in the whole graph, step 1d's global
        // by-simple-name fallback (cap ≤3) finds it regardless of whether
        // the import resolved — exactly how the *old* version of this
        // test "passed for the wrong reason" (VERIFIED §1e). Four
        // same-named candidates exceeds that cap, so the edge can only
        // come from `direct_imports` actually resolving.
        let mut g = Graph::new();
        g.add_file(mk_file(0, "lib.rs", "rust"));
        g.add_file(mk_file(1, "main.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "helper",
            "mycrate::util::helper",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "main",
            "mycrate::main",
            1,
            "rust",
            (30, 120),
        ));
        g.add_callable(mk_callable(
            2,
            "helper",
            "othercrate::a::helper",
            0,
            "rust",
            (200, 240),
        ));
        g.add_callable(mk_callable(
            3,
            "helper",
            "othercrate::b::helper",
            0,
            "rust",
            (300, 340),
        ));
        g.add_callable(mk_callable(
            4,
            "helper",
            "othercrate::c::helper",
            0,
            "rust",
            (400, 440),
        ));

        let main_facts = facts_for(
            1,
            "main.rs",
            "rust",
            vec![mk_def(
                "main",
                "mycrate::main",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "helper".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![
                ImportRecord {
                    scope: None,
                    kind: "crate-root".into(),
                    path: "mycrate".into(),
                    alias: "".into(),
                    site_line: 1,
                    site_byte: 0,
                },
                ImportRecord {
                    scope: None,
                    kind: "use".into(),
                    path: "crate::util::helper".into(),
                    alias: "".into(),
                    site_line: 1,
                    site_byte: 0,
                },
            ],
        );
        let lib_facts = facts_for(
            0,
            "lib.rs",
            "rust",
            vec![mk_def(
                "helper",
                "mycrate::util::helper",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![ImportRecord {
                scope: None,
                kind: "crate-root".into(),
                path: "mycrate".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, &[lib_facts, main_facts]);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    /// The `pub use` re-export chain: `mycrate::AuditEvent` (the alias a
    /// `pub use audit::AuditEvent;` in `lib.rs` creates) must resolve to
    /// whatever `mycrate::audit::AuditEvent` resolves to, i.e. the real
    /// definition in `audit.rs`. Before the `crate::` substitution fix
    /// this chain was dead whenever the re-exported item's own path used
    /// a leading `crate::` segment (the common case once a module goes
    /// through more than one level): `reexports` stored the literal
    /// target string, which never matched `by_qn`.
    ///
    /// Same decoy trick as `rust_use_direct_call`: three unrelated
    /// `AuditEvent`s push the global by-simple-name count past step 1d's
    /// cap of 3, so only the reexport chain resolving for real can
    /// produce the edge.
    #[test]
    fn rust_pub_use_reexport_chain_through_crate_prefix() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "audit.rs", "rust"));
        g.add_file(mk_file(1, "lib.rs", "rust"));
        g.add_file(mk_file(2, "main.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "AuditEvent",
            "mycrate::audit::AuditEvent",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            2,
            "main",
            "mycrate::main",
            2,
            "rust",
            (30, 120),
        ));
        g.add_callable(mk_callable(
            3,
            "AuditEvent",
            "othercrate::a::AuditEvent",
            0,
            "rust",
            (200, 240),
        ));
        g.add_callable(mk_callable(
            4,
            "AuditEvent",
            "othercrate::b::AuditEvent",
            0,
            "rust",
            (300, 340),
        ));
        g.add_callable(mk_callable(
            5,
            "AuditEvent",
            "othercrate::c::AuditEvent",
            0,
            "rust",
            (400, 440),
        ));

        let audit_facts = facts_for(
            0,
            "audit.rs",
            "rust",
            vec![mk_def(
                "AuditEvent",
                "mycrate::audit::AuditEvent",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![ImportRecord {
                scope: None,
                kind: "crate-root".into(),
                path: "mycrate".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let lib_facts = facts_for(
            1,
            "lib.rs",
            "rust",
            vec![],
            vec![],
            vec![
                ImportRecord {
                    scope: None,
                    kind: "crate-root".into(),
                    path: "mycrate".into(),
                    alias: "".into(),
                    site_line: 1,
                    site_byte: 0,
                },
                ImportRecord {
                    scope: None,
                    kind: "pub-use".into(),
                    path: "crate::audit::AuditEvent".into(),
                    alias: "".into(),
                    site_line: 1,
                    site_byte: 0,
                },
            ],
        );
        let main_facts = facts_for(
            2,
            "main.rs",
            "rust",
            vec![mk_def(
                "main",
                "mycrate::main",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "AuditEvent".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![
                ImportRecord {
                    scope: None,
                    kind: "crate-root".into(),
                    path: "mycrate".into(),
                    alias: "".into(),
                    site_line: 1,
                    site_byte: 0,
                },
                ImportRecord {
                    scope: None,
                    kind: "use".into(),
                    path: "crate::AuditEvent".into(),
                    alias: "".into(),
                    site_line: 1,
                    site_byte: 0,
                },
            ],
        );

        let out = resolve_default(&g, &[audit_facts, lib_facts, main_facts]);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    /// A call site already bound by the intra-file pass must not also be
    /// re-resolved cross-file. `main.py` defines its own `mk` (same file
    /// as the caller) AND imports a same-named `mk` from `b.py`; the
    /// intra-file pass would have already bound the site to the local
    /// `mk`, recorded here directly in `graph.edges` the way the driver
    /// merges intra-file output before calling `cross_file::resolve`.
    /// Cross-file resolution must see that the site is already bound and
    /// skip it — not add a second edge to `b.mk` at the same site.
    #[test]
    fn site_already_bound_intra_file_is_not_resolved_cross_file() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "b.py", "python"));
        g.add_file(mk_file(1, "main.py", "python"));
        g.add_callable(mk_callable(0, "mk", "b.mk", 0, "python", (0, 40)));
        g.add_callable(mk_callable(1, "mk", "main.mk", 1, "python", (130, 170)));
        g.add_callable(mk_callable(2, "top", "main.top", 1, "python", (30, 120)));

        // The intra-file pass already bound the call site at byte 60
        // (inside `top`) to the local `mk` (callable 1) — this is what
        // `graph.edges` holds by the time `cross_file::resolve` runs.
        g.edges.push(CallEdge {
            src: CallableId::new(2),
            dst: CallableId::new(1),
            site_line: 5,
            site_byte: 60,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
        });

        let main_facts = facts_for(
            1,
            "main.py",
            "python",
            vec![
                mk_def("top", "main.top", DefVariant::FreeFunction, (30, 120)),
                mk_def("mk", "main.mk", DefVariant::FreeFunction, (130, 170)),
            ],
            vec![RefRecord {
                name: "mk".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "from-import".into(),
                path: "b".into(),
                alias: "mk".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let b_facts = facts_for(
            0,
            "b.py",
            "python",
            vec![mk_def("mk", "b.mk", DefVariant::FreeFunction, (0, 40))],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[b_facts, main_facts]);

        assert!(
            out.edges.is_empty(),
            "the site is already bound intra-file (to `main.mk`); cross-file \
             resolution must not add a second edge to `b.mk` at the same site, \
             got: {:?}",
            out.edges
        );
    }

    /// c4: a bare cross-file call that falls to the step-1d global
    /// by-simple-name fallback must not fan out into a private helper
    /// of an unrelated `::tests::` module, must not fan out into a
    /// private item whose module is not an ancestor of the caller's,
    /// and must still reach a private item that IS an ancestor module
    /// and any `pub` candidate. Mirrors VERIFIED.md §3.4's worked
    /// example: caller `x::a::f`, candidates private `x::b::tests::h`
    /// (dropped), private `x::h` (kept — ancestor), `pub x::c::h`
    /// (kept).
    #[test]
    fn rust_private_candidates_filtered_by_visibility_and_tests_module() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "b/tests_helpers.rs", "rust"));
        g.add_file(mk_file(1, "other.rs", "rust"));
        g.add_file(mk_file(2, "c.rs", "rust"));
        g.add_file(mk_file(3, "a.rs", "rust"));

        // Private helper living under an unrelated `::tests::` module —
        // unreachable from ordinary code in x::a.
        let mut tests_h = mk_callable(10, "h", "x::b::tests::h", 0, "rust", (0, 10));
        tests_h.visibility = String::new();
        tests_h.vis = cgg_core::Vis::Private;
        g.add_callable(tests_h);

        // Private item directly in `x`, an ancestor of the caller's own
        // module `x::a` — Rust visibility reaches into descendant
        // modules, so this one IS reachable.
        let mut ancestor_h = mk_callable(11, "h", "x::h", 1, "rust", (0, 10));
        ancestor_h.visibility = String::new();
        ancestor_h.vis = cgg_core::Vis::Private;
        g.add_callable(ancestor_h);

        // Public item in an unrelated module — always reachable.
        let mut pub_h = mk_callable(12, "h", "x::c::h", 2, "rust", (0, 10));
        pub_h.visibility = "pub".into();
        g.add_callable(pub_h);

        g.add_callable(mk_callable(1, "f", "x::a::f", 3, "rust", (30, 120)));

        let caller_facts = facts_for(
            3,
            "a.rs",
            "rust",
            vec![mk_def("f", "x::a::f", DefVariant::FreeFunction, (30, 120))],
            vec![RefRecord {
                name: "h".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            // A glob of a module the tree does not show whole: it may
            // re-export any `pub` item, `x::c::h` included.
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "x::prelude::*".into(),
                alias: "*".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, std::slice::from_ref(&caller_facts));

        let dsts: std::collections::HashSet<CallableId> =
            out.edges.iter().map(|e| e.dst).collect();
        assert!(
            !dsts.contains(&CallableId::new(10)),
            "a private helper under an unrelated ::tests:: module must \
             not be a cross-file candidate: {dsts:?}"
        );
        assert!(
            dsts.contains(&CallableId::new(11)),
            "a private item in an ancestor module of the caller must \
             still resolve: {dsts:?}"
        );
        assert!(
            dsts.contains(&CallableId::new(12)),
            "a pub item must still resolve: {dsts:?}"
        );
        assert_eq!(
            dsts.len(),
            2,
            "exactly the two reachable candidates: {dsts:?}"
        );
    }

    /// c4 (amendment): the visibility filter must only ever SHRINK a
    /// candidate set base was going to emit — never turn an over-cap
    /// set (which base suppresses outright) into an under-cap set by
    /// dropping unreachable candidates first. Seven raw candidates for
    /// `obj.h()`, six of them private helpers under another file's
    /// `::tests::` module (so the c4 filter alone would leave only
    /// one survivor, well under the cap of 5) — but the cap decision
    /// must see all seven, exactly as it would with the filter absent,
    /// and suppress the site entirely.
    #[test]
    fn fanout_cap_is_decided_before_the_visibility_filter_not_after() {
        let mut g = Graph::new();
        for i in 0..6u32 {
            g.add_file(mk_file(i, &format!("t{i}/tests_helpers.rs"), "rust"));
            let mut c = mk_callable(
                20 + i,
                "h",
                &format!("x::t{i}::tests::h"),
                i,
                "rust",
                (0, 10),
            );
            c.visibility = String::new();
            c.vis = cgg_core::Vis::Private;
            g.add_callable(c);
        }
        g.add_file(mk_file(6, "c.rs", "rust"));
        let mut survivor = mk_callable(26, "h", "x::c::h", 6, "rust", (0, 10));
        survivor.visibility = "pub".into();
        g.add_callable(survivor);

        g.add_file(mk_file(99, "a.rs", "rust"));
        g.add_callable(mk_callable(1, "f", "x::a::f", 99, "rust", (30, 120)));

        let caller_facts = facts_for(
            99,
            "a.rs",
            "rust",
            vec![mk_def("f", "x::a::f", DefVariant::FreeFunction, (30, 120))],
            vec![RefRecord {
                name: "h".into(),
                receiver_hint: "obj".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, std::slice::from_ref(&caller_facts));

        assert!(
            out.edges.is_empty(),
            "an over-cap site must stay suppressed even though the \
             visibility filter alone would leave only one candidate: \
             {:?}",
            out.edges
        );
        assert_eq!(out.unresolved.len(), 1);
        assert_eq!(
            out.unresolved[0].reason,
            UnresolvedReason::FanoutCapExceeded { candidates: 7 },
            "the cap must be judged on the pre-filter count of 7, not \
             the post-filter count of 1"
        );
    }

    // c1: path-headed receivers (VERIFIED §1f, §3.1). `super::util::helper()`
    // called from `crate_x::a::b::f` must resolve to `crate_x::a::util::helper`
    // — `super` rewritten to the caller's module one level up (`crate_x::a`),
    // not left embedded literally in a candidate qualified name that can
    // never match `by_qn`.
    //
    // A second, unrelated `helper` (`crate_x::other::decoy::helper`) is
    // deliberately included: without it, step 5's by-simple fan-out finds
    // the right target anyway because "helper" happens to be a unique
    // simple name in a 2-function fixture ("115 got exactly one edge
    // (unique simple name, luck)" — VERIFIED §1f). With a second `helper`
    // in the graph, the unfixed code's fan-out is ambiguous (width 2) and
    // emits both; the fix's exact `by_qn` lookup after rewriting `super`
    // is unaffected by the decoy and still emits exactly one edge.
    #[test]
    fn kotlin_extension_signatures_are_recognised() {
        assert!(is_kotlin_extension("fun String.shout(): String", "shout"));
        assert!(is_kotlin_extension(
            "@Suppress(\"x\") private fun <T> List<T>.firstUpper(n: Int)",
            "firstUpper"
        ));
        assert!(is_kotlin_extension("suspend fun CoroutineScope.go()", "go"));
        assert!(is_kotlin_extension("fun Foo?.orEmpty()", "orEmpty"));
        // Near misses: a plain function, a member, a parameter of a
        // function type with a receiver.
        assert!(!is_kotlin_extension(
            "fun shout(s: String): String",
            "shout"
        ));
        assert!(!is_kotlin_extension("override fun toString()", "toString"));
        assert!(!is_kotlin_extension(
            "fun run(block: Foo.() -> Unit)",
            "run"
        ));
        assert!(!is_kotlin_extension("", "x"));
    }

    /// WS17: an inherited member is certain only when exactly one
    /// ancestor declares it; two declaring ancestors (Dart mixins, Python
    /// multiple bases) leave the linearization to guess.
    #[test]
    fn one_declaring_ancestor_counts_every_base() {
        let mut by_owner_method: HashMap<(String, String, String), Vec<CallableId>> =
            HashMap::new();
        let mut bases_by_owner: HashMap<(String, String), Vec<String>> = HashMap::new();
        let k = |o: &str| ("dart".to_string(), o.to_string(), "init".to_string());
        by_owner_method.insert(k("Base"), vec![CallableId::new(1)]);
        by_owner_method.insert(k("MixinA"), vec![CallableId::new(2)]);
        bases_by_owner.insert(("dart".into(), "One".into()), vec!["Base".into()]);
        bases_by_owner.insert(
            ("dart".into(), "Two".into()),
            vec!["Base".into(), "MixinA".into()],
        );
        bases_by_owner.insert(("dart".into(), "Deep".into()), vec!["One".into()]);
        assert!(one_declaring_ancestor(
            "dart",
            "One",
            "init",
            &by_owner_method,
            &bases_by_owner
        ));
        assert!(one_declaring_ancestor(
            "dart",
            "Deep",
            "init",
            &by_owner_method,
            &bases_by_owner
        ));
        assert!(!one_declaring_ancestor(
            "dart",
            "Two",
            "init",
            &by_owner_method,
            &bases_by_owner
        ));
        assert!(!one_declaring_ancestor(
            "dart",
            "One",
            "other",
            &by_owner_method,
            &bases_by_owner
        ));
    }

    /// WS17: a bare owner name is certain only when one declaration site
    /// owns it — one owner path for languages whose qualified names carry
    /// the module, one file for those whose names do not.
    #[test]
    fn unique_owner_names_by_language_site() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "a/x.dart", "dart"));
        g.add_file(mk_file(1, "b/y.dart", "dart"));
        g.add_file(mk_file(2, "a/X.java", "java"));
        g.add_file(mk_file(3, "b/X.java", "java"));
        g.add_callable(mk_callable(0, "m", "Foo::m", 0, "dart", (0, 10)));
        g.add_callable(mk_callable(1, "n", "Foo::n", 1, "dart", (0, 10)));
        g.add_callable(mk_callable(2, "m", "Bar::m", 0, "dart", (20, 30)));
        g.add_callable(mk_callable(3, "m", "a.Svc.m", 2, "java", (0, 10)));
        g.add_callable(mk_callable(4, "n", "a.Svc.n", 2, "java", (20, 30)));
        g.add_callable(mk_callable(5, "m", "a.Dup.m", 2, "java", (40, 50)));
        g.add_callable(mk_callable(6, "m", "b.Dup.m", 3, "java", (0, 10)));
        let u = unique_owner_names(&g);
        let has = |l: &str, o: &str| u.contains(&(l.to_string(), o.to_string()));
        assert!(!has("dart", "Foo"), "declared in two files");
        assert!(has("dart", "Bar"));
        assert!(has("java", "Svc"));
        assert!(!has("java", "Dup"), "two packages declare a Dup");
    }

    #[test]
    fn rust_super_receiver_rewritten_via_caller_module() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "a/util.rs", "rust"));
        g.add_file(mk_file(1, "a/b.rs", "rust"));
        g.add_file(mk_file(2, "other/decoy.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "helper",
            "crate_x::a::util::helper",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "f",
            "crate_x::a::b::f",
            1,
            "rust",
            (30, 120),
        ));
        g.add_callable(mk_callable(
            2,
            "helper",
            "crate_x::other::decoy::helper",
            2,
            "rust",
            (0, 40),
        ));

        let util_facts = facts_for(
            0,
            "a/util.rs",
            "rust",
            vec![mk_def(
                "helper",
                "crate_x::a::util::helper",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let b_facts = facts_for(
            1,
            "a/b.rs",
            "rust",
            vec![mk_def(
                "f",
                "crate_x::a::b::f",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "helper".into(),
                receiver_hint: "super::util".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let decoy_facts = facts_for(
            2,
            "other/decoy.rs",
            "rust",
            vec![mk_def(
                "helper",
                "crate_x::other::decoy::helper",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[util_facts, b_facts, decoy_facts]);
        assert_eq!(
            out.edges.len(),
            1,
            "super::util::helper() from crate_x::a::b::f must resolve to \
             exactly one edge (crate_x::a::util::helper), not fan out to \
             every same-named helper() in the workspace. Got: {:?}",
            out.edges
        );
        assert_eq!(out.edges[0].dst, CallableId::new(0));
        // `super::` anchors the path and exactly one callable carries the
        // qualified name it rewrites to: a structurally certain binding,
        // `high` (WS17).
        assert_eq!(out.edges[0].confidence, Confidence::High);
    }

    // c1 (c): an unresolved path-headed receiver whose head names no
    // crate or module cgg ever indexed (`other_crate`, standing in for
    // `serde_json`/`toml`/`cc` in the real corpus) must not fall into
    // step 5's by-simple fan-out and claim the one local `Foo::from_str`
    // as its target — that is precisely how `serde_json::from_str` became
    // a false edge into `RollupLevel::from_str` (VERIFIED §1f).
    #[test]
    fn rust_external_crate_head_produces_no_edge() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "foo.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "from_str",
            "crate_x::Foo::from_str",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "run",
            "crate_x::caller::run",
            1,
            "rust",
            (30, 120),
        ));

        let foo_facts = facts_for(
            0,
            "foo.rs",
            "rust",
            vec![mk_def(
                "from_str",
                "crate_x::Foo::from_str",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let caller_facts = facts_for(
            1,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "crate_x::caller::run",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "from_str".into(),
                receiver_hint: "other_crate::sub".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[foo_facts, caller_facts]);
        assert!(
            out.edges.is_empty(),
            "other_crate::sub::from_str(..) must not resolve to the local \
             Foo::from_str just because it is the only from_str in the \
             workspace — other_crate is not a crate cgg ever indexed, so \
             this can only be an external call. Got edges: {:?}",
            out.edges
        );
    }

    // A one-segment path receiver (`serde_json::from_str(..)`, receiver
    // `serde_json`) has no `::` of its own, so step 4c never saw it and
    // step 5 treated the crate name as a variable: every external
    // `serde_json::from_str` fanned out to the workspace's `FromStr`
    // impls (450 false edges on one 23-crate workspace).
    #[test]
    fn rust_one_segment_external_path_receiver_produces_no_edge() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "foo.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "from_str",
            "crate_x::Foo::from_str",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "run",
            "crate_x::caller::run",
            1,
            "rust",
            (30, 120),
        ));
        let foo_facts = facts_for(
            0,
            "foo.rs",
            "rust",
            vec![mk_def(
                "from_str",
                "crate_x::Foo::from_str",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let mk_ref = |path_receiver| RefRecord {
            name: "from_str".into(),
            receiver_hint: "serde_json".into(),
            path_receiver,
            site_line: 5,
            site_byte: 60,
            ..Default::default()
        };
        let caller = |r| {
            facts_for(
                1,
                "caller.rs",
                "rust",
                vec![mk_def(
                    "run",
                    "crate_x::caller::run",
                    DefVariant::FreeFunction,
                    (30, 120),
                )],
                vec![r],
                vec![],
            )
        };
        let out = resolve_default(&g, &[foo_facts.clone(), caller(mk_ref(true))]);
        assert!(
            out.edges.is_empty(),
            "serde_json::from_str bound locally: {:?}",
            out.edges
        );
        // The same text as a VALUE receiver (`serde_json.from_str()`, a
        // variable) is still duck-typed exactly as before.
        let out = resolve_default(&g, &[foo_facts, caller(mk_ref(false))]);
        assert_eq!(
            out.edges.len(),
            1,
            "value receivers keep step 5: {:?}",
            out.edges
        );
    }

    // F11: `mod admin_jobs;` + `admin_jobs::CascadeRunner::spawn()` with no
    // `use` names a child module of the caller's crate. Step 4c judged the
    // head external (it is not a crate root) and returned before the
    // owner index — which holds the right callee — was consulted.
    #[test]
    fn rust_in_workspace_module_head_is_not_external() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "admin_jobs.rs", "rust"));
        g.add_file(mk_file(1, "main.rs", "rust"));
        let qn = "srv::admin_jobs::<CascadeRunner as Job>::spawn";
        g.add_callable(mk_callable(0, "spawn", qn, 0, "rust", (0, 40)));
        g.add_callable(mk_callable(1, "main", "srv::main", 1, "rust", (30, 120)));
        let jobs = facts_for(
            0,
            "admin_jobs.rs",
            "rust",
            vec![mk_def("spawn", qn, DefVariant::TraitMethod, (0, 40))],
            vec![],
            vec![],
        );
        let main = facts_for(
            1,
            "main.rs",
            "rust",
            vec![mk_def(
                "main",
                "srv::main",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "spawn".into(),
                receiver_hint: "admin_jobs::CascadeRunner".into(),
                path_receiver: true,
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let out = resolve_default(&g, &[jobs, main]);
        assert_eq!(out.edges.len(), 1, "{:?}", out.edges);
    }

    // A value typed as an instantiated container (`user: Option<&User>`)
    // reaches a local extension trait implemented FOR that container,
    // keyed under the impl's base owner. A path call never does.
    #[test]
    fn rust_value_typed_as_container_reaches_its_extension_trait_impl() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "user.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        let qn = "k::user::<Option<&User> as UserHelper>::person_id";
        g.add_callable(mk_callable(0, "person_id", qn, 0, "rust", (0, 40)));
        g.add_callable(mk_callable(
            1,
            "run",
            "k::caller::run",
            1,
            "rust",
            (30, 120),
        ));
        let defs = facts_for(
            0,
            "user.rs",
            "rust",
            vec![mk_def("person_id", qn, DefVariant::TraitMethod, (0, 40))],
            vec![],
            vec![],
        );
        let caller = |path_receiver| {
            facts_for(
                1,
                "caller.rs",
                "rust",
                vec![mk_def(
                    "run",
                    "k::caller::run",
                    DefVariant::FreeFunction,
                    (30, 120),
                )],
                vec![RefRecord {
                    name: "person_id".into(),
                    receiver_hint: "Option".into(),
                    path_receiver,
                    site_line: 5,
                    site_byte: 60,
                    ..Default::default()
                }],
                vec![],
            )
        };
        let out = resolve_default(&g, &[defs.clone(), caller(false)]);
        assert_eq!(out.edges.len(), 1, "{:?}", out.edges);
        let out = resolve_default(&g, &[defs, caller(true)]);
        assert!(
            out.edges.is_empty(),
            "Option::person_id(..) path: {:?}",
            out.edges
        );
    }

    // F6: six `VectorIndex` impls of `score_set` exceed the cap of 5, but
    // they are one trait's implementations — the site is a dispatch
    // through that trait and binds to its declaration rather than being
    // dropped. One inherent method in the set, or a call-chain receiver,
    // keeps the cap.
    #[test]
    fn over_cap_homogeneous_trait_set_binds_to_the_declaration() {
        let build = |extra_inherent: bool, hint: &str| {
            let mut g = Graph::new();
            g.add_file(mk_file(0, "idx.rs", "rust"));
            g.add_file(mk_file(1, "caller.rs", "rust"));
            let mut defs = vec![];
            let mut add = |id: u32, qn: String, variant, target: Option<&str>| {
                let mut c =
                    mk_callable(id, "score_set", &qn, 0, "rust", (id * 50, id * 50 + 40));
                c.trait_impl_target = target.map(str::to_string);
                g.add_callable(c);
                defs.push(mk_def("score_set", &qn, variant, (id * 50, id * 50 + 40)));
            };
            add(
                0,
                "k::VectorIndex::score_set".into(),
                DefVariant::TraitMethod,
                None,
            );
            for i in 1..=6 {
                add(
                    i,
                    format!("k::<B{i} as VectorIndex>::score_set"),
                    DefVariant::TraitMethod,
                    Some("VectorIndex"),
                );
            }
            if extra_inherent {
                add(
                    7,
                    "k::Cache::score_set".into(),
                    DefVariant::InherentMethod,
                    None,
                );
            }
            g.add_callable(mk_callable(
                20,
                "run",
                "k::caller::run",
                1,
                "rust",
                (30, 120),
            ));
            let idx = facts_for(0, "idx.rs", "rust", defs, vec![], vec![]);
            let caller = facts_for(
                1,
                "caller.rs",
                "rust",
                vec![mk_def(
                    "run",
                    "k::caller::run",
                    DefVariant::FreeFunction,
                    (30, 120),
                )],
                vec![RefRecord {
                    name: "score_set".into(),
                    receiver_hint: hint.into(),
                    site_line: 5,
                    site_byte: 60,
                    ..Default::default()
                }],
                vec![],
            );
            (g, vec![idx, caller])
        };
        let (g, f) = build(false, "s.vec_index");
        let out = resolve_default(&g, &f);
        assert_eq!(out.edges.len(), 1, "{:?}", out.edges);
        assert_eq!(out.edges[0].dst, CallableId::new(0));
        let (g, f) = build(true, "s.vec_index");
        assert!(resolve_default(&g, &f).edges.is_empty());
        let (g, f) = build(false, "s.index()");
        assert!(resolve_default(&g, &f).edges.is_empty());
    }

    // F7: `--guess-unique-names` binds an unplaced site to the one callable
    // carrying its name, at `low`, under a distinct resolver tag — and only
    // when asked. A stdlib name, a typed receiver and an external path
    // never guess.
    #[test]
    fn unique_name_guess_is_opt_in_low_and_guarded() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "req.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        for (id, name, qn) in [
            (0, "with_purpose", "k::req::CompletionRequest::with_purpose"),
            (1, "iter", "k::req::Bag::iter"),
        ] {
            let mut c = mk_callable(id, name, qn, 0, "rust", (id * 50, id * 50 + 40));
            c.visibility = "pub".into();
            g.add_callable(c);
        }
        g.add_callable(mk_callable(
            5,
            "run",
            "k::caller::run",
            1,
            "rust",
            (30, 400),
        ));
        let defs = facts_for(
            0,
            "req.rs",
            "rust",
            vec![
                mk_def(
                    "with_purpose",
                    "k::req::CompletionRequest::with_purpose",
                    DefVariant::InherentMethod,
                    (0, 40),
                ),
                mk_def(
                    "iter",
                    "k::req::Bag::iter",
                    DefVariant::InherentMethod,
                    (50, 90),
                ),
            ],
            vec![],
            vec![],
        );
        let r = |name: &str, hint: &str, path_receiver, byte| RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            path_receiver,
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let caller = facts_for(
            1,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "k::caller::run",
                DefVariant::FreeFunction,
                (30, 400),
            )],
            vec![
                r("with_purpose", "{ build() }", false, 60),
                r("iter", "bag", false, 70),
                r("with_purpose", "Other", false, 80),
                r("with_purpose", "ext_crate", true, 90),
            ],
            vec![],
        );
        let facts = [defs, caller];
        assert!(
            resolve(
                &g,
                &facts,
                DEFAULT_FANOUT_CAP,
                false,
                false,
                &Default::default()
            )
            .edges
            .is_empty()
        );
        let out = resolve(
            &g,
            &facts,
            DEFAULT_FANOUT_CAP,
            false,
            true,
            &Default::default(),
        );
        assert_eq!(out.edges.len(), 1, "{:?}", out.edges);
        assert_eq!(out.edges[0].site_byte, 60);
        assert_eq!(out.edges[0].confidence, Confidence::Low);
        assert_eq!(out.edges[0].resolver.as_str(), "cross-file:name-unique");
    }

    // An external wrapper with one argument (`State<AppState>`) derefs to
    // it: a method the wrapper lacks is looked up on the argument. A
    // `Sender<Msg>` does not, and a renamed crate / glob-imported module
    // head is in-workspace.
    #[test]
    fn rust_deref_wrapper_and_glob_and_renamed_heads() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "state.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        let defs = [
            (0, "pool", "k::state::AppState::pool"),
            (1, "send", "k::state::Msg::send"),
            (2, "run", "k::jobs::Runner::run"),
            (3, "go", "k::util::go"),
        ];
        let mut def_records = vec![];
        for (id, name, qn) in defs {
            g.add_callable(mk_callable(
                id,
                name,
                qn,
                0,
                "rust",
                (id * 50, id * 50 + 40),
            ));
            def_records.push(mk_def(
                name,
                qn,
                DefVariant::InherentMethod,
                (id * 50, id * 50 + 40),
            ));
        }
        g.add_callable(mk_callable(9, "main", "app::main", 1, "rust", (30, 400)));
        let r = |name: &str, hint: &str, path_receiver, byte| RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            path_receiver,
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let imp = |path: &str, alias: &str| ImportRecord {
            scope: None,
            kind: "use".into(),
            path: path.into(),
            alias: alias.into(),
            site_line: 1,
            site_byte: 0,
        };
        let caller = facts_for(
            1,
            "caller.rs",
            "rust",
            vec![mk_def(
                "main",
                "app::main",
                DefVariant::FreeFunction,
                (30, 400),
            )],
            vec![
                r("pool", "State<AppState>", false, 60),
                r("send", "Sender<Msg>", false, 70),
                r("run", "jobs::Runner", true, 80),
                r("go", "u", true, 90),
            ],
            vec![imp("k::*", "*"), imp("k", "u")],
        );
        let facts = [
            facts_for(0, "state.rs", "rust", def_records, vec![], vec![]),
            caller,
        ];
        let out = resolve_default(&g, &facts);
        let mut hit: Vec<u32> = out.edges.iter().map(|e| e.site_byte).collect();
        hit.sort();
        assert_eq!(hit, [60, 80, 90], "{:?}", out.edges);
    }

    /// WS13: a type name the file `use`s from a crate outside the
    /// workspace is not a same-named workspace type. Its wrapper form
    /// still reaches the type argument; a file importing the workspace
    /// type keeps binding to it.
    #[test]
    fn rust_externally_imported_type_is_not_a_workspace_type() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "lib.rs", "rust"));
        g.add_file(mk_file(1, "ext_user.rs", "rust"));
        g.add_file(mk_file(2, "ws_user.rs", "rust"));
        let defs = [
            (0, "pool", "other::Data::pool"),
            (1, "pool", "app::Ctx::pool"),
            (2, "size", "other::Data::size"),
            (3, "emit", "app::reporter::Sink::emit"),
        ];
        let mut def_records = vec![];
        for (id, name, qn) in defs {
            g.add_callable(mk_callable(
                id,
                name,
                qn,
                0,
                "rust",
                (id * 50, id * 50 + 40),
            ));
            def_records.push(mk_def(
                name,
                qn,
                DefVariant::InherentMethod,
                (id * 50, id * 50 + 40),
            ));
        }
        g.add_callable(mk_callable(8, "h", "app::h", 1, "rust", (0, 400)));
        g.add_callable(mk_callable(9, "w", "app::w", 2, "rust", (0, 400)));
        let r = |name: &str, hint: &str, byte| RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let imp = |path: &str| ImportRecord {
            scope: None,
            kind: "use".into(),
            path: path.into(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
        };
        let ext_user = facts_for(
            1,
            "ext_user.rs",
            "rust",
            vec![mk_def("h", "app::h", DefVariant::FreeFunction, (0, 400))],
            vec![
                r("pool", "Data<Ctx>", 60),
                r("size", "Data", 70),
                r("emit", "Sink", 90),
            ],
            // `reporter` is a child module of the caller's crate.
            vec![imp("extweb::web::Data"), imp("reporter::Sink")],
        );
        let ws_user = facts_for(
            2,
            "ws_user.rs",
            "rust",
            vec![mk_def("w", "app::w", DefVariant::FreeFunction, (0, 400))],
            vec![r("size", "Data", 80)],
            vec![imp("other::Data")],
        );
        let facts = [
            facts_for(0, "lib.rs", "rust", def_records, vec![], vec![]),
            ext_user,
            ws_user,
        ];
        let out = resolve_default(&g, &facts);
        let mut hit: Vec<(u32, u32)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32()))
            .collect();
        hit.sort();
        // `Data<Ctx>.pool()` reaches `Ctx::pool`; the foreign `Data`'s
        // own `size` binds nothing; the workspace import still binds.
        assert_eq!(hit, [(60, 1), (80, 2), (90, 3)], "{:?}", out.edges);
    }

    /// WS13: a type implementing one generic trait many times is called
    /// through the impl its argument selects. A literal argument picks it;
    /// otherwise more impls than the cap are refused (a std trait) or
    /// bound to the declaration (a workspace trait); within the cap the
    /// set stands.
    #[test]
    fn rust_trait_overloads_respect_the_cap_and_the_argument_type() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "lib.rs", "rust"));
        g.add_file(mk_file(1, "user.rs", "rust"));
        let mut def_records = vec![];
        let mut id = 0u32;
        let mut add = |g: &mut Graph, name: &str, qn: &str, v: DefVariant| {
            g.add_callable(mk_callable(
                id,
                name,
                qn,
                0,
                "rust",
                (id * 50, id * 50 + 40),
            ));
            def_records.push(mk_def(name, qn, v, (id * 50, id * 50 + 40)));
            id += 1;
            id - 1
        };
        let mut from_ids = vec![];
        for arg in [
            "u8",
            "u16",
            "u32",
            "u64",
            "&'static str",
            "String",
            "Vec<u8>",
        ] {
            from_ids.push(add(
                &mut g,
                "from",
                &format!("k::<Bytes as From<{arg}>>::from"),
                DefVariant::TraitMethod,
            ));
        }
        for arg in ["u8", "u16", "u32"] {
            add(
                &mut g,
                "from",
                &format!("k::<Small as From<{arg}>>::from"),
                DefVariant::TraitMethod,
            );
        }
        let decl = add(
            &mut g,
            "conv",
            "k::Conv::conv",
            DefVariant::TraitDefaultMethod,
        );
        for arg in ["A", "B", "C", "D", "E", "F"] {
            add(
                &mut g,
                "conv",
                &format!("k::<W as Conv<{arg}>>::conv"),
                DefVariant::TraitMethod,
            );
        }
        g.add_callable(mk_callable(99, "main", "app::main", 1, "rust", (0, 900)));
        let r = |name: &str, hint: &str, arg: Option<&str>, byte| RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            path_receiver: true,
            site_line: 5,
            site_byte: byte,
            arg_type: arg.map(str::to_string),
            ..Default::default()
        };
        let user = facts_for(
            1,
            "user.rs",
            "rust",
            vec![mk_def(
                "main",
                "app::main",
                DefVariant::FreeFunction,
                (0, 900),
            )],
            vec![
                r("from", "Bytes", Some("&str"), 100),
                r("from", "Bytes", None, 200),
                r("from", "Small", None, 300),
                r("conv", "W", None, 400),
                r("from", "Bytes", Some("bool"), 500),
            ],
            vec![],
        );
        let facts = [
            facts_for(0, "lib.rs", "rust", def_records, vec![], vec![]),
            user,
        ];
        let out = resolve_default(&g, &facts);
        let at = |b: u32| -> Vec<u32> {
            let mut v: Vec<u32> = out
                .edges
                .iter()
                .filter(|e| e.site_byte == b)
                .map(|e| e.dst.as_u32())
                .collect();
            v.sort();
            v
        };
        assert_eq!(at(100), vec![from_ids[4]]);
        assert!(at(200).is_empty());
        assert_eq!(at(300).len(), 3);
        assert_eq!(at(400), vec![decl]);
        assert!(at(500).is_empty());
    }

    // A crate made only of re-exports contributes no qualified name, but
    // its crate-root record still makes it a workspace crate; and a file
    // outside any Cargo crate (`crate::…`) is never judged by one-segment
    // path heads.
    #[test]
    fn rust_reexport_only_crate_and_manifestless_files_are_not_external() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "extra.rs", "rust"));
        g.add_file(mk_file(1, "main.rs", "rust"));
        g.add_file(mk_file(2, "salvo_lib.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "max_size",
            "salvo_extra::size_limiter::max_size",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(1, "main", "app::main", 1, "rust", (30, 400)));
        let crate_root = |c: &str| ImportRecord {
            scope: None,
            kind: "crate-root".into(),
            path: c.into(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
        };
        let mut reexport = crate_root("salvo_extra::size_limiter");
        reexport.kind = "pub-use".into();
        let r = RefRecord {
            name: "max_size".into(),
            receiver_hint: "size_limiter".into(),
            path_receiver: true,
            site_line: 5,
            site_byte: 60,
            ..Default::default()
        };
        let mut imp = crate_root("salvo::size_limiter");
        imp.kind = "use".into();
        let facts = [
            facts_for(
                0,
                "extra.rs",
                "rust",
                vec![mk_def(
                    "max_size",
                    "salvo_extra::size_limiter::max_size",
                    DefVariant::FreeFunction,
                    (0, 40),
                )],
                vec![],
                vec![crate_root("salvo_extra")],
            ),
            facts_for(
                1,
                "main.rs",
                "rust",
                vec![mk_def(
                    "main",
                    "app::main",
                    DefVariant::FreeFunction,
                    (30, 400),
                )],
                vec![r],
                vec![crate_root("app"), imp],
            ),
            facts_for(
                2,
                "salvo_lib.rs",
                "rust",
                vec![],
                vec![],
                vec![crate_root("salvo"), reexport],
            ),
        ];
        let out = resolve_default(&g, &facts);
        assert_eq!(out.edges.len(), 1, "{:?} {:?}", out.edges, out.unresolved);
    }

    // A wasm-bindgen extern method is its `this` type's method, and a
    // `self.m()` whose impl block sits in another file of the same crate
    // binds by exact owner — never to another crate's same-named owner.
    #[test]
    fn rust_wasm_bindgen_methods_and_cross_file_self_calls() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "sys.rs", "rust"));
        g.add_file(mk_file(1, "conn.rs", "rust"));
        g.add_file(mk_file(2, "caller.rs", "rust"));
        let mut tx = mk_callable(
            0,
            "transaction",
            "sys::storage::transaction",
            0,
            "rust",
            (0, 40),
        );
        tx.attributes = vec!["#[wasm_bindgen(method, catch)]".into()];
        tx.signature_hint = "pub fn transaction(this: &DurableObjectStorage) -> R".into();
        g.add_callable(tx);
        g.add_callable(mk_callable(
            1,
            "is_ready",
            "k::conn::Connection::is_ready",
            1,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            2,
            "is_ready",
            "other::Connection::is_ready",
            1,
            "rust",
            (50, 90),
        ));
        g.add_callable(mk_callable(
            3,
            "handle",
            "k::handlers::Connection::handle",
            2,
            "rust",
            (30, 400),
        ));
        let r = |name: &str, hint: &str, byte| RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let facts = [
            facts_for(0, "sys.rs", "rust", vec![], vec![], vec![]),
            facts_for(1, "conn.rs", "rust", vec![], vec![], vec![]),
            facts_for(
                2,
                "caller.rs",
                "rust",
                vec![mk_def(
                    "handle",
                    "k::handlers::Connection::handle",
                    DefVariant::InherentMethod,
                    (30, 400),
                )],
                vec![
                    r("transaction", "DurableObjectStorage", 60),
                    r("is_ready", "self", 70),
                ],
                vec![],
            ),
        ];
        let out = resolve_default(&g, &facts);
        let mut got: Vec<(u32, CallableId)> =
            out.edges.iter().map(|e| (e.site_byte, e.dst)).collect();
        got.sort();
        assert_eq!(
            got,
            [(60, CallableId::new(0)), (70, CallableId::new(1))],
            "{:?}",
            out.edges
        );
    }

    /// A chained call — `classifier().classify(..)` — gives its inner
    /// and outer references the SAME `site_byte`: tree-sitter starts
    /// the outer `call_expression` at the same byte as the receiver
    /// expression it wraps. Keying the intra-bound skip on
    /// `(src, site_byte)` alone conflated the two: once intra-file
    /// bound the inner `inner()` at that byte, the outer `outer()` ref
    /// at the identical byte was skipped too, even though intra-file
    /// never bound IT and cross-file could. The key must include the
    /// referenced name so the two refs at one site are told apart.
    #[test]
    fn chained_call_same_site_byte_different_names_both_resolve() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "b.py", "python"));
        g.add_file(mk_file(1, "main.py", "python"));
        g.add_callable(mk_callable(0, "outer", "b.outer", 0, "python", (0, 40)));
        g.add_callable(mk_callable(
            1,
            "inner",
            "main.inner",
            1,
            "python",
            (130, 170),
        ));
        g.add_callable(mk_callable(2, "top", "main.top", 1, "python", (30, 120)));

        // Intra-file already bound the `inner` ref at byte 60 — but not
        // `outer`, which shares the same byte in a chained call.
        g.edges.push(CallEdge {
            src: CallableId::new(2),
            dst: CallableId::new(1),
            site_line: 5,
            site_byte: 60,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
        });

        let main_facts = facts_for(
            1,
            "main.py",
            "python",
            vec![
                mk_def("top", "main.top", DefVariant::FreeFunction, (30, 120)),
                mk_def("inner", "main.inner", DefVariant::FreeFunction, (130, 170)),
            ],
            vec![
                RefRecord {
                    name: "inner".into(),
                    receiver_hint: "".into(),
                    site_line: 5,
                    site_byte: 60,
                    ..Default::default()
                },
                RefRecord {
                    name: "outer".into(),
                    receiver_hint: "".into(),
                    site_line: 5,
                    site_byte: 60,
                    ..Default::default()
                },
            ],
            vec![ImportRecord {
                scope: None,
                kind: "from-import".into(),
                path: "b".into(),
                alias: "outer".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let b_facts = facts_for(
            0,
            "b.py",
            "python",
            vec![mk_def(
                "outer",
                "b.outer",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[b_facts, main_facts]);

        assert_eq!(
            out.edges.len(),
            1,
            "the `inner` ref is already bound intra-file and must stay \
             suppressed, but the `outer` ref at the identical site_byte \
             names a different callable and must still resolve; got: {:?}",
            out.edges
        );
        assert_eq!(
            out.edges[0].dst,
            CallableId::new(0),
            "the resolved edge must be to `b.outer`, not a re-resolution of `inner`"
        );
    }

    /// c4 (second amendment): a trait item's `visibility` string is
    /// empty whether it is truly private or merely inherited from a
    /// trait declared elsewhere — `rust.rs` records the latter as
    /// `Vis::Unknown`, deliberately, precisely so a reader does not
    /// conflate the two. The filter must key off the normalized `vis`
    /// enum and treat only `Vis::Private` as private; `Vis::Unknown`
    /// (trait items, inherited visibility) must stay reachable even
    /// from another file with no ancestor relationship to the caller.
    #[test]
    fn trait_method_with_unknown_vis_is_not_treated_as_private() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "device.rs", "rust"));
        g.add_file(mk_file(1, "a.rs", "rust"));

        let mut kick =
            mk_callable(30, "kick", "x::b::VirtioDevice::kick", 0, "rust", (0, 10));
        kick.kind = CallableKind::Method;
        kick.visibility = String::new();
        kick.vis = cgg_core::Vis::Unknown;
        g.add_callable(kick);

        g.add_callable(mk_callable(1, "f", "x::a::f", 1, "rust", (30, 120)));

        let caller_facts = facts_for(
            1,
            "a.rs",
            "rust",
            vec![mk_def("f", "x::a::f", DefVariant::FreeFunction, (30, 120))],
            // A method call (`dev.kick()`): the visibility filter is the
            // same one step 5's fan-out applies. A *bare* `kick()` cannot
            // name a trait method in Rust at all (FINDINGS A6), so it no
            // longer reaches the filter this test is about.
            vec![RefRecord {
                name: "kick".into(),
                receiver_hint: "dev".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            // An unrelated import so step-1d's `has_imports` gate is open.
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "x::a::unused".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, std::slice::from_ref(&caller_facts));

        let dsts: std::collections::HashSet<CallableId> =
            out.edges.iter().map(|e| e.dst).collect();
        assert!(
            dsts.contains(&CallableId::new(30)),
            "a trait item recorded with Vis::Unknown must stay reachable \
             from another file, unlike a genuinely private item: {dsts:?}"
        );
    }

    /// c12: an enum-variant receiver (`TrustKind::Network.untrusted_input()`)
    /// arrives at `try_resolve_ref` as `receiver_hint = "TrustKind::Network"`.
    /// Step 4's existing owner tries are the full hint (`"TrustKind::Network"`,
    /// no such qualified owner) and its bare last segment (`"Network"`, the
    /// *variant*, not a type with methods) — both miss, so the site was lost
    /// even though `TrustKind::untrusted_input` is defined and unambiguous.
    /// The receiver's own prefix (`"TrustKind"`, the enum type) must also be
    /// tried as an owner.
    #[test]
    fn rust_enum_variant_receiver_resolves_to_owner_method() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "m.rs", "rust"));
        g.add_file(mk_file(1, "main.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "untrusted_input",
            "m::TrustKind::untrusted_input",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(1, "main", "crate::main", 1, "rust", (30, 120)));

        let main_facts = facts_for(
            1,
            "main.rs",
            "rust",
            vec![mk_def(
                "main",
                "crate::main",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "untrusted_input".into(),
                receiver_hint: "TrustKind::Network".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let m_facts = facts_for(
            0,
            "m.rs",
            "rust",
            vec![mk_def(
                "untrusted_input",
                "m::TrustKind::untrusted_input",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[m_facts, main_facts]);
        assert_eq!(out.edges.len(), 1, "expected one cross-file edge");
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    // c1 amendment (verifier): a BARE `self` receiver (`self.method()`,
    // from a field_expression, no `::` anywhere in it) must be left
    // completely untouched by step 3c and must not fall into step 5's
    // fan-out. An earlier version of this fix rewrote bare `self` using
    // the caller's own qualified name, which produced a lowercase
    // non-"self" string that slipped past the `rh != "self"` guards in
    // steps 4 and 5 — measured on llmitm-v5: 88 of 218 added edges were
    // exactly this, e.g.
    // `vmm/src/devices/virtio/rng/event_handler.rs:99`, where base
    // correctly leaves `self.method()` unresolved (cross-file resolution
    // never owns a bare `self` receiver — that's the intra-file linker's
    // job) and the bug bound it to an unrelated same-named method two
    // files away.
    #[test]
    fn rust_bare_self_receiver_is_never_cross_file_resolved() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "caller.rs", "rust"));
        g.add_file(mk_file(1, "a.rs", "rust"));
        g.add_file(mk_file(2, "b.rs", "rust"));
        // The caller sits inside a trait impl — the exact shape the
        // regression was found in (`impl Trait for T`).
        g.add_callable(mk_callable(0, "m", "x::<T as Tr>::m", 0, "rust", (30, 120)));
        // Two unrelated types elsewhere both happen to define a method
        // with the same simple name as the one `self.process()` calls.
        g.add_callable(mk_callable(
            1,
            "process_rate_limiter_event",
            "a::TypeA::process",
            1,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            2,
            "process_rate_limiter_event",
            "b::TypeB::process",
            2,
            "rust",
            (0, 40),
        ));

        let caller_facts = facts_for(
            0,
            "caller.rs",
            "rust",
            vec![mk_def(
                "m",
                "x::<T as Tr>::m",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "process_rate_limiter_event".into(),
                receiver_hint: "self".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let a_facts = facts_for(
            1,
            "a.rs",
            "rust",
            vec![mk_def(
                "process_rate_limiter_event",
                "a::TypeA::process",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let b_facts = facts_for(
            2,
            "b.rs",
            "rust",
            vec![mk_def(
                "process_rate_limiter_event",
                "b::TypeB::process",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[caller_facts, a_facts, b_facts]);
        assert!(
            out.edges.is_empty(),
            "self.process() must not resolve cross-file to either \
             TypeA::process or TypeB::process — a bare `self` receiver \
             is not a path. Got edges: {:?}",
            out.edges
        );
    }

    // c1 amendment (verifier), narrowed in the third amendment:
    // `std::io::Error::from(..)` must not resolve to an unrelated local
    // `<Foo as From<E>>::from` just because "Foo" happens to be the
    // only local `from` in the graph — measured false edge on
    // llmitm-v5: `uffd_utils.rs:184` `std::io::Error::from(errno)`
    // bound to `<StartMicrovmError as From<..>>::from`, caused by
    // `names::owner_from_qn` mis-filing `StartMicrovmError` under the
    // bare owner "Error" (the nested-generic-in-trait-position bug,
    // now fixed — see `names::tests`). With that fixed there is no
    // "Error"-keyed entry to find at all, so this resolves correctly
    // without needing step 4's entry gated on the receiver's head being
    // a known crate (that gate was tried and reverted: it also blocked
    // `kvm_bindings::CpuId::try_from`, a real external head with a
    // genuinely local trait impl).
    #[test]
    fn rust_std_from_call_does_not_bind_to_local_from_impl() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "caller.rs", "rust"));
        g.add_file(mk_file(1, "errors.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "run",
            "crate_x::caller::run",
            0,
            "rust",
            (30, 120),
        ));
        g.add_callable(mk_callable(
            1,
            "from",
            "<Foo as From<SomeError>>::from",
            1,
            "rust",
            (0, 40),
        ));

        let caller_facts = facts_for(
            0,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "crate_x::caller::run",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "from".into(),
                receiver_hint: "std::io::Error".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let errors_facts = facts_for(
            1,
            "errors.rs",
            "rust",
            vec![mk_def(
                "from",
                "<Foo as From<SomeError>>::from",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[caller_facts, errors_facts]);
        assert!(
            out.edges.is_empty(),
            "std::io::Error::from(..) must not resolve to an unrelated \
             local <Foo as From<..>>::from just because it is the only \
             from() in the graph. Got edges: {:?}",
            out.edges
        );
    }

    /// c13: a local `impl From<Foo> for String` must not make
    /// `by_owner_method` answer for every bare `String::from(..)` call in
    /// the tree. Verified on /home/dev/Documents/Github/llmitm-v5:
    /// `String::from("root")` at vmm/src/builder.rs:1192 resolved to
    /// `clippy_tracing::<String as From<StripVisitor>>::from` because the
    /// index was keyed on the bare owner name `String`.
    #[test]
    fn std_type_local_trait_impl_not_captured_by_bare_owner_name() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "lib.rs", "rust"));
        g.add_file(mk_file(1, "main.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "from",
            "m::<String as From<Foo>>::from",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(1, "main", "crate::main", 1, "rust", (30, 120)));

        let main_facts = facts_for(
            1,
            "main.rs",
            "rust",
            vec![mk_def(
                "main",
                "crate::main",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "from".into(),
                receiver_hint: "String".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let lib_facts = facts_for(
            0,
            "lib.rs",
            "rust",
            vec![mk_def(
                "from",
                "m::<String as From<Foo>>::from",
                DefVariant::TraitMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[lib_facts, main_facts]);
        assert_eq!(
            out.edges.len(),
            0,
            "a bare `String` receiver must not be captured by a local \
             trait impl for a std type — got edges: {:?}",
            out.edges
        );
    }

    /// c13 companion: the explicit trait-impl path must still resolve —
    /// the fix removes the bare-owner shortcut, not the exact match.
    #[test]
    fn std_type_local_trait_impl_resolves_via_exact_receiver_path() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "lib.rs", "rust"));
        g.add_file(mk_file(1, "main.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "from",
            "m::<String as From<Foo>>::from",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(1, "main", "crate::main", 1, "rust", (30, 120)));

        let main_facts = facts_for(
            1,
            "main.rs",
            "rust",
            vec![mk_def(
                "main",
                "crate::main",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "from".into(),
                receiver_hint: "m::<String as From<Foo>>".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );
        let lib_facts = facts_for(
            0,
            "lib.rs",
            "rust",
            vec![mk_def(
                "from",
                "m::<String as From<Foo>>::from",
                DefVariant::TraitMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[lib_facts, main_facts]);
        assert_eq!(
            out.edges.len(),
            1,
            "exact trait-impl path must still resolve"
        );
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    // c1 second amendment (verifier): `rust_path_heads` used to hold only
    // the FIRST segment of each `by_qn` key, so a receiver written
    // relative to a NESTED module (`arg_parser::Arguments` where the real
    // qn is `mycrate::utils::arg_parser::Arguments::single_value` —
    // `arg_parser` is never the first segment) was wrongly treated as
    // external and lost — 57 true edges on llmitm-v5. Every module/type
    // segment on the path, not just the crate root, must be a known
    // head.
    #[test]
    fn rust_nested_module_head_resolves_via_its_own_import() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "utils/arg_parser.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "single_value",
            "mycrate::utils::arg_parser::Arguments::single_value",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "run",
            "mycrate::caller::run",
            1,
            "rust",
            (30, 120),
        ));

        let arg_facts = facts_for(
            0,
            "utils/arg_parser.rs",
            "rust",
            vec![mk_def(
                "single_value",
                "mycrate::utils::arg_parser::Arguments::single_value",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let caller_facts = facts_for(
            1,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "mycrate::caller::run",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "single_value".into(),
                receiver_hint: "arg_parser::Arguments".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "mycrate::utils::arg_parser".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, &[arg_facts, caller_facts]);
        assert_eq!(
            out.edges.len(),
            1,
            "arg_parser::Arguments::single_value() must resolve via the \
             \"use mycrate::utils::arg_parser;\" import in this file — \
             \"arg_parser\" is never the FIRST segment of any qualified \
             name by itself. Got: {:?}",
            out.edges
        );
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    // Companion negative case for the same fix: a receiver whose head is
    // genuinely absent from the workspace — at any depth, not just as a
    // first segment — must still be refused rather than fanning out.
    #[test]
    fn rust_unknown_nested_head_still_produces_no_edge() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "utils/arg_parser.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "single_value",
            "mycrate::utils::arg_parser::Arguments::single_value",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "run",
            "mycrate::caller::run",
            1,
            "rust",
            (30, 120),
        ));

        let arg_facts = facts_for(
            0,
            "utils/arg_parser.rs",
            "rust",
            vec![mk_def(
                "single_value",
                "mycrate::utils::arg_parser::Arguments::single_value",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let caller_facts = facts_for(
            1,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "mycrate::caller::run",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                // "Thing" collides with nothing local; "other_crate" is
                // not a workspace crate at any depth.
                name: "single_value".into(),
                receiver_hint: "other_crate::Thing".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[arg_facts, caller_facts]);
        assert!(
            out.edges.is_empty(),
            "other_crate::Thing::single_value() must not resolve just \
             because \"single_value\" is the workspace's only method of \
             that name — other_crate is external at every depth. Got: \
             {:?}",
            out.edges
        );
    }

    /// c4 (third amendment, part 1): `rust.rs`'s `record_macro` files
    /// every `macro_rules!` item as `Vis::Private` with no real
    /// module-privacy meaning (a macro's reachability follows
    /// `#[macro_export]` / the importing `use`, not module nesting) and
    /// marks it with the `"macro"` attribute. The visibility filter must
    /// exempt it, or every cross-file macro use is dropped.
    #[test]
    fn a_private_macro_callable_in_another_file_is_kept() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "macros.rs", "rust"));
        g.add_file(mk_file(1, "a.rs", "rust"));

        let mut mac = mk_callable(
            40,
            "check_metric_after_block",
            "x::b::check_metric_after_block",
            0,
            "rust",
            (0, 10),
        );
        mac.visibility = String::new();
        mac.vis = cgg_core::Vis::Private;
        mac.attributes = vec!["macro".to_string()];
        g.add_callable(mac);

        g.add_callable(mk_callable(1, "f", "x::a::f", 1, "rust", (30, 120)));

        let caller_facts = facts_for(
            1,
            "a.rs",
            "rust",
            vec![mk_def("f", "x::a::f", DefVariant::FreeFunction, (30, 120))],
            vec![RefRecord {
                name: "check_metric_after_block".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            // An unrelated import so step-1d's `has_imports` gate is open.
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "x::a::unused".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, std::slice::from_ref(&caller_facts));

        let dsts: std::collections::HashSet<CallableId> =
            out.edges.iter().map(|e| e.dst).collect();
        assert!(
            dsts.contains(&CallableId::new(40)),
            "a macro_rules! item recorded as Vis::Private must stay \
             reachable from another file: {dsts:?}"
        );
    }

    /// c4 (third amendment, part 2): the `::tests::` rule exists to
    /// catch an *accidental* same-simple-name fan-out, not to override
    /// an import the caller wrote on purpose. A `use a::b::tests::*;`
    /// (or an exact single-item `use`) of that tests module makes its
    /// helpers legitimately callable even though the caller's own
    /// qualified name shares no `::tests::` prefix.
    #[test]
    fn tests_module_helper_is_kept_when_caller_imports_it_with_a_glob() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "b/tests_helpers.rs", "rust"));
        g.add_file(mk_file(1, "a.rs", "rust"));

        let mut helper = mk_callable(
            50,
            "default_kernel_cmdline",
            "x::b::tests::default_kernel_cmdline",
            0,
            "rust",
            (0, 10),
        );
        helper.visibility = "pub".into();
        g.add_callable(helper);

        g.add_callable(mk_callable(1, "f", "x::a::f", 1, "rust", (30, 120)));

        let caller_facts = facts_for(
            1,
            "a.rs",
            "rust",
            vec![mk_def("f", "x::a::f", DefVariant::FreeFunction, (30, 120))],
            vec![RefRecord {
                name: "default_kernel_cmdline".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "x::b::tests::*".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, std::slice::from_ref(&caller_facts));

        let dsts: std::collections::HashSet<CallableId> =
            out.edges.iter().map(|e| e.dst).collect();
        assert!(
            dsts.contains(&CallableId::new(50)),
            "a ::tests:: helper the caller explicitly `use`s via a glob \
             must stay reachable even with no shared ::tests:: prefix: \
             {dsts:?}"
        );
    }

    /// c4 (third amendment, part 2 continued): the "use" import arm
    /// stores a path verbatim, so `use crate::builder::tests::*;` is
    /// recorded literally as `"crate::builder::tests::*"` while the
    /// candidate's own qualified name carries the resolved crate root.
    /// Measured on llmitm-v5: `default_kernel_cmdline` stayed short 4
    /// of 17 edges (persist.rs, pci_mngr.rs, device_manager/mod.rs) —
    /// every miss a file that wrote the literal `crate::` form — until
    /// the leading `crate` segment is rewritten to the caller's own
    /// crate root before comparing.
    #[test]
    fn tests_module_helper_is_kept_with_a_literal_crate_glob_import() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "b/tests_helpers.rs", "rust"));
        g.add_file(mk_file(1, "a.rs", "rust"));

        let mut helper = mk_callable(
            51,
            "default_kernel_cmdline",
            "vmm::b::tests::default_kernel_cmdline",
            0,
            "rust",
            (0, 10),
        );
        helper.visibility = "pub".into();
        g.add_callable(helper);

        g.add_callable(mk_callable(1, "f", "vmm::a::f", 1, "rust", (30, 120)));

        let caller_facts = facts_for(
            1,
            "a.rs",
            "rust",
            vec![mk_def(
                "f",
                "vmm::a::f",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "default_kernel_cmdline".into(),
                receiver_hint: "".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            // The literal, unresolved form the Rust plugin actually
            // stores for `use crate::b::tests::*;`.
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "crate::b::tests::*".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, std::slice::from_ref(&caller_facts));

        let dsts: std::collections::HashSet<CallableId> =
            out.edges.iter().map(|e| e.dst).collect();
        assert!(
            dsts.contains(&CallableId::new(51)),
            "a ::tests:: helper imported via the literal `use crate::...::*;` \
             form must stay reachable: {dsts:?}"
        );
    }

    // c3 second amendment (VERIFIED §1b / §3.3): a ref extracted from
    // inside a macro token tree can carry a `receiver_hint` inferred from
    // raw token adjacency — a type alias's bare name, a file-wide
    // `var_types` guess — that names the WRONG owner. Base (with no
    // receiver_hint at all for these refs) found such calls through the
    // plain bare-name/global-fallback path; qualifying them on a wrong
    // owner loses the edge outright. `out.notices()` inside `assert!` in
    // cgg's own `replay.rs`, typed `Vec` by a file-wide guess when the
    // real type is `RunOutcome`, is the measured real-world case this
    // reproduces in miniature.
    #[test]
    fn macro_arg_ref_retries_bare_on_exactly_one_crate_wide_candidate() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "outcome.rs", "rust"));
        g.add_file(mk_file(1, "replay.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "notices",
            "crate::outcome::RunOutcome::notices",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "test_fn",
            "crate::test_fn",
            1,
            "rust",
            (30, 120),
        ));

        let outcome_facts = facts_for(
            0,
            "outcome.rs",
            "rust",
            vec![mk_def(
                "notices",
                "crate::outcome::RunOutcome::notices",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let replay_facts = facts_for(
            1,
            "replay.rs",
            "rust",
            vec![mk_def(
                "test_fn",
                "crate::test_fn",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "notices".into(),
                // Wrong owner: no `Vec::notices` exists anywhere, so
                // steps 2-5 (qualified) all fail.
                receiver_hint: "Vec".into(),
                site_line: 5,
                site_byte: 60,
                from_macro_arg: true,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[outcome_facts, replay_facts]);
        assert_eq!(
            out.edges.len(),
            1,
            "a from_macro_arg ref with a dead-end receiver must retry bare \
             when exactly one crate-wide candidate exists; got {:?}",
            out.edges
        );
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    // The retry MUST stay strictly stricter than step 1d's ≤3: with two
    // crate-wide candidates for the same simple name, throwing away the
    // (wrong) receiver and guessing is no longer safe, so no edge must be
    // manufactured.
    #[test]
    fn macro_arg_ref_retry_declines_when_crate_wide_candidates_are_ambiguous() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "outcome.rs", "rust"));
        g.add_file(mk_file(1, "replay.rs", "rust"));
        g.add_file(mk_file(2, "other.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "notices",
            "crate::outcome::RunOutcome::notices",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "test_fn",
            "crate::test_fn",
            1,
            "rust",
            (30, 120),
        ));
        g.add_callable(mk_callable(
            2,
            "notices",
            "crate::other::Foo::notices",
            2,
            "rust",
            (0, 40),
        ));

        let outcome_facts = facts_for(
            0,
            "outcome.rs",
            "rust",
            vec![mk_def(
                "notices",
                "crate::outcome::RunOutcome::notices",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let other_facts = facts_for(
            2,
            "other.rs",
            "rust",
            vec![mk_def(
                "notices",
                "crate::other::Foo::notices",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let replay_facts = facts_for(
            1,
            "replay.rs",
            "rust",
            vec![mk_def(
                "test_fn",
                "crate::test_fn",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "notices".into(),
                receiver_hint: "Vec".into(),
                site_line: 5,
                site_byte: 60,
                from_macro_arg: true,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[outcome_facts, other_facts, replay_facts]);
        assert!(
            out.edges.is_empty(),
            "two crate-wide candidates must not be guessed between; got {:?}",
            out.edges
        );
    }

    // c1 third amendment: `io::Error::from(x)` via `use std::io;` must
    // resolve exactly like the un-aliased `std::io::Error::from` case —
    // step 4c's import-alias substitution must reach the "std"
    // blocklist (step 4 itself finds nothing here since the local
    // `Foo` owner does not match "io::Error"/"Error" either way).
    #[test]
    fn rust_aliased_std_from_call_does_not_bind_to_local_from_impl() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "caller.rs", "rust"));
        g.add_file(mk_file(1, "errors.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "run",
            "mycrate::caller::run",
            0,
            "rust",
            (30, 120),
        ));
        g.add_callable(mk_callable(
            1,
            "from",
            "<Foo as From<SomeError>>::from",
            1,
            "rust",
            (0, 40),
        ));

        let caller_facts = facts_for(
            0,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "mycrate::caller::run",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "from".into(),
                receiver_hint: "io::Error".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "use".into(),
                path: "std::io".into(),
                alias: "".into(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let errors_facts = facts_for(
            1,
            "errors.rs",
            "rust",
            vec![mk_def(
                "from",
                "<Foo as From<SomeError>>::from",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        let out = resolve_default(&g, &[caller_facts, errors_facts]);
        assert!(
            out.edges.is_empty(),
            "io::Error::from(..) via \"use std::io;\" must not resolve \
             to an unrelated local <Foo as From<..>>::from — the import \
             target's crate root is \"std\". Got edges: {:?}",
            out.edges
        );
    }

    // c1 third amendment: two `TryFrom` impls in each direction between
    // the same pair of types must never conflate — this is the
    // `names::owner_from_qn` nested-generic-in-trait-position fix,
    // exercised end to end through the resolver rather than as a
    // `names.rs` unit test.
    #[test]
    fn rust_try_from_pair_resolves_to_its_own_direction_only() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "conv.rs", "rust"));
        g.add_file(mk_file(1, "caller.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "try_from",
            "mycrate::conv::<A as TryFrom<B>>::try_from",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "try_from",
            "mycrate::conv::<B as TryFrom<A>>::try_from",
            0,
            "rust",
            (50, 90),
        ));
        g.add_callable(mk_callable(
            2,
            "run",
            "mycrate::caller::run",
            1,
            "rust",
            (100, 140),
        ));

        let conv_facts = facts_for(
            0,
            "conv.rs",
            "rust",
            vec![
                mk_def(
                    "try_from",
                    "mycrate::conv::<A as TryFrom<B>>::try_from",
                    DefVariant::FreeFunction,
                    (0, 40),
                ),
                mk_def(
                    "try_from",
                    "mycrate::conv::<B as TryFrom<A>>::try_from",
                    DefVariant::FreeFunction,
                    (50, 90),
                ),
            ],
            vec![],
            vec![],
        );
        let caller_facts = facts_for(
            1,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "mycrate::caller::run",
                DefVariant::FreeFunction,
                (100, 140),
            )],
            vec![RefRecord {
                name: "try_from".into(),
                receiver_hint: "A".into(),
                site_line: 5,
                site_byte: 110,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[conv_facts, caller_facts]);
        assert_eq!(
            out.edges.len(),
            1,
            "A::try_from(..) must resolve to exactly the impl owned by \
             A, never both directions. Got: {:?}",
            out.edges
        );
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    // c1 fourth (final) amendment (verifier): when a receiver's head is
    // external, step 4 must accept a candidate only by FULL-PATH owner
    // match, never a bare-last-segment match. `ext_crate::Kvm::new()`
    // must not bind to a local `mycrate::vstate::kvm::Kvm::new` just
    // because both owners reduce to bare "Kvm" — measured false edge on
    // llmitm-v5: `kvm_ioctls::Kvm::new()` bound to local
    // `vmm::vstate::kvm::Kvm::new`. It DOES bind to a local trait impl
    // written for that exact external type
    // (`mycrate::<ext_crate::Kvm as Tr>::m`, full owner
    // "ext_crate::Kvm" — matches the receiver verbatim).
    #[test]
    fn rust_external_head_owner_match_requires_full_path() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "kvm.rs", "rust"));
        g.add_file(mk_file(1, "trait_impl.rs", "rust"));
        g.add_file(mk_file(2, "caller.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "new",
            "mycrate::vstate::kvm::Kvm::new",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "m",
            "mycrate::<ext_crate::Kvm as Tr>::m",
            1,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            2,
            "run",
            "mycrate::caller::run",
            2,
            "rust",
            (100, 200),
        ));

        let kvm_facts = facts_for(
            0,
            "kvm.rs",
            "rust",
            vec![mk_def(
                "new",
                "mycrate::vstate::kvm::Kvm::new",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let trait_impl_facts = facts_for(
            1,
            "trait_impl.rs",
            "rust",
            vec![mk_def(
                "m",
                "mycrate::<ext_crate::Kvm as Tr>::m",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );

        // `ext_crate::Kvm::new()` — bare-owner "Kvm" collides with the
        // local Kvm::new, but the FULL owner "ext_crate::Kvm" only
        // matches the trait impl, whose method is "m", not "new". So
        // this call must resolve to NOTHING.
        let caller_no_match = facts_for(
            2,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "mycrate::caller::run",
                DefVariant::FreeFunction,
                (100, 200),
            )],
            vec![RefRecord {
                name: "new".into(),
                receiver_hint: "ext_crate::Kvm".into(),
                site_line: 5,
                site_byte: 110,
                ..Default::default()
            }],
            vec![],
        );
        let out = resolve_default(
            &g,
            &[kvm_facts.clone(), trait_impl_facts.clone(), caller_no_match],
        );
        assert!(
            out.edges.is_empty(),
            "ext_crate::Kvm::new() must not bind to the local Kvm::new \
             just because both owners reduce to bare \"Kvm\" — \
             ext_crate is external. Got: {:?}",
            out.edges
        );

        // `ext_crate::Kvm::m()` — the SAME full owner, but now the
        // method matches the trait impl exactly. Must resolve to
        // exactly that one edge.
        let caller_match = facts_for(
            2,
            "caller.rs",
            "rust",
            vec![mk_def(
                "run",
                "mycrate::caller::run",
                DefVariant::FreeFunction,
                (100, 200),
            )],
            vec![RefRecord {
                name: "m".into(),
                receiver_hint: "ext_crate::Kvm".into(),
                site_line: 5,
                site_byte: 110,
                ..Default::default()
            }],
            vec![],
        );
        let out = resolve_default(&g, &[kvm_facts, trait_impl_facts, caller_match]);
        assert_eq!(
            out.edges.len(),
            1,
            "ext_crate::Kvm::m() must bind to mycrate::<ext_crate::Kvm \
             as Tr>::m — its full owner matches the receiver verbatim. \
             Got: {:?}",
            out.edges
        );
        assert_eq!(out.edges[0].dst, CallableId::new(1));
    }

    // Step 5, macro-argument receiver: two inherent methods of the same
    // name on unrelated types is a guess and binds nothing; a trait's
    // declaration beside an impl of that trait narrows to the impl.
    #[test]
    fn macro_arg_receiver_fanout_binds_only_a_single_survivor() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "a.rs", "rust"));
        g.add_file(mk_file(1, "b.rs", "rust"));
        g.add_file(mk_file(2, "t.rs", "rust"));
        g.add_callable(mk_callable(0, "m", "mycrate::a::A::m", 0, "rust", (0, 40)));
        g.add_callable(mk_callable(1, "m", "mycrate::b::B::m", 1, "rust", (0, 40)));
        g.add_callable(mk_callable(2, "t", "mycrate::t::t", 2, "rust", (30, 120)));
        let a = facts_for(
            0,
            "a.rs",
            "rust",
            vec![mk_def(
                "m",
                "mycrate::a::A::m",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let b = facts_for(
            1,
            "b.rs",
            "rust",
            vec![mk_def(
                "m",
                "mycrate::b::B::m",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let t = facts_for(
            2,
            "t.rs",
            "rust",
            vec![mk_def(
                "t",
                "mycrate::t::t",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "m".into(),
                receiver_hint: "x".into(),
                site_line: 5,
                site_byte: 60,
                from_macro_arg: true,
                ..Default::default()
            }],
            vec![],
        );
        let out = resolve_default(&g, &[a, b, t]);
        assert!(
            out.edges.is_empty(),
            "two inherent candidates must not be guessed between; got {:?}",
            out.edges
        );

        let mut g = Graph::new();
        g.add_file(mk_file(0, "tr.rs", "rust"));
        g.add_file(mk_file(1, "i.rs", "rust"));
        g.add_file(mk_file(2, "t.rs", "rust"));
        g.add_callable(mk_callable(
            0,
            "m",
            "mycrate::tr::Tr::m",
            0,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(
            1,
            "m",
            "mycrate::i::<Foo as Tr>::m",
            1,
            "rust",
            (0, 40),
        ));
        g.add_callable(mk_callable(2, "t", "mycrate::t::t", 2, "rust", (30, 120)));
        let tr = facts_for(
            0,
            "tr.rs",
            "rust",
            vec![mk_def(
                "m",
                "mycrate::tr::Tr::m",
                DefVariant::TraitMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let i = facts_for(
            1,
            "i.rs",
            "rust",
            vec![mk_def(
                "m",
                "mycrate::i::<Foo as Tr>::m",
                DefVariant::TraitMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let t = facts_for(
            2,
            "t.rs",
            "rust",
            vec![mk_def(
                "t",
                "mycrate::t::t",
                DefVariant::FreeFunction,
                (30, 120),
            )],
            vec![RefRecord {
                name: "m".into(),
                receiver_hint: "x".into(),
                site_line: 5,
                site_byte: 60,
                from_macro_arg: true,
                ..Default::default()
            }],
            vec![],
        );
        let out = resolve_default(&g, &[tr, i, t]);
        assert_eq!(out.edges.len(), 1, "{:?}", out.edges);
        assert_eq!(
            out.edges[0].dst,
            CallableId::new(1),
            "the impl, not the declaration"
        );
    }

    /// A C++ file that `#include`s a C header must resolve a bare call
    /// to the `.c` body, not the header prototype. Both share one
    /// `(language, qualified_name)` slot; the later callable — the body,
    /// when the header is indexed first, as `include/` sorts before
    /// `src/` — is the one a same-language lookup would return.
    #[test]
    fn cpp_file_resolves_call_to_c_definition_via_include() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "quicklz.h", "c"));
        g.add_file(mk_file(1, "quicklz.c", "c"));
        g.add_file(mk_file(2, "Player.cpp", "cpp"));

        // Header prototype first, body second. A sibling index that
        // keeps the first id would bind the call to the prototype.
        let mut proto =
            mk_callable(0, "qlz_decompress", "qlz_decompress", 0, "c", (0, 60));
        // WS16: its text ends at the `;` — a prototype.
        proto.signature_hint =
            "size_t qlz_decompress(const char *src, void *dst);".into();
        g.add_callable(proto);
        g.add_callable(mk_callable(
            1,
            "qlz_decompress",
            "qlz_decompress",
            1,
            "c",
            (100, 500),
        ));
        let mut caller = mk_callable(
            2,
            "decompress",
            "Player::decompress",
            2,
            "cpp",
            (5000, 6000),
        );
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let h_facts = facts_for(
            0,
            "quicklz.h",
            "c",
            vec![mk_def(
                "qlz_decompress",
                "qlz_decompress",
                DefVariant::FreeFunction,
                (0, 60),
            )],
            vec![],
            vec![],
        );
        let c_facts = facts_for(
            1,
            "quicklz.c",
            "c",
            vec![mk_def(
                "qlz_decompress",
                "qlz_decompress",
                DefVariant::FreeFunction,
                (100, 500),
            )],
            vec![],
            vec![ImportRecord {
                scope: None,
                kind: "include".into(),
                path: "quicklz.h".into(),
                alias: String::new(),
                site_line: 1,
                site_byte: 0,
            }],
        );
        let cpp_facts = facts_for(
            2,
            "Player.cpp",
            "cpp",
            vec![mk_def(
                "decompress",
                "Player::decompress",
                DefVariant::InherentMethod,
                (5000, 6000),
            )],
            vec![RefRecord {
                name: "qlz_decompress".into(),
                receiver_hint: String::new(),
                site_line: 110,
                site_byte: 5500,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "include".into(),
                path: "quicklz.h".into(),
                alias: String::new(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, &[h_facts, c_facts, cpp_facts]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(2))
            .map(|e| e.dst)
            .collect();
        assert_eq!(
            dsts,
            vec![CallableId::new(1)],
            "the include must land on the C body, not the prototype; \
             unresolved: {:?}",
            out.unresolved
                .iter()
                .filter(|u| u.name == "qlz_decompress")
                .map(|u| &u.reason)
                .collect::<Vec<_>>()
        );
    }

    /// Including some other header must not make every C function of
    /// the same simple name visible. That is what widening `by_simple`
    /// would do: the file has an import, step 1d's cap is 3, and one
    /// C definition would become an edge.
    #[test]
    fn cpp_include_does_not_import_every_c_function() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "other.h", "c"));
        g.add_file(mk_file(1, "quicklz.c", "c"));
        g.add_file(mk_file(2, "Player.cpp", "cpp"));

        g.add_callable(mk_callable(0, "helper", "helper", 0, "c", (0, 40)));
        g.add_callable(mk_callable(
            1,
            "qlz_decompress",
            "qlz_decompress",
            1,
            "c",
            (100, 500),
        ));
        let mut caller = mk_callable(
            2,
            "decompress",
            "Player::decompress",
            2,
            "cpp",
            (5000, 6000),
        );
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let other = facts_for(
            0,
            "other.h",
            "c",
            vec![mk_def(
                "helper",
                "helper",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let c_facts = facts_for(
            1,
            "quicklz.c",
            "c",
            vec![mk_def(
                "qlz_decompress",
                "qlz_decompress",
                DefVariant::FreeFunction,
                (100, 500),
            )],
            vec![],
            vec![],
        );
        let cpp_facts = facts_for(
            2,
            "Player.cpp",
            "cpp",
            vec![mk_def(
                "decompress",
                "Player::decompress",
                DefVariant::InherentMethod,
                (5000, 6000),
            )],
            vec![RefRecord {
                name: "qlz_decompress".into(),
                receiver_hint: String::new(),
                site_line: 110,
                site_byte: 5500,
                ..Default::default()
            }],
            vec![ImportRecord {
                scope: None,
                kind: "include".into(),
                path: "other.h".into(),
                alias: String::new(),
                site_line: 1,
                site_byte: 0,
            }],
        );

        let out = resolve_default(&g, &[other, c_facts, cpp_facts]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(2))
            .map(|e| e.dst)
            .collect();
        assert!(
            dsts.is_empty(),
            "qlz_decompress is not included by Player.cpp; edges: {dsts:?}"
        );
    }

    /// A typed-looking C++ call fans out over C++ methods only. A C
    /// function of the same simple name is not a candidate.
    #[test]
    fn cpp_fanout_ignores_c_functions() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "util.c", "c"));
        g.add_file(mk_file(1, "Widget.cpp", "cpp"));
        g.add_file(mk_file(2, "Player.cpp", "cpp"));

        g.add_callable(mk_callable(0, "update", "update", 0, "c", (0, 40)));
        let mut method = mk_callable(1, "update", "Widget::update", 1, "cpp", (0, 80));
        method.kind = CallableKind::Method;
        g.add_callable(method);
        let mut caller = mk_callable(2, "tick", "Player::tick", 2, "cpp", (100, 200));
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let c_facts = facts_for(
            0,
            "util.c",
            "c",
            vec![mk_def(
                "update",
                "update",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let widget = facts_for(
            1,
            "Widget.cpp",
            "cpp",
            vec![mk_def(
                "update",
                "Widget::update",
                DefVariant::InherentMethod,
                (0, 80),
            )],
            vec![],
            vec![],
        );
        let player = facts_for(
            2,
            "Player.cpp",
            "cpp",
            vec![mk_def(
                "tick",
                "Player::tick",
                DefVariant::InherentMethod,
                (100, 200),
            )],
            vec![RefRecord {
                name: "update".into(),
                receiver_hint: "obj".into(),
                site_line: 4,
                site_byte: 150,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[c_facts, widget, player]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(2))
            .map(|e| e.dst)
            .collect();
        assert_eq!(
            dsts,
            vec![CallableId::new(1)],
            "fan-out must stay inside C++; edges: {dsts:?}"
        );
    }

    #[test]
    fn python_fanout_keeps_methods_over_free_functions() {
        // `demo.load_model(...)` through an untyped receiver: a
        // module-level function of the same name is unreachable through a
        // value — the method is the call. kimodo's ui.py bound both.
        let mut g = Graph::new();
        g.add_file(mk_file(0, "model.py", "python"));
        g.add_file(mk_file(1, "app.py", "python"));
        g.add_file(mk_file(2, "ui.py", "python"));
        g.add_callable(mk_callable(
            0,
            "load_model",
            "model.load_model",
            0,
            "python",
            (0, 40),
        ));
        let mut method =
            mk_callable(1, "load_model", "app.Demo.load_model", 1, "python", (0, 40));
        method.kind = CallableKind::Method;
        g.add_callable(method);
        let mut caller = mk_callable(2, "run", "ui.run", 2, "python", (30, 120));
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let model = facts_for(
            0,
            "model.py",
            "python",
            vec![mk_def(
                "load_model",
                "model.load_model",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let app_facts = facts_for(
            1,
            "app.py",
            "python",
            vec![mk_def(
                "load_model",
                "app.Demo.load_model",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let ui = facts_for(
            2,
            "ui.py",
            "python",
            vec![mk_def(
                "run",
                "ui.run",
                DefVariant::InherentMethod,
                (30, 120),
            )],
            vec![RefRecord {
                name: "load_model".into(),
                receiver_hint: "demo".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[model, app_facts, ui]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(2))
            .map(|e| e.dst)
            .collect();
        assert_eq!(
            dsts,
            vec![CallableId::new(1)],
            "the method, never the same-named module function; edges: {dsts:?}"
        );
    }

    #[test]
    fn python_fanout_of_only_free_functions_is_untouched() {
        // No method shares the name: the receiver may legitimately hold a
        // module object passed in as a value, so the fan-out keeps its
        // reading.
        let mut g = Graph::new();
        g.add_file(mk_file(0, "model.py", "python"));
        g.add_file(mk_file(1, "ui.py", "python"));
        g.add_callable(mk_callable(
            0,
            "load_model",
            "model.load_model",
            0,
            "python",
            (0, 40),
        ));
        let mut caller = mk_callable(1, "run", "ui.run", 1, "python", (30, 120));
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let model = facts_for(
            0,
            "model.py",
            "python",
            vec![mk_def(
                "load_model",
                "model.load_model",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let ui = facts_for(
            1,
            "ui.py",
            "python",
            vec![mk_def(
                "run",
                "ui.run",
                DefVariant::InherentMethod,
                (30, 120),
            )],
            vec![RefRecord {
                name: "load_model".into(),
                receiver_hint: "demo".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[model, ui]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(1))
            .map(|e| e.dst)
            .collect();
        assert_eq!(dsts, vec![CallableId::new(0)], "edges: {dsts:?}");
    }

    #[test]
    fn python_module_qualified_constructor_picks_its_class() {
        // `sampler = pkg.samplers.Sampler(...)` types the receiver
        // `Sampler` and carries the module it was written through. Two
        // same-named classes pool into one bare-owner bucket; the
        // qualifier rules the foreign copy out (pkg/sample.py bound
        // nodes.py::Sampler.sample).
        let mut g = Graph::new();
        g.add_file(mk_file(0, "pkg/samplers.py", "python"));
        g.add_file(mk_file(1, "nodes.py", "python"));
        g.add_file(mk_file(2, "pkg/sample.py", "python"));
        let mut m0 =
            mk_callable(0, "sample", "samplers.Sampler.sample", 0, "python", (0, 40));
        m0.kind = CallableKind::Method;
        g.add_callable(m0);
        let mut m1 =
            mk_callable(1, "sample", "nodes.Sampler.sample", 1, "python", (0, 40));
        m1.kind = CallableKind::Method;
        g.add_callable(m1);
        let mut caller = mk_callable(2, "run", "sample.run", 2, "python", (30, 120));
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let mut samplers = facts_for(
            0,
            "pkg/samplers.py",
            "python",
            vec![mk_def(
                "sample",
                "samplers.Sampler.sample",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        // Namespace reality: `pkg/` carries no `__init__.py`, so the
        // importable module name is the bare stem; the file's path still
        // spells `pkg.samplers`, which is what the qualifier names.
        samplers.packages = vec!["samplers".to_string()];
        let nodes_facts = facts_for(
            1,
            "nodes.py",
            "python",
            vec![mk_def(
                "sample",
                "nodes.Sampler.sample",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let sample_caller = facts_for(
            2,
            "pkg/sample.py",
            "python",
            vec![mk_def(
                "run",
                "sample.run",
                DefVariant::InherentMethod,
                (30, 120),
            )],
            vec![RefRecord {
                name: "sample".into(),
                receiver_hint: "Sampler".into(),
                receiver_module: Some("pkg.samplers".into()),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[samplers, nodes_facts, sample_caller]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(2))
            .map(|e| e.dst)
            .collect();
        assert_eq!(
            dsts,
            vec![CallableId::new(0)],
            "the qualifier's module owns the class; edges: {dsts:?}"
        );
    }

    #[test]
    fn python_unqualified_constructor_keeps_the_owner_bucket() {
        // No qualifier on the rewritten receiver (a bare `Sampler()`
        // spelling, or a Strategy 4 return-type match): nothing rules a
        // copy out, and the bucket still fans out to both classes.
        let mut g = Graph::new();
        g.add_file(mk_file(0, "pkg/samplers.py", "python"));
        g.add_file(mk_file(1, "nodes.py", "python"));
        g.add_file(mk_file(2, "pkg/sample.py", "python"));
        let mut m0 =
            mk_callable(0, "sample", "samplers.Sampler.sample", 0, "python", (0, 40));
        m0.kind = CallableKind::Method;
        g.add_callable(m0);
        let mut m1 =
            mk_callable(1, "sample", "nodes.Sampler.sample", 1, "python", (0, 40));
        m1.kind = CallableKind::Method;
        g.add_callable(m1);
        let mut caller = mk_callable(2, "run", "sample.run", 2, "python", (30, 120));
        caller.kind = CallableKind::Method;
        g.add_callable(caller);

        let mut samplers = facts_for(
            0,
            "pkg/samplers.py",
            "python",
            vec![mk_def(
                "sample",
                "samplers.Sampler.sample",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        samplers.packages = vec!["samplers".to_string()];
        let nodes_facts = facts_for(
            1,
            "nodes.py",
            "python",
            vec![mk_def(
                "sample",
                "nodes.Sampler.sample",
                DefVariant::InherentMethod,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let sample_caller = facts_for(
            2,
            "pkg/sample.py",
            "python",
            vec![mk_def(
                "run",
                "sample.run",
                DefVariant::InherentMethod,
                (30, 120),
            )],
            vec![RefRecord {
                name: "sample".into(),
                receiver_hint: "Sampler".into(),
                site_line: 5,
                site_byte: 60,
                ..Default::default()
            }],
            vec![],
        );

        let out = resolve_default(&g, &[samplers, nodes_facts, sample_caller]);
        let dsts: Vec<_> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(2))
            .map(|e| e.dst)
            .collect();
        assert_eq!(dsts.len(), 2, "both copies, no qualifier; edges: {dsts:?}");
    }

    // ---- FINDINGS A1: external module / package heads ----------------
    /// One target callable per entry `(path, qualified name, packages)`
    /// plus a caller file whose single callable `caller_qn` (with the
    /// given bases) holds `refs`; returns the destination qualified names
    /// and the reasons of every unresolved record.
    fn ext_case(
        lang: &str,
        targets: &[(&str, &str, &[&str])],
        caller: (&str, &str, &[&str], &[&str]),
        refs: Vec<RefRecord>,
        imports: Vec<ImportRecord>,
        extra: Vec<FileFacts>,
    ) -> (Vec<String>, Vec<UnresolvedReason>) {
        let simple = |qn: &str| qn.rsplit(['.', ':']).next().unwrap().to_string();
        let mut g = Graph::new();
        let mut facts = Vec::new();
        for (i, (path, qn, pk)) in targets.iter().enumerate() {
            let id = i as u32;
            g.add_file(mk_file(id, path, lang));
            g.add_callable(mk_callable(id, &simple(qn), qn, id, lang, (0, 40)));
            let mut f = facts_for(
                id,
                path,
                lang,
                vec![mk_def(&simple(qn), qn, DefVariant::FreeFunction, (0, 40))],
                vec![],
                vec![],
            );
            f.packages = pk.iter().map(|s| s.to_string()).collect();
            // The Go plugin always records the package clause; the
            // module-scoped lookup keys a package's names by it.
            if lang == "go" {
                f.imports.push(ImportRecord {
                    scope: None,
                    kind: "package-root".into(),
                    path: qn.split('.').next().unwrap_or("").into(),
                    alias: String::new(),
                    site_line: 1,
                    site_byte: 0,
                });
            }
            facts.push(f);
        }
        let (cpath, cqn, cpk, cbases) = caller;
        let cid = targets.len() as u32;
        g.add_file(mk_file(cid, cpath, lang));
        g.add_callable(mk_callable(cid, &simple(cqn), cqn, cid, lang, (30, 400)));
        let mut def = mk_def(&simple(cqn), cqn, DefVariant::InherentMethod, (30, 400));
        def.base_types = cbases.iter().map(|s| s.to_string()).collect();
        let mut f = facts_for(cid, cpath, lang, vec![def], refs, imports);
        f.packages = cpk.iter().map(|s| s.to_string()).collect();
        facts.push(f);
        facts.extend(extra);
        let out = resolve_default(&g, &facts);
        let dsts = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(cid))
            .map(|e| g.callables[&e.dst].qualified_name.clone())
            .collect();
        (dsts, out.unresolved.into_iter().map(|u| u.reason).collect())
    }

    fn call(name: &str, recv: &str) -> RefRecord {
        RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            site_line: 5,
            site_byte: 60,
            ..Default::default()
        }
    }

    fn import(kind: &str, path: &str, alias: &str) -> ImportRecord {
        ImportRecord {
            scope: None,
            kind: kind.into(),
            path: path.into(),
            alias: alias.into(),
            site_line: 1,
            site_byte: 0,
        }
    }

    fn external(module: &str) -> UnresolvedReason {
        UnresolvedReason::ExternalModule {
            module: module.into(),
        }
    }

    #[test]
    fn python_external_module_head_is_never_name_matched() {
        // `import requests; requests.post()` must not reach a workspace
        // `post` the file never imported — it was HIGH before.
        let t: &[(&str, &str, &[&str])] = &[("app/util.py", "app.util.post", &[])];
        let caller = ("app/main.py", "app.main.run", &[][..], &[][..]);
        let (dsts, why) = ext_case(
            "python",
            t,
            caller,
            vec![call("post", "requests")],
            vec![import("import", "requests", "")],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("requests")]);
        // Near miss: the same call through a workspace module alias. The
        // target carries its module name (`app.util`) as every real
        // Python file does — the module-scoped lookup then binds it
        // through the file the import names, not by name across the tree.
        let t_util: &[(&str, &str, &[&str])] =
            &[("app/util.py", "app.util.post", &["app.util"])];
        let (dsts, _) = ext_case(
            "python",
            t_util,
            caller,
            vec![call("post", "u")],
            vec![import("import", "app.util", "u")],
            vec![],
        );
        assert_eq!(dsts, vec!["app.util.post".to_string()]);
    }

    #[test]
    fn python_name_imported_from_a_dependency_does_not_bind_bare() {
        let t: &[(&str, &str, &[&str])] = &[("app/a.py", "app.a.post", &[])];
        let caller = ("app/main.py", "app.main.run", &[][..], &[][..]);
        let (dsts, why) = ext_case(
            "python",
            t,
            caller,
            vec![call("post", "")],
            vec![import("from-import", "requests", "post")],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("requests")]);
        let (dsts, _) = ext_case(
            "python",
            t,
            caller,
            vec![call("post", "")],
            vec![import("from-import", "app.a", "post")],
            vec![],
        );
        assert_eq!(dsts, vec!["app.a.post".to_string()]);
    }

    #[test]
    fn js_dependency_head_refused_workspace_package_kept() {
        let caller = ("src/main.js", "main", &[][..], &[][..]);
        let (dsts, why) = ext_case(
            "javascript",
            &[("src/util.js", "post", &[])],
            caller,
            vec![call("post", "axios")],
            vec![import("from-import", "axios", "default as axios")],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("axios")]);
        // A bare specifier naming a package.json in the tree is the
        // workspace's (a monorepo package).
        let (dsts, _) = ext_case(
            "javascript",
            &[("packages/net/index.js", "post", &["@acme/net"])],
            caller,
            vec![call("post", "net")],
            vec![import("from-import", "@acme/net", "default as net")],
            vec![],
        );
        assert_eq!(dsts, vec!["post".to_string()]);
    }

    #[test]
    fn go_import_outside_every_module_is_external() {
        let caller = ("main.go", "main.run", &["example.com/app"][..], &[][..]);
        let (dsts, why) = ext_case(
            "go",
            &[("util/util.go", "util.IDs.NewString", &["example.com/app"])],
            caller,
            vec![call("NewString", "uuid")],
            vec![import("import", "github.com/google/uuid", "")],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("github.com/google/uuid")]);
        // Same-module package: resolves exactly as before.
        let (dsts, _) = ext_case(
            "go",
            &[(
                "internal/jobs/jobs.go",
                "jobs.SpawnJob",
                &["example.com/app"],
            )],
            caller,
            vec![call("SpawnJob", "jobs")],
            vec![import("import", "example.com/app/internal/jobs", "")],
            vec![],
        );
        assert_eq!(dsts, vec!["jobs.SpawnJob".to_string()]);
    }

    #[test]
    fn java_type_imported_from_a_dependency_is_not_the_local_class() {
        let t: &[(&str, &str, &[&str])] = &[(
            "src/com/acme/util/StringUtils.java",
            "com.acme.util.StringUtils.isBlank",
            &["com.acme.util"],
        )];
        let caller = (
            "src/com/acme/App.java",
            "com.acme.App.run",
            &["com.acme"][..],
            &[][..],
        );
        let (dsts, why) = ext_case(
            "java",
            t,
            caller,
            vec![call("isBlank", "StringUtils")],
            vec![import(
                "import",
                "org.apache.commons.lang3.StringUtils",
                "StringUtils",
            )],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("org.apache.commons.lang3")]);
        let (dsts, _) = ext_case(
            "java",
            t,
            caller,
            vec![call("isBlank", "StringUtils")],
            vec![import("import", "com.acme.util.StringUtils", "StringUtils")],
            vec![],
        );
        assert_eq!(dsts, vec!["com.acme.util.StringUtils.isBlank".to_string()]);
    }

    #[test]
    fn java_package_qualified_receiver_outside_the_tree_is_external() {
        let caller = (
            "src/com/acme/App.java",
            "com.acme.App.run",
            &["com.acme"][..],
            &[][..],
        );
        let (dsts, why) = ext_case(
            "java",
            &[(
                "src/com/acme/util/Helpers.java",
                "com.acme.util.Helpers.compare",
                &["com.acme.util"],
            )],
            caller,
            vec![call("compare", "java.lang.Integer")],
            vec![],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("java.lang")]);
        // A fully-qualified workspace class keeps resolving.
        let (dsts, _) = ext_case(
            "java",
            &[(
                "src/com/acme/jobs/Runner.java",
                "com.acme.jobs.Runner.spawnJob",
                &["com.acme.jobs"],
            )],
            caller,
            vec![call("spawnJob", "com.acme.jobs.Runner")],
            vec![],
            vec![],
        );
        assert_eq!(dsts, vec!["com.acme.jobs.Runner.spawnJob".to_string()]);
    }

    #[test]
    fn java_static_import_does_not_hide_an_inherited_member() {
        // `import static org.junit.Assert.check;` but the caller's base
        // class declares `check`: a member wins over a static import.
        let (dsts, _) = ext_case(
            "java",
            &[(
                "src/com/acme/Base.java",
                "com.acme.Base.check",
                &["com.acme"],
            )],
            (
                "src/com/acme/Child.java",
                "com.acme.Child.run",
                &["com.acme"],
                &["Base"],
            ),
            vec![call("check", "")],
            vec![import("from-import", "org.junit.Assert.check", "check")],
            vec![],
        );
        assert_eq!(dsts, vec!["com.acme.Base.check".to_string()]);
    }

    #[test]
    fn csharp_type_name_reaches_only_visible_namespaces() {
        let t: &[(&str, &str, &[&str])] =
            &[("Util.cs", "Acme.Util.Path.Combine", &["Acme.Util"])];
        let caller = ("App.cs", "Acme.App.Run", &["Acme"][..], &[][..]);
        // `using System.IO;` + `Path.Combine` is System.IO.Path's.
        let (dsts, why) = ext_case(
            "csharp",
            t,
            caller,
            vec![call("Combine", "Path")],
            vec![import("using", "System.IO", "")],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("Path")]);
        // Imported by a `using`, the file's own or its project's.
        let (dsts, _) = ext_case(
            "csharp",
            t,
            caller,
            vec![call("Combine", "Path")],
            vec![import("using", "Acme.Util", "")],
            vec![],
        );
        assert_eq!(dsts, vec!["Acme.Util.Path.Combine".to_string()]);
        let ambient = ImportRecord {
            site_line: 0,
            ..import("using", "Acme.Util", "")
        };
        let (dsts, _) = ext_case(
            "csharp",
            t,
            caller,
            vec![call("Combine", "Path")],
            vec![ambient],
            vec![],
        );
        assert_eq!(dsts, vec!["Acme.Util.Path.Combine".to_string()]);
    }

    #[test]
    fn csharp_fully_qualified_system_receiver_is_external() {
        let (dsts, why) = ext_case(
            "csharp",
            &[("Util.cs", "Acme.Util.Path.GetTempPath", &["Acme.Util"])],
            ("App.cs", "Acme.App.Run", &["Acme"], &[]),
            vec![call("GetTempPath", "System.IO.Path")],
            vec![import("using", "System", "")],
            vec![],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("System")]);
    }

    #[test]
    fn cpp_namespace_declared_nowhere_is_external() {
        let t: &[(&str, &str, &[&str])] = &[("src/util.cpp", "acme::split", &[])];
        let caller = ("src/main.cpp", "main", &[][..], &[][..]);
        let path_call = |recv: &str| RefRecord {
            path_receiver: true,
            ..call("split", recv)
        };
        let (dsts, why) =
            ext_case("cpp", t, caller, vec![path_call("boost")], vec![], vec![]);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("boost")]);
        // A workspace namespace, directly or through a namespace alias.
        let (dsts, _) =
            ext_case("cpp", t, caller, vec![path_call("acme")], vec![], vec![]);
        assert_eq!(dsts, vec!["acme::split".to_string()]);
        let (dsts, _) = ext_case(
            "cpp",
            t,
            caller,
            vec![path_call("a")],
            vec![import("namespace-alias", "acme", "a")],
            vec![],
        );
        assert_eq!(dsts, vec!["acme::split".to_string()]);
        // A variable receiver is not a scope path, whatever its name.
        let (dsts, _) = ext_case(
            "cpp",
            t,
            caller,
            vec![call("split", "boost")],
            vec![],
            vec![],
        );
        assert_eq!(dsts, vec!["acme::split".to_string()]);
    }

    #[test]
    fn cpp_macro_namespace_member_reached_through_an_include_is_kept() {
        // `namespace KWSYS_NAMESPACE {` is spelled `cmsys::` at the call
        // site; no qualified name carries `cmsys`.
        let t: &[(&str, &str, &[&str])] =
            &[("src/kwsys/Tools.hxx", "KWSYS_NAMESPACE::Tools::Exists", &[])];
        let caller = ("src/main.cpp", "main", &[][..], &[][..]);
        let path_call = |recv: &str| RefRecord {
            path_receiver: true,
            ..call("Exists", recv)
        };
        // A class on the path (`Tools`) is the tree's: kept.
        let (dsts, _) = ext_case(
            "cpp",
            t,
            caller,
            vec![path_call("cmsys::Tools")],
            vec![],
            vec![],
        );
        assert_eq!(dsts, vec!["KWSYS_NAMESPACE::Tools::Exists".to_string()]);
        // The member is declared in the file's include closure: kept.
        let (dsts, _) = ext_case(
            "cpp",
            t,
            caller,
            vec![path_call("cmsys")],
            vec![import("include", "kwsys/Tools.hxx", "")],
            vec![],
        );
        assert_eq!(dsts, vec!["KWSYS_NAMESPACE::Tools::Exists".to_string()]);
        // Neither: the head is undeclared and the call refused.
        let (dsts, why) =
            ext_case("cpp", t, caller, vec![path_call("cmsys")], vec![], vec![]);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("cmsys")]);
    }

    // ----------------------------------------------------------------
    // FINDINGS A4/A5: calls through a workspace module bind inside it.
    // FINDINGS A6: a bare call never reaches an unrelated method.
    // ----------------------------------------------------------------

    /// One file of a module-scoped case.
    #[derive(Clone)]
    struct MFile<'a> {
        path: &'a str,
        /// `(qualified name, kind, signature)` of each callable.
        defs: Vec<(&'a str, CallableKind, &'a str)>,
        imports: Vec<ImportRecord>,
        packages: Vec<&'a str>,
        bases: Vec<&'a str>,
    }

    fn mfile<'a>(
        path: &'a str,
        defs: &[&'a str],
        imports: Vec<ImportRecord>,
    ) -> MFile<'a> {
        MFile {
            path,
            defs: defs
                .iter()
                .map(|q| (*q, CallableKind::Function, ""))
                .collect(),
            imports,
            packages: vec![],
            bases: vec![],
        }
    }

    /// Resolve `refs`, written inside the caller's first callable, over
    /// `files` + `caller`. Returns `(dst qualified name, dst path)` per
    /// edge and every unresolved reason.
    fn module_case(
        lang: &str,
        files: Vec<MFile<'_>>,
        caller: MFile<'_>,
        refs: Vec<RefRecord>,
    ) -> (Vec<(String, String)>, Vec<UnresolvedReason>) {
        module_case_with(lang, files, caller, refs, |_| {})
    }

    /// [`module_case`] with the caller's facts adjusted before resolving
    /// (its locals, say).
    fn module_case_with(
        lang: &str,
        files: Vec<MFile<'_>>,
        caller: MFile<'_>,
        refs: Vec<RefRecord>,
        tweak: impl FnOnce(&mut FileFacts),
    ) -> (Vec<(String, String)>, Vec<UnresolvedReason>) {
        let mut tweak = Some(tweak);
        module_case_each(lang, files, caller, refs, |is_caller, _, f| {
            if is_caller && let Some(t) = tweak.take() {
                t(f);
            }
        })
    }

    /// [`module_case`] with every file's facts adjusted before resolving
    /// (`(is the caller, file index, facts)`).
    fn module_case_each(
        lang: &str,
        files: Vec<MFile<'_>>,
        caller: MFile<'_>,
        refs: Vec<RefRecord>,
        mut tweak: impl FnMut(bool, usize, &mut FileFacts),
    ) -> (Vec<(String, String)>, Vec<UnresolvedReason>) {
        let mut g = Graph::new();
        let mut facts = Vec::new();
        let mut all: Vec<MFile<'_>> = files;
        all.push(caller);
        let n = all.len();
        let mut caller_id = CallableId::new(0);
        for (fi, f) in all.into_iter().enumerate() {
            let fid = fi as u32;
            let mut rec = mk_file(fid, f.path, lang);
            rec.test_role =
                cgg_core::classify_test_file(std::path::Path::new(f.path), lang);
            g.add_file(rec);
            let mut defs = Vec::new();
            for (di, (qn, kind, sig)) in f.defs.iter().enumerate() {
                let id = fid * 100 + di as u32;
                let simple = qn.rsplit(['.', ':']).next().unwrap();
                // The caller's first callable encloses every site.
                let range = if fi == n - 1 && di == 0 {
                    (0, 1000)
                } else {
                    (2000 + di as u32 * 10, 2005 + di as u32 * 10)
                };
                let mut c = mk_callable(id, simple, qn, fid, lang, range);
                c.kind = *kind;
                c.signature_hint = (*sig).to_string();
                g.add_callable(c);
                if fi == n - 1 && di == 0 {
                    caller_id = CallableId::new(id);
                }
                let variant = match kind {
                    CallableKind::Method => DefVariant::InherentMethod,
                    _ => DefVariant::FreeFunction,
                };
                let mut d = mk_def(simple, qn, variant, range);
                d.signature_hint = (*sig).to_string();
                d.base_types = f.bases.iter().map(|b| b.to_string()).collect();
                defs.push(d);
            }
            let mut ff = facts_for(
                fid,
                f.path,
                lang,
                defs,
                if fi == n - 1 { refs.clone() } else { vec![] },
                f.imports,
            );
            ff.packages = f.packages.iter().map(|p| p.to_string()).collect();
            tweak(fi == n - 1, fi, &mut ff);
            facts.push(ff);
        }
        let out = resolve_default(&g, &facts);
        let dsts = out
            .edges
            .iter()
            .filter(|e| e.src == caller_id)
            .map(|e| {
                let c = &g.callables[&e.dst];
                (
                    c.qualified_name.clone(),
                    g.files[&c.file].path.to_string_lossy().into_owned(),
                )
            })
            .collect();
        (dsts, out.unresolved.into_iter().map(|u| u.reason).collect())
    }

    #[test]
    fn lua_calls_through_a_require_bind_in_the_required_file_only() {
        // `util.decode()` is the member of the table util.lua defines;
        // `cjson.decode()` is a dependency's (no file of the tree is
        // `cjson`), never the workspace `decode`; a name util.lua does not
        // provide is refused, not matched elsewhere.
        let files = vec![
            mfile(
                "lib/util.lua",
                &["M.decode", "M:encode", "M.sub.deep"],
                vec![],
            ),
            mfile("other.lua", &["N.decode", "N.missing"], vec![]),
        ];
        let caller = mfile(
            "app.lua",
            &["run"],
            vec![
                import("require", "util", "util"),
                import("require", "cjson", "cjson"),
            ],
        );
        let refs = vec![
            call("decode", "util"),
            RefRecord {
                site_byte: 61,
                ..call("encode", "util")
            },
            RefRecord {
                site_byte: 62,
                ..call("decode", "cjson")
            },
            RefRecord {
                site_byte: 63,
                ..call("missing", "util")
            },
            RefRecord {
                site_byte: 64,
                ..call("deep", "util")
            },
        ];
        let (dsts, why) = module_case("lua", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("M.decode", "lib/util.lua"),
                at("M:encode", "lib/util.lua")
            ]
        );
        assert!(why.contains(&external("cjson")), "{why:?}");
        assert!(why.contains(&refused("util")), "{why:?}");
    }

    #[test]
    fn csharp_extension_targets_are_read_from_the_signature() {
        assert_eq!(
            csharp_extension_target("internal static Faker<P> GetFaker(this P _) =>"),
            Some(("P".to_string(), false))
        );
        assert_eq!(
            csharp_extension_target("public static T Or<T>(this T x, T y)"),
            Some(("T".to_string(), true))
        );
        assert_eq!(
            csharp_extension_target(
                "static int N(this System.Collections.IList<int> xs)"
            ),
            Some(("IList".to_string(), false))
        );
        assert_eq!(csharp_extension_target("static int N(int x)"), None);
        assert_eq!(
            csharp_extension_target(
                "public static IB Add<T, [Dyn(DynTypes.Ctors)] TH>(this IB b)"
            ),
            Some(("IB".to_string(), false))
        );
    }

    fn refused(module: &str) -> UnresolvedReason {
        UnresolvedReason::NotInImportedModule {
            module: module.into(),
        }
    }

    fn at(qn: &str, path: &str) -> (String, String) {
        (qn.to_string(), path.to_string())
    }

    /// The A4 near-miss: two modules export `spawnJob`; a call through
    /// the namespace import of one binds to that one only, whichever file
    /// was indexed last — and a named import of the other binds there.
    #[test]
    fn js_module_binding_picks_the_imported_file_in_either_order() {
        for reversed in [false, true] {
            let mut files = vec![
                mfile("src/aaa/svc.js", &["spawnJob"], vec![]),
                mfile("src/zzz/other.js", &["spawnJob"], vec![]),
            ];
            if reversed {
                files.reverse();
            }
            let caller = mfile(
                "src/main.js",
                &["go"],
                vec![
                    import("import", "./aaa/svc", "svc"),
                    import("from-import", "./zzz/other", "spawnJob as z"),
                ],
            );
            let (dsts, why) = module_case(
                "javascript",
                files,
                caller,
                vec![call("spawnJob", "svc"), call("z", "")],
            );
            assert_eq!(
                dsts,
                vec![
                    at("spawnJob", "src/aaa/svc.js"),
                    at("spawnJob", "src/zzz/other.js")
                ],
                "reversed={reversed}"
            );
            assert!(why.is_empty(), "{why:?}");
        }
    }

    /// `module.exports = { run, other: impl2 }`, a module that is
    /// `module.exports = require('./legacy')`, and a decoy defining the
    /// same names.
    #[test]
    fn js_require_follows_commonjs_exports() {
        let files = vec![
            mfile(
                "src/legacy.js",
                &["run", "impl2"],
                vec![import("local-export", "", "run, impl2 as other")],
            ),
            mfile(
                "src/proxy.js",
                &[],
                vec![import("re-export", "./legacy", "*")],
            ),
            mfile("src/zzz/decoy.js", &["run", "other"], vec![]),
        ];
        let caller = mfile(
            "src/main.js",
            &["go"],
            vec![
                import("import", "./legacy", "legacy"),
                import("import", "./proxy", "proxy"),
            ],
        );
        let (dsts, _) = module_case(
            "javascript",
            files,
            caller,
            vec![call("other", "legacy"), call("run", "proxy")],
        );
        assert_eq!(
            dsts,
            vec![at("impl2", "src/legacy.js"), at("run", "src/legacy.js")]
        );
    }

    /// A barrel `index.js`: `export *`, `export { helper as h }`. A name
    /// the barrel does not export is refused, not bound to the decoy.
    #[test]
    fn js_barrel_reexports_are_followed_and_a_missing_name_refused() {
        let files = vec![
            mfile("src/lib/impl.js", &["f"], vec![]),
            mfile("src/lib/util.js", &["helper"], vec![]),
            mfile(
                "src/lib/index.js",
                &[],
                vec![
                    import("re-export", "./impl", "*"),
                    import("re-export", "./util", "helper as h"),
                ],
            ),
            mfile("src/decoy.js", &["f", "h", "missing"], vec![]),
        ];
        let caller = mfile(
            "src/main.js",
            &["go"],
            vec![import("import", "./lib", "lib")],
        );
        let (dsts, why) = module_case(
            "javascript",
            files,
            caller,
            vec![
                call("f", "lib"),
                call("h", "lib"),
                RefRecord {
                    site_byte: 70,
                    ..call("missing", "lib")
                },
            ],
        );
        assert_eq!(
            dsts,
            vec![at("f", "src/lib/impl.js"), at("helper", "src/lib/util.js")]
        );
        assert_eq!(why, vec![refused("./lib")]);
    }

    /// A module whose file is not in the tree: refused, never matched by
    /// name to a same-named function elsewhere.
    #[test]
    fn js_module_without_a_file_is_refused() {
        let files = vec![mfile("src/zzz/decoy.ts", &["gone"], vec![])];
        let caller = mfile(
            "src/main.ts",
            &["go"],
            vec![import("import", "./not-analyzed", "m")],
        );
        let (dsts, why) =
            module_case("typescript", files, caller, vec![call("gone", "m")]);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![refused("./not-analyzed")]);
    }

    fn py(
        path: &'static str,
        module: &'static str,
        defs: &[(&'static str, CallableKind)],
    ) -> MFile<'static> {
        MFile {
            path,
            defs: defs.iter().map(|(q, k)| (*q, *k, "")).collect(),
            imports: vec![],
            packages: vec![module],
            bases: vec![],
        }
    }

    /// FINDINGS A5, Python: `pkg.sub.jobs.Runner().m()` and `from .
    /// import helpers; helpers.f()` bind in the module only; a package
    /// re-export (`from .core import helper` in `__init__.py`) is
    /// followed; a name the module does not provide is refused.
    #[test]
    fn python_module_head_binds_inside_the_module() {
        let method = CallableKind::Method;
        let func = CallableKind::Function;
        let mut init = py("pkg/__init__.py", "pkg", &[]);
        init.imports = vec![import("from-import", ".core", "helper")];
        let files = vec![
            init,
            py("pkg/core.py", "pkg.core", &[("pkg.core.helper", func)]),
            py(
                "pkg/helpers.py",
                "pkg.helpers",
                &[("pkg.helpers.helper_fn", func)],
            ),
            py(
                "pkg/sub/jobs.py",
                "pkg.sub.jobs",
                &[("pkg.sub.jobs.Runner.start_runner", method)],
            ),
            py(
                "other/decoy.py",
                "other.decoy",
                &[
                    ("other.decoy.helper", func),
                    ("other.decoy.helper_fn", func),
                    ("other.decoy.missing", func),
                    ("other.decoy.Runner.start_runner", method),
                ],
            ),
        ];
        let mut caller = py("pkg/main.py", "pkg.main", &[("pkg.main.go", func)]);
        caller.imports = vec![
            import("import", "pkg", ""),
            import("from-import", ".", "helpers"),
        ];
        let refs = vec![
            call("helper", "pkg"),
            RefRecord {
                site_byte: 61,
                ..call("start_runner", "pkg.sub.jobs.Runner()")
            },
            RefRecord {
                site_byte: 62,
                ..call("helper_fn", "helpers")
            },
            RefRecord {
                site_byte: 63,
                ..call("missing", "pkg")
            },
        ];
        let (dsts, why) = module_case("python", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("pkg.core.helper", "pkg/core.py"),
                at("pkg.sub.jobs.Runner.start_runner", "pkg/sub/jobs.py"),
                at("pkg.helpers.helper_fn", "pkg/helpers.py"),
            ]
        );
        assert_eq!(why, vec![refused("pkg")]);
    }

    /// FINDINGS A5, Go: the import path decides between two packages of
    /// one name; a value a package function built (`t, err :=
    /// util.Open()`) and a parameter of a package type reach that
    /// package's type, by the function's declared result.
    #[test]
    fn go_import_path_decides_between_same_named_packages() {
        let pkg = |path: &'static str, ip: &str| MFile {
            path,
            defs: vec![
                ("util.F", CallableKind::Function, "func F() int"),
                ("util.T.M", CallableKind::Method, "func (t *T) M() int"),
                (
                    "util.Open",
                    CallableKind::Function,
                    "func Open(p string) (*T, error)",
                ),
            ],
            imports: vec![
                import("package-root", "util", ""),
                import("package-path", "", ip),
            ],
            packages: vec!["example.com/app"],
            bases: vec![],
        };
        for reversed in [false, true] {
            let mut files = vec![
                pkg("internal/a/util/util.go", "example.com/app/internal/a/util"),
                pkg("internal/b/util/util.go", "example.com/app/internal/b/util"),
            ];
            if reversed {
                files.reverse();
            }
            let caller = MFile {
                path: "main.go",
                defs: vec![("main.main", CallableKind::Function, "func main()")],
                imports: vec![
                    import("package-root", "main", ""),
                    import("import", "example.com/app/internal/a/util", ""),
                ],
                packages: vec!["example.com/app"],
                bases: vec![],
            };
            let refs = vec![
                call("F", "util"),
                RefRecord {
                    site_byte: 61,
                    ..call("M", "util.Open()")
                },
                RefRecord {
                    site_byte: 62,
                    ..call("M", "util.T")
                },
            ];
            let (dsts, why) = module_case("go", files, caller, refs);
            let a = "internal/a/util/util.go";
            assert_eq!(
                dsts,
                vec![at("util.F", a), at("util.T.M", a), at("util.T.M", a)],
                "reversed={reversed}"
            );
            assert!(why.is_empty(), "{why:?}");
        }
    }

    /// FINDINGS A6, PHP: a bare `collect()` is a function call; the
    /// method `Dates::collect` is not in scope for it, while a free
    /// function of the same name is.
    #[test]
    fn php_bare_call_reaches_functions_never_methods() {
        let files = vec![
            MFile {
                path: "src/Dates.php",
                defs: vec![
                    ("Dates::helper", CallableKind::Method, ""),
                    ("Dates::collect", CallableKind::Method, ""),
                ],
                imports: vec![],
                packages: vec![],
                bases: vec![],
            },
            mfile("src/helpers.php", &["helper"], vec![]),
        ];
        let caller = MFile {
            path: "src/App.php",
            defs: vec![("App::run", CallableKind::Method, "")],
            imports: vec![import("use", "App\\Util\\Dates", "")],
            packages: vec![],
            bases: vec![],
        };
        let refs = vec![
            call("helper", ""),
            RefRecord {
                site_byte: 61,
                ..call("collect", "")
            },
        ];
        let (dsts, _) = module_case("php", files, caller, refs);
        assert_eq!(dsts, vec![at("helper", "src/helpers.php")]);
    }

    /// FINDINGS A6, Java: a bare `g()` reaches the calling class's own
    /// base, never the same-named method of an unrelated class.
    #[test]
    fn java_bare_call_reaches_bases_not_unrelated_classes() {
        let m = CallableKind::Method;
        let files = vec![
            MFile {
                path: "src/p/Base.java",
                defs: vec![("p.Base.g", m, "")],
                imports: vec![],
                packages: vec!["p"],
                bases: vec![],
            },
            MFile {
                path: "src/p/Other.java",
                defs: vec![("p.Other.g", m, ""), ("p.Other.h", m, "")],
                imports: vec![],
                packages: vec!["p"],
                bases: vec![],
            },
        ];
        let caller = MFile {
            path: "src/p/A.java",
            defs: vec![("p.A.f", m, "")],
            imports: vec![import("import", "java.util.List", "")],
            packages: vec!["p"],
            bases: vec!["Base"],
        };
        let refs = vec![
            call("g", ""),
            RefRecord {
                site_byte: 61,
                ..call("h", "")
            },
        ];
        let (dsts, _) = module_case("java", files, caller, refs);
        assert_eq!(dsts, vec![at("p.Base.g", "src/p/Base.java")]);
    }

    /// FINDINGS A6, Go: a bare call reaches its own package — the files
    /// of the calling directory — never a same-named function of another
    /// package (`setRun` in `secret/set` is not `alias/set`'s).
    #[test]
    fn go_bare_call_stays_in_its_package() {
        let go_file = |path: &'static str| MFile {
            path,
            defs: vec![("set.setRun", CallableKind::Function, "func setRun() error")],
            imports: vec![import("package-root", "set", "")],
            packages: vec!["example.com/app"],
            bases: vec![],
        };
        for reversed in [false, true] {
            let mut files = vec![
                go_file("pkg/cmd/alias/set/set.go"),
                go_file("pkg/cmd/secret/set/set.go"),
            ];
            if reversed {
                files.reverse();
            }
            let caller = MFile {
                path: "pkg/cmd/secret/set/set_test.go",
                defs: vec![("set.TestSet", CallableKind::Function, "func TestSet()")],
                imports: vec![
                    import("package-root", "set", ""),
                    import("import", "testing", ""),
                ],
                packages: vec!["example.com/app"],
                bases: vec![],
            };
            let (dsts, _) = module_case("go", files, caller, vec![call("setRun", "")]);
            assert_eq!(
                dsts,
                vec![at("set.setRun", "pkg/cmd/secret/set/set.go")],
                "reversed={reversed}"
            );
        }
    }

    /// A workspace package imported by name (`@std/assert`) is its own
    /// directory: its entry module (Deno's `mod.ts` here) and that
    /// module's re-exports, not every file whose path ends in `assert`.
    #[test]
    fn js_workspace_package_resolves_through_its_root() {
        let pkg = |path: &'static str,
                   defs: &[&'static str],
                   mut imports: Vec<ImportRecord>| {
            // The plugin records the package each file belongs to.
            imports.push(import("package-name", "", "@std/assert"));
            MFile {
                path,
                defs: defs
                    .iter()
                    .map(|d| (*d, CallableKind::Function, ""))
                    .collect(),
                imports,
                packages: vec!["@std/assert"],
                bases: vec![],
            }
        };
        let files = vec![
            pkg("assert/assert.ts", &["assert"], vec![]),
            pkg("assert/equals.ts", &["assertEquals"], vec![]),
            pkg(
                "assert/mod.ts",
                &[],
                vec![import("re-export", "./equals.ts", "*")],
            ),
            mfile("expect/_assert_equals.ts", &["assertEquals"], vec![]),
        ];
        let caller = mfile(
            "collections/filter_keys_test.ts",
            &["test"],
            vec![import("from-import", "@std/assert", "assertEquals")],
        );
        let (dsts, why) =
            module_case("typescript", files, caller, vec![call("assertEquals", "")]);
        assert_eq!(dsts, vec![at("assertEquals", "assert/equals.ts")]);
        assert!(why.is_empty(), "{why:?}");
    }

    /// `useThing().get()`: a call on what an imported *function* returned
    /// is not a path into the module, so module-scoped resolution leaves
    /// it to the resolver's other readings rather than refusing it.
    #[test]
    fn a_call_on_an_imported_functions_result_is_not_refused() {
        let files = vec![mfile("src/hooks.js", &["useThing"], vec![])];
        let caller = mfile(
            "src/main.js",
            &["go"],
            vec![import("from-import", "./hooks", "useThing")],
        );
        let (_, why) =
            module_case("javascript", files, caller, vec![call("get", "useThing()")]);
        assert!(
            !why.iter()
                .any(|w| matches!(w, UnresolvedReason::NotInImportedModule { .. })),
            "{why:?}"
        );
    }

    /// A6 keeps what Java lets a bare name reach through a static import:
    /// `import static q.TestUtils.*;` and `import static q.TestUtils.single;`
    /// name members of another class, and those calls stay bound — the
    /// single import exactly, though a same-named method exists elsewhere.
    #[test]
    fn java_static_imports_reach_members_of_another_class() {
        let m = CallableKind::Method;
        let files = vec![
            MFile {
                path: "src/q/TestUtils.java",
                defs: vec![("q.TestUtils.helper", m, ""), ("q.TestUtils.single", m, "")],
                imports: vec![],
                packages: vec!["q"],
                bases: vec![],
            },
            MFile {
                path: "src/r/Other.java",
                defs: vec![("r.Other.single", m, "")],
                imports: vec![],
                packages: vec!["r"],
                bases: vec![],
            },
        ];
        let caller = MFile {
            path: "src/p/B.java",
            defs: vec![("p.B.f", m, "")],
            imports: vec![
                import("from-import", "q.TestUtils", "*"),
                import("from-import", "q.TestUtils.single", "single"),
            ],
            packages: vec!["p"],
            bases: vec![],
        };
        let refs = vec![
            call("helper", ""),
            RefRecord {
                site_byte: 61,
                ..call("single", "")
            },
        ];
        let (dsts, _) = module_case("java", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("q.TestUtils.helper", "src/q/TestUtils.java"),
                at("q.TestUtils.single", "src/q/TestUtils.java"),
            ]
        );
    }

    /// A6 keeps dispatch: a bare `step()` in a base class reaches the
    /// override in a class derived from it (the base often declares it
    /// abstractly), never the same-named method of an unrelated class.
    #[test]
    fn java_bare_call_reaches_overrides_in_derived_classes() {
        let m = CallableKind::Method;
        let files = vec![
            MFile {
                path: "src/p/Impl.java",
                defs: vec![("p.Impl.step", m, "")],
                imports: vec![],
                packages: vec!["p"],
                bases: vec!["Base"],
            },
            MFile {
                path: "src/p/Other.java",
                defs: vec![("p.Other.step", m, "")],
                imports: vec![],
                packages: vec!["p"],
                bases: vec![],
            },
        ];
        let caller = MFile {
            path: "src/p/Base.java",
            defs: vec![("p.Base.run", m, "")],
            imports: vec![import("import", "java.util.List", "")],
            packages: vec!["p"],
            bases: vec![],
        };
        let (dsts, _) = module_case("java", files, caller, vec![call("step", "")]);
        assert_eq!(dsts, vec![at("p.Impl.step", "src/p/Impl.java")]);
    }

    /// `module.exports = new SettingsHelpers(…)` with the class required
    /// from another file: a member call through the module is the
    /// class's method, followed through the import.
    #[test]
    fn js_commonjs_instance_export_reaches_its_class() {
        let files = vec![
            MFile {
                path: "svc/helpers/settings-helpers.js",
                defs: vec![("SettingsHelpers.getEmail", CallableKind::Method, "")],
                imports: vec![import("local-export", "", "SettingsHelpers as default")],
                packages: vec![],
                bases: vec![],
            },
            mfile(
                "svc/helpers/index.js",
                &[],
                vec![
                    import("import", "./settings-helpers", "SettingsHelpers"),
                    import("local-export", "", "SettingsHelpers as default"),
                ],
            ),
            mfile("other/decoy.js", &["getEmail"], vec![]),
        ];
        let caller = mfile(
            "svc/email/wrapper.js",
            &["go"],
            vec![import("import", "../helpers", "settingsHelpers")],
        );
        let (dsts, why) = module_case(
            "javascript",
            files,
            caller,
            vec![call("getEmail", "settingsHelpers")],
        );
        assert_eq!(
            dsts,
            vec![at(
                "SettingsHelpers.getEmail",
                "svc/helpers/settings-helpers.js"
            )]
        );
        assert!(why.is_empty(), "{why:?}");
    }

    /// A path alias that matches the same module in two projects
    /// (`web/` and its copy `web-old/`) resolves to the one nearest the
    /// importing file, not to neither.
    #[test]
    fn js_alias_prefers_the_module_nearest_the_importer() {
        let files = vec![
            mfile("web/src/backend/Api.ts", &["getItems"], vec![]),
            mfile("web-old/src/backend/Api.js", &["getItems"], vec![]),
        ];
        let caller = mfile(
            "web/src/pages/List.tsx",
            &["render"],
            vec![import("import", "@/backend/Api", "Api")],
        );
        let (dsts, _) =
            module_case("typescript", files, caller, vec![call("getItems", "Api")]);
        assert_eq!(dsts, vec![at("getItems", "web/src/backend/Api.ts")]);
    }

    // ---- WS4 review classes (R1–R8): refuse only when decisive. ----

    fn go_pkg_file(
        path: &'static str,
        pkg: &'static str,
        ip: &'static str,
        defs: Vec<(&'static str, CallableKind, &'static str)>,
        mut extra: Vec<ImportRecord>,
    ) -> MFile<'static> {
        let mut imports = vec![
            import("package-root", pkg, ""),
            import("package-path", "", ip),
        ];
        imports.append(&mut extra);
        MFile {
            path,
            defs,
            imports,
            packages: vec!["example.com/app"],
            bases: vec![],
        }
    }

    fn go_caller(imports: Vec<ImportRecord>) -> MFile<'static> {
        let mut all = vec![import("package-root", "main", "")];
        all.extend(imports);
        MFile {
            path: "main.go",
            defs: vec![("main.main", CallableKind::Function, "func main()")],
            imports: all,
            packages: vec!["example.com/app"],
            bases: vec![],
        }
    }

    fn refusals(why: &[UnresolvedReason]) -> usize {
        why.iter()
            .filter(|w| matches!(w, UnresolvedReason::NotInImportedModule { .. }))
            .count()
    }

    /// R2 (Go): `ttl.CacheDefault.Int()` goes through a package-level
    /// variable, so a miss keeps the other readings; `ttl.Missing()` —
    /// the package itself as the receiver — is still refused.
    #[test]
    fn go_package_variable_receiver_is_not_refused() {
        let files = vec![go_pkg_file(
            "ttl/ttl.go",
            "ttl",
            "example.com/app/ttl",
            vec![(
                "ttl.Duration.Int",
                CallableKind::Method,
                "func (d Duration) Int() int",
            )],
            vec![],
        )];
        let caller = go_caller(vec![import("import", "example.com/app/ttl", "")]);
        let refs = vec![
            call("Int", "ttl.CacheDefault"),
            RefRecord {
                site_byte: 61,
                ..call("Missing", "ttl")
            },
        ];
        let (dsts, why) = module_case("go", files, caller, refs);
        // Duck typing (the pre-WS4 reading) still finds `Duration.Int`.
        assert_eq!(dsts, vec![at("ttl.Duration.Int", "ttl/ttl.go")]);
        assert_eq!(refusals(&why), 0, "{why:?}");
    }

    /// R3 (Go): a value a package function returns is typed by the
    /// function's declared result: a type of another workspace package is
    /// looked up there, one of a dependency is filed as external.
    #[test]
    fn go_result_type_of_another_package_or_a_dependency() {
        let files = vec![
            go_pkg_file(
                "idv/idv.go",
                "idv",
                "example.com/app/idv",
                vec![("idv.Provider.Verify", CallableKind::Method, "")],
                vec![],
            ),
            go_pkg_file(
                "svc/svc.go",
                "svc",
                "example.com/app/svc",
                vec![
                    (
                        "svc.GetIdv",
                        CallableKind::Function,
                        "func GetIdv() idv.Provider",
                    ),
                    (
                        "svc.GetStore",
                        CallableKind::Function,
                        "func GetStore() (oss.Store, error)",
                    ),
                    ("svc.Local.Verify", CallableKind::Method, ""),
                ],
                vec![
                    import("import", "example.com/app/idv", ""),
                    import("import", "github.com/ext/oss", ""),
                ],
            ),
        ];
        let caller = go_caller(vec![import("import", "example.com/app/svc", "")]);
        let refs = vec![
            call("Verify", "svc.GetIdv()"),
            RefRecord {
                site_byte: 61,
                ..call("Verify", "svc.GetStore()")
            },
        ];
        let (dsts, why) = module_case("go", files, caller, refs);
        assert_eq!(dsts, vec![at("idv.Provider.Verify", "idv/idv.go")]);
        assert_eq!(why, vec![external("github.com/ext/oss")]);
    }

    /// R6 (Go): a bare call is the calling package's own, however many
    /// other packages declare the name.
    #[test]
    fn go_bare_call_binds_in_its_own_package_first() {
        let mut files = Vec::new();
        for d in ["a", "b", "c", "d", "e", "f", "g", "h", "i"] {
            let path: &'static str = match d {
                "a" => "cmd/a/list/list.go",
                "b" => "cmd/b/list/list.go",
                "c" => "cmd/c/list/list.go",
                "d" => "cmd/d/list/list.go",
                "e" => "cmd/e/list/list.go",
                "f" => "cmd/f/list/list.go",
                "g" => "cmd/g/list/list.go",
                "h" => "cmd/h/list/list.go",
                _ => "cmd/i/list/list.go",
            };
            files.push(go_pkg_file(
                path,
                "list",
                "example.com/app/cmd/x/list",
                vec![(
                    "list.listRun",
                    CallableKind::Function,
                    "func listRun() error",
                )],
                vec![],
            ));
        }
        let caller = MFile {
            path: "cmd/a/list/list_test.go",
            defs: vec![("list.TestList", CallableKind::Function, "func TestList()")],
            imports: vec![
                import("package-root", "list", ""),
                import("import", "testing", ""),
            ],
            packages: vec!["example.com/app"],
            bases: vec![],
        };
        let (dsts, _) = module_case("go", files, caller, vec![call("listRun", "")]);
        assert_eq!(dsts, vec![at("list.listRun", "cmd/a/list/list.go")]);
    }

    /// R2 (Python): `wif._refresher.stop()` goes through a module-level
    /// instance — not refused; `wif.missing()` still is.
    #[test]
    fn python_module_level_value_receiver_is_not_refused() {
        let files = vec![
            py("pkg/__init__.py", "pkg", &[]),
            py(
                "pkg/wif.py",
                "pkg.wif",
                &[("pkg.wif._Refresher.stop", CallableKind::Method)],
            ),
        ];
        let mut caller = py("main.py", "main", &[("main.go", CallableKind::Function)]);
        caller.imports = vec![import("from-import", "pkg", "wif")];
        let refs = vec![
            call("stop", "wif._refresher"),
            RefRecord {
                site_byte: 61,
                ..call("stop", "wif")
            },
        ];
        let (_, why) = module_case("python", files, caller, refs);
        assert_eq!(why, vec![refused("pkg.wif")]);
    }

    /// R2/R4 (JS/TS): a property path (`welcome.api.isActive()`), a
    /// default export cgg cannot name, and a builder chain off `new X()`
    /// keep the other readings; `plain.missing()` through a namespace
    /// binding is still refused.
    #[test]
    fn js_values_and_chains_are_not_refused() {
        let files = vec![
            mfile("src/welcome.js", &["Api.isActive"], vec![]),
            mfile(
                "src/resize.ts",
                &["createResizeObserver"],
                vec![import("local-export", "", "<value> as default")],
            ),
            mfile("src/plain.js", &["run"], vec![]),
            mfile(
                "src/builder.js",
                &["Builder.withTeam", "Builder.build"],
                vec![],
            ),
            mfile("src/zzz/decoy.js", &["missing"], vec![]),
        ];
        let caller = mfile(
            "src/main.js",
            &["go"],
            vec![
                import("import", "./welcome", "welcome"),
                import("from-import", "./resize", "default as resizeObserver"),
                import("import", "./plain", "plain"),
                import("from-import", "./builder", "Builder"),
            ],
        );
        let refs = vec![
            call("isActive", "welcome.api"),
            RefRecord {
                site_byte: 61,
                ..call("subscribe", "resizeObserver")
            },
            RefRecord {
                site_byte: 62,
                ..call("build", "new Builder({}).withTeam(1)")
            },
            RefRecord {
                site_byte: 63,
                ..call("missing", "plain")
            },
        ];
        let (_, why) = module_case("javascript", files, caller, refs);
        assert_eq!(refusals(&why), 1, "{why:?}");
        assert!(why.contains(&refused("./plain")), "{why:?}");
    }

    /// R5: an alias whose suffix matches the module in two places binds to
    /// the one that provides the name; and a package's root comes from the
    /// files that belong to it, not from another package's tsconfig key of
    /// the same name.
    #[test]
    fn js_alias_copies_and_package_roots() {
        let mut lib = mfile(
            "packages/lib/markdown.ts",
            &["markdownToSafeHTML"],
            vec![import("package-name", "", "@calcom/lib")],
        );
        lib.packages = vec!["@calcom/lib"];
        let mut atoms = mfile(
            "packages/atoms/lib/markdown.ts",
            &["markdownToSafeHTML"],
            vec![import("package-name", "", "@calcom/atoms")],
        );
        atoms.packages = vec!["@calcom/atoms", "@calcom/lib"];
        let files = vec![
            lib,
            atoms,
            mfile("web/src/support/ui.tsx", &["renderWithProviders"], vec![]),
            mfile(
                "web/test/support/ui.tsx",
                &["mockGetBoundingClientRect"],
                vec![],
            ),
        ];
        let caller = mfile(
            "web/src/card.spec.tsx",
            &["t"],
            vec![
                import("from-import", "@calcom/lib/markdown", "markdownToSafeHTML"),
                import("from-import", "@/support/ui", "mockGetBoundingClientRect"),
            ],
        );
        let refs = vec![
            call("markdownToSafeHTML", ""),
            RefRecord {
                site_byte: 61,
                ..call("mockGetBoundingClientRect", "")
            },
        ];
        let (dsts, why) = module_case("typescript", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("markdownToSafeHTML", "packages/lib/markdown.ts"),
                at("mockGetBoundingClientRect", "web/test/support/ui.tsx"),
            ]
        );
        assert!(why.is_empty(), "{why:?}");
    }

    /// R8: copies of one qualified name. The copy in the imported module
    /// wins (Erlang `-import(lists, …)` is not `lists1`); copies with no
    /// evidence for one bind nothing (two same-directory OCaml `k`).
    #[test]
    fn copies_of_a_name_need_evidence() {
        let files = vec![
            mfile("stdlib/lists.erl", &["lists:filter"], vec![]),
            mfile("test_data/a/lists1.erl", &["lists1:filter"], vec![]),
            mfile("test_data/b/lists1.erl", &["lists1:filter"], vec![]),
        ];
        let caller = mfile(
            "tools/xref.erl",
            &["xref:run"],
            vec![import("import", "lists", "")],
        );
        let (dsts, _) = module_case("erlang", files, caller, vec![call("filter", "")]);
        assert_eq!(dsts, vec![at("lists:filter", "stdlib/lists.erl")]);

        let files = vec![
            mfile("src/fiber/src/scheduler.ml", &["k"], vec![]),
            mfile("src/fiber/src/stream.ml", &["k"], vec![]),
        ];
        let caller = mfile(
            "src/fiber/src/core.ml",
            &["run"],
            vec![import("open", "Fiber", "")],
        );
        let (dsts, _) = module_case("ocaml", files, caller, vec![call("k", "")]);
        assert!(dsts.is_empty(), "{dsts:?}");
    }

    /// R8 through a module alias: `Type.fromInterned()` with `const Type =
    /// @import("Type.zig")` is `Type.zig`'s copy; `matcher.expect()` for a
    /// module no workspace file is binds none of the copies.
    #[test]
    fn module_alias_copies_need_evidence() {
        let files = vec![
            mfile("src/Type.zig", &["fromInterned"], vec![]),
            mfile("src/Value.zig", &["fromInterned"], vec![]),
        ];
        let caller = mfile(
            "src/Sema.zig",
            &["field"],
            vec![import("import", "Type.zig", "Type")],
        );
        let (dsts, _) =
            module_case("zig", files, caller, vec![call("fromInterned", "Type")]);
        assert_eq!(dsts, vec![at("fromInterned", "src/Type.zig")]);

        let files = vec![
            mfile("lib/a/widget_tester.dart", &["expect"], vec![]),
            mfile("lib/b/shell_test.dart", &["expect"], vec![]),
        ];
        let caller = mfile(
            "test/x_test.dart",
            &["main"],
            vec![import("import", "package:matcher/matcher.dart", "matcher")],
        );
        let (dsts, _) =
            module_case("dart", files, caller, vec![call("expect", "matcher")]);
        assert!(dsts.is_empty(), "{dsts:?}");
    }

    /// `module.exports = { doExport: require('./exporter') }` then
    /// `m.doExport()` calls the exporter module's default; and a module
    /// that defines the name somewhere (`this.searchByName = …` in a
    /// constructor function) is not proof of absence, so the call is not
    /// refused.
    #[test]
    fn js_namespace_member_called_and_nested_definitions() {
        let files = vec![
            mfile(
                "src/exporter/exporter.js",
                &["exports"],
                vec![import("local-export", "", "exports as default")],
            ),
            mfile(
                "src/exporter/index.js",
                &[],
                vec![import("re-export", "./exporter", "* as doExport")],
            ),
            mfile(
                "src/Card.js",
                &["CardLibrary.searchByName"],
                vec![import("local-export", "", "<value> as default")],
            ),
            mfile("src/zzz/decoy.js", &["doExport", "searchByName"], vec![]),
        ];
        let caller = mfile(
            "src/backup.js",
            &["backup"],
            vec![
                import("import", "./exporter", "exporter"),
                import("import", "./Card", "card"),
            ],
        );
        let refs = vec![
            call("doExport", "exporter"),
            RefRecord {
                site_byte: 61,
                ..call("searchByName", "card")
            },
        ];
        let (dsts, why) = module_case("javascript", files, caller, refs);
        assert!(
            dsts.contains(&at("exports", "src/exporter/exporter.js")),
            "{dsts:?}"
        );
        assert_eq!(refusals(&why), 0, "{why:?}");
    }

    // ----------------------------------------------------------------
    // Round 2 (R9–R16): shadows, overload sets, exports maps, external
    // labels, Zig own declarations, Erlang `m:f`, F#/Dart bare calls.
    // ----------------------------------------------------------------

    /// R9 (Go): a parameter or local named like an import binding is the
    /// receiver inside its scope — `c.JSON()` with `c *app.RequestContext`
    /// in a file importing `c ".../client"` is not refused as a miss in
    /// `client`. Outside that scope the import is the receiver again.
    #[test]
    fn go_local_shadowing_an_import_alias_is_not_refused() {
        let files = vec![
            go_pkg_file(
                "pkg/app/client/client.go",
                "client",
                "example.com/app/pkg/app/client",
                vec![("client.Do", CallableKind::Function, "func Do()")],
                vec![],
            ),
            go_pkg_file(
                "pkg/app/ctx.go",
                "app",
                "example.com/app/pkg/app",
                vec![(
                    "app.RequestContext.JSON",
                    CallableKind::Method,
                    "func (c *RequestContext) JSON(code int)",
                )],
                vec![],
            ),
        ];
        let caller = go_caller(vec![
            import("import", "example.com/app/pkg/app/client", "c"),
            import("import", "example.com/app/pkg/app", ""),
        ]);
        let refs = vec![
            call("JSON", "c"),
            RefRecord {
                site_byte: 61,
                ..call("JSON", "c")
            },
        ];
        let (dsts, why) = module_case_with("go", files, caller, refs, |f| {
            // `c` is a local over bytes 0..61 only.
            for (ty, at) in [(LOCAL_SHADOW_MARK, 0), ("", 61)] {
                f.local_types.push(cgg_core::LocalType {
                    var_name: "c".into(),
                    type_name: ty.into(),
                    scope_byte: at,
                    type_module: String::new(),
                });
            }
        });
        // Inside the scope: the pre-WS4 reading (the method by name).
        assert_eq!(
            dsts,
            vec![at("app.RequestContext.JSON", "pkg/app/ctx.go")],
            "{why:?}"
        );
        // Near miss: past the scope `c` is the package again, and the
        // package has no `JSON`.
        assert_eq!(why, vec![refused("example.com/app/pkg/app/client")]);
    }

    const LOCAL_SHADOW_MARK: &str = "<local>";

    /// R10 (Java): a bare call to an overloaded method of the caller's
    /// base class, or of a class imported `import static q.C.*`, binds the
    /// whole overload set — never an unrelated class's same-named method.
    #[test]
    fn java_overload_sets_through_bases_and_static_wildcards() {
        let m = CallableKind::Method;
        let files = vec![
            MFile {
                path: "src/p/BaseQueryTest.java",
                defs: vec![
                    ("p.BaseQueryTest.testQuery", m, "void testQuery(String sql)"),
                    (
                        "p.BaseQueryTest.testQuery",
                        m,
                        "void testQuery(String sql, int n)",
                    ),
                ],
                imports: vec![],
                packages: vec!["p"],
                bases: vec![],
            },
            MFile {
                path: "src/q/CookieUtil.java",
                defs: vec![
                    (
                        "q.CookieUtil.add",
                        m,
                        "static void add(StringBuilder b, String n, long v)",
                    ),
                    (
                        "q.CookieUtil.add",
                        m,
                        "static void add(StringBuilder b, String n, String v)",
                    ),
                ],
                imports: vec![],
                packages: vec!["q"],
                bases: vec![],
            },
            MFile {
                path: "src/r/Other.java",
                defs: vec![("r.Other.testQuery", m, ""), ("r.Other.add", m, "")],
                imports: vec![],
                packages: vec!["r"],
                bases: vec![],
            },
        ];
        let caller = MFile {
            path: "src/p/ArraysQueryTest.java",
            defs: vec![("p.ArraysQueryTest.testArrays", m, "")],
            imports: vec![import("from-import", "q.CookieUtil", "*")],
            packages: vec!["p"],
            bases: vec!["BaseQueryTest"],
        };
        let refs = vec![
            call("testQuery", ""),
            RefRecord {
                site_byte: 61,
                ..call("add", "")
            },
        ];
        let (dsts, _) = module_case("java", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("p.BaseQueryTest.testQuery", "src/p/BaseQueryTest.java"),
                at("p.BaseQueryTest.testQuery", "src/p/BaseQueryTest.java"),
                at("q.CookieUtil.add", "src/q/CookieUtil.java"),
                at("q.CookieUtil.add", "src/q/CookieUtil.java"),
            ]
        );
    }

    /// R11: a package's `exports` map names the file a sub-path specifier
    /// reaches (`@std/assert/instance-of` → `instance_of.ts`), though no
    /// file is spelled like it.
    #[test]
    fn js_exports_map_subpath_names_its_file() {
        let files = vec![
            MFile {
                path: "assert/instance_of.ts",
                defs: vec![("assertInstanceOf", CallableKind::Function, "")],
                imports: vec![
                    import("package-name", "", "@std/assert"),
                    import("package-export", "", "@std/assert/instance-of"),
                ],
                packages: vec!["@std/assert"],
                bases: vec![],
            },
            mfile("zzz/instance_of.ts", &["assertInstanceOf"], vec![]),
        ];
        let caller = mfile(
            "expect/_matchers.ts",
            &["toBeInstanceOf"],
            vec![import(
                "from-import",
                "@std/assert/instance-of",
                "assertInstanceOf",
            )],
        );
        let (dsts, why) = module_case(
            "typescript",
            files,
            caller,
            vec![call("assertInstanceOf", "")],
        );
        assert_eq!(
            dsts,
            vec![at("assertInstanceOf", "assert/instance_of.ts")],
            "{why:?}"
        );
    }

    /// R12: a bare specifier names a package unless a path alias says
    /// otherwise. `next/navigation` is a dependency even when the tree
    /// has a `next/` directory and a `navigation.ts` elsewhere — external,
    /// never that file's `redirect`. A workspace package re-exporting a
    /// dependency (`export default dayjs` of `import dayjs from "dayjs"`)
    /// labels the call with the dependency. An alias (`@/lib/…`) still
    /// matches by suffix.
    #[test]
    fn js_bare_specifiers_name_packages_not_lookalike_files() {
        let files = vec![
            mfile("src/next/config.ts", &["config"], vec![]),
            mfile("src/lib/navigation.ts", &["redirect"], vec![]),
            // A lookalike of the dependency's function, never its target.
            mfile("src/zzz/dayjs.ts", &["dayjs"], vec![]),
            MFile {
                path: "packages/dayjs/index.ts",
                defs: vec![],
                imports: vec![
                    import("package-name", "", "@scope/dayjs"),
                    import("from-import", "dayjs", "default as dayjs"),
                    import("local-export", "", "dayjs as default"),
                ],
                packages: vec!["@scope/dayjs"],
                bases: vec![],
            },
        ];
        let caller = mfile(
            "src/app/page.ts",
            &["page"],
            vec![
                import("from-import", "next/navigation", "redirect"),
                import("from-import", "@scope/dayjs", "default as dayjs"),
                import("from-import", "@/lib/navigation", "redirect as go"),
            ],
        );
        let refs = vec![
            call("redirect", ""),
            RefRecord {
                site_byte: 61,
                ..call("dayjs", "")
            },
            RefRecord {
                site_byte: 62,
                ..call("go", "")
            },
        ];
        let (dsts, why) = module_case("typescript", files, caller, refs);
        assert_eq!(
            dsts,
            vec![at("redirect", "src/lib/navigation.ts")],
            "{why:?}"
        );
        assert!(why.contains(&external("next/navigation")), "{why:?}");
        assert!(why.contains(&external("dayjs")), "{why:?}");
        assert_eq!(refusals(&why), 0, "{why:?}");
    }

    /// R12 (Go): in module mode an import path no `go.mod` covers is a
    /// dependency, even with a package directory of the same name.
    #[test]
    fn go_stdlib_import_named_like_a_workspace_directory_is_external() {
        let files = vec![go_pkg_file(
            "internal/reflect/reflect.go",
            "reflect",
            "example.com/app/internal/reflect",
            vec![(
                "reflect.DeepEqual",
                CallableKind::Function,
                "func DeepEqual()",
            )],
            vec![],
        )];
        let caller = go_caller(vec![import("import", "reflect", "")]);
        let (dsts, why) =
            module_case("go", files, caller, vec![call("DeepEqual", "reflect")]);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(why, vec![external("reflect")]);
    }

    /// JS: a module whose value cgg cannot read (`module.exports = {
    /// ...spread }`, `export default router` of a local variable) is no
    /// proof a name is absent; `module.exports = require('./m')` carries
    /// `./m`'s value, class instance included; a relative module cgg did
    /// not analyze (`types.d.ts`) refuses only `mod.f()`.
    #[test]
    fn js_unreadable_values_are_not_proof_of_absence() {
        let m = CallableKind::Method;
        let files = vec![
            mfile(
                "core/utils/index.js",
                &[],
                vec![import("local-export", "", "<value> as default")],
            ),
            mfile(
                "core/router.js",
                &[],
                vec![import("local-export", "", "router as default")],
            ),
            MFile {
                path: "core/importer/import-manager.js",
                defs: vec![("ImportManager.getExtensions", m, "")],
                imports: vec![import("local-export", "", "ImportManager as default")],
                packages: vec![],
                bases: vec![],
            },
            mfile(
                "core/importer/index.js",
                &[],
                vec![import("re-export", "./import-manager", "*, default")],
            ),
            mfile("zzz/decoy.js", &["addTable", "get"], vec![]),
        ];
        let caller = mfile(
            "core/migrations/run.js",
            &["run"],
            vec![
                import("from-import", "../utils", "addTable"),
                import("import", "../router", "router"),
                import("import", "../importer", "ImportManager"),
                import("from-import", "../types", "Props"),
            ],
        );
        let refs = vec![
            call("addTable", ""),
            RefRecord {
                site_byte: 61,
                ..call("get", "router")
            },
            RefRecord {
                site_byte: 62,
                ..call("getExtensions", "ImportManager")
            },
            RefRecord {
                site_byte: 63,
                ..call("render", "Props")
            },
        ];
        let (dsts, why) = module_case("javascript", files, caller, refs);
        assert!(
            dsts.contains(&at(
                "ImportManager.getExtensions",
                "core/importer/import-manager.js"
            )),
            "{dsts:?}"
        );
        assert_eq!(refusals(&why), 0, "{why:?}");
    }

    /// The near miss of the above: a module whose exports cgg reads in
    /// full, a default class without a constructor, and a namespace call
    /// into an unanalyzed relative module are still decisive.
    #[test]
    fn js_readable_modules_stay_decisive() {
        let m = CallableKind::Method;
        let files = vec![
            mfile("core/utils/index.js", &["other"], vec![]),
            MFile {
                path: "core/templates/email.js",
                defs: vec![("Email.getPayload", m, "")],
                imports: vec![import("local-export", "", "Email as default")],
                packages: vec![],
                bases: vec![],
            },
            mfile("zzz/decoy.js", &["addTable", "dbget"], vec![]),
        ];
        let caller = mfile(
            "core/migrations/run.js",
            &["run"],
            vec![
                import("from-import", "../utils", "addTable"),
                import("from-import", "../templates/email", "default as Email"),
                import("import", "../gone", "gone"),
            ],
        );
        let refs = vec![
            call("addTable", ""),
            RefRecord {
                site_byte: 61,
                ..call("Email", "")
            },
            RefRecord {
                site_byte: 62,
                ..call("dbget", "gone")
            },
        ];
        let (dsts, why) = module_case("javascript", files, caller, refs);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert!(why.contains(&refused("../utils")), "{why:?}");
        assert!(why.contains(&refused("../gone")), "{why:?}");
        assert!(
            why.iter()
                .any(|w| matches!(w, UnresolvedReason::ClassWithoutExplicitInit)),
            "{why:?}"
        );
    }

    /// R13 (Zig): `const addRunArtifact = link.addRunArtifact;` names the
    /// file `link` is; a name the calling file declares itself is never
    /// bound to another file's copy.
    #[test]
    fn zig_member_aliases_and_own_declarations() {
        let files = vec![
            mfile("test/link/link.zig", &["addRunArtifact"], vec![]),
            mfile("lib/std/Build.zig", &["addRunArtifact", "pack"], vec![]),
            mfile("lib/std/crypto/ml_dsa.zig", &["pack"], vec![]),
        ];
        let caller = mfile(
            "test/link/macho.zig",
            &["testAll", "pack"],
            vec![
                import("import", "link.zig", "link"),
                import("import", "std", "std"),
                import("alias", "link.addRunArtifact", "addRunArtifact"),
            ],
        );
        let refs = vec![
            call("addRunArtifact", ""),
            RefRecord {
                site_byte: 61,
                ..call("pack", "")
            },
        ];
        let (dsts, _) = module_case("zig", files, caller, refs);
        assert!(
            dsts.contains(&at("addRunArtifact", "test/link/link.zig")),
            "{dsts:?}"
        );
        assert!(
            !dsts
                .iter()
                .any(|(q, p)| q == "pack" && p != "test/link/macho.zig"),
            "{dsts:?}"
        );
        assert!(
            !dsts.contains(&at("addRunArtifact", "lib/std/Build.zig")),
            "{dsts:?}"
        );
    }

    /// R17 (Java): a bare call in a nested class reaches its own class by
    /// qualified owner — never every same-named nested class (`_Fields`)
    /// elsewhere. Near miss: the caller's own overload set still fans out.
    #[test]
    fn java_bare_member_is_the_qualified_calling_class() {
        let m = CallableKind::Method;
        let files = vec![MFile {
            path: "gen/Supervisor.java",
            defs: vec![
                ("gen.Supervisor.A._Fields.find", m, ""),
                ("gen.Supervisor.B._Fields.find", m, ""),
                ("gen.Supervisor.A._Fields.put", m, ""),
            ],
            imports: vec![],
            packages: vec!["gen"],
            bases: vec![],
        }];
        let caller = MFile {
            path: "gen/Nimbus.java",
            defs: vec![
                ("gen.Nimbus.A._Fields.orThrow", m, ""),
                ("gen.Nimbus.A._Fields.find", m, ""),
                ("gen.Nimbus.B._Fields.find", m, ""),
                ("gen.Nimbus.A._Fields.put", m, "void put(int a)"),
                ("gen.Nimbus.A._Fields.put", m, "void put(String a)"),
            ],
            imports: vec![],
            packages: vec!["gen"],
            bases: vec![],
        };
        let refs = vec![
            call("find", ""),
            RefRecord {
                site_byte: 61,
                ..call("put", "")
            },
        ];
        let (dsts, _) = module_case("java", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("gen.Nimbus.A._Fields.find", "gen/Nimbus.java"),
                at("gen.Nimbus.A._Fields.put", "gen/Nimbus.java"),
                at("gen.Nimbus.A._Fields.put", "gen/Nimbus.java"),
            ]
        );
    }

    /// R18 (C#/Java): copies of one class (a sample vendored several
    /// times) — the caller's copy, the one beside it, wins. Near miss: two
    /// copies equally far from the caller are ambiguous, refused and
    /// recorded, never both bound.
    #[test]
    fn class_copies_narrow_to_the_callers_copy() {
        let m = CallableKind::Method;
        let copy = |path: &'static str| MFile {
            path,
            defs: vec![("Samples.Form1.InitializeComponent", m, "")],
            imports: vec![],
            packages: vec!["Samples"],
            bases: vec![],
        };
        let caller = |path: &'static str| MFile {
            path,
            defs: vec![("Samples.Form1.Form1", CallableKind::Constructor, "")],
            imports: vec![],
            packages: vec!["Samples"],
            bases: vec![],
        };
        let files = vec![copy("a/Form1.Designer.cs"), copy("b/Form1.Designer.cs")];
        let (dsts, _) = module_case(
            "csharp",
            files,
            caller("a/Form1.cs"),
            vec![call("InitializeComponent", "")],
        );
        assert_eq!(
            dsts,
            vec![at(
                "Samples.Form1.InitializeComponent",
                "a/Form1.Designer.cs"
            )]
        );
        let files = vec![copy("a/Form1.Designer.cs"), copy("b/Form1.Designer.cs")];
        let (dsts, unresolved) = module_case(
            "csharp",
            files,
            caller("c/Form1.cs"),
            vec![call("InitializeComponent", "")],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert!(!unresolved.is_empty(), "a refusal is recorded");
    }

    /// R20 (Java): a bare call to a method a derived class overrides is a
    /// virtual call — the declaration and its overrides, as the bare-name
    /// fan-out bound them before, never the declaration alone (which left
    /// every override looking uncalled). Over the fan-out cap it is
    /// refused and recorded. Near miss: an inherited overload set nothing
    /// overrides binds whole (R10).
    #[test]
    fn java_bare_call_to_an_overridden_member_reaches_the_overrides() {
        let m = CallableKind::Method;
        let decl = || MFile {
            path: "src/p/ActionSetDecl.java",
            defs: vec![("p.ActionSet.addOne", m, "")],
            imports: vec![],
            packages: vec!["p"],
            bases: vec![],
        };
        let sub = |path: &'static str, qn: &'static str| MFile {
            path,
            defs: vec![(qn, m, "")],
            imports: vec![],
            packages: vec!["p"],
            bases: vec!["ActionSet"],
        };
        let caller = || MFile {
            path: "src/p/ActionSet.java",
            defs: vec![("p.ActionSet.add", m, "")],
            imports: vec![],
            packages: vec!["p"],
            bases: vec![],
        };
        let files = vec![sub("src/p/Empty.java", "p.Empty.addOne"), decl()];
        let (dsts, _) = module_case("java", files, caller(), vec![call("addOne", "")]);
        assert_eq!(
            dsts,
            vec![
                at("p.ActionSet.addOne", "src/p/ActionSetDecl.java"),
                at("p.Empty.addOne", "src/p/Empty.java"),
            ]
        );

        // Near miss: from a subclass, `this` is never a sibling — the
        // inherited declaration, not the sibling's override.
        let files = vec![sub("src/p/Empty.java", "p.Empty.addOne"), decl()];
        let child = MFile {
            path: "src/p/Child.java",
            defs: vec![("p.Child.run", m, "")],
            imports: vec![],
            packages: vec!["p"],
            bases: vec!["ActionSet"],
        };
        let (dsts, _) = module_case("java", files, child, vec![call("addOne", "")]);
        assert_eq!(
            dsts,
            vec![at("p.ActionSet.addOne", "src/p/ActionSetDecl.java")]
        );

        let mut files = vec![decl()];
        for (path, qn) in [
            ("src/p/S1.java", "p.S1.addOne"),
            ("src/p/S2.java", "p.S2.addOne"),
            ("src/p/S3.java", "p.S3.addOne"),
            ("src/p/S4.java", "p.S4.addOne"),
            ("src/p/S5.java", "p.S5.addOne"),
        ] {
            files.push(sub(path, qn));
        }
        let (dsts, unresolved) =
            module_case("java", files, caller(), vec![call("addOne", "")]);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(
            unresolved,
            vec![UnresolvedReason::FanoutCapExceeded { candidates: 6 }]
        );

        let files = vec![MFile {
            path: "src/p/PlainBase.java",
            defs: vec![
                ("p.PlainBase.helper", m, "void helper(int a)"),
                ("p.PlainBase.helper", m, "void helper(String a)"),
            ],
            imports: vec![],
            packages: vec!["p"],
            bases: vec![],
        }];
        let caller = MFile {
            path: "src/p/Plain.java",
            defs: vec![("p.Plain.run", m, "")],
            imports: vec![],
            packages: vec!["p"],
            bases: vec!["PlainBase"],
        };
        let (dsts, _) = module_case("java", files, caller, vec![call("helper", "")]);
        assert_eq!(
            dsts,
            vec![
                at("p.PlainBase.helper", "src/p/PlainBase.java"),
                at("p.PlainBase.helper", "src/p/PlainBase.java"),
            ]
        );
    }

    /// R19 (Zig): `const assert = std.debug.assert;` where `std` is not in
    /// the tree is a call into the dependency — external, never a
    /// workspace `assert`. Near miss: where the module is in the tree
    /// (`lib/std/testing.zig`), the alias is followed to it.
    #[test]
    fn zig_alias_of_a_dependency_is_external_and_of_the_tree_is_followed() {
        let files = vec![mfile(
            "src/clients/java/src/jni_tests.zig",
            &["assert"],
            vec![],
        )];
        let caller = mfile(
            "src/vsr.zig",
            &["run"],
            vec![
                import("import", "std", "std"),
                import("alias", "std.debug.assert", "assert"),
            ],
        );
        let (dsts, unresolved) =
            module_case("zig", files, caller, vec![call("assert", "")]);
        assert!(dsts.is_empty(), "{dsts:?}");
        assert_eq!(unresolved, vec![external("std")]);

        let files = vec![
            mfile("lib/std/std.zig", &["init"], vec![]),
            mfile("lib/std/testing.zig", &["expect"], vec![]),
            mfile("lib/other/expect.zig", &["expect"], vec![]),
        ];
        let caller = mfile(
            "test/behavior.zig",
            &["checkIt"],
            vec![
                import("import", "std", "std"),
                import("alias", "std.testing.expect", "expect"),
            ],
        );
        let (dsts, _) = module_case("zig", files, caller, vec![call("expect", "")]);
        assert_eq!(dsts, vec![at("expect", "lib/std/testing.zig")]);
    }

    /// R14 (Erlang): `m:f(…)` binds module `m`'s `f` — the shipped copy
    /// when test data keeps another, the clause of the call's arity —
    /// never another module's `f`.
    #[test]
    fn erlang_remote_call_binds_its_module_only() {
        let files = vec![
            MFile {
                path: "lib/asn1/src/asn1ct_gen_per.erl",
                defs: vec![
                    (
                        "asn1ct_gen_per:gen_dec_prim",
                        CallableKind::Function,
                        "gen_dec_prim(A) -> a",
                    ),
                    (
                        "asn1ct_gen_per:gen_dec_prim",
                        CallableKind::Function,
                        "gen_dec_prim(A, B) -> b",
                    ),
                ],
                imports: vec![],
                packages: vec![],
                bases: vec![],
            },
            mfile(
                "lib/dialyzer/test/r9c_SUITE_data/src/asn1/asn1ct_gen_per.erl",
                &["asn1ct_gen_per:gen_dec_prim"],
                vec![],
            ),
            mfile(
                "lib/asn1/src/asn1ct_gen_ber_bin_v2.erl",
                &["asn1ct_gen_ber_bin_v2:gen_dec_prim"],
                vec![],
            ),
        ];
        let caller = mfile(
            "lib/ssl/src/user.erl",
            &["user:run"],
            vec![import("include", "x.hrl", "")],
        );
        let refs = vec![RefRecord {
            arity: Some(2),
            ..call("asn1ct_gen_per:gen_dec_prim", "asn1ct_gen_per")
        }];
        let (dsts, _) = module_case("erlang", files, caller, refs);
        assert_eq!(
            dsts,
            vec![at(
                "asn1ct_gen_per:gen_dec_prim",
                "lib/asn1/src/asn1ct_gen_per.erl"
            )]
        );
    }

    /// R15 (F#): a bare call is never a type's member, wherever that type
    /// is declared; the opened module's function is.
    #[test]
    fn fsharp_bare_call_never_reaches_a_member() {
        let files = vec![
            MFile {
                path: "tests/Resolver/Generators.fs",
                defs: vec![("PackageTypes.PackageName", CallableKind::Method, "")],
                imports: vec![],
                packages: vec![],
                bases: vec![],
            },
            mfile("src/Core/Domain.fs", &["Paket.Domain.PackageName"], vec![]),
        ];
        let caller = mfile(
            "tests/Resolver/PropertyTests.fs",
            &["PropertyTests.check"],
            vec![import("open", "Paket.Domain", "")],
        );
        let (dsts, _) =
            module_case("fsharp", files, caller, vec![call("PackageName", "")]);
        assert!(
            !dsts.contains(&at(
                "PackageTypes.PackageName",
                "tests/Resolver/Generators.fs"
            )),
            "{dsts:?}"
        );
    }

    /// R16 (Dart): an import scopes bare names to the file it names. A
    /// same-named function in some other file whose path merely contains
    /// `fixtures` (`shell/common/fixtures/…`) is not it; the imported
    /// file's own function is. WS14: a name a prefixed import brings in
    /// is reached only through the prefix, and a name no workspace import
    /// provides comes from a dependency (`package:test`) — refused as
    /// external, never matched by name.
    #[test]
    fn dart_bare_call_needs_an_imported_file() {
        let files = vec![
            mfile(
                "shell/common/fixtures/shell_test.dart",
                &["expect", "load"],
                vec![],
            ),
            mfile("tools/pkg/configs/test/fixtures.dart", &["load"], vec![]),
        ];
        for (prefix, want) in [
            ("", vec![at("load", "tools/pkg/configs/test/fixtures.dart")]),
            ("fixtures", vec![]),
        ] {
            let caller = mfile(
                "tools/pkg/configs/test/loader_test.dart",
                &["main"],
                vec![
                    import("import", "package:test/test.dart", ""),
                    import("import", "fixtures.dart", prefix),
                ],
            );
            let mut refs = vec![
                call("expect", ""),
                RefRecord {
                    site_byte: 61,
                    ..call("load", "")
                },
            ];
            if !prefix.is_empty() {
                refs.push(RefRecord {
                    site_byte: 71,
                    ..call("load", prefix)
                });
            }
            let (dsts, why) = module_case("dart", files.clone(), caller, refs);
            let mut want = want;
            if !prefix.is_empty() {
                want.push(at("load", "tools/pkg/configs/test/fixtures.dart"));
            }
            assert_eq!(dsts, want, "prefix {prefix:?}: {dsts:?}");
            assert!(why.contains(&external("package:test/test.dart")), "{why:?}");
        }
    }

    /// WS14 (Dart): `package:<name>/x.dart` names `<root>/lib/x.dart` of
    /// the pubspec declaring `<name>`, and an import reaches what that
    /// library exports, filtered by `show` / `hide`.
    #[test]
    fn dart_package_uris_exports_and_combinators() {
        let pkg = |path: &'static str, defs: &[&'static str], imports| MFile {
            packages: vec!["pkg_a"],
            ..mfile(path, defs, imports)
        };
        let files = vec![
            pkg(
                "pkg_a/lib/pkg_a.dart",
                &[],
                vec![
                    import("package-root", "pkg_a", ""),
                    import("export", "src/helpers.dart", ""),
                    import("show", "src/helpers.dart", "helperOne"),
                    import("export", "src/other.dart", ""),
                ],
            ),
            pkg(
                "pkg_a/lib/src/helpers.dart",
                &["helperOne", "helperTwo"],
                vec![import("package-root", "pkg_a", "")],
            ),
            pkg(
                "pkg_a/lib/src/other.dart",
                &["otherFn"],
                vec![import("package-root", "pkg_a", "")],
            ),
            // A decoy every import misses.
            mfile("tool/helpers.dart", &["helperTwo"], vec![]),
        ];
        let caller = mfile(
            "app/test/main_test.dart",
            &["main"],
            vec![import("import", "package:pkg_a/pkg_a.dart", "")],
        );
        let refs = vec![
            call("helperOne", ""),
            RefRecord {
                site_byte: 21,
                ..call("otherFn", "")
            },
            RefRecord {
                site_byte: 41,
                ..call("helperTwo", "")
            },
        ];
        let (dsts, _) = module_case("dart", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("helperOne", "pkg_a/lib/src/helpers.dart"),
                at("otherFn", "pkg_a/lib/src/other.dart"),
            ],
            "{dsts:?}"
        );
    }

    /// WS14 (goal a): a bare call through a parameter or local is the
    /// value's, never another file's same-named function; the same name
    /// out of the binding's scope still resolves as before.
    #[test]
    fn a_local_binding_is_never_matched_across_files() {
        let files = vec![mfile("src/util.js", &["cb"], vec![])];
        let caller = mfile(
            "src/main.js",
            &["main"],
            vec![import("from-import", "./other", "x")],
        );
        let refs = vec![
            call("cb", ""),
            RefRecord {
                site_byte: 600,
                ..call("cb", "")
            },
        ];
        let (dsts, why) = module_case_with("javascript", files, caller, refs, |f| {
            f.locals = vec![cgg_core::LocalBinding {
                name: "cb".into(),
                start_byte: 0,
                end_byte: 100,
                decl_byte: 0,
                param: false,
            }];
        });
        // Byte 0 is inside the binding; byte 600 (still in `main`) is not.
        assert_eq!(dsts, vec![at("cb", "src/util.js")], "{dsts:?}");
        assert!(why.contains(&UnresolvedReason::ShadowedByLocal), "{why:?}");
    }

    /// WS14 (PHP): `X::m()` is the method of the class `X` names through
    /// the file's namespace and `use` table; a dependency's class of the
    /// same short name is external; `parent::m()` is the base's; `f()` is
    /// the namespace's function, else the global one.
    #[test]
    fn php_namespaces_and_use_tables_decide_the_class() {
        let pkg = |path: &'static str, ns: &'static str, defs: &[&'static str]| {
            mfile(path, defs, vec![import("package", ns, "")])
        };
        let files = vec![
            pkg(
                "src/Util/Uuid.php",
                "Acme\\Util",
                &["Uuid::fromString", "helper"],
            ),
            pkg("src/Other/Uuid.php", "Acme\\Other", &["Uuid::fromString"]),
            pkg("src/Other/Base.php", "Acme\\Other", &["Base::boot"]),
        ];
        let caller = MFile {
            bases: vec!["Base"],
            ..mfile(
                "app/Main.php",
                &["Main::boot"],
                vec![
                    import("package", "App", ""),
                    import("use", "Acme\\Util\\Uuid", ""),
                    import("use", "Vendor\\Lib\\Uuid", "VUuid"),
                    import("use", "Acme\\Util\\helper", ""),
                    import("use", "Acme\\Other\\Base", ""),
                ],
            )
        };
        let refs = vec![
            call("fromString", "Uuid"),
            RefRecord {
                site_byte: 21,
                ..call("fromString", "VUuid")
            },
            RefRecord {
                site_byte: 41,
                ..call("helper", "")
            },
            RefRecord {
                site_byte: 61,
                ..call("boot", "parent")
            },
        ];
        let (dsts, why) = module_case("php", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("Uuid::fromString", "src/Util/Uuid.php"),
                at("helper", "src/Util/Uuid.php"),
                at("Base::boot", "src/Other/Base.php"),
            ],
            "{dsts:?}"
        );
        assert!(why.contains(&external("vendor\\lib\\uuid")), "{why:?}");
    }

    /// WS14 (Zig): a path through file-level `@import`s reaches the
    /// function the last file declares; a module a build script declares
    /// is the tree's, whatever its root file is called (`@import("xev")`
    /// → `src/main.zig`); a module the tree does not hold is external.
    #[test]
    fn zig_import_paths_and_build_modules() {
        let files = vec![
            mfile(
                "build.zig",
                &["build"],
                vec![import("zig-module", "src/main.zig", "xev")],
            ),
            mfile(
                "src/main.zig",
                &[],
                vec![import("import", "loop.zig", "loop")],
            ),
            mfile("src/loop.zig", &["run"], vec![]),
            mfile("src/other/loop.zig", &["run"], vec![]),
        ];
        let caller = mfile(
            "examples/basic.zig",
            &["main"],
            vec![
                import("import", "xev", "xev"),
                import("import", "std", "std"),
            ],
        );
        let refs = vec![
            call("run", "xev.loop"),
            RefRecord {
                site_byte: 21,
                ..call("run", "std.loop")
            },
        ];
        let (dsts, why) = module_case("zig", files, caller, refs);
        assert_eq!(dsts, vec![at("run", "src/loop.zig")], "{dsts:?}");
        assert!(why.contains(&external("std")), "{why:?}");

        // `pub const checksum = @import("vsr/checksum.zig").checksum;` in
        // `vsr.zig`: `vsr.checksum()` is that file's function, not a
        // same-named one elsewhere.
        let files = vec![
            mfile(
                "src/vsr.zig",
                &[],
                vec![import(
                    "import-member",
                    "vsr/checksum.zig#checksum",
                    "checksum",
                )],
            ),
            mfile("src/vsr/checksum.zig", &["checksum"], vec![]),
            mfile("src/other/checksum.zig", &["checksum"], vec![]),
        ];
        let caller = mfile(
            "src/testing/storage.zig",
            &["check"],
            vec![import("import", "../vsr.zig", "vsr")],
        );
        let (dsts, _) = module_case("zig", files, caller, vec![call("checksum", "vsr")]);
        assert_eq!(
            dsts,
            vec![at("checksum", "src/vsr/checksum.zig")],
            "{dsts:?}"
        );
    }

    /// WS14b (Zig): a receiver typed as a container (`s.close()` with
    /// `s: *Surface`, `Surface = @import("surface.zig").Surface`) reaches
    /// the member that container declares, not a same-named method of
    /// another container in the same or another file; a name the
    /// container does not declare is refused. A call on a type
    /// function's result through a dependency is external.
    #[test]
    fn zig_container_typed_receiver_reaches_its_member() {
        let files = vec![
            // `pub const Surface = struct { fn close }` and
            // `pub const Window = struct { fn close }` in one file.
            mfile("src/surface.zig", &["close", "close"], vec![]),
            mfile("src/other.zig", &["close", "missing", "init"], vec![]),
        ];
        let caller = mfile(
            "src/split_tree.zig",
            &["closeActive"],
            vec![
                import("import-member", "surface.zig#Surface", "Surface"),
                import("import", "std", "std"),
            ],
        );
        let refs = vec![
            call("close", "Surface"),
            RefRecord {
                site_byte: 30,
                ..call("missing", "Surface")
            },
            RefRecord {
                site_byte: 40,
                ..call("init", "std.array_list.Managed(T)")
            },
        ];
        let spans = |is_caller: bool, fi: usize, f: &mut FileFacts| {
            if !is_caller && fi == 0 {
                // Defs of a non-caller file sit at 2000.. and 2010...
                f.type_spans = vec![
                    cgg_core::TypeSpan {
                        name: "Surface".into(),
                        start_byte: 1990,
                        end_byte: 2008,
                        ..Default::default()
                    },
                    cgg_core::TypeSpan {
                        name: "Window".into(),
                        start_byte: 2008,
                        end_byte: 2020,
                        ..Default::default()
                    },
                ];
            }
        };
        let (dsts, why) =
            module_case_each("zig", files.clone(), caller.clone(), refs, spans);
        assert_eq!(dsts.len(), 1, "{dsts:?} {why:?}");
        assert_eq!(dsts[0].1, "src/surface.zig", "{dsts:?}");
        assert!(why.contains(&refused("Surface")), "{why:?}");
        assert!(why.contains(&external("std")), "{why:?}");
        // Near miss: without the container spans the same call is not
        // bound to either `close` by name.
        let (dsts, _) = module_case("zig", files, caller, vec![call("close", "Surface")]);
        assert!(dsts.is_empty(), "{dsts:?}");
    }

    /// WS14b (Perl): `$self->m()` on the caller's invocant is the caller
    /// package's `m`, else the first up its bases (depth-first); with
    /// the chain leaving the tree it is external. A same-named sub of an
    /// unrelated package is never the callee, and a receiver that is not
    /// the invocant keeps the old reading.
    #[test]
    fn perl_invocant_call_reaches_the_package_and_its_bases() {
        let files = vec![
            mfile(
                "lib/My/Domain.pm",
                &["My::Domain::is_public", "My::Domain::base_only"],
                vec![import("perl-package", "My::Domain", "")],
            ),
            mfile(
                "lib/My/Other.pm",
                &[
                    "My::Other::is_public",
                    "My::Other::base_only",
                    "My::Other::render",
                ],
                vec![import("perl-package", "My::Other", "")],
            ),
        ];
        let caller = mfile(
            "lib/My/Domain/Void.pm",
            &["My::Domain::Void::status"],
            vec![
                import("perl-package", "My::Domain::Void", ""),
                import("perl-isa", "My::Domain", "My::Domain::Void"),
                import("perl-isa", "Ext::Base", "My::Domain::Void"),
            ],
        );
        let inv = |name: &str, at: u32| RefRecord {
            invocant: true,
            site_byte: at,
            ..call(name, "$self")
        };
        let refs = vec![inv("base_only", 10), inv("render", 20)];
        let (dsts, why) = module_case("perl", files.clone(), caller.clone(), refs);
        assert_eq!(
            dsts,
            vec![at("My::Domain::base_only", "lib/My/Domain.pm")],
            "{dsts:?}"
        );
        assert!(why.contains(&external("Ext::Base")), "{why:?}");
        // Near miss: not the invocant — not bound through the bases.
        let (dsts, _) = module_case("perl", files, caller, vec![call("base_only", "$x")]);
        assert!(
            !dsts.contains(&at("My::Domain::base_only", "lib/My/Domain.pm"))
                || dsts.len() > 1,
            "{dsts:?}"
        );
    }

    /// WS14b (PHP): a global function declared in several files none of
    /// which the caller's include chain reaches binds to the one
    /// unconditional definition when every other copy is a conditional
    /// fallback (`if (!function_exists(…))`); with two unconditional
    /// copies it stays refused.
    #[test]
    fn php_unconditional_definition_beats_guarded_fallbacks() {
        let files = vec![
            mfile("inc/cache.php", &["get_multi", "dup"], vec![]),
            mfile("inc/compat.php", &["get_multi"], vec![]),
            mfile("admin/noop.php", &["dup"], vec![]),
        ];
        let caller = mfile("lib/client.php", &["run"], vec![]);
        let refs = vec![
            call("get_multi", ""),
            RefRecord {
                site_byte: 70,
                ..call("dup", "")
            },
        ];
        let (dsts, _) =
            module_case_each("php", files, caller, refs, |is_caller, fi, f| {
                if !is_caller && fi == 1 {
                    f.definitions[0].conditional = true;
                }
            });
        assert_eq!(dsts, vec![at("get_multi", "inc/cache.php")], "{dsts:?}");
    }

    /// WS14b (Scala): a bare call inherited through `extends QueryTest`
    /// reaches the `QueryTest` the caller's file imports, not a same-named
    /// trait of another package, nor the companion object's member.
    #[test]
    fn scala_base_is_resolved_through_the_declaring_files_imports() {
        let ts = |name: &str, kind: &str, pkg: &str, bases: &[&str], s: u32, e: u32| {
            cgg_core::TypeSpan {
                name: name.into(),
                start_byte: s,
                end_byte: e,
                kind: kind.into(),
                bases: bases.iter().map(|b| b.to_string()).collect(),
                package: pkg.into(),
                ..Default::default()
            }
        };
        let files = vec![
            // trait QueryTest { def check }  /  object QueryTest { def check }
            mfile(
                "core/QueryTest.scala",
                &["QueryTest::check", "QueryTest::check"],
                vec![],
            ),
            mfile("connect/QueryTest.scala", &["QueryTest::check"], vec![]),
        ];
        let caller = mfile(
            "hive/Suite.scala",
            &["Suite::run"],
            vec![import("import", "org.ex.sql.QueryTest", "")],
        );
        let (dsts, _) = module_case_each(
            "scala",
            files,
            caller,
            vec![call("check", "")],
            |is_caller, fi, f| {
                f.type_spans = match (is_caller, fi) {
                    (true, _) => vec![ts(
                        "Suite",
                        "class",
                        "org.ex.sql.hive",
                        &["QueryTest"],
                        0,
                        1000,
                    )],
                    (false, 0) => vec![
                        ts("QueryTest", "trait", "org.ex.sql", &[], 1990, 2008),
                        ts("QueryTest", "object", "org.ex.sql", &[], 2008, 2020),
                    ],
                    _ => vec![ts(
                        "QueryTest",
                        "class",
                        "org.ex.sql.connect",
                        &[],
                        1990,
                        2008,
                    )],
                };
            },
        );
        assert_eq!(
            dsts,
            vec![at("QueryTest::check", "core/QueryTest.scala")],
            "{dsts:?}"
        );

        // N1: a bare name an explicit import brings in from a package the
        // tree does not declare is external, not a workspace `render`.
        let files = vec![mfile("ui/Other.scala", &["Other::render"], vec![])];
        let caller = mfile(
            "ui/Page.scala",
            &["Page::show"],
            vec![import("import", "org.json4s.JsonMethods.render", "")],
        );
        let (dsts, why) = module_case_each(
            "scala",
            files,
            caller,
            vec![call("render", "")],
            |is_caller, _, f| {
                f.type_spans = if is_caller {
                    vec![ts("Page", "class", "org.ex.ui", &[], 0, 1000)]
                } else {
                    vec![ts("Other", "class", "org.ex.ui", &[], 1990, 2008)]
                };
            },
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        assert!(
            why.contains(&external("org.json4s.JsonMethods.render")),
            "{why:?}"
        );
    }

    /// WS14 (Scala): a bare call reaches the calling class, its bases and
    /// an object `import a.Owner._` names — never an unrelated class's
    /// member (`assert` is not `SubmitRestProtocolMessage::assert`).
    #[test]
    fn scala_bare_call_reaches_bases_and_imported_objects_only() {
        let files = vec![
            mfile("core/Message.scala", &["Message::assert"], vec![]),
            mfile("core/Helpers.scala", &["Helpers::helper"], vec![]),
            mfile("core/Base.scala", &["Base::log"], vec![]),
        ];
        let caller = MFile {
            bases: vec!["Base"],
            ..mfile(
                "core/Suite.scala",
                &["Suite::test"],
                vec![import("import", "org.acme.Helpers._", "")],
            )
        };
        let refs = vec![
            call("assert", ""),
            RefRecord {
                site_byte: 21,
                ..call("helper", "")
            },
            RefRecord {
                site_byte: 41,
                ..call("log", "")
            },
        ];
        let (dsts, _) = module_case("scala", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("Helpers::helper", "core/Helpers.scala"),
                at("Base::log", "core/Base.scala"),
            ],
            "{dsts:?}"
        );
    }

    /// WS14 (Elixir): a bare call reaches the calling module and the
    /// modules it `import`s or `use`s (options after the module name
    /// ignored) — not another module's same-named function.
    #[test]
    fn elixir_bare_call_reaches_its_module_and_imports() {
        let files = vec![
            mfile(
                "lib/query_builder.ex",
                &["Stats.QueryBuilder::from"],
                vec![],
            ),
            mfile("lib/helpers.ex", &["App.Helpers::h"], vec![]),
        ];
        let caller = mfile(
            "lib/goals.ex",
            &["App.Goals::a"],
            vec![
                import("import", "Ecto.Query", ""),
                import("import", "App.Helpers, only: [h: 1]", ""),
            ],
        );
        let refs = vec![
            call("from", ""),
            RefRecord {
                site_byte: 21,
                ..call("h", "")
            },
        ];
        let (dsts, _) = module_case("elixir", files, caller, refs);
        assert_eq!(
            dsts,
            vec![at("App.Helpers::h", "lib/helpers.ex")],
            "{dsts:?}"
        );
    }

    /// WS12: a typed owner lookup that reaches several template
    /// specializations binds to the one the receiver writes exactly, and
    /// otherwise is a fan-out like any other: refused over the cap and
    /// recorded as `fanout-cap-exceeded`, kept under it.
    #[test]
    fn template_specializations_respect_the_fanout_cap() {
        let big: Vec<String> = ["A", "B", "C", "D", "E", "F", "G"]
            .iter()
            .map(|t| format!("dap::TypeOf<{t}>::type"))
            .collect();
        let big: Vec<&str> = big.iter().map(String::as_str).collect();
        let small = ["dap::Small<A>::get", "dap::Small<B>::get"];
        let files = vec![
            mfile("src/types.cpp", &big, vec![]),
            mfile("src/small.cpp", &small, vec![]),
        ];
        let caller = mfile("src/use.cpp", &["dap::use"], vec![]);
        let at_byte = |name: &str, recv: &str, b: u32| RefRecord {
            path_receiver: true,
            site_byte: b,
            ..call(name, recv)
        };
        let refs = vec![
            at_byte("type", "TypeOf<T>", 10),
            at_byte("type", "TypeOf<A>", 20),
            at_byte("get", "Small<T>", 30),
        ];
        let (dsts, why) = module_case("cpp", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("dap::TypeOf<A>::type", "src/types.cpp"),
                at("dap::Small<A>::get", "src/small.cpp"),
                at("dap::Small<B>::get", "src/small.cpp"),
            ],
            "{dsts:?}"
        );
        assert!(
            why.contains(&UnresolvedReason::FanoutCapExceeded { candidates: 7 }),
            "{why:?}"
        );

        // Near miss: a receiver written without template arguments is
        // every specialization, the generic impl included, not just the
        // owner spelled the same.
        let files = vec![mfile(
            "src/server.cpp",
            &["s::Server::make", "s::Server<A>::make"],
            vec![],
        )];
        let caller = mfile("src/use.cpp", &["s::use"], vec![]);
        let (dsts, _) =
            module_case("cpp", files, caller, vec![at_byte("make", "Server", 10)]);
        assert_eq!(
            dsts,
            vec![
                at("s::Server::make", "src/server.cpp"),
                at("s::Server<A>::make", "src/server.cpp"),
            ]
        );

        // Near miss: the cap counts specializations, not overloads — two
        // owners declaring seven `bind`s between them stay bound.
        let overloads = [
            "p::Parser::bind",
            "p::Parser<void>::bind",
            "p::Parser<void>::bind",
            "p::Parser<void>::bind",
            "p::Parser<void>::bind",
            "p::Parser<void>::bind",
            "p::Parser<void>::bind",
        ];
        let files = vec![mfile("src/parser.cpp", &overloads, vec![])];
        let caller = mfile("src/use.cpp", &["p::use"], vec![]);
        let (dsts, why) = module_case(
            "cpp",
            files,
            caller,
            vec![at_byte("bind", "Parser<Args>", 10)],
        );
        assert_eq!(dsts.len(), 7, "{dsts:?} {why:?}");
    }

    /// WS12b: an Elixir call written through a module binds to that
    /// module's function — through an `alias`, a module nested in the
    /// caller's, or the full name — never to a same-named function of
    /// another module; a module the tree does not define is external.
    #[test]
    fn elixir_module_qualified_calls_bind_to_the_named_module() {
        let modq = |name: &str, recv: &str, byte: u32| RefRecord {
            path_receiver: true,
            site_byte: byte,
            ..call(name, recv)
        };
        let files = vec![
            mfile(
                "lib/accounts.ex",
                &["MyApp.Accounts::get", "MyApp.Accounts::Cache::fetch"],
                vec![
                    import("elixir-module", "MyApp.Accounts", "MyApp.Accounts"),
                    import(
                        "elixir-module",
                        "MyApp.Accounts.Cache",
                        "MyApp.Accounts::Cache",
                    ),
                ],
            ),
            mfile(
                "lib/decoy.ex",
                &["Decoy::get", "Decoy::fetch", "Decoy::insert"],
                vec![import("elixir-module", "Decoy", "Decoy")],
            ),
        ];
        let caller = mfile(
            "lib/web.ex",
            &["MyApp.Web::show"],
            vec![
                import("elixir-module", "MyApp.Web", "MyApp.Web"),
                import("alias", "MyApp.Accounts", "Accounts"),
                import("alias", "MyApp.Accounts.Cache", "C"),
            ],
        );
        let refs = vec![
            modq("get", "Accounts", 10),
            modq("fetch", "C", 20),
            modq("get", "MyApp.Accounts", 30),
            // Not in the tree: external, never `Decoy::insert`.
            modq("insert", "Repo", 40),
            modq("new", ":ets", 50),
        ];
        let (dsts, why) = module_case("elixir", files, caller, refs);
        assert_eq!(
            dsts,
            vec![
                at("MyApp.Accounts::get", "lib/accounts.ex"),
                at("MyApp.Accounts::Cache::fetch", "lib/accounts.ex"),
                at("MyApp.Accounts::get", "lib/accounts.ex"),
            ],
            "{dsts:?}"
        );
        assert!(why.contains(&external("Repo")), "{why:?}");
    }

    /// Copies are files: the overloads or clauses one file declares
    /// under a name stay together; from outside the tests the one copy
    /// that is not test data is chosen.
    #[test]
    fn copies_are_files_and_test_data_is_not_shipped() {
        let files = vec![
            mfile("lib/compiler/src/cerl.erl", &["cerl:fold_literal"], vec![]),
            mfile(
                "lib/dialyzer/test/opaque_SUITE_data/src/cerl.erl",
                &["cerl:fold_literal"],
                vec![],
            ),
            mfile(
                "lib/dialyzer/test/options1_SUITE_data/src/cerl.erl",
                &["cerl:fold_literal"],
                vec![],
            ),
        ];
        let caller = mfile("lib/dialyzer/src/dataflow.erl", &["dataflow:run"], vec![]);
        let (dsts, _) = module_case(
            "erlang",
            files,
            caller,
            vec![call("cerl:fold_literal", "cerl")],
        );
        assert_eq!(
            dsts,
            vec![at("cerl:fold_literal", "lib/compiler/src/cerl.erl")]
        );
    }

    // ----------------------------------------------------------------
    // WS16: pre-0.11.0 fixes.
    // ----------------------------------------------------------------

    /// (a) A C macro or function the `#include` closure declares is read
    /// from the closure, never from a same-named definition in a file the
    /// caller does not include (a test program's own `#define ASSERT`).
    #[test]
    fn a_c_name_from_the_include_closure_binds_inside_it() {
        let files = vec![
            mfile("beam/sys.h", &["ASSERT"], vec![]),
            mfile("zz_test/suite.c", &["ASSERT"], vec![]),
        ];
        let caller = mfile(
            "beam/trace.c",
            &["trace_it"],
            vec![import("include", "sys.h", "")],
        );
        let (dsts, _) = module_case("c", files.clone(), caller, vec![call("ASSERT", "")]);
        assert_eq!(dsts, vec![at("ASSERT", "beam/sys.h")]);
        // Near miss: a unique name is unaffected.
        let caller = mfile(
            "beam/trace.c",
            &["trace_it"],
            vec![import("include", "sys.h", "")],
        );
        let files = vec![mfile("beam/sys.h", &["ASSERT"], vec![])];
        let (dsts, _) = module_case("c", files, caller, vec![call("ASSERT", "")]);
        assert_eq!(dsts, vec![at("ASSERT", "beam/sys.h")]);
    }

    fn typed(name: &str, recv: &str) -> RefRecord {
        RefRecord {
            typed_receiver: true,
            ..call(name, recv)
        }
    }

    /// (c) A JVM receiver typed `Response.Builder` reaches that nested
    /// class's method, not every class named `Builder`; written bare, the
    /// type nested in the caller's own scope wins.
    #[test]
    fn a_qualified_jvm_receiver_type_narrows_same_named_owners() {
        let files = vec![
            mfile("k/Response.kt", &["web.Response.Builder.build"], vec![]),
            mfile("k/Client.kt", &["web.Client.Builder.build"], vec![]),
        ];
        let caller = mfile("k/Use.kt", &["web.make"], vec![]);
        let (dsts, _) = module_case(
            "kotlin",
            files.clone(),
            caller,
            vec![typed("build", "Response.Builder")],
        );
        assert_eq!(
            dsts,
            vec![at("web.Response.Builder.build", "k/Response.kt")]
        );
        // Bare `Builder` from inside `Client`: Client's own nested type.
        let caller = mfile("k/Client2.kt", &["web.Client.make"], vec![]);
        let (dsts, _) =
            module_case("kotlin", files, caller, vec![typed("build", "Builder")]);
        assert_eq!(dsts, vec![at("web.Client.Builder.build", "k/Client.kt")]);
    }

    /// (i) A Rust receiver typed by a crate path binds in that crate.
    #[test]
    fn a_rust_receiver_typed_by_crate_path_binds_in_that_crate() {
        let files = vec![
            mfile(
                "common/src/config.rs",
                &["kb_common::config::ConfigSource::get"],
                vec![],
            ),
            mfile(
                "dream/src/config.rs",
                &["kb_dream::config::ConfigSource::get"],
                vec![],
            ),
        ];
        let caller = mfile("server/src/main.rs", &["kb_server::main"], vec![]);
        let (dsts, _) = module_case(
            "rust",
            files,
            caller,
            vec![typed("get", "kb_common::ConfigSource")],
        );
        assert_eq!(
            dsts,
            vec![at(
                "kb_common::config::ConfigSource::get",
                "common/src/config.rs"
            )]
        );
    }

    /// (f) Clojure `alias/f` is `f` of the namespace the alias requires.
    #[test]
    fn a_clojure_alias_call_binds_in_the_required_namespace() {
        let files = vec![
            mfile("src/util/date_2.clj", &["app.util.date-2/format"], vec![]),
            mfile("src/lib/util.clj", &["app.lib.util/format"], vec![]),
        ];
        let caller = mfile(
            "src/qp.clj",
            &["app.qp/inline"],
            vec![import("require", "app.util.date-2", "u.date")],
        );
        let (dsts, _) =
            module_case("clojure", files, caller, vec![call("u.date/format", "")]);
        assert_eq!(
            dsts,
            vec![at("app.util.date-2/format", "src/util/date_2.clj")]
        );
    }

    /// (e) The argument count picks among overloads; a candidate whose
    /// parameter list cannot be read, or a set nothing fits, stands.
    #[test]
    fn arity_narrows_an_overload_set_one_sidedly() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "util/ISE.java", "java"));
        let sigs = [
            "public ISE(String formatText, Object... arguments)",
            "public ISE(Throwable t, String formatText, Object... arguments)",
            "",
        ];
        for (i, sig) in sigs.iter().enumerate() {
            let mut c = mk_callable(
                i as u32,
                "ISE",
                "util.ISE.ISE",
                0,
                "java",
                (i as u32 * 10, i as u32 * 10 + 5),
            );
            c.signature_hint = (*sig).into();
            g.add_callable(c);
        }
        let all: Vec<CallableId> = (0..3).map(CallableId::new).collect();
        let none = HashMap::new();
        let pick = |a| narrow_by_arity(&g, "java", Some(a), all.clone(), &none);
        assert_eq!(pick(1), vec![CallableId::new(0), CallableId::new(2)]);
        assert_eq!(pick(3), all);
        // Not an overloading language that records counts: unchanged.
        assert_eq!(
            narrow_by_arity(&g, "python", Some(1), all.clone(), &none),
            all
        );
        assert_eq!(narrow_by_arity(&g, "java", None, all.clone(), &none), all);
    }

    /// (b) Solidity: a bare call reaches the calling contract's own
    /// functions (all of one method's overloads) before anything imported,
    /// never handing the call to an import, and an imported library's function is
    /// never reachable by bare name (only `L.f(x)` / `using L for T`).
    #[test]
    fn solidity_bare_calls_never_reach_an_imported_library_member() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "Set.sol", "solidity"));
        g.add_file(mk_file(1, "Map.sol", "solidity"));
        g.add_file(mk_file(2, "Free.sol", "solidity"));
        let mut lib = mk_callable(0, "contains", "Set.contains", 0, "solidity", (0, 50));
        lib.attributes = vec![cgg_lang::plugins::solidity::LIBRARY_MEMBER.into()];
        g.add_callable(lib);
        let mut lib2 = mk_callable(1, "add", "Set.add", 0, "solidity", (60, 90));
        lib2.attributes = vec![cgg_lang::plugins::solidity::LIBRARY_MEMBER.into()];
        g.add_callable(lib2);
        g.add_callable(mk_callable(2, "helper", "helper", 2, "solidity", (0, 40)));
        // Map: 6 own `contains` overloads plus the caller.
        let mut map_defs = Vec::new();
        for i in 0..6u32 {
            let r = (100 + i * 10, 105 + i * 10);
            g.add_callable(mk_callable(
                10 + i,
                "contains",
                "Map.contains",
                1,
                "solidity",
                r,
            ));
            map_defs.push(mk_def(
                "contains",
                "Map.contains",
                DefVariant::InherentMethod,
                r,
            ));
        }
        g.add_callable(mk_callable(
            20,
            "tryGet",
            "Map.tryGet",
            1,
            "solidity",
            (0, 99),
        ));
        map_defs.push(mk_def(
            "tryGet",
            "Map.tryGet",
            DefVariant::InherentMethod,
            (0, 99),
        ));
        let set_facts = facts_for(
            0,
            "Set.sol",
            "solidity",
            vec![
                mk_def(
                    "contains",
                    "Set.contains",
                    DefVariant::InherentMethod,
                    (0, 50),
                ),
                mk_def("add", "Set.add", DefVariant::InherentMethod, (60, 90)),
            ],
            vec![],
            vec![],
        );
        let free_facts = facts_for(
            2,
            "Free.sol",
            "solidity",
            vec![mk_def(
                "helper",
                "helper",
                DefVariant::FreeFunction,
                (0, 40),
            )],
            vec![],
            vec![],
        );
        let at_site = |name: &str, b: u32| RefRecord {
            site_byte: b,
            ..call(name, "")
        };
        let map_facts = facts_for(
            1,
            "Map.sol",
            "solidity",
            map_defs,
            vec![
                at_site("contains", 10),
                at_site("add", 20),
                at_site("helper", 30),
            ],
            vec![
                import("import", "./Set.sol", ""),
                import("import", "./Free.sol", ""),
            ],
        );
        let out = resolve_default(&g, &[set_facts, map_facts, free_facts]);
        let dsts: Vec<u64> = out
            .edges
            .iter()
            .filter(|e| e.src == CallableId::new(20))
            .map(|e| e.dst.as_u64())
            .collect();
        // The contract's own `contains` overloads — one method, so the cap
        // does not apply — and the free function an import brings in;
        // never the library's `contains` / `add`.
        assert_eq!(dsts, vec![10, 11, 12, 13, 14, 15, 2], "{:?}", out.edges);
    }

    /// (f) OCaml `open A.B` opens a submodule of the file `a.ml`: a
    /// same-named function there is the one the bare call reaches.
    #[test]
    fn an_ocaml_open_of_a_submodule_reaches_its_file() {
        let files = vec![
            mfile("src/format/opamFile.ml", &["has_flag"], vec![]),
            mfile("src/client/opamArg.ml", &["has_flag"], vec![]),
        ];
        let caller = mfile(
            "src/state/opamFileTools.ml",
            &["warnings"],
            vec![
                import("open", "OpamFile.OPAM", ""),
                import("open", "OpamArg.Sub", ""),
            ],
        );
        // Both files opened: a copy in each, refused rather than guessed.
        let (dsts, _) =
            module_case("ocaml", files.clone(), caller, vec![call("has_flag", "")]);
        assert!(dsts.is_empty(), "{dsts:?}");
        let caller = mfile(
            "src/state/opamFileTools.ml",
            &["warnings"],
            vec![import("open", "OpamFile.OPAM", "")],
        );
        let (dsts, _) = module_case("ocaml", files, caller, vec![call("has_flag", "")]);
        assert_eq!(dsts, vec![at("has_flag", "src/format/opamFile.ml")]);
    }

    /// (k) Rust: `x.parse().ok()` through an untyped receiver is the
    /// `Result` adapter, never a workspace `ok` by name; a typed receiver
    /// still reaches its own `ok`.
    #[test]
    fn rust_result_adapters_are_not_fanned_out_by_name() {
        let files = vec![
            mfile("a/src/stats.rs", &["a::Stats::ok"], vec![]),
            mfile("b/src/report.rs", &["b::Report::ok"], vec![]),
        ];
        let caller = mfile("c/src/lib.rs", &["c::run"], vec![]);
        let (dsts, _) = module_case(
            "rust",
            files.clone(),
            caller.clone(),
            vec![call("ok", "s.parse()")],
        );
        assert!(dsts.is_empty(), "{dsts:?}");
        let (dsts, _) = module_case("rust", files, caller, vec![typed("ok", "Stats")]);
        assert_eq!(dsts, vec![at("a::Stats::ok", "a/src/stats.rs")]);
    }

    /// Overloads of one method are one callee: past `--fanout-cap` they
    /// still bind (at `medium`). Same-named methods of different owners
    /// past the cap are distinct guesses and are refused.
    #[test]
    fn overloads_of_one_method_never_trip_the_fanout_cap() {
        let mut g = Graph::new();
        g.add_file(mk_file(0, "gson/Gson.java", "java"));
        let mut all = Vec::new();
        for i in 0..7u32 {
            g.add_callable(mk_callable(
                i,
                "fromJson",
                "g.Gson.fromJson",
                0,
                "java",
                (i * 10, i * 10 + 5),
            ));
            all.push(CallableId::new(i));
        }
        assert!(one_method(&g, &all, 5));
        assert!(!one_method(&g, &all, 0), "--fanout-cap 0 never guesses");
        g.add_file(mk_file(1, "other/Other.java", "java"));
        g.add_callable(mk_callable(
            9,
            "fromJson",
            "o.Other.fromJson",
            1,
            "java",
            (0, 5),
        ));
        let mut mixed = all.clone();
        mixed.push(CallableId::new(9));
        assert!(!one_method(&g, &mixed, 5));
        // A copy of the class in another file is not an overload.
        g.add_callable(mk_callable(
            10,
            "fromJson",
            "g.Gson.fromJson",
            1,
            "java",
            (10, 15),
        ));
        let mut copies = all.clone();
        copies.push(CallableId::new(10));
        assert!(!one_method(&g, &copies, 5));
        // Same-named JavaScript functions are not overloads.
        g.add_file(mk_file(2, "bundle.min.js", "javascript"));
        let mut js = Vec::new();
        for i in 20..27u32 {
            g.add_callable(mk_callable(
                i,
                "n",
                "n",
                2,
                "javascript",
                (i * 10, i * 10 + 5),
            ));
            js.push(CallableId::new(i));
        }
        assert!(!one_method(&g, &js, 5));
    }

    /// A name the include closure only declared — its prototype merged
    /// into bodies elsewhere — reaches those bodies when they are one
    /// file's preprocessor alternatives (bound once); bodies spread over
    /// several files are not one callee: the closure picks none of them
    /// (only the by-name fallback's `medium` guess remains, narrowed to
    /// the copy sharing the most directories with the caller).
    #[test]
    fn a_merged_declaration_reaches_one_files_alternative_bodies() {
        let caller = || {
            mfile(
                "lib/progress.c",
                &["now"],
                vec![import("include", "timeval.h", "")],
            )
        };
        let header = || mfile("lib/timeval.h", &[], vec![]);
        let files = vec![
            header(),
            mfile("lib/timeval.c", &["pnow", "pnow", "pnow"], vec![]),
        ];
        let (dsts, _) = module_case_each(
            "c",
            files,
            caller(),
            vec![call("pnow", "")],
            |is_caller, i, f| {
                if !is_caller && i == 0 {
                    f.unified_decls.push(cgg_core::UnifiedDecl {
                        simple_name: "pnow".into(),
                        qualified_name: "pnow".into(),
                        ..Default::default()
                    });
                }
            },
        );
        assert_eq!(dsts, vec![at("pnow", "lib/timeval.c")]);
        let files = vec![
            header(),
            mfile("lib/timeval.c", &["pnow"], vec![]),
            mfile("test/stub.c", &["pnow"], vec![]),
        ];
        let (dsts, _) = module_case_each(
            "c",
            files,
            caller(),
            vec![call("pnow", "")],
            |is_caller, i, f| {
                if !is_caller && i == 0 {
                    f.unified_decls.push(cgg_core::UnifiedDecl {
                        simple_name: "pnow".into(),
                        qualified_name: "pnow".into(),
                        ..Default::default()
                    });
                }
            },
        );
        assert_eq!(dsts, vec![at("pnow", "lib/timeval.c")]);
    }
}
