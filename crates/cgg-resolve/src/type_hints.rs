//! Lightweight type propagation for receiver-hint rewriting.
//!
//! Scans each file's definitions and references to infer variable types
//! from:
//! 1. **Parameter type annotations** — `fn foo(x: Service)` means `x`
//!    has type `Service` inside `foo`.
//! 2. **Constructor assignments** — `let x = Foo::new()`, `x = Foo()`,
//!    `var x = new Foo()` means `x` has type `Foo`.
//! 3. **Typed variable declarations** — `Foo x = ...` (Java/C#/C++).
//!
//! The output is a rewritten set of `RefRecord`s where `receiver_hint`
//! has been replaced with the inferred type name when possible. This
//! lets the intra-file linker match `x.method()` against
//! `Foo::method` / `Foo.method`.

use crate::js_capitals::Reading;
use crate::spans::SpanIndex;
use cgg_core::FIELD_VALUE_SUFFIX;
use cgg_core::{
    DEREF_SUFFIX, DefRecord, FileFacts, last_scope_segment, template_pointee,
};
use std::collections::{BTreeMap, HashMap};

/// Per language: lowercased return type → `(function, return type)`.
type ByLowerRet<'a> = HashMap<&'a str, HashMap<String, Vec<(&'a str, &'a str)>>>;

/// `return_types`, pre-indexed by the lowercased return type.
///
/// Strategy 4 asks, for one receiver name, "which functions return a
/// type whose lowercased name equals this receiver, or equals it minus
/// a trailing `s`". Answering that by walking the whole map is
/// O(receivers x map), and the map is corpus-wide: on `erlang-otp` that
/// was **817,607,605 iterations**, each allocating a `to_lowercase()`
/// and a `format!`. The lowercasing depends only on the map, so it is
/// hoisted here and done once per run instead of once per receiver.
///
/// Keys are the language, then the lowercased return type. A receiver
/// `configs` finds exact matches under `configs` and plural matches under
/// `config`, which is the same two-way test the filter did inline. A
/// receiver is only ever typed from its own language's functions.
#[derive(Debug, Default)]
pub struct ReturnTypeIndex<'a> {
    by_lower_ret: ByLowerRet<'a>,
    /// `(language, function)` → the return type its definitions agree on.
    by_name: HashMap<(&'a str, &'a str), &'a str>,
    empty: bool,
    /// Go functions (any package) that declare a result type
    /// ([`go_result_functions`]): a local `x := f()` is read as `f()`
    /// only when `f` is one of them (WS27).
    go_result_fns: std::collections::HashSet<String>,
    go_types: crate::go_fields::GoTypes,
    /// Kotlin (WS35): how many definitions of each name are not top-level
    /// functions (members, extensions, local functions); see
    /// [`kotlin_scoped_counts`].
    kotlin_scoped: HashMap<String, usize>,
    /// JS/TS classes by simple name ([`ts_class_index`]).
    ts_classes: TsClassIndex,
    /// `(language, owner, member)` for the languages whose plugins record
    /// typed class fields ([`member_owner_index`]). Empty: no filtering.
    member_owners: std::collections::HashSet<(String, String, String)>,
    /// `(language, class)` → the bases it names, for the same languages
    /// ([`class_base_index`]): a member a base declares is the class's too.
    member_bases: ClassBases,
    /// Every class some class of the run names as a base, by language.
    base_names: std::collections::HashSet<(String, String)>,
    /// `(script, function)` for the functions a Groovy script file declares
    /// ([`groovy_script_functions`]).
    groovy_scripts: std::collections::HashSet<(String, String)>,
    /// [`crate::swift_modules::settled_types`].
    swift_settled: std::collections::HashSet<String>,
    /// The member names of [`Self::member_owners`], by language, for the
    /// languages [`crate::member_types::typed_by_value`] names.
    member_names: HashMap<String, std::collections::HashSet<String>>,
    /// See [`crate::member_types::Extensions`].
    extensions: crate::member_types::Extensions,
    /// Rust methods by owner and name, with what each returns
    /// ([`rust_method_index`]).
    rust_methods: RustMethodIndex,
    /// The field types each file takes from outside the tree
    /// ([`crate::heads::outside_types`]).
    outside: crate::heads::OutsideTypes,
}

/// JS/TS classes and interfaces by simple name: the members each declares
/// and the bases it names (simple names; `None` for a base that is not a
/// plain name, such as a mixin call `M(Base)`).
#[derive(Debug, Default)]
pub struct TsClassIndex {
    members: HashMap<String, std::collections::HashSet<String>>,
    bases: HashMap<String, Vec<Option<String>>>,
    /// TypeScript functions (not methods) by simple name: the return
    /// annotation every one of that name agrees on
    /// ([`cgg_core::DefRecord::declared_return`]), `None` once two
    /// disagree or one declares none.
    returns: HashMap<String, Option<String>>,
    /// The workspace's own package names (`package.json` `name`): an
    /// import from one is an import of tree code.
    packages: std::collections::HashSet<String>,
    /// The outermost names of the namespaces script files declare, which
    /// every file sees.
    namespaces: std::collections::HashSet<String>,
    /// The qualified bases classes name, as written (`implements L.Layer`).
    qualified_bases: std::collections::HashSet<String>,
}

impl TsClassIndex {
    /// Whether a `this.<field>` call of `method` may be typed `ty`: `ty`
    /// is no class of the tree (an outside type, whose calls are refused
    /// or attributed to its library), or `ty` or an in-tree base declares
    /// `method`, or the whole base chain is in the tree. A chain that
    /// leaves the tree (an imported or mixin base) without declaring
    /// `method` keeps the untyped reading the call had before.
    pub fn field_call_typable(&self, ty: &str, method: &str) -> bool {
        if !self.members.contains_key(ty) && !self.bases.contains_key(ty) {
            return true;
        }
        let mut open = false;
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![(ty.to_string(), 0u8)];
        while let Some((t, depth)) = stack.pop() {
            if !seen.insert(t.clone()) || depth > 8 {
                continue;
            }
            let known = self.members.contains_key(&t) || self.bases.contains_key(&t);
            if !known {
                open = true;
                continue;
            }
            if self.members.get(&t).is_some_and(|m| m.contains(method)) {
                return true;
            }
            for b in self.bases.get(&t).into_iter().flatten() {
                match b {
                    Some(b) => stack.push((b.clone(), depth + 1)),
                    None => open = true,
                }
            }
        }
        !open
    }
}

/// The [`TsClassIndex`] of a run's JavaScript and TypeScript files.
pub fn ts_class_index(all_facts: &[FileFacts]) -> TsClassIndex {
    let mut idx = TsClassIndex::default();
    for f in all_facts
        .iter()
        .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
    {
        for v in &f.view_refs {
            if v.kind == cgg_lang::plugins::javascript::OPEN_BASE_KIND {
                let bases = idx.bases.entry(v.name.clone()).or_default();
                if !bases.contains(&None) {
                    bases.push(None);
                }
            }
        }
        idx.packages.extend(f.packages.iter().cloned());
        idx.namespaces.extend(
            f.ts_scopes
                .iter()
                .filter(|s| s.global && !s.path.is_empty())
                .filter_map(|s| s.path.split('.').next().map(str::to_string)),
        );
        for d in &f.definitions {
            if d.variant == cgg_core::DefVariant::FreeFunction {
                let ret = Some(d.declared_return.clone()).filter(|r| !r.is_empty());
                idx.returns
                    .entry(d.simple_name.clone())
                    .and_modify(|e| {
                        if *e != ret {
                            *e = None;
                        }
                    })
                    .or_insert(ret);
            }
            let Some((owner, _)) = d.qualified_name.rsplit_once('.') else {
                continue;
            };
            let owner = owner.rsplit('.').next().unwrap_or(owner).to_string();
            idx.members
                .entry(owner.clone())
                .or_default()
                .insert(d.simple_name.clone());
            let bases = idx.bases.entry(owner).or_default();
            for b in &d.base_types {
                let b = b.trim();
                let read = if b.contains('(') {
                    None
                } else {
                    let b = b.split('<').next().unwrap_or(b).trim();
                    if b.contains('.') {
                        idx.qualified_bases.insert(b.to_string());
                    }
                    Some(b.rsplit('.').next().unwrap_or(b).to_string())
                };
                if !bases.contains(&read) {
                    bases.push(read);
                }
            }
        }
    }
    idx
}

impl<'a> ReturnTypeIndex<'a> {
    /// With the run's JS/TS classes ([`ts_class_index`]).
    pub fn with_ts_classes(mut self, idx: TsClassIndex) -> Self {
        self.ts_classes = idx;
        self
    }

    /// With the run's Rust methods ([`rust_method_index`]).
    pub fn with_rust_methods(mut self, idx: RustMethodIndex) -> Self {
        self.rust_methods = idx;
        self
    }

    /// With the run's outside field types ([`crate::heads::outside_types`]).
    pub fn with_outside_types(mut self, idx: crate::heads::OutsideTypes) -> Self {
        self.outside = idx;
        self
    }

    /// Swift: whether an `extension` of the alias `alias` declares `member`,
    /// which `target`, the type it names, does not.
    fn alias_declares(&self, alias: &str, target: &str, member: &str) -> bool {
        let has = |ty: &str| {
            let ty = ty.rsplit('.').next().unwrap_or(ty).to_string();
            let key = ("swift".to_string(), ty, member.to_string());
            self.member_owners.contains(&key)
        };
        has(alias) && !has(target)
    }

    /// Whether `member`, called on a field declared `ty` in `file`, is an
    /// outside type's: `ty` comes from outside the tree and no in-tree
    /// class names it as a base (the field could hold that class).
    fn field_type_outside(
        &self,
        file: cgg_core::ids::FileId,
        language: &str,
        ty: &str,
        member: &str,
    ) -> bool {
        self.outside.contains(file, ty)
            // A value of one still takes the tree's extension methods.
            && !self
                .extensions
                .members
                .contains(&(language.to_string(), member.to_string()))
            && !self.base_names.contains(&(
                language.to_string(),
                ty.rsplit('.').next().unwrap_or(ty).to_string(),
            ))
    }

    /// With the run's member owners ([`member_owner_index`]).
    pub fn with_member_owners(
        mut self,
        idx: std::collections::HashSet<(String, String, String)>,
    ) -> Self {
        for (lang, _, member) in &idx {
            if crate::member_types::typed_by_value(lang) {
                self.member_names
                    .entry(lang.clone())
                    .or_default()
                    .insert(member.clone());
            }
        }
        self.member_owners = idx;
        self
    }

    /// With the run's class bases ([`class_base_index`]).
    pub fn with_member_bases(mut self, idx: ClassBases) -> Self {
        self.base_names = idx
            .0
            .iter()
            .flat_map(|((lang, _), bases)| {
                bases.iter().map(|b| (lang.clone(), b.clone()))
            })
            .collect();
        self.member_bases = idx;
        self
    }

    /// With the members the run's extensions declare.
    pub fn with_extension_members(
        mut self,
        idx: crate::member_types::Extensions,
    ) -> Self {
        self.extensions = idx;
        self
    }

    /// Whether `member`, which an extension of the tree declares, is no
    /// member of `ty`: a lookup by the type would miss the extension's.
    fn only_an_extensions(&self, language: &str, ty: &str, member: &str) -> bool {
        self.extensions.may_declare(language, ty, member)
            && !self.field_type_known(language, ty, member)
    }

    /// With the run's Swift types whose members the tree shows.
    pub fn with_swift_settled(mut self, idx: std::collections::HashSet<String>) -> Self {
        self.swift_settled = idx;
        self
    }

    /// Whether a value of the Swift type `ty` has the members the tree
    /// shows and no other: a call through it reaches no other type's.
    fn swift_settled(&self, language: &str, ty: &str) -> bool {
        language == "swift"
            && self
                .swift_settled
                .contains(ty.rsplit('.').next().unwrap_or(ty))
    }

    /// With the run's Groovy script functions ([`groovy_script_functions`]).
    pub fn with_groovy_scripts(
        mut self,
        idx: std::collections::HashSet<(String, String)>,
    ) -> Self {
        self.groovy_scripts = idx;
        self
    }

    /// Whether `ty` is the class of a Groovy script that declares `member`:
    /// `new Utils().stash()` calls `def stash()` of `Utils.groovy`, whose
    /// path names no class, so a lookup by owner cannot find it.
    fn is_script_function(&self, language: &str, ty: &str, member: &str) -> bool {
        language == "groovy"
            && self.groovy_scripts.contains(&(
                ty.rsplit('.').next().unwrap_or(ty).to_string(),
                member.to_string(),
            ))
    }

    /// Whether a receiver merely guessed to be a `ty` may be read as one
    /// for a call of `member`: an in-tree type declares or inherits it, or
    /// in-tree classes extend `ty` (an interface's own members may have no
    /// body, so no definition). An array type is no guess to act on: it
    /// would only take the call away from the element's extensions.
    fn guess_reaches(&self, language: &str, ty: &str, member: &str) -> bool {
        if language == "csharp" && ty.ends_with(']') {
            return false;
        }
        self.field_type_known(language, ty, member)
            || self.base_names.contains(&(
                language.to_string(),
                ty.rsplit('.').next().unwrap_or(ty).to_string(),
            ))
    }

    /// Whether a class field's declared type `ty` can type a call of
    /// `member` in `language`: an in-tree type of that language declares
    /// `member` itself. Otherwise the call keeps its untyped reading: an
    /// outside type (`DefaultCookieJar`, whose in-tree extension methods a
    /// typed lookup cannot see), a type alias (`typealias S = Svc<T>`),
    /// another language's class, or a member the type gets from an
    /// extension or a base, which the owner lookup may not reach.
    fn field_type_known(&self, language: &str, ty: &str, member: &str) -> bool {
        // A C# array declares none of its element's members, and is known
        // to: read as written, the call would be matched by name.
        if self.member_owners.is_empty()
            || language == "csharp" && ty.ends_with("[]")
            || member == crate::member_types::PROBE
            || self.extensions.settle(language, ty, member)
        {
            return true;
        }
        let last = ty.rsplit(['.', ':', '\\']).next().unwrap_or(ty);
        // The type itself, else an in-tree base of it (breadth first,
        // depth 8): an inherited member is the type's too.
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut frontier: Vec<&str> = vec![last];
        for _ in 0..8 {
            let mut next: Vec<&str> = Vec::new();
            for t in frontier {
                if !seen.insert(t) {
                    continue;
                }
                if self.member_owners.contains(&(
                    language.to_string(),
                    t.to_string(),
                    member.to_string(),
                )) {
                    return true;
                }
                next.extend(self.member_bases.bases_of(language, t));
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        false
    }

    /// `return_types` maps `(language, function simple name)` to the
    /// return type every definition of that name in the language declares
    /// ([`build_return_type_map`]).
    pub fn build(return_types: &HashMap<(&'a str, &'a str), &'a str>) -> Self {
        let mut by_lower_ret: ByLowerRet<'a> = HashMap::new();
        for (&(lang, f), &r) in return_types {
            by_lower_ret
                .entry(lang)
                .or_default()
                .entry(r.to_lowercase())
                .or_default()
                .push((f, r));
        }
        // Sorted once, here, rather than per lookup. The old code sorted
        // each candidate list by function name after filtering; function
        // names are unique per language in the map, so sorting each bucket
        // once gives every lookup the same order it used to compute.
        for v in by_lower_ret.values_mut().flat_map(|m| m.values_mut()) {
            v.sort_unstable_by(|a, b| a.0.cmp(b.0));
        }
        Self {
            empty: return_types.is_empty(),
            by_lower_ret,
            by_name: return_types.clone(),
            go_result_fns: Default::default(),
            go_types: Default::default(),
            kotlin_scoped: Default::default(),
            ts_classes: Default::default(),
            member_owners: Default::default(),
            member_names: Default::default(),
            extensions: Default::default(),
            member_bases: Default::default(),
            base_names: Default::default(),
            groovy_scripts: Default::default(),
            swift_settled: Default::default(),
            rust_methods: Default::default(),
            outside: Default::default(),
        }
    }

    /// With the Kotlin names some member, extension or local function
    /// defines ([`kotlin_scoped_counts`]).
    pub fn with_kotlin_scoped(mut self, counts: HashMap<String, usize>) -> Self {
        self.kotlin_scoped = counts;
        self
    }

    /// How many Kotlin members, extensions and local functions are named
    /// `name`.
    fn kotlin_scoped(&self, name: &str) -> usize {
        self.kotlin_scoped.get(name).copied().unwrap_or(0)
    }

    /// With the names of the Go functions that declare a result type.
    pub fn with_go_results(mut self, names: std::collections::HashSet<String>) -> Self {
        self.go_result_fns = names;
        self
    }

    /// With the Go packages' types ([`crate::go_fields::GoTypes`]).
    pub fn with_go_types(mut self, types: crate::go_fields::GoTypes) -> Self {
        self.go_types = types;
        self
    }

    /// Whether some type of `lang` declares a member named `name`.
    fn is_member_name(&self, lang: &str, name: &str) -> bool {
        self.member_names
            .get(lang)
            .is_some_and(|names| names.contains(name))
    }

    /// The return type every definition of `name` in `lang` declares.
    fn get(&self, lang: &str, name: &str) -> Option<&'a str> {
        self.by_name.get(&(lang, name)).copied()
    }

    fn is_empty(&self) -> bool {
        self.empty
    }

    /// Candidates for `rh_lower`, in the exact order the old inline
    /// filter-then-sort produced: exact matches first (sorted by
    /// function name), then plural matches (likewise).
    ///
    /// The old comparator was `exact(a).cmp(&exact(b)).then(a.0.cmp(b.0))`
    /// where `exact` is false for an exact match, so exact sorted before
    /// plural and ties broke on the function name. Two pre-sorted buckets
    /// concatenated in that order reproduce it exactly, and a candidate
    /// cannot land in both: that would need `rl == rh_lower` and
    /// `rl + "s" == rh_lower` simultaneously.
    fn candidates(
        &self,
        lang: &str,
        rh_lower: &str,
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        let by_ret = self.by_lower_ret.get(lang);
        let exact = by_ret.and_then(|m| m.get(rh_lower));
        let plural = rh_lower
            .strip_suffix('s')
            .and_then(|stem| by_ret.and_then(|m| m.get(stem)));
        exact
            .into_iter()
            .flatten()
            .chain(plural.into_iter().flatten())
            .copied()
    }
}

/// Rewrite receiver hints in-place using inferred type information.
pub fn propagate_types(facts: &mut FileFacts) {
    propagate_types_with_returns(facts, &ReturnTypeIndex::default());
}

/// `(owner, field) -> nominal type`, first declaration wins.
///
/// Built once per run. Field declarations live in headers and the calls
/// live in `.cpp` files, so a per-file map cannot see them.
pub fn field_index(all_facts: &[FileFacts]) -> HashMap<String, HashMap<String, String>> {
    let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
    for facts in all_facts {
        // Rust records enum variant payloads here, read only by
        // `settle_rust_variant_bindings`; the per-method field languages
        // and JS/TS their classes' typed fields, read only by
        // `inherit_member_fields`.
        // Go's name a type in their own file's terms (`go_fields`).
        if matches!(facts.language.as_str(), "rust" | "go")
            || member_field_prefix(&facts.language).is_some()
            || matches!(facts.language.as_str(), "javascript" | "typescript")
        {
            continue;
        }
        for ft in &facts.field_types {
            out.entry(ft.owner.clone())
                .or_default()
                .entry(ft.field.clone())
                .or_insert_with(|| ft.type_name.clone());
        }
    }
    out
}

/// A Rust pattern binding through a workspace enum's variant
/// (`Span::Status(st)`, `Cmd::Run { opts }`), recorded by the plugin as
/// [`cgg_core::ARG_VAR_PREFIX`]`Variant:Enum::Variant#field`, takes the
/// payload type that variant declares. Variants are matched by enum and
/// variant name, as written; when declarations of that name in the run
/// disagree on the field's type, or none declares it, the binding is left
/// untyped. Run once, before type propagation.
pub fn settle_rust_variant_bindings(all_facts: &mut [FileFacts]) {
    const MARK: &str = "Variant:";
    let pending = all_facts.iter().any(|f| {
        f.language == "rust"
            && f.local_types.iter().any(|lt| {
                lt.type_name
                    .strip_prefix(cgg_core::ARG_VAR_PREFIX)
                    .is_some_and(|t| t.starts_with(MARK))
            })
    });
    if !pending {
        return;
    }
    // (`Enum::Variant`, field) -> its type, or `None` once two disagree.
    let mut payloads: HashMap<(String, String), Option<String>> = HashMap::new();
    for f in all_facts.iter().filter(|f| f.language == "rust") {
        for ft in &f.field_types {
            payloads
                .entry((ft.owner.clone(), ft.field.clone()))
                .and_modify(|t| {
                    if t.as_deref() != Some(ft.type_name.as_str()) {
                        *t = None;
                    }
                })
                .or_insert_with(|| Some(ft.type_name.clone()));
        }
    }
    for f in all_facts.iter_mut().filter(|f| f.language == "rust") {
        let mut bound: Vec<(String, u32)> = Vec::new();
        f.local_types.retain_mut(|lt| {
            let Some(rest) = lt
                .type_name
                .strip_prefix(cgg_core::ARG_VAR_PREFIX)
                .and_then(|t| t.strip_prefix(MARK))
            else {
                return true;
            };
            let Some((owner, field)) = rest.rsplit_once('#') else {
                return false;
            };
            match payloads.get(&(owner.to_string(), field.to_string())) {
                Some(Some(ty)) => {
                    lt.type_name = ty.clone();
                    bound.push((lt.var_name.clone(), lt.scope_byte));
                    true
                }
                _ => false,
            }
        });
        f.rust_pattern_locals.extend(bound);
    }
}

/// `const f = obj.load; f()`: in the languages `cgg_lang::member_aliases`
/// reads (JS/TS, Go, Swift, Dart), a bare call through a local bound to a
/// member read becomes that member call (`obj.load()`), so it resolves
/// like one. Run before type propagation, so the receiver it writes is
/// typed like any other. The alias must be the binding in scope at the
/// call; a typed local, a value reference or a paren-less site is left.
pub fn rewrite_member_alias_calls(facts: &mut FileFacts) {
    if !cgg_lang::member_aliases::ALIAS_LANGS.contains(&facts.language.as_str())
        || facts.member_aliases.is_empty()
    {
        return;
    }
    // Go: `var f Handler = obj.load` is called as `obj.load` all the same.
    let typed: std::collections::HashSet<String> = facts
        .local_types
        .iter()
        .filter(|_| facts.language != "go")
        .map(|l| l.var_name.clone())
        .collect();
    let locals = crate::scope::FileLocals::build(facts);
    let aliases = std::mem::take(&mut facts.member_aliases);
    for r in &mut facts.references {
        if r.receiver_hint.is_empty()
            && !r.dot_call
            && !r.value_ref
            && !r.paren_less
            && !r.typed_receiver
            && !typed.contains(&r.name)
            && let Some(binding) = locals.binding_decl_at(&r.name, r.site_byte)
            && let Some(alias) = aliases
                .iter()
                .find(|a| a.name == r.name && a.decl_byte == binding.decl)
        {
            r.receiver_hint = alias.head.clone();
            r.name = alias.member.clone();
            r.dot_call = true;
        }
    }
    facts.member_aliases = aliases;
}

/// Python (fork.5), after per-file propagation, before cross-file
/// resolution:
///
/// * `x = a.b.c` — the local is another name for the member read. The
///   locals walk records it as a value binding, so a bare call through
///   it is refused as shadowed; but the value it holds IS the member,
///   and Python runs it (`real_launch = window._download.launch_worker`
///   then `real_launch(...)` runs `DownloadController.launch_worker` —
///   the test-spy idiom). The ref is rewritten to the member call it
///   names, so the whole cross-file pipeline — typed lookups, the
///   fan-out cap, the ambiguity refusal — resolves it exactly as it
///   would the call written out. The same-named read (`x = obj.x`) is
///   no alias: the locals walk records no binding for it, so a bare
///   `x()` still names `x` — none is recorded here either.
/// * A receiver written as a dotted chain (`window._download`) types
///   through the run-wide field table when every hop is a declaration:
///   the base is a constructor-typed local, each later segment a field
///   some class declares (`self._download = DownloadController(...)`).
///   A chain that does not fully resolve is left as written — a
///   partial type would name the wrong receiver. The rewrite is marked
///   `weak_receiver_type`: the type was inferred across files, not
///   declared at the call, so it can raise a single candidate to no
///   better than medium.
pub fn settle_python_member_refs(
    facts: &mut FileFacts,
    fields: &HashMap<String, HashMap<String, String>>,
) {
    if facts.language != "python" {
        return;
    }
    // Name → type, conflict-dropped: the same reading the resolver's
    // `var_types` makes (cross_file.rs). A name bound to two types in
    // one file types nothing.
    let mut var_types: HashMap<String, String> = HashMap::new();
    {
        let mut conflicted: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for lt in &facts.local_types {
            if lt.type_name.is_empty()
                || lt.type_name.starts_with('<')
                || conflicted.contains(&lt.var_name)
            {
                continue;
            }
            match var_types.get(&lt.var_name) {
                Some(prev) if prev != &lt.type_name => {
                    conflicted.insert(lt.var_name.clone());
                    var_types.remove(&lt.var_name);
                }
                Some(_) => {}
                None => {
                    var_types.insert(lt.var_name.clone(), lt.type_name.clone());
                }
            }
        }
    }
    let locals = crate::scope::FileLocals::build(facts);
    // A method's own field types (`self.<field>` local types the plugin
    // copies onto each method of the class, keyed by the method's start).
    let self_fields: HashMap<(u32, &str), &str> = facts
        .local_types
        .iter()
        .filter(|lt| lt.var_name.starts_with("self.") && !lt.type_name.is_empty())
        .map(|lt| ((lt.scope_byte, lt.var_name.as_str()), lt.type_name.as_str()))
        .collect();
    let def_spans: Vec<(u32, u32)> = facts
        .definitions
        .iter()
        .map(|d| (d.start_byte, d.end_byte))
        .collect();
    // `self.<field>` bound to a function value (`class C: f = helper`,
    // `self.check = self._check`; recorded per method of the class, keyed
    // by the method's start): name → [(method start, head, member)].
    let mut field_fns: HashMap<&str, Vec<(u32, &str, &str)>> = HashMap::new();
    for a in &facts.member_aliases {
        if let Some(field) = a.name.strip_prefix("self.") {
            field_fns.entry(field).or_default().push((
                a.decl_byte,
                a.head.as_str(),
                a.member.as_str(),
            ));
        }
    }
    let mut field_fn_calls: Vec<(usize, String, String)> = Vec::new();
    if !field_fns.is_empty() {
        for (i, r) in facts.references.iter().enumerate() {
            if r.receiver_hint != "self" || r.value_ref || r.paren_less {
                continue;
            }
            let Some(entries) = field_fns.get(r.name.as_str()) else {
                continue;
            };
            // The innermost method around the site that carries the field.
            let hit = def_spans
                .iter()
                .filter(|(s, e)| *s <= r.site_byte && r.site_byte < *e)
                .filter_map(|(s, e)| {
                    entries
                        .iter()
                        .find(|(start, _, _)| start == s)
                        .map(|(_, h, m)| (e - s, *h, *m))
                })
                .min_by_key(|(w, _, _)| *w);
            if let Some((_, head, member)) = hit {
                field_fn_calls.push((i, head.to_string(), member.to_string()));
            }
        }
    }
    // The field's value is the class's own assignment: a subclass may
    // assign it another (`response_class = HtmlResponse` below
    // `response_class = TextResponse`), and an inherited method then
    // calls that one. The callee is a reading, never certain.
    for (i, head, member) in field_fn_calls {
        let r = &mut facts.references[i];
        r.receiver_hint = head;
        r.name = member;
        r.dot_call = !r.receiver_hint.is_empty();
        r.weak_receiver_type = true;
    }
    let mut written: Vec<(u32, String, String)> = Vec::new();
    for r in &mut facts.references {
        // The alias rewrite. A value reference or a paren-less site is
        // not a call; a typed local already routes through the call
        // operator (step 7); and the alias must be the binding in scope
        // at the site, not an outer or later one of the same name.
        let mut aliased = false;
        if r.receiver_hint.is_empty()
            && !r.dot_call
            && !r.value_ref
            && !r.paren_less
            && !r.typed_receiver
            && !var_types.contains_key(&r.name)
            && let Some(binding) = locals.binding_decl_at(&r.name, r.site_byte)
            && let Some(alias) = facts
                .member_aliases
                .iter()
                .find(|a| a.name == r.name && a.decl_byte == binding.decl)
        {
            r.receiver_hint = alias.head.clone();
            r.name = alias.member.clone();
            r.dot_call = true;
            aliased = true;
        }
        // An alias through the method's own field (`f = self.loader.load;
        // f()`): the propagator, which ran before the rewrite, types
        // `self.loader.load()` from the field the class assigns; the
        // rewritten call reads the same entry, from the innermost method
        // around the site that has one, and follows any later segment
        // through the run-wide field table.
        if aliased && let Some(rest) = r.receiver_hint.strip_prefix("self.") {
            let mut segs = rest.split('.');
            let first = segs.next().unwrap_or("");
            let key = format!("self.{first}");
            let field_ty = def_spans
                .iter()
                .filter(|(s, e)| *s <= r.site_byte && r.site_byte < *e)
                .filter_map(|(s, e)| {
                    self_fields
                        .get(&(*s, key.as_str()))
                        .map(|t| (e - s, (*t).to_string()))
                })
                .min_by_key(|(w, _)| *w)
                .map(|(_, t)| t);
            if let Some(mut ty) = field_ty {
                let mut hops = 0;
                let mut resolved = true;
                for seg in segs {
                    hops += 1;
                    match fields.get(&ty).and_then(|f| f.get(seg)) {
                        Some(next) => ty = next.clone(),
                        None => {
                            resolved = false;
                            break;
                        }
                    }
                }
                if resolved && ty.chars().next().is_some_and(|c| c.is_uppercase()) {
                    let as_written = std::mem::replace(&mut r.receiver_hint, ty);
                    written.push((r.site_byte, r.name.clone(), as_written));
                    r.typed_receiver = true;
                    r.weak_receiver_type = hops > 0;
                }
            }
            continue;
        }
        // The chain typing. `self.a` receivers are the propagator's
        // own `self_field_map` reading; a `self.`-headed chain types
        // nothing here (its base names no local) and stays as written.
        if r.receiver_hint.contains('.') && !r.receiver_hint.starts_with("self.") {
            let mut segs = r.receiver_hint.split('.');
            let base = segs.next().unwrap_or("");
            let Some(mut ty) = var_types.get(base).cloned() else {
                continue;
            };
            let mut resolved = true;
            for seg in segs {
                match fields.get(&ty).and_then(|f| f.get(seg)) {
                    Some(next) => ty = next.clone(),
                    None => {
                        resolved = false;
                        break;
                    }
                }
            }
            if resolved
                && ty.chars().next().is_some_and(|c| c.is_uppercase())
                && ty != r.receiver_hint
            {
                let as_written = std::mem::replace(&mut r.receiver_hint, ty);
                written.push((r.site_byte, r.name.clone(), as_written));
                r.typed_receiver = true;
                r.weak_receiver_type = true;
            }
        }
    }
    facts.written_receivers.append(&mut written);
}

/// C++ type alias → the class it names, run-wide, first definition wins.
///
/// `using Rect = TRect<float>;` maps `Rect` to `TRect`: template arguments,
/// cv-qualifiers, `typename`, and namespace qualification are stripped to
/// the bare class name the owner index is keyed on. Chains
/// (`using A = B; using B = C<int>;`) resolve up to eight levels; a cycle
/// or a builtin target (`using Index = int;`) yields no entry.
pub fn type_alias_index(all_facts: &[FileFacts]) -> HashMap<String, String> {
    alias_index_of(all_facts, "cpp")
}

/// Swift's `typealias G = F` → `F`, as [`type_alias_index`] reads C++'s.
pub fn swift_type_alias_index(all_facts: &[FileFacts]) -> HashMap<String, String> {
    alias_index_of(all_facts, "swift")
}

fn alias_index_of(all_facts: &[FileFacts], language: &str) -> HashMap<String, String> {
    let mut raw: HashMap<String, String> = HashMap::new();
    let mut lowered: HashMap<String, Vec<(cgg_core::FileId, String)>> = HashMap::new();
    // C++: the scopes that declare a class of a name. An alias of the same
    // name is kept apart by scope (see `cpp_alias_target`).
    let mut class_scopes: HashMap<&str, Vec<String>> = HashMap::new();
    for c in all_facts
        .iter()
        .filter(|f| language == "cpp" && f.language == language)
        .flat_map(|f| &f.classes)
    {
        let qn = crate::cpp_scope::named_scopes(&c.class_qn);
        let scope = qn.rsplit_once("::").map_or("", |(s, _)| s).to_string();
        class_scopes
            .entry(crate::cross_file::cpp_class_name(&c.class_qn))
            .or_default()
            .push(scope);
    }
    let is_class = |scope: &str| {
        let (outer, name) = scope.rsplit_once("::").unwrap_or(("", scope));
        class_scopes
            .get(name)
            .is_some_and(|s| s.iter().any(|s| s == outer))
    };
    let mut rivals: HashMap<String, String> = HashMap::new();
    for facts in all_facts {
        if facts.language != language {
            continue;
        }
        for a in &facts.type_aliases {
            if let Some(declared) = class_scopes.get(a.name.as_str()) {
                let stem = alias_stem(&a.replacement);
                if stem.as_ref() == Some(&a.name) {
                    // `using Holder = ::Holder;`
                    continue;
                }
                let (scope, local) = match a.scope.strip_suffix("()") {
                    Some(f) => (f, true),
                    None => (a.scope.as_str(), false),
                };
                let scope = crate::cpp_scope::named_scopes(scope);
                let same = !local && declared.contains(&scope);
                if let Some(stem) = stem.filter(|_| !same) {
                    let within = scope.rsplit("::").next().unwrap_or("");
                    rivals
                        .entry(format!("{within}::{}", a.name))
                        .or_insert(stem);
                }
                if same || !(local || is_class(&scope)) {
                    rivals.insert(a.name.clone(), a.name.clone());
                }
                continue;
            }
            // `typedef Checking checking;` in a template says no more than
            // the parameter does.
            let lower = || {
                let (path, name) = lower_case_target(&a.replacement)?;
                // `using Dev = dev;`: a class only where the tree declares
                // one there.
                let declared = class_scopes.get(name)?.iter().any(|s| {
                    s.strip_suffix(path).is_some_and(|s| {
                        path.is_empty() || s.is_empty() || s.ends_with("::")
                    })
                });
                declared.then(|| name.to_string())
            };
            let written = alias_stem(&a.replacement);
            let capital = written.is_some();
            if let Some(stem) = written.or_else(lower)
                && !facts.cpp_type_params.contains(&stem)
            {
                if capital {
                    raw.entry(a.name.clone()).or_insert(stem);
                } else {
                    lowered
                        .entry(a.name.clone())
                        .or_default()
                        .push((facts.file, stem));
                }
            }
        }
    }
    // One name for lower-case classes that differ (`using Dev = …;` per
    // backend) is each file's own.
    let mut own: Vec<(String, String)> = Vec::new();
    for (name, stems) in lowered {
        let first = raw.get(&name).unwrap_or(&stems[0].1);
        if stems.iter().all(|(_, s)| s == first) {
            let first = first.clone();
            raw.entry(name).or_insert(first);
            continue;
        }
        for (file, stem) in &stems {
            if stems.iter().all(|(f, s)| f != file || s == stem) {
                own.push((file_alias(*file, &name), stem.clone()));
            }
        }
    }
    let mut out = HashMap::new();
    for name in raw.keys() {
        let mut cur = &raw[name];
        let mut depth = 0;
        while let Some(next) = raw.get(cur.as_str()) {
            if depth >= 8 || next == name {
                break;
            }
            cur = next;
            depth += 1;
        }
        if cur != name {
            out.insert(name.clone(), cur.clone());
        }
    }
    for (name, stem) in rivals.into_iter().chain(own) {
        let ty = out.get(&stem).cloned().unwrap_or(stem);
        out.insert(name, ty);
    }
    out
}

/// What a C++ type `ty`, written inside `caller`, names through
/// [`type_alias_index`], and whether that is a guess. An alias sharing its
/// name with a class of another scope is entered as `Scope::Name` and read
/// from inside that scope, a function included, only; one a class may stand for (the arms of an
/// `#if`, or another namespace's) is entered as itself.
fn cpp_alias_target<'a>(
    aliases: &'a HashMap<String, String>,
    ty: &str,
    caller: Option<&str>,
    file: cgg_core::FileId,
) -> Option<(&'a str, bool)> {
    let scoped = caller.into_iter().flat_map(|qn| qn.rsplit("::"));
    scoped
        .map(|scope| scope.split('<').next().unwrap_or(scope))
        .find_map(|scope| aliases.get(&format!("{scope}::{ty}")))
        .or_else(|| aliases.get(&file_alias(file, ty)))
        .map(|target| (target.as_str(), false))
        .or_else(|| {
            aliases
                .get(ty)
                .map(|target| (target.as_str(), target == ty))
        })
}

/// The key of an alias only `file` reads.
fn file_alias(file: cgg_core::FileId, name: &str) -> String {
    format!("{}/{name}", file.as_u32())
}

/// The scope and the lower-case name of the type an alias names
/// (`const ns::dev*` → `ns`, `dev`).
fn lower_case_target(target: &str) -> Option<(&str, &str)> {
    let t = target.split('<').next().unwrap_or(target);
    let t = t.split_whitespace().rfind(|w| {
        !matches!(
            w.trim_matches(['*', '&']),
            "" | "const" | "volatile" | "typename" | "struct" | "class" | "enum"
        )
    })?;
    let t = t.trim_end_matches(['*', '&']).trim_start_matches("::");
    let (path, name) = t.rsplit_once("::").unwrap_or(("", t));
    let named = name.starts_with(|c: char| c.is_lowercase() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    let std = path == "std" || path.starts_with("std::");
    (named && !std && !is_primitive(name)).then_some((path, name))
}

fn alias_stem(target: &str) -> Option<String> {
    let t = target.split('<').next().unwrap_or(target);
    let t = t.split_whitespace().rfind(|w| {
        !matches!(
            *w,
            "const" | "volatile" | "typename" | "struct" | "class" | "enum"
        )
    })?;
    let t = t.trim_end_matches(['*', '&']).rsplit("::").next()?.trim();
    let first = t.chars().next()?;
    if !(first.is_alphabetic() || first == '_')
        || t.chars().any(|c| !(c.is_alphanumeric() || c == '_'))
    {
        return None;
    }
    if is_primitive(t) || t.starts_with(char::is_lowercase) {
        return None;
    }
    Some(t.to_string())
}

/// Object-like macro name → replacement text, first definition wins.
pub fn macro_index(all_facts: &[FileFacts]) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    for facts in all_facts {
        for m in &facts.macro_aliases {
            out.entry(m.name.clone())
                .or_insert_with(|| m.replacement.clone());
        }
    }
    out
}

/// Resolve each object-like macro to a nominal type via its replacement
/// and the class-field index. `#define THEKERNEL Kernel::instance` with
/// `static Kernel* instance` becomes `Kernel`; `#define THEROBOT
/// THEKERNEL->robot` walks that type through the `robot` field.
pub fn resolve_macro_types(
    macros: &HashMap<String, String>,
    fields: &HashMap<String, HashMap<String, String>>,
) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    for name in macros.keys() {
        if let Some(ty) = type_macro_expr(name, macros, fields, 0) {
            out.insert(name.clone(), ty);
        }
    }
    out
}

const MACRO_EXPAND_DEPTH: u32 = 8;

/// Type of a macro replacement or receiver fragment: another macro, a
/// `Owner::field` static, or a `base->field` / `base.field` chain.
fn type_macro_expr(
    expr: &str,
    macros: &HashMap<String, String>,
    fields: &HashMap<String, HashMap<String, String>>,
    depth: u32,
) -> Option<String> {
    if depth >= MACRO_EXPAND_DEPTH {
        return None;
    }
    let expr = expr.trim();
    if expr.is_empty() {
        return None;
    }
    if let Some(repl) = macros.get(expr) {
        return type_macro_expr(repl, macros, fields, depth + 1);
    }
    if expr.contains("->") {
        let mut parts = expr.split("->");
        let mut ty = type_macro_expr(parts.next()?.trim(), macros, fields, depth + 1)?;
        for field in parts {
            let field = field.trim();
            if !is_plain_ident(field) {
                return None;
            }
            ty = fields.get(&ty)?.get(field)?.clone();
        }
        return capitalize_type(ty);
    }
    if expr.contains('.') && !expr.contains("::") {
        let mut parts = expr.split('.');
        let mut ty = type_macro_expr(parts.next()?.trim(), macros, fields, depth + 1)?;
        for field in parts {
            let field = field.trim();
            if !is_plain_ident(field) {
                return None;
            }
            ty = fields.get(&ty)?.get(field)?.clone();
        }
        return capitalize_type(ty);
    }
    if let Some((owner, field)) = split_owner_field(expr) {
        let ty = fields.get(owner)?.get(field)?.clone();
        return capitalize_type(ty);
    }
    None
}

fn split_owner_field(expr: &str) -> Option<(&str, &str)> {
    let (owner, field) = expr.rsplit_once("::")?;
    let owner = owner.rsplit("::").next()?.trim();
    let field = field.trim();
    if !is_plain_ident(owner) || !is_plain_ident(field) {
        return None;
    }
    Some((owner, field))
}

fn capitalize_type(ty: String) -> Option<String> {
    if ty.starts_with(char::is_uppercase) {
        Some(ty)
    } else {
        None
    }
}

/// The named type a definition's signature declares it returns, if any
/// (a primitive or unit is none).
pub(crate) fn declared_return<'a>(lang: &str, def: &'a DefRecord) -> Option<&'a str> {
    if let Some(ty) = &def.resolved_return {
        return Some(ty);
    }
    let written = if lang == "scala" {
        named_return(lang, &def.signature_hint, &def.declared_return)
    } else {
        extract_return_type(lang, &def.signature_hint)
    };
    written.filter(|ret| ret.starts_with(char::is_uppercase) && !is_primitive(ret))
}

/// The one-letter type a Dart, Scala or Swift function outside every type
/// declares it returns, where it is no type parameter of its own
/// ([`declared_return`] takes every such name for one).
fn one_letter_return<'a>(lang: &str, def: &'a DefRecord) -> Option<&'a str> {
    let sig = def.signature_hint.as_str();
    let (open, close) = param_list_span(sig)?;
    let ty = match lang {
        "scala" => def.declared_return.as_str(),
        "swift" => return_type_text(sig[close + 1..].trim_start().strip_prefix("->")?),
        _ => *param_words(sig[..open].rsplit_once(def.simple_name.as_str())?.0).last()?,
    };
    let ty = ty.trim().trim_end_matches('?');
    let mut chars = ty.chars();
    (chars.next()?.is_uppercase()
        && chars.next().is_none()
        && !def_type_params(sig).contains(&ty))
    .then_some(ty)
}

/// Folds one more definition of a name into what its definitions agree
/// on: `Some(ty)` while each declared `ty`, `None` once one declares
/// another type or none at all.
fn agree<'a>(slot: &mut Option<Option<&'a str>>, ret: Option<&'a str>) {
    *slot = match *slot {
        None => Some(ret),
        Some(prev) if prev == ret => Some(prev),
        Some(_) => Some(None),
    };
}

/// Build a map of `(language, function simple name)` -> return type from
/// all definitions across all files. Parses return types from
/// signature_hint.
///
/// A name is typed only when every definition of it in the language
/// declares the same return type (WS19). The map used to be keyed by the
/// bare name, first definition wins: a Swift `make() -> Service` typed a
/// Python `service = make()` whose own `make` returns something else, and
/// of two Python `make`s the one that happened to be read first decided
/// for both.
pub fn build_return_type_map<'a>(
    all_facts: &'a [FileFacts],
) -> HashMap<(&'a str, &'a str), &'a str> {
    let mut seen: HashMap<(&'a str, &'a str), Option<Option<&'a str>>> = HashMap::new();
    let one_letter: std::collections::HashSet<(&str, &str)> = all_facts
        .iter()
        .filter(|f| crate::member_types::typed_by_value(&f.language))
        .flat_map(|f| {
            crate::member_types::declared_types(f)
                .filter(|t| t.chars().count() == 1)
                .map(|t| (f.language.as_str(), t))
        })
        .collect();
    for facts in all_facts {
        // Kotlin (WS35): only a top-level function is what a bare call
        // names wherever it is written; members, extensions and local
        // functions are read in their own scope ([`ReturnTypeIndex::kotlin_scoped`]).
        let kotlin_top =
            (facts.language == "kotlin").then(|| kotlin_top_level_defs(facts));
        for (i, def) in facts.definitions.iter().enumerate() {
            if kotlin_top.as_ref().is_some_and(|t| !t[i]) || def.is_nested_fn() {
                continue;
            }
            let ret = declared_return(&facts.language, def).or_else(|| {
                if one_letter.is_empty() || def.qualified_name != def.simple_name {
                    return None;
                }
                one_letter_return(&facts.language, def)
                    .filter(|t| one_letter.contains(&(facts.language.as_str(), *t)))
            });
            agree(
                seen.entry((facts.language.as_str(), def.simple_name.as_str()))
                    .or_default(),
                ret,
            );
        }
    }
    seen.into_iter()
        .filter_map(|(k, v)| v.flatten().map(|ret| (k, ret)))
        .collect()
}

/// Per-language tally names for the type propagator.
///
/// `profile::count` takes a `&'static str`, so attributing a count to a
/// language needs a fixed table rather than a formatted name — the
/// alternative is leaking a string per language, which `docs-check.py`
/// check 9 exists to prevent.
///
/// The list is the languages that actually appear in the corpus repos
/// under investigation plus the common ones; anything else shares
/// `other::`. A catch-all is fine for "is this one language's problem"
/// right up until the catch-all *is* the answer, which is what happened
/// on the first pass here: `erlang-otp` put 1.86 billion inner-scan
/// steps in `types::`, and only naming C and C++ showed they were the
/// ones spending it, not Erlang.
struct LangTallies {
    refs: &'static str,
    defs: &'static str,
    enclosing_scans: &'static str,
    s4_entered: &'static str,
    s4_inner_scan: &'static str,
}

macro_rules! lang_tallies_table {
    ($($lang:literal),* $(,)?) => {
        fn lang_tallies(lang: &str) -> LangTallies {
            match lang {
                $(
                    $lang => LangTallies {
                        refs: concat!($lang, "::refs"),
                        defs: concat!($lang, "::defs"),
                        enclosing_scans: concat!($lang, "::enclosing-def-steps"),
                        s4_entered: concat!($lang, "::s4-entered"),
                        s4_inner_scan: concat!($lang, "::s4-inner-scan-steps"),
                    },
                )*
                _ => LangTallies {
                    refs: "other::refs",
                    defs: "other::defs",
                    enclosing_scans: "other::enclosing-def-steps",
                    s4_entered: "other::s4-entered",
                    s4_inner_scan: "other::s4-inner-scan-steps",
                },
            }
        }
    };
}

lang_tallies_table!(
    "erlang",
    "c",
    "cpp",
    "rust",
    "python",
    "java",
    "javascript",
    "typescript",
    "go",
    "perl",
    "elixir",
    "bash",
    "ruby",
    "php",
    "csharp",
    "kotlin",
    "swift",
);

/// Rewrite receiver hints using both local type info and a global
/// return-type map built from all files' definitions.
pub fn propagate_types_with_returns(
    facts: &mut FileFacts,
    return_types: &ReturnTypeIndex<'_>,
) {
    let empty_fields = HashMap::new();
    let empty_macros = HashMap::new();
    propagate_types_with_fields(
        facts,
        return_types,
        &empty_fields,
        &empty_macros,
        &empty_macros,
    );
}

/// `(language, owner)` for every definition with an owner, in the
/// languages [`member_field_prefix`] covers, Kotlin and Python (whose
/// untyped locals ask too): the owner's last segment,
/// the name a field's declared type is written with.
pub fn member_owner_index(
    all_facts: &[FileFacts],
) -> std::collections::HashSet<(String, String, String)> {
    let mut out = std::collections::HashSet::new();
    for facts in all_facts {
        if member_field_prefix(&facts.language).is_none()
            && !matches!(facts.language.as_str(), "kotlin" | "python")
        {
            continue;
        }
        for d in facts.definitions.iter().filter(|d| !d.is_nested_fn()) {
            let Some(head) = d.qualified_name.strip_suffix(d.simple_name.as_str()) else {
                continue;
            };
            let head = head.trim_end_matches(['.', ':', '\\', '>', '-', '#']);
            let Some(owner) = head.rsplit(['.', ':', '\\']).find(|p| !p.is_empty())
            else {
                continue;
            };
            out.insert((
                facts.language.clone(),
                owner.to_string(),
                d.simple_name.clone(),
            ));
        }
    }
    out
}

/// `(script, function)` for each function a Groovy script file declares
/// outside a class: the script is the class its file names.
pub fn groovy_script_functions(
    all_facts: &[FileFacts],
) -> std::collections::HashSet<(String, String)> {
    let mut out = std::collections::HashSet::new();
    for facts in all_facts.iter().filter(|f| f.language == "groovy") {
        let Some(stem) = facts.path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        for d in &facts.definitions {
            if def_owner_bare(d).is_none_or(|o| !o.starts_with(char::is_uppercase)) {
                out.insert((stem.to_string(), d.simple_name.clone()));
            }
        }
    }
    out
}

/// `(language, bare class name)` → the bare names of the bases it
/// declares, for the languages whose plugins record typed class fields
/// ([`member_field_prefix`]). Read from class records, from the bases
/// each method carries, and from `class-bases` view refs (Dart, Swift),
/// so a class declaring no member still links its chain. Same-named
/// classes share a key, their bases unioned. A computed base (a call)
/// names no class and is skipped.
#[derive(Clone, Debug, Default)]
pub struct ClassBases(HashMap<(String, String), Vec<String>>);

impl ClassBases {
    pub(crate) fn bases_of<'s>(
        &'s self,
        language: &str,
        class: &str,
    ) -> impl Iterator<Item = &'s str> {
        self.0
            .get(&(language.to_string(), class.to_string()))
            .into_iter()
            .flatten()
            .map(String::as_str)
    }

    /// Every type some class of `language` names as a base.
    pub(crate) fn all_of<'s>(
        &'s self,
        language: &'s str,
    ) -> impl Iterator<Item = &'s str> {
        self.0
            .iter()
            .filter(move |((l, _), _)| l == language)
            .flat_map(|(_, bases)| bases.iter().map(String::as_str))
    }

    fn add(&mut self, language: &str, class: &str, base: &str) {
        let base = base.trim();
        if base.is_empty()
            || base.contains('(')
            || crate::swift_modules::outside_base(language, base)
        {
            return;
        }
        let bare = base.split(['<', '[']).next().unwrap_or(base).trim();
        let bare = bare.rsplit(['.', ':', '\\']).next().unwrap_or(bare).trim();
        if bare.is_empty() || bare == class {
            return;
        }
        let slot = self
            .0
            .entry((language.to_string(), class.to_string()))
            .or_default();
        if !slot.iter().any(|b| b == bare) {
            slot.push(bare.to_string());
        }
    }
}

/// The bare name of the class `d` is a member of, read as
/// [`member_owner_index`] reads it.
fn def_owner_bare(d: &cgg_core::DefRecord) -> Option<&str> {
    let head = d.qualified_name.strip_suffix(d.simple_name.as_str())?;
    let head = head.trim_end_matches(['.', ':', '\\', '>', '-', '#']);
    head.rsplit(['.', ':', '\\']).find(|p| !p.is_empty())
}

/// How a method reaches a field of its class, in the languages whose
/// fields [`inherit_member_fields`] reads: the per-method field languages
/// ([`member_field_prefix`]), and Python and JS/TS, whose plugins record
/// `self.`/`this.` fields per method of the class themselves.
pub(crate) fn inherited_field_prefix(language: &str) -> Option<&'static str> {
    member_field_prefix(language).or(match language {
        "python" => Some("self."),
        "javascript" | "typescript" => Some("this."),
        // A Kotlin property is read by its bare name within its class's
        // span ([`kotlin_properties`]).
        "kotlin" => Some(""),
        _ => None,
    })
}

/// See [`ClassBases`].
pub fn class_base_index(all_facts: &[FileFacts]) -> ClassBases {
    let mut out = ClassBases::default();
    for facts in all_facts {
        let lang = facts.language.as_str();
        if inherited_field_prefix(lang).is_none() {
            continue;
        }
        for c in &facts.classes {
            let class = c
                .class_qn
                .rsplit(['.', ':', '\\'])
                .next()
                .unwrap_or(&c.class_qn);
            for b in &c.base_types {
                out.add(lang, class, b);
            }
        }
        for d in &facts.definitions {
            if d.base_types.is_empty() {
                continue;
            }
            let Some(class) = def_owner_bare(d) else {
                continue;
            };
            for b in &d.base_types {
                out.add(lang, class, b);
            }
        }
        // Scala: every type, those with no member of their own included.
        for t in facts.type_spans.iter().filter(|_| lang == "scala") {
            let class = t.name.rsplit('.').next().unwrap_or(&t.name);
            for b in t.bases.iter().filter(|_| !class.is_empty()) {
                out.add(lang, class, b);
            }
        }
        for v in &facts.view_refs {
            if v.kind != cgg_lang::plugins::CLASS_BASES_KIND {
                continue;
            }
            let class = v.name.rsplit(['.', ':']).next().unwrap_or(&v.name);
            for b in v.detail.lines() {
                let b = b.trim_start_matches(cgg_lang::plugins::MIXED_BASE);
                out.add(lang, class, b);
            }
        }
    }
    out
}

/// A field a class inherits from an in-tree base is a field of the class:
/// each method of a class (in the languages whose plugins record typed
/// fields per method, [`member_field_prefix`]) also gets the typed fields
/// its ancestors declare, as `<prefix><field>` local types, nearest
/// ancestor first, never over a field the class or a nearer ancestor
/// declares. So `this.datasetService.find()` in a subclass of the class
/// declaring `protected DatasetService datasetService` is typed like a
/// call through the class's own field.
///
/// A base is read by its bare name, so only a base whose name one class
/// path declares (with fields that agree) contributes; a field two
/// methods of one class read as different types contributes nothing.
/// Run once, before type propagation.
pub fn inherit_member_fields(all_facts: &mut [FileFacts], bases: &ClassBases) {
    // (language, bare class) -> (class path, field -> type); `None` once
    // two declarations disagree.
    type Fields = Option<(String, HashMap<String, Option<String>>)>;
    let mut fields: HashMap<(String, String), Fields> = HashMap::new();
    inherit_csharp_fields(all_facts);
    for facts in all_facts.iter() {
        let lang = facts.language.as_str();
        if lang == "csharp" {
            continue;
        }
        let Some(prefix) = inherited_field_prefix(lang) else {
            continue;
        };
        // Every class of the file, with or without typed fields, so a
        // same-named class elsewhere is seen as a second declaration.
        let mut per_class: HashMap<(&str, &str), HashMap<String, Option<String>>> =
            HashMap::new();
        let mut owners: HashMap<u32, (&str, &str)> = HashMap::new();
        if lang == "kotlin" {
            // A class is recorded as a constructor spanning its body,
            // named by the class.
            let classes: HashMap<(u32, u32), (&str, &str)> = facts
                .definitions
                .iter()
                .filter(|d| d.variant == cgg_core::DefVariant::Constructor)
                .map(|d| {
                    (
                        (d.start_byte, d.end_byte),
                        (d.simple_name.as_str(), d.qualified_name.as_str()),
                    )
                })
                .collect();
            for &key in classes.values() {
                per_class.entry(key).or_default();
            }
            for (name, ty, span) in kotlin_properties(facts) {
                let Some(&key) = span.and_then(|sp| classes.get(&sp)) else {
                    continue;
                };
                let slot = per_class.entry(key).or_default();
                match slot.get(&name) {
                    None => {
                        slot.insert(name, Some(ty));
                    }
                    Some(Some(t)) if *t != ty => {
                        slot.insert(name, None);
                    }
                    _ => {}
                }
            }
        }
        for d in &facts.definitions {
            if lang == "kotlin" {
                break;
            }
            if let Some(bare) = def_owner_bare(d)
                && let Some((path, _)) =
                    crate::names::split_last_segment(&d.qualified_name)
            {
                per_class.entry((bare, path)).or_default();
                owners.insert(d.start_byte, (bare, path));
            }
        }
        for ft in &facts.field_types {
            let path = ft.owner.as_str();
            let bare = path.rsplit(['.', ':', '\\']).next().unwrap_or(path);
            if bare.is_empty() || lang == "python" {
                continue;
            }
            let slot = per_class.entry((bare, path)).or_default();
            match slot.get(&ft.field) {
                None => {
                    slot.insert(ft.field.clone(), Some(ft.type_name.clone()));
                }
                Some(Some(t)) if *t != ft.type_name => {
                    slot.insert(ft.field.clone(), None);
                }
                _ => {}
            }
        }
        // Python (and JS/TS, beside the records above) records its
        // classes' fields per method.
        if member_field_prefix(lang).is_none() && lang != "kotlin" {
            for lt in &facts.local_types {
                let Some(field) = lt.var_name.strip_prefix(prefix) else {
                    continue;
                };
                if field.is_empty()
                    || !field.chars().all(|c| c.is_alphanumeric() || c == '_')
                    || lt.type_name.is_empty()
                    || lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX)
                {
                    continue;
                }
                let Some(&key) = owners.get(&lt.scope_byte) else {
                    continue;
                };
                let slot = per_class.entry(key).or_default();
                match slot.get(field) {
                    None => {
                        slot.insert(field.to_string(), Some(lt.type_name.clone()));
                    }
                    Some(Some(t)) if *t != lt.type_name => {
                        slot.insert(field.to_string(), None);
                    }
                    _ => {}
                }
            }
        }
        for ((bare, path), fs) in per_class {
            match fields.entry((lang.to_string(), bare.to_string())) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(Some((path.to_string(), fs)));
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    let keep = match o.get_mut() {
                        Some((p, have)) if p == path => {
                            for (f, t) in fs {
                                match have.get(&f) {
                                    None => {
                                        have.insert(f, t);
                                    }
                                    Some(prev) if *prev != t => {
                                        have.insert(f, None);
                                    }
                                    _ => {}
                                }
                            }
                            true
                        }
                        _ => false,
                    };
                    if !keep {
                        o.insert(None);
                    }
                }
            }
        }
    }
    for facts in all_facts.iter_mut() {
        let lang = facts.language.clone();
        if lang == "csharp" {
            continue;
        }
        let Some(prefix) = inherited_field_prefix(&lang) else {
            continue;
        };
        let mut add: Vec<cgg_core::LocalType> = Vec::new();
        // What the plugin recorded: never shadowed by an inherited field.
        let existing: std::collections::HashSet<(u32, &str)> = facts
            .local_types
            .iter()
            .map(|lt| (lt.scope_byte, lt.var_name.as_str()))
            .collect();
        // The fields each class gets from its ancestors, computed once.
        let mut inherited_of: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let kotlin = lang == "kotlin";
        for d in &facts.definitions {
            // Kotlin: once per class, at its span; elsewhere per method.
            let class = if kotlin {
                (d.variant == cgg_core::DefVariant::Constructor)
                    .then_some(d.simple_name.as_str())
            } else {
                def_owner_bare(d)
            };
            let Some(class) = class else {
                continue;
            };
            // A class name two declarations share has unioned bases: not
            // one chain to read fields along.
            if matches!(fields.get(&(lang.clone(), class.to_string())), Some(None)) {
                continue;
            }
            let inherited = inherited_of.entry(class.to_string()).or_insert_with(|| {
                let own: std::collections::HashSet<&str> = fields
                    .get(&(lang.clone(), class.to_string()))
                    .and_then(|f| f.as_ref())
                    .map(|(_, fs)| fs.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                let mut taken: std::collections::HashSet<String> =
                    own.iter().map(|f| f.to_string()).collect();
                let mut out: Vec<(String, String)> = Vec::new();
                let mut seen: std::collections::HashSet<&str> =
                    std::collections::HashSet::from([class]);
                let mut frontier: Vec<&str> = bases.bases_of(&lang, class).collect();
                for _ in 0..8 {
                    let mut next: Vec<&str> = Vec::new();
                    let mut level: Vec<(String, String)> = Vec::new();
                    for b in frontier {
                        if !seen.insert(b) {
                            continue;
                        }
                        match fields.get(&(lang.clone(), b.to_string())) {
                            // Two classes of the name: neither's fields
                            // nor bases are known to be this one's.
                            Some(None) => continue,
                            Some(Some((_, fs))) => {
                                let mut names: Vec<(&String, &Option<String>)> =
                                    fs.iter().collect();
                                names.sort();
                                for (f, t) in names {
                                    if taken.contains(f) {
                                        continue;
                                    }
                                    // A field the declarations disagree on
                                    // still hides the ones further up.
                                    match t {
                                        Some(t) => level.push((f.clone(), t.clone())),
                                        None => {
                                            taken.insert(f.clone());
                                        }
                                    }
                                }
                            }
                            None => {}
                        }
                        next.extend(bases.bases_of(&lang, b));
                    }
                    for (f, t) in level {
                        if taken.insert(f.clone()) {
                            out.push((f, t));
                        }
                    }
                    if next.is_empty() {
                        break;
                    }
                    frontier = next;
                }
                out
            });
            for (f, t) in inherited.iter() {
                let var_name = format!("{prefix}{f}");
                if existing.contains(&(d.start_byte, var_name.as_str())) {
                    continue;
                }
                add.push(cgg_core::LocalType {
                    var_name,
                    type_name: t.clone(),
                    scope_byte: d.start_byte,
                    type_module: String::new(),
                });
            }
        }
        facts.local_types.extend(add);
    }
}

/// [`inherit_member_fields`] for C#, where a class is known by its whole
/// path ([`crate::cs_types::CsTypes`]) and not by its bare name: the
/// fields its other `partial` parts and its ancestors declare. Which type
/// the name is, the file that wrote the field says, not the one that reads
/// it: a type of the tree goes with it as
/// [`cgg_core::LocalType::type_module`] ([`crate::cs_types::written_type`]).
fn inherit_csharp_fields(all_facts: &mut [FileFacts]) {
    /// The type as written, and the file and class that wrote it.
    type Written<'a> = Option<(&'a str, Vec<(cgg_core::ids::FileId, &'a str)>)>;
    let types = crate::cs_types::CsTypes::build(all_facts);
    // Class path -> field -> type; `None` once two parts disagree.
    let mut fields: HashMap<String, BTreeMap<&str, Written>> = HashMap::new();
    for f in all_facts.iter().filter(|f| f.language == "csharp") {
        for ft in &f.field_types {
            let at = (f.file, ft.owner.as_str());
            fields
                .entry(crate::cs_types::type_path(f, &ft.owner))
                .or_default()
                .entry(&ft.field)
                .and_modify(|t| match t {
                    Some((ty, from)) if *ty == ft.type_name => from.push(at),
                    _ => *t = None,
                })
                .or_insert_with(|| Some((&ft.type_name, vec![at])));
        }
    }
    if fields.is_empty() {
        return;
    }
    // The fields each class reaches, nearest declaration first.
    #[allow(clippy::type_complexity)]
    let mut reached: HashMap<String, BTreeMap<&str, Option<(&str, String)>>> =
        HashMap::new();
    let mut adds: Vec<(usize, Vec<cgg_core::LocalType>)> = Vec::new();
    for (i, f) in all_facts.iter().enumerate() {
        if f.language != "csharp" {
            continue;
        }
        let existing: std::collections::HashSet<(u32, &str)> = f
            .local_types
            .iter()
            .map(|lt| (lt.scope_byte, lt.var_name.as_str()))
            .collect();
        let mut add: Vec<cgg_core::LocalType> = Vec::new();
        for d in &f.definitions {
            let Some((owner, _)) = crate::names::split_last_segment(&d.qualified_name)
            else {
                continue;
            };
            let path = crate::cs_types::type_path(f, owner);
            let all = reached.entry(path).or_insert_with_key(|path| {
                let mut out: BTreeMap<&str, Option<(&str, String)>> = BTreeMap::new();
                for ty in std::iter::once(path.as_str()).chain(types.ancestors(path)) {
                    for (name, t) in fields.get(ty).into_iter().flatten() {
                        out.entry(name).or_insert_with(|| {
                            t.as_ref().map(|(t, from)| {
                                (*t, types.written_type(from, t).unwrap_or_default())
                            })
                        });
                    }
                }
                out
            });
            for (name, ty) in all.iter() {
                let var_name = format!("this.{name}");
                if let Some((ty, path)) = ty
                    && !existing.contains(&(d.start_byte, var_name.as_str()))
                {
                    add.push(cgg_core::LocalType {
                        var_name,
                        type_name: ty.to_string(),
                        scope_byte: d.start_byte,
                        type_module: path.clone(),
                    });
                }
            }
        }
        adds.push((i, add));
    }
    for (i, add) in adds {
        all_facts[i].local_types.extend(add);
    }
}

/// The prefix a plugin records a class's typed fields under, per method
/// (`plugins::record_member_fields`), for languages other than Python
/// and JS/TS (which have their own `self.`/`this.` handling).
fn member_field_prefix(language: &str) -> Option<&'static str> {
    match language {
        "dart" | "groovy" | "scala" | "java" | "apex" | "csharp" => Some("this."),
        "swift" => Some("self."),
        "php" => Some("$this->"),
        _ => None,
    }
}

/// Whether a bare name in a method reaches a field of its class where no
/// local or parameter of the name is in scope (`realm.doImport()` for
/// `this.realm.doImport()`). Not PHP, whose fields are only ever reached
/// through `$this->`. Kotlin reads its properties by class span
/// ([`kotlin_property_at`]) in Strategy 3.
fn bare_name_reaches_field(language: &str) -> bool {
    matches!(
        language,
        "dart" | "groovy" | "scala" | "swift" | "cpp" | "csharp" | "java" | "apex"
    )
}

/// [`propagate_types_with_returns`] plus class fields, so
/// `kernel->streams->printf()` rewrites to receiver `StreamOutput`.
///
/// `macros` maps object-like macro names already resolved to a nominal
/// type (`THEKERNEL` → `Kernel`), so `THEKERNEL->streams` and a bare
/// `THEROBOT` rewrite the same way a typed local would.
pub fn propagate_types_with_fields(
    facts: &mut FileFacts,
    return_types: &ReturnTypeIndex<'_>,
    fields: &HashMap<String, HashMap<String, String>>,
    macros: &HashMap<String, String>,
    aliases: &HashMap<String, String>,
) {
    // R's receivers are read by `r_packages`; a name spelled like a class
    // says nothing more.
    if facts.language == "r" {
        return;
    }
    let copied = read_through_copies(facts);
    let go = crate::go_fields::open(facts, &return_types.go_types);
    propagate_file_types(facts, return_types, fields, macros, aliases);
    settle_copies(facts, copied, return_types);
    crate::go_fields::settle(facts, &return_types.go_types, go);
    settle_php_value_calls(facts, return_types);
}

/// The PHP calls of a value whose class is one of the tree's with an
/// `__invoke`, declared or inherited, stay calls of that method; any other
/// (a closure, a function's name, a library's object) is written as the
/// source has it (`FileFacts::php_value_calls`).
fn settle_php_value_calls(facts: &mut FileFacts, return_types: &ReturnTypeIndex<'_>) {
    if facts.php_value_calls.is_empty() {
        return;
    }
    let written: HashMap<u32, String> = std::mem::take(&mut facts.php_value_calls)
        .into_iter()
        .collect();
    for r in facts.references.iter_mut().filter(|r| r.name == "__invoke") {
        let Some(callee) = written.get(&r.site_byte) else {
            continue;
        };
        let typed = !r.receiver_hint.starts_with('$')
            && return_types.field_type_known("php", &r.receiver_hint, "__invoke");
        if !typed {
            r.name = callee.clone();
            r.receiver_hint = String::new();
            r.typed_receiver = false;
            r.weak_receiver_type = false;
        }
    }
    let restored =
        |site: &u32, name: &str| name == "__invoke" && written.contains_key(site);
    facts.written_receivers.retain(|(s, n, _)| !restored(s, n));
    facts.untyped_receivers.retain(|(s, n, _)| !restored(s, n));
}

/// A receiver [`read_through_copies`] replaced: the reference's index, the
/// local as written and the variable it copies.
type CopiedReceiver = (usize, String, String);

/// `var x = this.d; x.m()`: the call is typed as `this.d.m()` is, since
/// `x` holds what `d` holds (`FileFacts::value_copies`). The receiver of
/// each call through such a local is written as the copied variable for the
/// propagation, and put back by [`settle_copies`] where that found no
/// type. A bare source (`val d = d`, `var x = p`) is the parameter or
/// typed local in scope where the value is read, else (in a language where
/// a bare name reaches a field) the member of that name.
fn read_through_copies(facts: &mut FileFacts) -> Vec<CopiedReceiver> {
    let mut out: Vec<CopiedReceiver> = Vec::new();
    if facts.value_copies.is_empty() {
        return out;
    }
    let locals = crate::scope::FileLocals::build(facts);
    let spans = SpanIndex::build(&facts.definitions);
    let mut by_name: HashMap<&str, Vec<&cgg_core::ValueCopy>> = HashMap::new();
    // A chain of members is followed by `member_types::open_value_chains`.
    let chain = |c: &cgg_core::ValueCopy| {
        let source = c.source.strip_prefix("this.").unwrap_or(&c.source);
        facts.language == "scala" && source.contains('.')
    };
    for c in facts.value_copies.iter().filter(|c| !chain(c)) {
        by_name.entry(c.name.as_str()).or_default().push(c);
    }
    let kotlin = facts.language == "kotlin";
    let by_value = crate::member_types::typed_by_value(&facts.language);
    let cpp = facts.language == "cpp";
    let member_prefix = if kotlin {
        Some("this.")
    } else if cpp {
        Some("this->")
    } else if bare_name_reaches_field(&facts.language) {
        member_field_prefix(&facts.language)
    } else {
        None
    };
    // The copy that declares `name` as `site` sees it.
    let copy_at = |name: &str, site: u32| {
        let c = by_name
            .get(name)?
            .iter()
            .filter(|c| c.start_byte <= site && site < c.end_byte)
            .max_by_key(|c| c.start_byte)?;
        locals
            .binding_decl_at(name, site)
            .is_none_or(|b| b.decl == c.decl_byte && b.start == c.start_byte)
            .then_some(*c)
    };
    let source_at = |name: &str, site: u32| -> Option<String> {
        let mut copy = copy_at(name, site)?;
        let enc = enclosing_def(facts, &spans, site);
        // A chain of copies (`val a = d; val b = a`), bounded.
        for _ in 0..4 {
            let src = copy.source.as_str();
            // `this` in another function is another object.
            let same_fn = enclosing_def(facts, &spans, copy.value_byte)
                .map(|d| d.start_byte)
                == enc.map(|d| d.start_byte);
            if !src.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !src.starts_with('$')
                || src.starts_with("$this->")
            {
                // A field of any Go variable: `go_fields`.
                if facts.language == "go" {
                    return None;
                }
                // C++ `auto x = p->d`: the same `p` at the call.
                let base = src.split(['-', '.']).next().unwrap_or(src);
                if cpp
                    && locals.binding_decl_at(base, site)
                        != locals.binding_decl_at(base, copy.value_byte)
                {
                    return None;
                }
                return same_fn.then(|| src.to_string());
            }
            if let Some(next) = copy_at(src, copy.value_byte) {
                copy = next;
                continue;
            }
            let bound = locals.binding_decl_at(src, copy.value_byte);
            let typed_local = facts.local_types.iter().any(|lt| {
                lt.var_name == src
                    && lt.scope_byte <= copy.value_byte
                    && enc.is_some_and(|d| {
                        d.start_byte <= lt.scope_byte && lt.scope_byte < d.end_byte
                    })
            });
            let typed_param = || {
                enc.is_some_and(|d| {
                    let params = if facts.language == "go" {
                        go_param_types(d)
                    } else {
                        collect_param_types(d, &facts.language)
                    };
                    params.iter().any(|(_, n, _)| n == src)
                        || crate::cpp_types::params(facts)
                            .any(|(at, n, _)| at == d.start_byte && n == src)
                })
            };
            if bound.is_some_and(|b| enc.is_none_or(|d| b.decl >= d.start_byte))
                || (facts.locals.is_empty() && (typed_local || typed_param()))
            {
                // The same binding must be what the call would see.
                return (same_fn
                    && locals.binding_decl_at(src, site) == bound
                    && (typed_local || typed_param()))
                .then(|| src.to_string());
            }
            let field = member_prefix
                .filter(|_| bound.is_none() && same_fn)
                .map(|p| format!("{p}{src}"));
            // Dart, Scala, Swift: a file-level variable, where the class
            // has no field of the name. (`if let db` over one keeps the name:
            // `before_own_copies` steps out of it.)
            if by_value
                && bound.is_none()
                && facts.module_types.iter().any(|m| m.var_name == src)
                && !facts
                    .local_types
                    .iter()
                    .any(|lt| Some(lt.var_name.as_str()) == field.as_deref())
            {
                return (src != name).then(|| src.to_string());
            }
            return field;
        }
        None
    };
    for (i, r) in facts.references.iter().enumerate() {
        if r.typed_receiver
            || r.path_receiver
            || !by_name.contains_key(r.receiver_hint.as_str())
        {
            continue;
        }
        if let Some(src) = source_at(&r.receiver_hint, r.site_byte) {
            out.push((i, r.receiver_hint.clone(), src));
        }
    }
    for (i, _, src) in &out {
        facts.references[*i].receiver_hint = src.clone();
    }
    out
}

/// Undo [`read_through_copies`] where the propagation typed nothing, and
/// name the local, not what it copies, as the receiver written.
///
/// A copy of something with no known type (`val c = other.c`) is an untyped
/// local, so it keeps the guess such a local gets ([`agreed_local_type`]).
fn settle_copies(
    facts: &mut FileFacts,
    copied: Vec<CopiedReceiver>,
    return_types: &ReturnTypeIndex<'_>,
) {
    if copied.is_empty() {
        return;
    }
    // Groovy's `def` local may be given a value of another type later.
    let reassignable = facts.language == "groovy";
    // PHP: a copy of a property whose class is known, and is not the
    // tree's, is a library's object as the property is: named by the
    // property, the call is matched by name no more than one on it.
    let outside: std::collections::HashSet<String> = if facts.language == "php" {
        copied
            .iter()
            .map(|(_, _, src)| src)
            .filter(|src| {
                facts.local_types.iter().any(|t| t.var_name == **src)
                    || facts.php_built_fields.iter().any(|(f, _)| f == *src)
            })
            .cloned()
            .collect()
    } else {
        Default::default()
    };
    let mut written: HashMap<(u32, String), (String, String)> = HashMap::new();
    let guesses: Vec<Option<String>> = if GUESSED_LOCAL_LANGS
        .contains(&facts.language.as_str())
        && copied
            .iter()
            .any(|(i, _, src)| facts.references[*i].receiver_hint == *src)
    {
        let ix = LocalIndex::build(facts);
        copied
            .iter()
            .map(|(i, local, _)| {
                let member = &facts.references[*i].name;
                agreed_local_type(facts, &ix, local)
                    .filter(|t| return_types.guess_reaches(&facts.language, t, member))
                    .map(str::to_string)
            })
            .collect()
    } else {
        vec![None; copied.len()]
    };
    for ((i, local, src), guess) in copied.into_iter().zip(guesses) {
        let r = &mut facts.references[i];
        if r.receiver_hint == src {
            if let Some(ty) = guess {
                r.receiver_hint = ty;
                r.weak_receiver_type = true;
                let entry = (r.site_byte, r.name.clone(), local);
                facts.written_receivers.push(entry);
            } else if outside.contains(&src) {
                let entry = (r.site_byte, r.name.clone(), local);
                facts.written_receivers.push(entry);
            } else {
                r.receiver_hint = local;
            }
            continue;
        }
        r.weak_receiver_type |= reassignable;
        written.insert((r.site_byte, r.name.clone()), (src, local));
    }
    for (site, name, as_written) in facts
        .written_receivers
        .iter_mut()
        .chain(facts.untyped_receivers.iter_mut())
    {
        if let Some((src, local)) = written.get(&(*site, name.clone()))
            && as_written == src
        {
            *as_written = local.clone();
        }
    }
}

/// [`propagate_types_with_fields`] on receivers as they are.
fn propagate_file_types(
    facts: &mut FileFacts,
    return_types: &ReturnTypeIndex<'_>,
    fields: &HashMap<String, HashMap<String, String>>,
    macros: &HashMap<String, String>,
    aliases: &HashMap<String, String>,
) {
    // An Erlang receiver is the module atom of `m:f(…)` — never a variable,
    // so never a value to type. Renaming `file` to a `File` some other
    // language's function returns would lose the module.
    if facts.language == "erlang" {
        return;
    }
    let spans = SpanIndex::build(&facts.definitions);
    if facts.language == "rust" {
        // A pattern over a method-chain `let` (`let x = r.find(); if let
        // Some(i) = x`) waits for the chain's type, and a chain over what a
        // pattern binds (`let j = i.next();`) for the pattern's: each round
        // settles one more level.
        let markers = |f: &FileFacts| {
            f.local_types
                .iter()
                .filter(|lt| lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX))
                .count()
        };
        let methods = &return_types.rust_methods;
        let mut left = usize::MAX;
        for _ in 0..8 {
            settle_unwrapped_bindings(facts, &spans, true);
            settle_rust_method_call_locals(facts, &spans, methods, true);
            let now = markers(facts);
            if now == 0 || now == left {
                break;
            }
            left = now;
        }
        settle_rust_method_call_locals(facts, &spans, methods, false);
        settle_unwrapped_bindings(facts, &spans, false);
    }
    if facts.language == "go" {
        drop_go_calls_through_locals(facts, &|f| return_types.go_result_fns.contains(f));
    }
    if facts.language == "typescript" {
        settle_ts_call_locals(facts, &return_types.ts_classes);
    }
    // Pass 1: Extract type hints from definition signatures.
    //
    // The names and types are slices of `def.signature_hint`, and `facts`
    // is mutably borrowed at the end of this function, so the map cannot
    // borrow them directly. They go into an owned store that this function
    // drops instead.
    //
    // That store is why there is no `leak_str` here any more. It used to
    // `Box::leak` a copy of every parameter name and type, justified in a
    // comment by "we're in a short-lived analysis pass" — true while the
    // pipeline was a private function in a binary that analyzed once and
    // exited, and false from 0.6.0, when `cgg::analyze` became callable in
    // a loop by a library, a Python module and a C ABI. Measured at ~161
    // bytes per call on cgg's own tree, and it accumulated forever in a
    // long-lived host process. The allocation *count* is unchanged — the
    // leaked version called `to_string()` too — so this costs nothing; the
    // strings are simply freed now.
    let cpp = facts.language == "cpp";
    let rust = facts.language == "rust";
    // Go records a value made through a package at the end of its `:=`
    // statement, so Rust's scoped lookup applies to it (Strategy 3).
    let go = facts.language == "go";
    // Zig records its locals' types at the end of their declaration
    // (WS14b), so they are looked up where they are in scope, as Rust's.
    let zig = facts.language == "zig";
    let kotlin = facts.language == "kotlin";
    let js = matches!(facts.language.as_str(), "javascript" | "typescript");
    // How a receiver names a field of the calling method's own class, in
    // the languages whose plugins record each class's typed fields per
    // method (`plugins::record_member_fields`).
    let member_prefix = member_field_prefix(&facts.language);
    let bare_fields = bare_name_reaches_field(&facts.language);
    // The file's value bindings, for "does a local or parameter of the
    // calling method hide the field of that name?" (built on first use).
    let file_locals: std::cell::OnceCell<crate::scope::FileLocals> =
        std::cell::OnceCell::new();
    let param_store: Vec<(u32, String, String)> = facts
        .definitions
        .iter()
        .flat_map(|d| {
            // Go is name-first; it has its own reader.
            let mut v = if go {
                go_param_types(d)
            } else {
                collect_param_types(d, &facts.language)
            };
            if zig {
                for (_, _, ty) in &mut v {
                    *ty = zig_peel_type(ty).to_string();
                }
                // `self: anytype`, `self: *const Header` with `Header` a
                // type parameter: an instance of the container around it,
                // as `self` is by convention.
                v.retain(|(_, name, ty)| {
                    let head = ty.split(['.', '(']).next().unwrap_or(ty);
                    name != "self"
                        || head == "@This"
                        || facts
                            .type_spans
                            .iter()
                            .any(|t| t.name.rsplit('.').next() == Some(head))
                        || facts.imports.iter().any(|i| i.alias == head)
                });
            }
            v
        })
        .chain(crate::cpp_types::params(facts))
        .collect();
    // Key: (enclosing_start_byte, variable_name) -> type_name. Last write
    // wins, exactly as the repeated `map.insert` did.
    let type_map: HashMap<(u32, &str), &str> = param_store
        .iter()
        .map(|(byte, name, ty)| ((*byte, name.as_str()), ty.as_str()))
        .collect();

    // Pass 2: Scan references for constructor patterns that reveal types.
    // We look for assignment-like patterns in the source by examining
    // refs that look like constructors (name matches a type pattern).
    let constructor_types = find_constructor_assignments(facts);

    // Pass 2b: self-field LocalTypes, keyed by the method's body
    // start_byte so we don't bleed Type A's `self.store` into Type B's
    // methods within the same file. Ordinary locals are looked up per
    // call site (`lookup_local_type`) so two functions sharing a
    // variable name do not last-write-win.
    let mut self_field_map: HashMap<(u32, &str), &str> = HashMap::new();
    // C#: the path of an inherited field's type (`inherit_csharp_fields`).
    let mut field_paths: HashMap<(u32, &str), &str> = HashMap::new();
    // File-wide, last-write-wins map of ordinary locals: the lookup every
    // plugin except C++ was written against (see Strategy 3 below).
    let mut local_type_map: HashMap<&str, &str> = HashMap::new();
    // The module qualifier each of those locals' types was written with
    // (`sampler` → `pkg.samplers`); Python only — no other plugin
    // records one. Travels with the rewrite so a same-named class in
    // another module can be ruled out by where its file sits.
    let mut local_module_map: HashMap<&str, &str> = HashMap::new();
    let rust_patterns: std::collections::HashSet<(&str, u32)> = facts
        .rust_pattern_locals
        .iter()
        .map(|(n, b)| (n.as_str(), *b))
        .collect();
    for lt in &facts.local_types {
        // A TypeScript class field (`this.repo`), recorded per method of
        // its class by the plugin: read like a Python `self.` field.
        if js && lt.var_name.starts_with("this.")
            || member_prefix.is_some_and(|p| lt.var_name.starts_with(p))
        {
            self_field_map
                .insert((lt.scope_byte, lt.var_name.as_str()), lt.type_name.as_str());
            if !lt.type_module.is_empty() {
                field_paths.insert(
                    (lt.scope_byte, lt.var_name.as_str()),
                    lt.type_module.as_str(),
                );
            }
            continue;
        }
        // A bare call's result (`make()`) is read where it is in scope,
        // by `lookup_call_local`.
        if call_result_callee(&facts.language, &lt.type_name).is_some()
            && CALL_RESULT_LANGS.contains(&facts.language.as_str())
            || js
        {
            continue;
        }
        if lt.var_name.starts_with("self.") {
            self_field_map
                .insert((lt.scope_byte, lt.var_name.as_str()), lt.type_name.as_str());
        } else if go
            && (lt.type_name.is_empty()
                || lt.type_name.starts_with('<')
                || go_package_made(&lt.type_name))
        {
            // A Go value made through a package (`r := jobs.NewRunner()`,
            // `w := &jobs.Runner{}`) is typed only where its `:=` is in
            // scope. File-wide it would retype every `r` in the file —
            // the common short names repeat across functions.
        } else if rust
            && (cgg_core::rust_types::is_std_variant_payload(&lt.type_name)
                || rust_patterns.contains(&(lt.var_name.as_str(), lt.scope_byte)))
        {
            // A std enum variant's payload (`Component::Prefix(p)`), a
            // workspace variant's or an `Option`'s, types `p` only where
            // its pattern is in scope (`RustLets`); read file-wide it
            // would retype another function's `p`.
        } else {
            local_type_map.insert(lt.var_name.as_str(), lt.type_name.as_str());
            if !lt.type_module.is_empty() {
                local_module_map.insert(lt.var_name.as_str(), lt.type_module.as_str());
            }
        }
    }

    let rust_bindings = rust.then(|| RustBindings::build(facts));
    let rust_lets = if rust || go || zig {
        RustLets::build(facts, &spans)
    } else {
        RustLets::default()
    };

    // Pass 2c: "is `fn_name` called bare, before this site?" — answered
    // by scanning at first, by a map once scanning stops being cheaper.
    //
    // The original asked this with `facts.references.iter().any(...)`
    // per candidate, so the cost was O(receivers x candidates x
    // references) — **1,864,725,063 steps** on `erlang-otp`, 93% of them
    // from its 171 vendored C++ files.
    //
    // A map answers it in O(1), but building one is O(references) *with
    // hashing*, where a scan is O(references) with an integer compare
    // and a string compare that usually fails on the first byte. So the
    // map only wins once there are enough lookups to amortise it, and
    // choosing either strategy up front loses somewhere:
    //
    //   * always scan   -> the erlang-otp blowup above
    //   * always build  -> every file in every language pays for a map
    //                      most of them never use. Measured: 15 repos
    //                      >5% slower, `asyncapi-spec` +82.6%.
    //   * build lazily  -> better, but a file making one or two lookups
    //                      still pays more than the scans it replaced.
    //                      Measured: 4 repos slower in both runs,
    //                      `gcp-functions-samples` +83.4%.
    //
    // So: scan for the first `SCAN_BUDGET` lookups, then build. A file
    // that asks once pays one scan; a file that asks a million times
    // pays eight scans and a map. Both answer the identical predicate,
    // so the graph is unchanged either way.
    const SCAN_BUDGET: u32 = 8;
    let lookups = std::cell::Cell::new(0u32);
    let called_map: std::cell::OnceCell<HashMap<&str, u32>> = std::cell::OnceCell::new();
    let called_before = |fn_name: &str, before: u32| -> bool {
        let n = lookups.get();
        lookups.set(n.saturating_add(1));
        if n < SCAN_BUDGET && called_map.get().is_none() {
            return facts.references.iter().any(|r| {
                r.name == fn_name
                    && r.receiver_hint.is_empty()
                    && !r.value_ref
                    && r.site_byte < before
            });
        }
        called_map
            .get_or_init(|| {
                let mut m: HashMap<&str, u32> = HashMap::new();
                // A value reference names the function without calling
                // it: nothing it returns is in scope.
                for r in &facts.references {
                    if r.receiver_hint.is_empty() && !r.value_ref {
                        m.entry(r.name.as_str())
                            .and_modify(|b| *b = (*b).min(r.site_byte))
                            .or_insert(r.site_byte);
                    }
                }
                m
            })
            .get(fn_name)
            .is_some_and(|&b| b < before)
    };

    // Closure parameters and typed patterns, by name (see
    // `FileFacts::scoped_types`).
    let mut scoped: HashMap<&str, Vec<(u32, u32, &str)>> = HashMap::new();
    for st in &facts.scoped_types {
        scoped.entry(st.name.as_str()).or_default().push((
            st.start_byte,
            st.end_byte,
            st.type_name.as_str(),
        ));
    }

    // Pass 3: Rewrite receiver_hints.
    let t = lang_tallies(&facts.language);
    cgg_core::profile::count(t.refs, facts.references.len() as u64);
    cgg_core::profile::count(t.defs, facts.definitions.len() as u64);
    let _s3 = cgg_core::profile::span("types::pass3");
    let mut rewrites: Vec<(usize, String)> = Vec::new();
    // The module qualifier a rewrite's type was written with (Python
    // constructors like `pkg.samplers.Sampler`): ref index → module.
    let mut ref_modules: HashMap<usize, String> = HashMap::new();
    // The rewrites above that are guesses rather than a declaration in
    // scope (see `RefRecord::weak_receiver_type`): indices into `rewrites`'
    // reference positions.
    let mut weak: std::collections::HashSet<usize> = std::collections::HashSet::new();
    // JS/TS: `N.f()` where `N` is not the class of the name (`js_capitals`).
    let js_capitals: std::cell::OnceCell<crate::js_capitals::Capitals<'_>> =
        std::cell::OnceCell::new();
    let mut not_the_class: Vec<usize> = Vec::new();
    // JS/TS and Go rewrites (WS23) whose typed lookup may fall back to the
    // receiver as written when it finds nothing (`untyped_receivers`): a
    // JS local's construction, a Go declared parameter or receiver.
    let mut fallback: std::collections::HashSet<usize> = std::collections::HashSet::new();
    // The calling file's own functions' return types, built on first use
    // by Strategy 4 (see there).
    type OwnReturns<'f> = (HashMap<&'f str, Option<Option<&'f str>>>, bool);
    let own_returns: std::cell::OnceCell<OwnReturns<'_>> = std::cell::OnceCell::new();
    // Kotlin: each property a class declares (`private lateinit var vm:
    // Vm`, `val x: T = …`, a constructor's `val`/`var` parameter), with
    // the span of the class, or the file's own top-level ones. A Kotlin
    // class is recorded as a constructor spanning its body, so
    // `lookup_local_type` read such a declaration as some function's local
    // and the file-wide reading as a guess. It is a declaration, scoped to
    // its class (WS19): see [`kotlin_property_at`].
    let kotlin_fields_cell: std::cell::OnceCell<Vec<KotlinProperty>> =
        std::cell::OnceCell::new();
    let own_returns_of = || {
        own_returns.get_or_init(|| {
            let mut m: HashMap<&str, Option<Option<&str>>> = HashMap::new();
            for d in facts.definitions.iter().filter(|d| !d.is_nested_fn()) {
                agree(
                    m.entry(d.simple_name.as_str()).or_default(),
                    declared_return(&facts.language, d),
                );
            }
            let any = m.values().any(|v| v.flatten().is_some());
            (m, any)
        })
    };
    // What a bare call `name(…)` returns (WS23): the return type the
    // calling file's own definitions of `name` agree on, or, when the file
    // defines none and imports no such name, the one every definition of
    // it in the language declares. A declaration, agreed on, so not a
    // guess.
    // A name the file imports (a Java `import static a.B.status;`, a C#
    // `using static`) is that import's, which may be outside the tree.
    let imported_name = |name: &str| {
        facts.imports.iter().any(|imp| {
            imp.alias == name || imp.path.rsplit(['.', ':', '/']).next() == Some(name)
        })
    };
    let call_return = |name: &str| -> Option<&str> {
        match own_returns_of().0.get(name) {
            Some(v) => v.flatten(),
            None if imported_name(name) => None,
            None => return_types.get(&facts.language, name),
        }
    };
    let by_value = crate::member_types::typed_by_value(&facts.language);
    let mut own_copies: HashMap<&str, Vec<&cgg_core::ValueCopy>> = HashMap::new();
    for c in facts.value_copies.iter().filter(|_| by_value) {
        if c.name == c.source {
            own_copies.entry(c.name.as_str()).or_default().push(c);
        }
    }
    // Dart, Scala, Swift: what a bare call `name(…)` at `site` returns, and
    // whether that is a guess. The calling class's own member first, then
    // what every definition of the name in the language agrees on; the
    // file's own functions of the name, where others differ, a guess in a
    // class when some type declares a member of it, which the call may reach
    // by inheritance.
    type MemberReturns<'f> = HashMap<(&'f str, &'f str), Option<Option<&'f str>>>;
    let member_returns: std::cell::OnceCell<MemberReturns<'_>> =
        std::cell::OnceCell::new();
    let nested_fns: Vec<&DefRecord> = facts
        .definitions
        .iter()
        .filter(|d| d.is_nested_fn())
        .collect();
    let member_call_return = |name: &str, site: u32| -> Option<(&str, bool)> {
        // A function declared in a block around the call hides all others.
        let nested = nested_fns
            .iter()
            .filter(|d| d.simple_name == name)
            .filter_map(|d| d.nested_in.map(|(a, b)| (a, b, d)))
            .filter(|(a, b, _)| *a <= site && site < *b)
            .min_by_key(|(a, b, _)| b - a);
        if let Some((_, _, d)) = nested {
            return declared_return(&facts.language, d).map(|ty| (ty, false));
        }
        let owner = enclosing_def(facts, &spans, site)
            .and_then(|d| crate::names::split_last_segment(&d.qualified_name))
            .map(|(o, _)| o);
        let own = owner.and_then(|o| {
            let by_owner = member_returns.get_or_init(|| {
                let mut m = MemberReturns::new();
                for d in facts.definitions.iter().filter(|d| !d.is_nested_fn()) {
                    if let Some((o, _)) =
                        crate::names::split_last_segment(&d.qualified_name)
                    {
                        agree(
                            m.entry((o, d.simple_name.as_str())).or_default(),
                            declared_return(&facts.language, d),
                        );
                    }
                }
                m
            });
            by_owner.get(&(o, name)).copied().flatten()
        });
        if let Some(ty) = own {
            return ty.map(|ty| (ty, false));
        }
        if imported_name(name) {
            return None;
        }
        if let Some(ty) = return_types.get(&facts.language, name) {
            return Some((ty, false));
        }
        let ty = own_returns_of().0.get(name)?.flatten()?;
        let member =
            owner.is_some() && return_types.is_member_name(&facts.language, name);
        Some((ty, member))
    };
    let call_results = CALL_RESULT_LANGS.contains(&facts.language.as_str());
    let kotlin_top: std::cell::OnceCell<Vec<bool>> = std::cell::OnceCell::new();
    // Kotlin (WS35): what a bare call `name(…)` at `site` returns. Kotlin
    // reads a bare name as the calling class's member before a top-level
    // function, and a member, an extension or a local function of the name
    // may be in scope anywhere, so: the calling class's own member when it
    // is the one such definition of the name in the run; otherwise, only
    // for a name no member, extension or local function carries, the
    // calling file's own top-level functions, then (when the file imports
    // no such name) every top-level function of the name in the language.
    // `this_only`: the call was written `this.name(…)`.
    let kotlin_call_return = |name: &str, site: u32, this_only: bool| -> Option<&str> {
        let tops = kotlin_top.get_or_init(|| kotlin_top_level_defs(facts));
        let scoped = return_types.kotlin_scoped(name);
        let enc = enclosing_def(facts, &spans, site);
        // A call in an extension's body may be the extended type's member.
        if enc.is_some_and(|d| kotlin_extension(&d.signature_hint)) {
            return None;
        }
        let owner = enc.map_or("", |d| {
            if d.variant == cgg_core::DefVariant::Constructor {
                d.qualified_name.as_str()
            } else {
                d.qualified_name.rsplit_once('.').map_or("", |(o, _)| o)
            }
        });
        if !owner.is_empty() && !facts.packages.iter().any(|p| p == owner) {
            let members: Vec<&DefRecord> = facts
                .definitions
                .iter()
                .enumerate()
                .filter(|&(i, d)| {
                    !tops[i]
                        && d.variant != cgg_core::DefVariant::Constructor
                        && d.simple_name == name
                        && d.qualified_name
                            .strip_suffix(name)
                            .and_then(|q| q.strip_suffix('.'))
                            == Some(owner)
                })
                .map(|(_, d)| d)
                .collect();
            if !members.is_empty() {
                if members.len() != scoped {
                    return None;
                }
                let mut slot = None;
                for d in &members {
                    agree(&mut slot, declared_return(&facts.language, d));
                }
                let ty = slot.flatten()?;
                // A type parameter of the class (`class Box<Item>`).
                let class_params = facts
                    .definitions
                    .iter()
                    .find(|d| {
                        d.variant == cgg_core::DefVariant::Constructor
                            && d.qualified_name == owner
                    })
                    .map(|d| kotlin_type_params(&d.signature_hint))
                    .unwrap_or_default();
                return (!class_params.contains(&ty)).then_some(ty);
            }
        }
        if this_only || scoped > 0 {
            return None;
        }
        let mut slot = None;
        for (i, d) in facts.definitions.iter().enumerate() {
            if tops[i] && d.simple_name == name {
                agree(&mut slot, declared_return(&facts.language, d));
            }
        }
        match slot {
            Some(v) => v,
            None if imported_name(name) => None,
            None => return_types.get(&facts.language, name),
        }
    };
    // Kotlin: the call a call-result receiver or local names is a bare
    // one: not through a receiver, not inside a scope-function lambda
    // whose receiver may declare it (`x.run { make() }`).
    let kotlin_bare_site = |name: &str, from: u32, exact: bool| {
        facts
            .references
            .iter()
            .filter(|r| {
                r.name == name
                    && !r.value_ref
                    && if exact {
                        r.site_byte == from
                    } else {
                        r.site_byte >= from
                    }
            })
            .min_by_key(|r| r.site_byte)
            .is_some_and(|r| r.receiver_hint.is_empty() && !r.implicit_receiver)
    };
    // Names worth a scoped lookup: a local recorded as a call's result, a
    // JS/TS local recorded with a type.
    let call_local_names: std::collections::HashSet<&str> = if call_results {
        facts
            .local_types
            .iter()
            .filter(|lt| call_result_callee(&facts.language, &lt.type_name).is_some())
            .map(|lt| lt.var_name.as_str())
            .collect()
    } else {
        Default::default()
    };
    let js_local_names: std::collections::HashSet<&str> = if js {
        facts
            .local_types
            .iter()
            .map(|lt| lt.var_name.as_str())
            .collect()
    } else {
        Default::default()
    };
    let local_index: std::cell::OnceCell<LocalIndex<'_>> = std::cell::OnceCell::new();
    let local_index_of = || local_index.get_or_init(|| LocalIndex::build(facts));
    let file_level_types: std::cell::OnceCell<HashMap<&str, &str>> =
        std::cell::OnceCell::new();
    let has_minted = facts.definitions.iter().any(DefRecord::is_minted_closure);
    // C#, Java, Groovy: the receivers whose type another file wrote
    // (`RefRecord::retyped_receiver`). A Java or Groovy method's return
    // type is read without its path (`Lib.Result` as `Result`), so it names
    // no class here either.
    let jvm = matches!(facts.language.as_str(), "java" | "groovy");
    let cs = jvm || facts.language == "csharp";
    let mut foreign: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let own_field = |field: &str, ty: &str| {
        facts
            .field_types
            .iter()
            .any(|f| f.field == field && f.type_name == ty)
    };
    // C++: what the scopes around a site bind a name to, where the
    // plugin's locals table knows.
    let cpp_bound = |name: &str, arrow: bool, site: u32| {
        let table = file_locals.get_or_init(|| crate::scope::FileLocals::build(facts));
        cpp_bound_local(facts, table, local_index_of(), &spans, name, arrow, site)
    };
    let nested_aliases =
        facts.language == "swift" && aliases.keys().any(|k| k.contains('.'));
    for (i, rref) in facts.references.iter().enumerate() {
        let rh = rref.receiver_hint.as_str();
        // `typealias G = F`: `G.make()` and `G().run()` are calls on `F`.
        if facts.language == "swift"
            && let Some(ty) = aliases.get(rh).or_else(|| {
                // An alias of the calling type, or of one around it.
                if !nested_aliases || !rh.starts_with(char::is_uppercase) {
                    return None;
                }
                let caller = enclosing_def(facts, &spans, rref.site_byte)?;
                crate::swift_modules::alias_around(aliases, rh, &caller.qualified_name)
            })
            && !return_types.alias_declares(rh, ty, &rref.name)
        {
            rewrites.push((i, ty.clone()));
            continue;
        }
        // A cast or construction receiver is already its type, and one
        // `kotlin_types` read is outside the tree.
        if rref.typed_receiver
            || rref.kotlin.as_ref().is_some_and(|k| k.outside.is_some())
        {
            continue;
        }
        // (In QL `self`, `Self` and `cls` are ordinary variables; in Zig
        // `self` is a parameter with a written type.)
        let ql_names = facts.language == "ql";
        if rh.is_empty()
            || (rh == "self" && !ql_names && !zig)
            || (rh == "Self" && !ql_names)
            || (rh == "cls" && !ql_names)
            || rh == "this"
            || rh == cgg_core::VALUE_REF_HINT
            // A C++ member initializer (`: Base(1)`, receiver `super`)
            // names the caller's bases, never a variable; a `super::f()`
            // is a path, which a `using super = Base;` may type.
            || (facts.language == "cpp" && rh == "super" && !rref.path_receiver)
        {
            continue;
        }

        // `make().work()`, `[F make].work`: the receiver is a bare call's
        // result, typed by what that call is declared to return. A call
        // whose return type is unknown is left as written.
        if kotlin {
            // `this.make().work()`: the calling class's own member only.
            if let Some(callee) = rh
                .strip_prefix("this.")
                .and_then(|r| call_result_callee(&facts.language, r))
            {
                if let Some(ty) = kotlin_call_return(callee, rref.site_byte, true) {
                    rewrites.push((i, ty.to_string()));
                }
                continue;
            }
            if let Some(callee) = call_result_callee(&facts.language, rh) {
                if kotlin_bare_site(callee, rref.site_byte, true)
                    && let Some(ty) = kotlin_call_return(callee, rref.site_byte, false)
                {
                    rewrites.push((i, ty.to_string()));
                }
                continue;
            }
            // `val t = make(); t.work()`: the local in scope is the call's
            // result. An untyped one keeps the readings it had before
            // (WS35), as the type-first languages' do.
            if call_local_names.contains(rh)
                && let Some(lt) = lookup_call_local_decl(
                    facts,
                    &spans,
                    local_index_of(),
                    rref.site_byte,
                    rh,
                )
                && let Some(callee) = call_result_callee(&facts.language, &lt.type_name)
                && kotlin_bare_site(callee, lt.scope_byte, false)
                && let Some(ty) = kotlin_call_return(callee, lt.scope_byte, false)
            {
                rewrites.push((i, ty.to_string()));
                continue;
            }
        }
        if by_value
            && let Some(callee) = call_result_callee(&facts.language, rh).or_else(|| {
                call_local_names
                    .contains(rh)
                    .then(|| {
                        let locals = file_locals
                            .get_or_init(|| crate::scope::FileLocals::build(facts));
                        let ix = local_index_of();
                        match locals.binding_decl_at(rh, rref.site_byte) {
                            Some(b) => declared_as(ix, rh, &b).and_then(|lt| {
                                call_result_callee(&facts.language, &lt.type_name)
                            }),
                            None => {
                                lookup_call_local(facts, &spans, ix, rref.site_byte, rh)
                            }
                        }
                    })
                    .flatten()
            })
        {
            if let Some((ty, guess)) = member_call_return(callee, rref.site_byte)
                && !return_types.only_an_extensions(&facts.language, ty, &rref.name)
            {
                if guess {
                    weak.insert(i);
                }
                rewrites.push((i, ty.to_string()));
            }
            continue;
        }
        if call_results && let Some(callee) = call_result_callee(&facts.language, rh) {
            if let Some(ty) = call_return(callee) {
                if cs && (jvm || !own_returns_of().0.contains_key(callee)) {
                    foreign.insert(i);
                }
                rewrites.push((i, ty.to_string()));
            }
            continue;
        }
        // `var t = make(); t.work()`: a local the plugin recorded as a bare
        // call's result (`make()`) has that call's declared return type.
        // Groovy's `def` local may be reassigned a value of another type,
        // so there the reading is a guess.
        if call_results
            && !kotlin
            && !by_value
            && call_local_names.contains(rh)
            && let Some(callee) =
                lookup_call_local(facts, &spans, local_index_of(), rref.site_byte, rh)
            && let Some(ty) = call_return(callee)
        {
            if facts.language == "groovy" {
                weak.insert(i);
            }
            if cs && (jvm || !own_returns_of().0.contains_key(callee)) {
                foreign.insert(i);
            }
            rewrites.push((i, ty.to_string()));
            continue;
        }

        // `kernel->streams` / `this->streams` / `obj.streams`. The base
        // is a local, a parameter, `this`, or an object-like macro; each
        // following identifier is a field. A chain that does not fully
        // resolve is left as written — a partial type would name the
        // wrong receiver.
        if facts.language == "cpp" && (rh.contains("->") || rh.contains('.')) {
            if let Some(ty) = member_chain_type(
                rh,
                rref.arrow,
                facts,
                &spans,
                rref.site_byte,
                &type_map,
                fields,
                macros,
                &|name, deref| cpp_bound(name, deref, rref.site_byte),
                &|name| {
                    file_locals
                        .get_or_init(|| crate::scope::FileLocals::build(facts))
                        .binds(name, rref.site_byte)
                },
            ) {
                let base = rh.split(['.', '-']).next().unwrap_or(rh).trim();
                if matches!(cpp_bound(base, false, rref.site_byte), CppBound::Guess(_)) {
                    weak.insert(i);
                }
                rewrites.push((i, ty));
            }
            continue;
        }

        // `self.cache.as_ref().unwrap().peek()`: what the field's
        // `Option` holds (see `cgg_core::OPTION_PAYLOAD_SUFFIX`).
        if rust
            && let Some(base) = rust_option_payload_base(rh)
            && let Some(enc) = enclosing_def(facts, &spans, rref.site_byte)
        {
            let key = format!("{base}{}", cgg_core::OPTION_PAYLOAD_SUFFIX);
            if let Some(&ty) = self_field_map.get(&(enc.start_byte, key.as_str())) {
                rewrites.push((i, ty.to_string()));
                continue;
            }
        }

        // A lock guard (`x.lock()`, `self.store.write().unwrap()`) derefs
        // to what the lock holds; the plugin and the parameter parser
        // record that type under `<base>#guard` wherever a declared type
        // went through `Mutex`/`RwLock`/`RefCell`.
        if rust && let Some(base) = rust_guard_base(rh) {
            let key = format!("{base}{GUARD_SUFFIX}");
            let enc = enclosing_def(facts, &spans, rref.site_byte);
            let ty = if base.starts_with("self.") {
                enc.and_then(|e| {
                    self_field_map.get(&(e.start_byte, key.as_str())).copied()
                })
            } else {
                enc.and_then(|e| type_map.get(&(e.start_byte, key.as_str())).copied())
                    .or_else(|| {
                        rust_lets.visible(
                            &key,
                            rref.site_byte,
                            enc.map(|d| (d.start_byte, d.end_byte)),
                        )
                    })
            };
            if let Some(ty) = ty {
                rewrites.push((i, ty.to_string()));
            }
            continue;
        }

        // Kotlin `this.d.m()`: the property `d` of the class around the
        // site. In an extension function `this` is the extended type.
        if kotlin && let Some(prop) = rh.strip_prefix("this.") {
            let extension = enclosing_def(facts, &spans, rref.site_byte)
                .is_some_and(|d| kotlin_extension(&d.signature_hint));
            if !extension
                && is_plain_ident(prop)
                && let Some(ty) = kotlin_member_at(
                    kotlin_fields_cell.get_or_init(|| kotlin_properties(facts)),
                    prop,
                    rref.site_byte,
                )
            {
                rewrites.push((i, ty.to_string()));
            }
            continue;
        }

        // Special-case `self.<field>` BEFORE the dot/colon filter
        // below — the field's type comes from the per-method scoped
        // self_field_map populated by the Rust and Python extractors.
        if rh.starts_with("self.")
            || (js && rh.starts_with("this."))
            || member_prefix.is_some_and(|p| rh.starts_with(p))
        {
            if let Some(enc) = enclosing_def(facts, &spans, rref.site_byte)
                && let Some(&ty) = self_field_map.get(&(enc.start_byte, rh))
                && (!js || return_types.ts_classes.field_call_typable(ty, &rref.name))
                && (member_prefix.is_none()
                    || return_types.field_type_known(&facts.language, ty, &rref.name)
                    || return_types.swift_settled(&facts.language, ty)
                    || return_types.field_type_outside(
                        facts.file,
                        &facts.language,
                        ty,
                        &rref.name,
                    ))
            {
                if let Some(path) = field_paths.get(&(enc.start_byte, rh)) {
                    foreign.insert(i);
                    ref_modules.insert(i, path.to_string());
                } else if cs && !own_field(rh.trim_start_matches("this."), ty) {
                    foreign.insert(i);
                }
                rewrites.push((i, ty.to_string()));
                continue;
            }
            // Python, JS/TS, Groovy: a type the values the class gives the
            // field name, read only when it comes from outside the tree.
            if let Some(enc) = enclosing_def(facts, &spans, rref.site_byte)
                && let Some(&ty) = self_field_map
                    .get(&(enc.start_byte, format!("{rh}{FIELD_VALUE_SUFFIX}").as_str()))
                && return_types.field_type_outside(
                    facts.file,
                    &facts.language,
                    ty,
                    &rref.name,
                )
            {
                if cs && !own_field(rh.trim_start_matches("this."), ty) {
                    foreign.insert(i);
                }
                rewrites.push((i, ty.to_string()));
                continue;
            }
            // No match — leave as-is so the resolver can still try a
            // direct lookup downstream.
            continue;
        }

        // `#define THEKERNEL Kernel::instance` — the name is uppercase,
        // so it would otherwise be skipped as a type-looking path.
        // Both tables come from C/C++ sources; a Python or Java receiver
        // that happens to share the name is not that macro or alias.
        if matches!(facts.language.as_str(), "c" | "cpp") {
            if let Some(ty) = macros.get(rh) {
                rewrites.push((i, ty.clone()));
                continue;
            }
            // `const Q& type` is a variable, whatever `using type = T;`
            // says elsewhere; so is the field `ctx.out()` is called on.
            if rref.path_receiver
                && let Some(ty) = aliases.get(rh)
                && ty != rh
                && !file_locals
                    .get_or_init(|| crate::scope::FileLocals::build(facts))
                    .binds(rh, rref.site_byte)
            {
                rewrites.push((i, ty.clone()));
                continue;
            }
        }

        // C#: a bare capitalized name the calling type declares as a
        // field or property (`Repo.Find()` for `this.Repo.Find()`). C#
        // looks a simple name up among the enclosing type's members before
        // any type of that name, so the member's declared type wins, when
        // it declares the method and no local or parameter binds the name.
        if facts.language == "csharp"
            && rh.starts_with(char::is_uppercase)
            && !rref.path_receiver
            && rh.chars().all(|c| c.is_alphanumeric() || c == '_')
            && let Some(enc) = enclosing_def(facts, &spans, rref.site_byte)
            && let Some(&ty) =
                self_field_map.get(&(enc.start_byte, format!("this.{rh}").as_str()))
            && return_types.field_type_known(&facts.language, ty, &rref.name)
            && !file_locals
                .get_or_init(|| crate::scope::FileLocals::build(facts))
                .binding_decl_at(rh, rref.site_byte)
                .is_some_and(|b| b.start >= enc.start_byte || b.decl >= enc.start_byte)
        {
            if let Some(path) =
                field_paths.get(&(enc.start_byte, format!("this.{rh}").as_str()))
            {
                foreign.insert(i);
                ref_modules.insert(i, path.to_string());
            } else if !own_field(rh, ty) {
                foreign.insert(i);
            }
            rewrites.push((i, ty.to_string()));
            continue;
        }

        // A path receiver (`config::load()`) names a module or crate,
        // never a variable, even when a local of the same name exists. A
        // capitalised name is one too, unless it is a value that hides a
        // TypeScript namespace of the name (`function g(N: T) { N.f() }`)
        // or, in Apex, a variable or field in scope (`Svc Tool;`). In C++ a
        // class is written before `::`, so what `.` and `->` follow is a
        // value (`auto Id = make(); Id.token()`).
        let apex_variable = || {
            facts.language == "apex"
                && (file_locals
                    .get_or_init(|| crate::scope::FileLocals::build(facts))
                    .binding_decl_at(rh, rref.site_byte)
                    .is_some()
                    || enclosing_def(facts, &spans, rref.site_byte).is_some_and(|enc| {
                        self_field_map.contains_key(&(
                            enc.start_byte,
                            format!("this.{rh}").as_str(),
                        ))
                    }))
        };
        // Nor is one that a JS/TS parameter, local or module variable binds
        // (`function g(Q: Other) { Q.f() }`). One of no known type is not
        // the class whose name it hides.
        let capital = if js && rh.starts_with(char::is_uppercase) {
            js_capitals
                .get_or_init(|| crate::js_capitals::Capitals::of(facts))
                .reading(rh, &rref.name, rref.site_byte)
        } else {
            Reading::Named
        };
        if matches!(
            capital,
            Reading::Value { local: true } | Reading::OutOfScope
        ) {
            not_the_class.push(i);
        }
        let js_value = matches!(capital, Reading::Value { .. });
        if (rh.starts_with(char::is_uppercase)
            && !facts.ns_hidden.get(&i).is_some_and(|h| h.names_namespace)
            && !js_value
            && !cpp
            && !apex_variable())
            || rh.contains("::")
            || rh.contains('.')
            || rref.path_receiver
        {
            continue;
        }

        // C++: a lambda's parameter, or a local of a block or a lambda's
        // body, hides the parameter or local of the name around it. One of
        // no known type is not that outer one either.
        let cpp_binding = if cpp {
            cpp_bound(rh, rref.arrow, rref.site_byte)
        } else {
            CppBound::Unknown
        };
        if let CppBound::Typed(ty) = cpp_binding {
            rewrites.push((i, ty.to_string()));
            continue;
        }
        if let CppBound::Guess(ty) = cpp_binding
            && return_types.guess_reaches(&facts.language, ty, &rref.name)
        {
            weak.insert(i);
            rewrites.push((i, ty.to_string()));
            continue;
        }
        let cpp_untyped = matches!(cpp_binding, CppBound::Untyped | CppBound::Guess(_));

        // A closure's typed parameter (or a typed pattern) is in scope
        // only over its own span, and shadows every outer binding of the
        // name there.
        if let Some(ty) = scoped.get(rh).and_then(|spans| {
            // Scala: a name bound again inside the pattern's span is that
            // binding's.
            let bound_again = |s: u32, e: u32| {
                facts.language == "scala"
                    && local_index_of()
                        .binds(rh)
                        .iter()
                        .filter(|b| {
                            s <= b.start_byte
                                && b.end_byte <= e
                                && b.start_byte <= rref.site_byte
                                && rref.site_byte < b.end_byte
                        })
                        .nth(1)
                        .is_some()
            };
            spans
                .iter()
                .filter(|(s, e, _)| *s <= rref.site_byte && rref.site_byte < *e)
                .filter(|(s, e, _)| !bound_again(*s, *e))
                .min_by_key(|(s, e, _)| (e - s, std::cmp::Reverse(*s)))
                .map(|(_, _, ty)| *ty)
        }) {
            // A Ruby class may answer a method cgg sees no `def` of
            // (`method_missing`, a gem reopening it): the receiver is
            // then read as written.
            if facts.language == "ruby" {
                fallback.insert(i);
            }
            rewrites.push((i, ty.to_string()));
            continue;
        }

        // Scala: a parameter of a primitive type is read as one only for a
        // call an extension of the tree may take.
        let reads = |ty: &str| {
            facts.language != "scala"
                || !is_primitive(ty)
                || return_types.extensions.settle("scala", ty, &rref.name)
        };

        cgg_core::profile::count(t.enclosing_scans, facts.definitions.len() as u64);
        let enclosing = {
            let _s = cgg_core::profile::span("types::enclosing-def");
            enclosing_def(facts, &spans, rref.site_byte)
        };

        // `p->f()` on a C++ variable declared as a class template reaches
        // what its `operator->` returns, recorded under `p#deref`; `p.f()`
        // and a raw pointer's `p->f()` reach the declared type itself.
        let deref_key = (cpp && rref.arrow).then(|| format!("{rh}{DEREF_SUFFIX}"));

        // A minted closure's own typed parameter (`func(r *http.Request)`
        // handed to a registrar) shadows the calling function's.
        if has_minted
            && let Some(own) = innermost_minted(facts, rref.site_byte, enclosing)
            && let Some(&ty) = type_map.get(&(own.start_byte, rh))
            && reads(ty)
        {
            if go {
                fallback.insert(i);
            }
            rewrites.push((i, ty.to_string()));
            continue;
        }

        // Where the receiver's name is read from: a copy of its own name
        // (Swift `if let db {`, `guard let db = db else {`) holds what the
        // name meant before it.
        let read_at = if let Some(copies) = own_copies.get(rh) {
            before_own_copies(
                copies,
                file_locals.get_or_init(|| crate::scope::FileLocals::build(facts)),
                rref.site_byte,
                rh,
            )
        } else {
            rref.site_byte
        };
        // Whether at most one binding of `name` made since `from` holds there.
        let one_binding_since = |name: &str, from: u32| {
            let holds = |b: &&&cgg_core::LocalBinding| {
                b.start_byte <= read_at && read_at < b.end_byte && b.decl_byte >= from
            };
            let binds = local_index_of().binds(name);
            binds.iter().filter(holds).nth(1).is_none()
        };
        // Strategy 1: parameter type annotations. A Rust parameter a
        // later `let` re-binds no longer has its declared type there.
        // QL records its parameters as locals already read through the
        // module parameters in scope (`P::Ap` is `Sig::Ap`), which the
        // signature text is not: Strategy 3 reads them.
        if let Some(enc) = enclosing
            && facts.language != "ql"
            && !cpp_untyped
            && let Some(&ty) = deref_key
                .as_deref()
                .and_then(|k| type_map.get(&(enc.start_byte, k)))
                .or_else(|| type_map.get(&(enc.start_byte, rh)))
            && reads(ty)
            && !rust_bindings
                .as_ref()
                .is_some_and(|b| b.shadowed_since(rh, enc.start_byte, rref.site_byte))
            // Dart, Scala, Swift: a local or a closure's parameter of the
            // name around the call hides the function's own.
            && (!by_value || one_binding_since(rh, enc.start_byte))
            // Go (WS23): a declaration in an inner block, or a function
            // literal's own parameter, hides the parameter there; the
            // plugin records it as a local, ended where its block ends.
            && !(go
                && rust_lets
                    .visible_at(
                        rh,
                        rref.site_byte,
                        Some((enc.start_byte, enc.end_byte)),
                    )
                    .is_some_and(|(at, ty)| at > enc.start_byte && !ty.is_empty()))
        {
            // A Go type that declares no such method may promote it from an
            // embedded type of another package, which the base chain
            // cannot always follow: the receiver is then read as written.
            if go {
                fallback.insert(i);
            }
            rewrites.push((i, ty.to_string()));
            continue;
        }
        // Kotlin (WS14b): a lambda or an object expression's method sees
        // the parameters of the functions around it, as a Dart, Scala or
        // Swift nested function does.
        if (kotlin
            || enclosing.is_some_and(DefRecord::is_nested_fn) && one_binding_since(rh, 0))
            && let Some(ty) = facts
                .definitions
                .iter()
                .filter(|d| d.start_byte <= rref.site_byte && rref.site_byte < d.end_byte)
                .filter(|d| enclosing.is_none_or(|e| d.start_byte != e.start_byte))
                // A function, not a class: a primary constructor's
                // parameters are not its properties' declared types.
                .filter(|d| d.variant != cgg_core::DefVariant::Constructor)
                .max_by_key(|d| (d.start_byte, std::cmp::Reverse(d.end_byte)))
                .and_then(|d| type_map.get(&(d.start_byte, rh)))
            && reads(ty)
        {
            // `CacheRequest?` is a `CacheRequest` once the call is made.
            rewrites.push((i, ty.trim_end_matches('?').to_string()));
            continue;
        }

        // A bare name of a field of the calling method's class
        // (`realm.doImport()` meaning `this.realm.doImport()`), in the
        // languages where a bare name reaches a field: the field's
        // declared type, unless a local or parameter the calling method
        // declares binds the name at the site. Untyped parameters and
        // locals are in the plugin's locals table; typed parameters were
        // read by Strategy 1 above.
        let mut hidden_field_ty: Option<&str> = None;
        if bare_fields && let Some(enc) = enclosing {
            let ty = if cpp {
                crate::names::owner_from_qn(&enc.qualified_name)
                    .and_then(|owner| {
                        fields.get(owner.rsplit("::").next().unwrap_or(owner))
                    })
                    .and_then(|of| {
                        deref_key
                            .as_deref()
                            .and_then(|k| of.get(k))
                            .or_else(|| of.get(rh))
                    })
                    .map(String::as_str)
            } else {
                member_prefix.and_then(|p| {
                    let read = |key: String| {
                        self_field_map.get(&(enc.start_byte, key.as_str())).copied()
                    };
                    let outside = |ty: &&str| {
                        return_types.field_type_outside(
                            facts.file,
                            &facts.language,
                            ty,
                            &rref.name,
                        )
                    };
                    read(format!("{p}{rh}"))
                        .filter(|ty| {
                            return_types.field_type_known(&facts.language, ty, &rref.name)
                                || return_types.swift_settled(&facts.language, ty)
                                || outside(ty)
                        })
                        .or_else(|| {
                            read(format!("{p}{rh}{FIELD_VALUE_SUFFIX}")).filter(outside)
                        })
                })
            };
            let typed_local = || {
                facts.local_types.iter().any(|lt| {
                    lt.var_name == rh
                        && !(cpp
                            && cpp_out_of_scope(
                                local_index_of(),
                                rh,
                                lt.scope_byte,
                                rref.site_byte,
                            ))
                        && enc.start_byte <= lt.scope_byte
                        && lt.scope_byte < enc.end_byte
                })
            };
            // Java's locals table records every local declaration, so only
            // one in scope at the site hides the field (`{ T x; } x.m()`
            // reaches it); elsewhere any typed local of the calling method.
            let bound = file_locals
                .get_or_init(|| crate::scope::FileLocals::build(facts))
                .binding_decl_at(rh, rref.site_byte)
                .is_some_and(|b| b.start >= enc.start_byte || b.decl >= enc.start_byte);
            if let Some(ty) = ty {
                if !bound
                    && (matches!(facts.language.as_str(), "java" | "apex")
                        || !typed_local())
                {
                    if let Some(path) =
                        field_paths.get(&(enc.start_byte, format!("this.{rh}").as_str()))
                    {
                        foreign.insert(i);
                        ref_modules.insert(i, path.to_string());
                    } else if cs && !own_field(rh, ty) {
                        foreign.insert(i);
                    }
                    rewrites.push((i, ty.to_string()));
                    continue;
                }
                // An untyped parameter or local (a lambda's `store =>`, a
                // `foreach (var store in …)`) hides the field: a reading
                // of the name that is the field's own type is a guess.
                if bound && !typed_local() {
                    hidden_field_ty = Some(ty);
                }
            }
        }

        // Strategy 3: explicit local variable type declarations. C++ looks
        // them up per call site, scoped to the enclosing callable, so two
        // `stream` locals in one file do not last-write-win. Every other
        // plugin keeps the file-wide map: their `scope_byte` conventions
        // differ (PHP records none), and scoping them changed resolution
        // in every language on the corpus, losing 1,698 high-confidence
        // edges outside C/C++.
        //
        // Rust's `scope_byte` is the `let` statement itself, so it can be
        // scoped too: the latest `let` before the site whose enclosing
        // callable also encloses the site. File-wide last-write-wins
        // retyped every `map` in a file as the external `http::HeaderMap`
        // once one test wrote `let map = http::HeaderMap::new()`, and the
        // local `HeaderMap`'s own calls stopped resolving. A site with no
        // visible `let` keeps the file-wide answer it always had.
        // Whether the reading below is a declaration in scope at the site:
        // C++, Zig and a Go package-made value are looked up where they
        // are; a Rust `let` visible at the site, or a C#/Kotlin one in the
        // calling function, likewise. The file-wide map is a declaration
        // somewhere in the file — scoped only when the calling function
        // (or the file's own top level: a field) declares the name with
        // that type too.
        let mut scoped_reading = cpp || zig;
        // Java, Python, Groovy, C#, Kotlin: what the name is bound to at the site.
        // Another function's local of the name is no declaration of it
        // (issue #44): a local or parameter bound here is typed by its own
        // declaration, and an unbound name by one outside every function.
        // A local whose declaration names no type (`val r = a.b()`, a
        // lambda's `r ->`) keeps, as a guess, the one type every other `r`
        // of the file is declared with, when that type has the member.
        let bound_here = std::cell::Cell::new(false);
        let guessed = || {
            agreed_local_type(facts, local_index_of(), rh)
                .filter(|ty| return_types.guess_reaches(&facts.language, ty, &rref.name))
        };
        let scoped_or_file_level = || {
            if facts.locals.is_empty() {
                return local_type_map.get(rh).copied();
            }
            match bound_local(
                facts,
                file_locals.get_or_init(|| crate::scope::FileLocals::build(facts)),
                local_index_of(),
                rref.site_byte,
                rh,
            ) {
                BoundLocal::Typed(ty) => {
                    bound_here.set(true);
                    (!ty.is_empty()
                        && !return_types.is_script_function(
                            &facts.language,
                            ty,
                            &rref.name,
                        ))
                    .then_some(ty)
                }
                BoundLocal::Untyped => guessed(),
                BoundLocal::Free => file_level_types
                    .get_or_init(|| file_level_types_of(facts, local_index_of()))
                    .get(rh)
                    .copied()
                    // A Kotlin property may declare no type (`val r =
                    // rule()`), and a Python name is not always recorded
                    // as a local; elsewhere a field names its own type.
                    .filter(|ty| {
                        !kotlin || call_result_callee(&facts.language, ty).is_none()
                    })
                    .or_else(|| {
                        (kotlin || facts.language == "python")
                            .then(guessed)
                            .flatten()
                    }),
            }
        };
        let local_ty = if cpp_untyped {
            None
        } else if cpp {
            let ix = local_index_of();
            let read = |key: &str| {
                lookup_local_type_where(facts, &spans, rref.site_byte, key, &|lt| {
                    !cpp_out_of_scope(ix, rh, lt.scope_byte, rref.site_byte)
                        && call_result_callee(&facts.language, &lt.type_name).is_none()
                })
                .map(|(_, ty)| ty)
            };
            deref_key.as_deref().and_then(read).or_else(|| read(rh))
        } else if rust {
            // The `let` in scope, unless a later untyped binding hides it.
            // A site with no visible `let` keeps the file-wide answer it
            // always had: refusing it whenever some untyped binding of the
            // name is in scope was measured (WS13) to drop 161 high edges,
            // about 70% of them right, to fix two dead-code findings.
            let bindings = rust_bindings.as_ref();
            match rust_lets.visible_at(
                rh,
                rref.site_byte,
                enclosing.map(|d| (d.start_byte, d.end_byte)),
            ) {
                // An entry with no type is a `let` whose value cgg read
                // and could not type (`let x = self.m()`, see
                // `settle_rust_method_call_locals`): the name is bound
                // there, so no other function's reading of it applies.
                Some((at, ty)) => {
                    scoped_reading = true;
                    (!ty.is_empty()
                        && !bindings
                            .is_some_and(|b| b.shadowed_since(rh, at, rref.site_byte)))
                    .then_some(ty)
                }
                None => local_type_map.get(rh).copied(),
            }
        } else if zig {
            rust_lets
                .visible(
                    rh,
                    rref.site_byte,
                    enclosing.map(|d| (d.start_byte, d.end_byte)),
                )
                .filter(|ty| !ty.is_empty())
        } else if go {
            // Go's own reading stays file-wide, as before; only a value
            // made through a package is looked up where it is in scope. A
            // value made by a bare call of the calling package (`x :=
            // f()`, WS27) is a declaration in scope, which a file-wide
            // reading of the name elsewhere does not override.
            let scoped = rust_lets
                .visible(
                    rh,
                    rref.site_byte,
                    enclosing.map(|d| (d.start_byte, d.end_byte)),
                )
                .filter(|ty| go_package_made(ty));
            let bare_call = scoped.filter(|ty| !ty.contains('.'));
            let read = if bare_call.is_some() {
                bare_call
            } else {
                local_type_map.get(rh).copied().or(scoped)
            };
            if read.is_some() && read == scoped {
                scoped_reading = true;
                // When the calling package has no `f` with a declared
                // result, the receiver is read as written.
                if bare_call.is_some() {
                    fallback.insert(i);
                }
            }
            // A package-level `var` (`var c = redis.NewClient()`, `var c
            // *redis.Client`), where no parameter or local of the calling
            // function binds the name: read as a `:=` local of the same
            // declaration would be, falling back to the receiver as
            // written when the typed lookup finds nothing.
            read.or_else(|| {
                let m = module_binding_type(
                    facts,
                    local_index_of(),
                    rref.site_byte,
                    rh,
                    enclosing,
                )?;
                scoped_reading = true;
                fallback.insert(i);
                Some(m.type_name.as_str())
            })
        } else if matches!(facts.language.as_str(), "csharp" | "kotlin" | "ql") {
            // A declaration in the calling function, before the site, is
            // the one in scope there; only without one does the file-wide
            // reading apply. File-wide last-write-wins retyped `JArray a`
            // as the `IEnumerable? a` another method declares further down
            // (QL: `result` as the result type of the file's last
            // predicate).
            lookup_local_type(facts, &spans, rref.site_byte, rh)
                .filter(|ty| !ty.is_empty())
                .filter(|_| {
                    facts.local_types.iter().any(|lt| {
                        lt.var_name == rh
                            && lt.scope_byte <= rref.site_byte
                            && enclosing.is_some_and(|d| {
                                d.start_byte <= lt.scope_byte
                                    && lt.scope_byte < d.end_byte
                            })
                    })
                })
                .or_else(|| {
                    // A Kotlin property of the class around the site (or
                    // the file's own) is declared, not guessed — but not
                    // where a parameter or local of the calling function
                    // (a lambda's `repo ->`, a `for (repo in …)`) binds
                    // the name.
                    kotlin
                        .then(|| {
                            kotlin_property_at(
                                kotlin_fields_cell
                                    .get_or_init(|| kotlin_properties(facts)),
                                rh,
                                rref.site_byte,
                            )
                        })
                        .flatten()
                        .filter(|_| {
                            !file_locals
                                .get_or_init(|| crate::scope::FileLocals::build(facts))
                                .binding_decl_at(rh, rref.site_byte)
                                .is_some_and(|b| {
                                    enclosing.is_none_or(|e| {
                                        b.start >= e.start_byte || b.decl >= e.start_byte
                                    })
                                })
                        })
                        .inspect(|_| scoped_reading = true)
                })
                .or_else(|| {
                    // A top-level property of another file
                    // (`kotlin_scope::settle_kotlin_names`).
                    let m = kotlin.then(|| {
                        module_binding_type(
                            facts,
                            local_index_of(),
                            rref.site_byte,
                            rh,
                            enclosing,
                        )
                    })??;
                    scoped_reading = true;
                    if m.mutable {
                        weak.insert(i);
                    }
                    Some(m.type_name.as_str())
                })
                .or_else(scoped_or_file_level)
        } else if matches!(facts.language.as_str(), "java" | "python" | "groovy") {
            scoped_or_file_level()
        } else if by_value {
            // Dart, Scala, Swift: the local or parameter in scope, else the
            // module's own variable, whose value may be a bare call's.
            match bound_local(
                facts,
                file_locals.get_or_init(|| crate::scope::FileLocals::build(facts)),
                local_index_of(),
                read_at,
                rh,
            ) {
                BoundLocal::Typed(ty) => Some((ty, false)),
                BoundLocal::Untyped => None,
                BoundLocal::Free => enclosing
                    .and_then(|d| aliasing_local_type(local_index_of(), d, read_at, rh))
                    .map(|ty| (ty, false))
                    .or_else(|| {
                        let here = enclosing.filter(|_| read_at == rref.site_byte);
                        let m = module_binding_type(
                            facts,
                            local_index_of(),
                            read_at,
                            rh,
                            here,
                        )?;
                        let callee = call_result_callee(&facts.language, &m.type_name);
                        let ty = match callee {
                            Some(callee) => return_types.get(&facts.language, callee)?,
                            None => m.type_name.as_str(),
                        };
                        Some((ty, m.mutable))
                    }),
            }
            .filter(|(ty, _)| {
                !ty.is_empty()
                    && !return_types.only_an_extensions(&facts.language, ty, &rref.name)
            })
            .map(|(ty, guess)| {
                scoped_reading = true;
                if guess {
                    weak.insert(i);
                }
                ty
            })
        } else if facts.language == "solidity" {
            // Solidity records only declared and constructed
            // locals (and state variables, per function): the
            // declaration in the calling function, or at file scope, is
            // the one in scope there, never another function's local of
            // the name.
            lookup_local_type(facts, &spans, rref.site_byte, rh)
                .inspect(|_| scoped_reading = true)
        } else if js {
            // JS/TS (WS23): the declaration in scope at the site, by the
            // plugin's scope-spanned bindings — never another function's
            // local of the name. Where no local or parameter binds the
            // name, the module's own binding (`const c = new Client()` at
            // the top of the file), read the same way; a `let`/`var` one
            // is a guess (another script may write it).
            js_local_names
                .contains(rh)
                .then(|| {
                    let ts = &return_types.ts_classes;
                    js_local_type(facts, ts, local_index_of(), rref.site_byte, rh)
                })
                .flatten()
                .or_else(|| {
                    let m = module_binding_type(
                        facts,
                        local_index_of(),
                        rref.site_byte,
                        rh,
                        enclosing,
                    )?;
                    let ty = js_module_class_type(facts, &m.type_name).or_else(|| {
                        js_namespace_class(facts, &return_types.ts_classes, &m.type_name)
                    })?;
                    if m.mutable {
                        weak.insert(i);
                    }
                    Some(ty)
                })
                .inspect(|_| {
                    scoped_reading = true;
                    fallback.insert(i);
                })
        } else {
            local_type_map.get(rh).copied()
        };
        scoped_reading |= bound_here.get();
        if local_ty.is_some() && local_ty == hidden_field_ty {
            weak.insert(i);
        }
        if let Some(ty) = local_ty {
            // A QL `Expr e` declaration is an explicit annotation in the
            // callable's own scope; the generic name heuristics are only
            // consulted for other languages.
            let declared_here = facts.language == "ql"
                && lookup_local_type(facts, &spans, rref.site_byte, rh) == Some(ty);
            if (!scoped_reading
                && (rust
                    || if go {
                        go_declared_local(facts, &spans, rref.site_byte, rh) != Some(ty)
                    } else {
                        lookup_local_type(facts, &spans, rref.site_byte, rh) != Some(ty)
                    }))
                && !declared_here
                || facts.module_typed_locals.iter().any(|v| v == rh)
            {
                weak.insert(i);
            }
            rewrites.push((i, ty.to_string()));
            if let Some(m) = local_module_map.get(rh) {
                ref_modules.insert(i, (*m).to_string());
            }
            continue;
        }
        // Zig locals are typed from what is written (WS14b): the name
        // heuristics below would type a `page` as some `Page` a function
        // returns, and the container lookup would take that guess as
        // the receiver's type. Nor do they read a capitalised JS/TS value.
        if zig || js_value {
            continue;
        }

        // Strategy 4: return-type inference. If the receiver variable
        // was assigned from a function call whose return type we know,
        // use that. We check if any ref in this file is a bare call
        // to a function with a known return type, appearing before
        // this ref, and the ref's name matches our receiver.
        // Simplified: just check if receiver_hint matches a known
        // function name's return type (covers `let x = getService(); x.run()`)
        // A name the calling file itself defines is that definition (its
        // return type, or untyped when it declares none or its
        // definitions disagree); only a name it does not define is read
        // from the language's run-wide map.
        let (own, own_has_returns) = own_returns_of();
        // Not for the type-first languages (WS23): their call results are
        // typed from the call itself above, and a receiver merely named
        // like a type some called function returns (`fileSystem` beside a
        // `getFileSystem()` returning the JDK's `FileSystem`) was measured
        // to mistype fields and parameters.
        if (!return_types.is_empty() || *own_has_returns) && !call_results {
            let _s4 = cgg_core::profile::span("types::strategy4");
            cgg_core::profile::count(t.s4_entered, 1);
            // Check if there's a ref earlier in this file that calls
            // a function whose return type matches. We use a heuristic:
            // if the variable name is a common derivative of the return
            // type (e.g., "service" from "Service", "config" from "Config")
            // OR if we find a bare call to a function returning that type.
            let rh_lower = rh.to_lowercase();
            // The order here is load-bearing, not tidiness. The match is
            // deliberately loose — it accepts an exact name match OR a
            // plural, so `Config` and `Configs` BOTH claim a receiver
            // called `configs`. Taking whichever came first out of hash
            // order meant a 20-line file produced two different graphs
            // across 25 identical single-threaded runs with default
            // flags. `ReturnTypeIndex::candidates` yields exact matches
            // before plural ones, each bucket sorted by function name,
            // which is the order the old filter-then-sort computed.
            let plural_of = |ret: &str| {
                let l = ret.to_lowercase();
                if l == rh_lower {
                    Some(false)
                } else if rh_lower.strip_suffix('s') == Some(l.as_str()) {
                    Some(true)
                } else {
                    None
                }
            };
            let mut cands: Vec<(bool, &str, &str)> = return_types
                .candidates(&facts.language, &rh_lower)
                .filter(|(f, _)| !own.contains_key(f))
                .filter_map(|(f, r)| plural_of(r).map(|p| (p, f, r)))
                .collect();
            if *own_has_returns {
                cands.extend(own.iter().filter_map(|(f, r)| {
                    let r = (*r).flatten()?;
                    plural_of(r).map(|p| (p, *f, r))
                }));
                cands.sort_unstable();
            }
            for (_, fn_name, ret_type) in cands {
                cgg_core::profile::count(t.s4_inner_scan, 1);
                // Verify this function is actually called in this scope.
                let called = called_before(fn_name, rref.site_byte);
                if called {
                    weak.insert(i);
                    rewrites.push((i, ret_type.to_string()));
                    break;
                }
            }
            if rewrites.last().map(|(idx, _)| *idx) == Some(i) {
                continue;
            }
        }

        // Strategy 2: constructor/lowercase heuristic
        if let Some(ty) = constructor_types.get(rh) {
            weak.insert(i);
            rewrites.push((i, ty.clone()));
        }
    }
    // Rust: a call's argument that is a variable (`From::from(id)`,
    // `T::from(x.clone())`) has the type that variable has where the call
    // is: a parameter's declared type, the visible `let`, a closure's
    // typed parameter, a `self` field. Read with the same tables the
    // receivers above are; a variable none of them types leaves the
    // argument's type unknown.
    let mut arg_rewrites: Vec<(usize, Option<String>)> = Vec::new();
    let mut declared_receivers: Vec<(u32, String, String)> = Vec::new();
    if rust {
        // The type a variable is declared with, as a site sees it.
        let declared = |var: &str, site: u32| -> Option<&str> {
            let enclosing = enclosing_def(facts, &spans, site);
            if var.starts_with("self.") {
                enclosing.and_then(|e| self_field_map.get(&(e.start_byte, var)).copied())
            } else if let Some(ty) = scoped.get(var).and_then(|spans| {
                spans
                    .iter()
                    .filter(|(s, e, _)| *s <= site && site < *e)
                    .min_by_key(|(s, e, _)| (e - s, std::cmp::Reverse(*s)))
                    .map(|(_, _, ty)| *ty)
            }) {
                Some(ty)
            } else {
                let bindings = rust_bindings.as_ref();
                let param = enclosing.and_then(|enc| {
                    rust_param_decl_type(&enc.signature_hint, var).filter(|_| {
                        !bindings
                            .is_some_and(|b| b.shadowed_since(var, enc.start_byte, site))
                    })
                });
                param.or_else(|| {
                    rust_lets
                        .visible_at(
                            var,
                            site,
                            enclosing.map(|d| (d.start_byte, d.end_byte)),
                        )
                        .and_then(|(at, ty)| {
                            (!ty.is_empty()
                                && !bindings
                                    .is_some_and(|b| b.shadowed_since(var, at, site)))
                            .then_some(ty)
                        })
                })
            }
        };
        for (i, rref) in facts.references.iter().enumerate() {
            if let Some(var) = rref
                .arg_type
                .as_deref()
                .and_then(|a| a.strip_prefix(cgg_core::ARG_VAR_PREFIX))
            {
                let ty = declared(var, rref.site_byte);
                arg_rewrites.push((i, ty.map(compact_rust_type)));
            }
            let rh = rref.receiver_hint.as_str();
            if !rh.is_empty()
                && !rref.path_receiver
                && !rref.typed_receiver
                && rh.chars().all(|c| c.is_alphanumeric() || c == '_')
                && let Some(ty) = declared(rh, rref.site_byte).map(compact_rust_type)
            {
                let ty = ty.trim_start_matches('&');
                if ty.starts_with(char::is_lowercase) && is_primitive(ty)
                    || matches!(ty, "String" | "i128" | "u128")
                    || ty.contains(['<', '['])
                {
                    declared_receivers.push((
                        rref.site_byte,
                        rref.name.clone(),
                        ty.to_string(),
                    ));
                }
            }
        }
    }
    facts.rust_declared_receivers.extend(declared_receivers);
    for (i, ty) in arg_rewrites {
        facts.references[i].arg_type = ty;
    }
    // Overwritten below where a type was found.
    for i in not_the_class {
        facts.references[i].weak_receiver_type = true;
    }
    let renames: HashMap<String, String> =
        facts.renamed_classes.iter().cloned().collect();
    for (i, ty) in rewrites {
        // C++ `template <class T> void f(T t) { t.run(); }` beside a class
        // or an alias `T`: whatever `T` stands for there, not that one.
        if cpp && {
            let at = facts.references[i].site_byte;
            facts
                .cpp_type_param_spans
                .iter()
                .any(|(name, from, to)| *name == ty && *from <= at && at < *to)
        } {
            continue;
        }
        // `import a.b.Foo as Bar`: a parameter typed `Bar` is an `a.b.Foo`.
        let ty = crate::renames::renamed_type(&renames, &ty).unwrap_or(ty);
        // A local typed `Rect` is a `TRect` when `Rect` is an alias (C++
        // `using`, Kotlin and Swift `typealias`; the caller passes each its
        // own, a Kotlin file the aliases it sees).
        let ty = if cpp {
            let site = facts.references[i].site_byte;
            let caller = enclosing_def(facts, &spans, site);
            let caller = caller.map(|d| d.qualified_name.as_str());
            match cpp_alias_target(aliases, &ty, caller, facts.file) {
                Some((target, guess)) => {
                    if guess {
                        weak.insert(i);
                    }
                    target.to_string()
                }
                None => ty,
            }
        } else if matches!(facts.language.as_str(), "kotlin" | "swift") {
            match aliases.get(&ty) {
                // A Swift alias the tree extends keeps its own members.
                Some(target)
                    if facts.language != "swift"
                        || !return_types.alias_declares(
                            &ty,
                            target,
                            &facts.references[i].name,
                        ) =>
                {
                    target.clone()
                }
                _ => ty,
            }
        } else {
            ty
        };
        if (matches!(facts.language.as_str(), "cpp" | "zig") || fallback.contains(&i))
            && facts.references[i].receiver_hint != ty
        {
            let r = &facts.references[i];
            facts.untyped_receivers.push((
                r.site_byte,
                r.name.clone(),
                r.receiver_hint.clone(),
            ));
        }
        // A C++ class named in lower case (`cpp_types`), likewise.
        if cpp && !weak.contains(&i) && ty.starts_with(|c: char| !c.is_uppercase()) {
            facts.references[i].typed_receiver = true;
        }
        // A Go receiver typed from a declaration (a parameter, the method's
        // receiver) as an unexported type (`*store`) names that type: the
        // resolver reads a lowercase receiver as a variable otherwise.
        if go
            && !weak.contains(&i)
            && ty.starts_with(char::is_lowercase)
            && !ty.contains('.')
        {
            facts.references[i].typed_receiver = true;
        }
        // A private Dart class (`_Store`), likewise.
        if facts.language == "dart" && !weak.contains(&i) && ty.starts_with('_') {
            facts.references[i].typed_receiver = true;
        }
        facts.references[i].weak_receiver_type = weak.contains(&i);
        if cs {
            facts.references[i].retyped_receiver = foreign.contains(&i);
        }
        // Go: the new receiver is a type read from a declaration
        // (`pubsub.PublishSubscriber` for a parameter `pubsub`,
        // `common.Generator` beside a parameter `common`). A parameter is
        // in scope only in the body, never in the signature the type was
        // written in, so a local-head check must not read the type's
        // package as a local of that name (WS27).
        // Scala: a value of the class, never its companion object.
        if (go || facts.language == "scala") && facts.references[i].receiver_hint != ty {
            facts.references[i].retyped_receiver = true;
        }
        // The receiver as written, for the externals pass (never read by
        // a resolver).
        if facts.references[i].receiver_hint != ty {
            let r = &mut facts.references[i];
            let as_written = std::mem::replace(&mut r.receiver_hint, ty);
            let entry = (r.site_byte, r.name.clone(), as_written);
            facts.written_receivers.push(entry);
        } else {
            facts.references[i].receiver_hint = ty;
        }
        // The module the type was written through (`sampler` retyped
        // `Sampler` from `pkg.samplers.Sampler(...)`): carried beside
        // the bare hint, which owner lookups key on. A ref rewritten from
        // another strategy has no qualifier — cleared, not stale.
        facts.references[i].receiver_module = ref_modules.remove(&i);
    }
}

/// A Kotlin property: name, declared type, and the span of the class
/// declaring it (`None` for a top-level one).
type KotlinProperty = (String, String, Option<(u32, u32)>);

/// The properties a Kotlin file declares: class-body and top-level
/// declarations (`local_types` outside every function — a class is
/// recorded as a constructor spanning its body), and a primary
/// constructor's `val`/`var` parameters.
fn kotlin_properties(facts: &FileFacts) -> Vec<KotlinProperty> {
    let is_class = |d: &&DefRecord| d.variant == cgg_core::DefVariant::Constructor;
    let class_at = |byte: u32| {
        facts
            .definitions
            .iter()
            .filter(is_class)
            .filter(|d| d.start_byte <= byte && byte < d.end_byte)
            .min_by_key(|d| d.end_byte - d.start_byte)
            .map(|d| (d.start_byte, d.end_byte))
    };
    let mut out: Vec<KotlinProperty> = facts
        .local_types
        .iter()
        .filter(|lt| !lt.type_name.is_empty())
        // A property holding a bare call's result (`val x = make()`) is
        // not declared with a type (WS35).
        .filter(|lt| call_result_callee("kotlin", &lt.type_name).is_none())
        .filter(|lt| {
            !facts.definitions.iter().any(|d| {
                !is_class(&d)
                    && d.start_byte <= lt.scope_byte
                    && lt.scope_byte < d.end_byte
            })
        })
        .map(|lt| {
            (
                lt.var_name.clone(),
                lt.type_name.clone(),
                class_at(lt.scope_byte),
            )
        })
        .collect();
    for d in facts.definitions.iter().filter(is_class) {
        let Some(params) = param_list(&d.signature_hint) else {
            continue;
        };
        for piece in param_pieces(params, false) {
            let piece = piece.trim();
            let Some((name, ty)) = parse_colon_param("kotlin", piece) else {
                continue;
            };
            // Only a `val`/`var` parameter is a property; a plain one is
            // the constructor's alone.
            let property = piece
                .split_whitespace()
                .take_while(|t| !t.starts_with(name))
                .any(|t| t == "val" || t == "var");
            if property {
                out.push((
                    name.to_string(),
                    ty.trim_end_matches('?').to_string(),
                    Some((d.start_byte, d.end_byte)),
                ));
            }
        }
    }
    out
}

/// [`kotlin_property_at`] for `this.name`: a member, never a top-level
/// property.
fn kotlin_member_at<'f>(
    props: &'f [KotlinProperty],
    name: &str,
    site: u32,
) -> Option<&'f str> {
    props
        .iter()
        .any(|(n, _, o)| n == name && o.is_some_and(|(a, b)| a <= site && site < b))
        .then(|| kotlin_property_at(props, name, site))?
}

/// The declared type of the Kotlin property `name` visible at `site`: the
/// innermost class around the site that declares one, else the file's
/// top-level one — only when every declaration there agrees.
fn kotlin_property_at<'f>(
    props: &'f [KotlinProperty],
    name: &str,
    site: u32,
) -> Option<&'f str> {
    let width = |o: &Option<(u32, u32)>| o.map_or(u32::MAX, |(a, b)| b - a);
    let visible: Vec<&KotlinProperty> = props
        .iter()
        .filter(|(n, _, o)| n == name && o.is_none_or(|(a, b)| a <= site && site < b))
        .collect();
    let innermost = visible.iter().map(|(_, _, o)| width(o)).min()?;
    let mut at = visible.iter().filter(|(_, _, o)| width(o) == innermost);
    let first = at.next()?;
    at.all(|(_, t, _)| *t == first.1)
        .then_some(first.1.as_str())
}

/// What an associated function's declared return type says about the
/// value a `Type::f(..)` call produces.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AssocReturn {
    /// `Self`, or the owner type itself, possibly behind `Result`,
    /// `Option`, a reference or a smart pointer.
    OwnType,
    /// Another named type, from its last path segment on (`Data<Ctx>`).
    Other(String),
    /// Nothing nameable: `()`, a primitive, `impl Trait`, a tuple.
    Unknown,
}

/// Reads a Rust signature's return type for [`AssocReturn`], with
/// `owner` the bare name of the type the function is declared on.
fn rust_assoc_return(sig: &str, owner: &str) -> AssocReturn {
    let Some(params) = param_list(sig) else {
        return AssocReturn::Unknown;
    };
    // The offset just past the parameter list's closing `)`.
    let after = params.as_ptr() as usize - sig.as_ptr() as usize + params.len() + 1;
    let Some(rest) = sig.get(after..) else {
        return AssocReturn::Unknown;
    };
    let Some(arrow) = rest.find("->") else {
        return AssocReturn::Unknown;
    };
    let mut t = return_type_text(&rest[arrow + 2..]);
    for _ in 0..8 {
        t = t.trim();
        // `&'a mut T`, `&T`
        if let Some(r) = t.strip_prefix('&') {
            t = r.trim_start();
            if t.starts_with('\'') {
                t = t.split_once(' ').map_or("", |(_, r)| r);
            }
            t = t.trim_start().strip_prefix("mut ").unwrap_or(t);
            continue;
        }
        let head = t.split('<').next().unwrap_or(t).trim();
        let last = head.rsplit("::").next().unwrap_or(head);
        if cgg_core::rust_types::is_return_wrapper(last)
            && let Some(open) = t.find('<')
            && let Some(close) = t.rfind('>')
            && close > open
        {
            let args = &t[open + 1..close];
            t = split_top_level(args, |c| c == ',', true)
                .first()
                .copied()
                .unwrap_or("");
            continue;
        }
        break;
    }
    let head = t.split(['<', ' ', '(', '[']).next().unwrap_or(t).trim();
    let last = head.rsplit("::").next().unwrap_or(head);
    if last == "Self" || last == owner {
        AssocReturn::OwnType
    } else if last.starts_with(char::is_uppercase) && !is_primitive(last) {
        // The type from its last path segment on, type arguments kept:
        // `-> web::Data<Ctx>` is `Data<Ctx>`, which still reaches `Ctx`.
        let t = t.trim();
        let from = head.len() - last.len();
        AssocReturn::Other(t.get(from..).unwrap_or(last).trim().to_string())
    } else {
        AssocReturn::Unknown
    }
}

/// Settle the Rust locals typed from a `Type::f(..)` path call
/// ([`cgg_core::AssocCallLocal`]) against `f`'s declared return type.
///
/// The extractor types `let x = Type::f(..)` as `Type`, which is right
/// for a constructor (`new`, `default`, `from`, `open`) and wrong for an
/// associated function returning something else (`Type::load(..) ->
/// Config`): every method call on `x` then looked for `Type`'s methods.
/// Here, with every file's definitions known, the declarations of `f` on
/// a type of that name decide:
///
/// * all return `Self` / the type (possibly as `Result`/`Option`/a
///   pointer) — the reading stands;
/// * all return one other named type — the local is retyped to it;
/// * anything else (a primitive, `()`, `impl Trait`, declarations that
///   disagree) — the local is left untyped, as any local cgg cannot type.
///
/// No declaration in the tree (an external type's `File::open`) leaves
/// the constructor reading unchanged. Order-independent: the verdicts
/// are compared as a set.
pub fn settle_assoc_call_locals(all_facts: &mut [FileFacts]) {
    if !all_facts.iter().any(|f| !f.assoc_call_locals.is_empty()) {
        return;
    }
    let wanted: std::collections::HashSet<(String, String)> = all_facts
        .iter()
        .flat_map(|f| {
            f.assoc_call_locals.iter().filter_map(move |a| {
                let lt = f.local_types.iter().rev().find(|lt| {
                    lt.var_name == a.var_name && lt.scope_byte == a.scope_byte
                })?;
                let ty = crate::names::normalize_owner(
                    lt.type_name.rsplit("::").next().unwrap_or(&lt.type_name),
                );
                Some((ty.to_string(), a.assoc_fn.clone()))
            })
        })
        .collect();
    let mut verdicts: HashMap<(String, String), Vec<AssocReturn>> = HashMap::new();
    for f in all_facts.iter().filter(|f| f.language == "rust") {
        for d in &f.definitions {
            let Some(owner) = crate::names::owner_from_qn(&d.qualified_name) else {
                continue;
            };
            let key = (owner.to_string(), d.simple_name.clone());
            if !wanted.contains(&key) {
                continue;
            }
            let v = rust_assoc_return(&d.signature_hint, owner);
            let slot = verdicts.entry(key).or_default();
            if !slot.contains(&v) {
                slot.push(v);
            }
        }
    }
    for f in all_facts.iter_mut() {
        if f.assoc_call_locals.is_empty() {
            continue;
        }
        let pending = std::mem::take(&mut f.assoc_call_locals);
        for a in pending {
            let Some(idx) = f.local_types.iter().rposition(|lt| {
                lt.var_name == a.var_name && lt.scope_byte == a.scope_byte
            }) else {
                continue;
            };
            let ty = {
                let t = &f.local_types[idx].type_name;
                crate::names::normalize_owner(t.rsplit("::").next().unwrap_or(t))
                    .to_string()
            };
            let Some(vs) = verdicts.get(&(ty, a.assoc_fn.clone())) else {
                continue;
            };
            match vs.as_slice() {
                [AssocReturn::OwnType] => {}
                [AssocReturn::Other(other)] => {
                    f.local_types[idx].type_name = other.clone();
                }
                _ => {
                    f.local_types.remove(idx);
                }
            }
        }
    }
}

/// Go package-level `var`s belong to the package, so every file of it
/// sees them (`var db = sql.Open(…)` in one file, `db.Query()` in
/// another): each Go file's own [`FileFacts::module_types`] are copied
/// into the other files of its package (same directory, same `package`
/// clause), spanning the whole file, so a file's own declaration of the
/// name (a narrower span) wins over a copy. A type written through an
/// import (`redis.Client`, `redis.NewClient()`) is copied only into a
/// file importing the same path, under that file's name for it; one this
/// file cannot name keeps the reading the site had. A `_test.go` file's
/// variables go only to the package's other test files: a non-test build
/// never sees them.
pub fn share_go_package_types(all_facts: &mut [FileFacts]) {
    fn bindings(f: &FileFacts) -> Vec<(String, &str)> {
        f.imports
            .iter()
            .filter(|r| r.kind == "import")
            .filter_map(|r| {
                let path = r.path.trim();
                let alias = r.alias.trim();
                let name = if alias.is_empty() {
                    crate::heads::go_package_name(path)
                } else {
                    alias.to_string()
                };
                (!path.is_empty() && name != "." && name != "_").then_some((name, path))
            })
            .collect()
    }
    let is_test = |f: &FileFacts| {
        f.path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with("_test.go"))
    };
    let mut groups: HashMap<(std::path::PathBuf, &str), Vec<usize>> = HashMap::new();
    for (i, f) in all_facts.iter().enumerate() {
        if f.language != "go" {
            continue;
        }
        let Some(pkg) = f.imports.iter().find(|r| r.kind == "package-root") else {
            continue;
        };
        let dir = f
            .path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        groups.entry((dir, pkg.path.as_str())).or_default().push(i);
    }
    let mut adds: Vec<(usize, cgg_core::ModuleType)> = Vec::new();
    for members in groups.values() {
        if members.len() < 2 {
            continue;
        }
        for &src in members {
            let from = &all_facts[src];
            if from.module_types.is_empty() {
                continue;
            }
            let from_bindings = bindings(from);
            for &dst in members {
                let to = &all_facts[dst];
                if dst == src || is_test(from) && !is_test(to) {
                    continue;
                }
                let to_bindings = bindings(to);
                for m in &from.module_types {
                    let type_name = match m.type_name.split_once('.') {
                        None => m.type_name.clone(),
                        Some((qual, rest)) => {
                            let Some(path) = from_bindings
                                .iter()
                                .find(|(n, _)| n == qual)
                                .map(|(_, p)| *p)
                            else {
                                continue;
                            };
                            let Some((name, _)) =
                                to_bindings.iter().find(|(_, p)| *p == path)
                            else {
                                continue;
                            };
                            format!("{name}.{rest}")
                        }
                    };
                    adds.push((
                        dst,
                        cgg_core::ModuleType {
                            var_name: m.var_name.clone(),
                            type_name,
                            decl_byte: u32::MAX,
                            start_byte: 0,
                            end_byte: u32::MAX,
                            mutable: m.mutable,
                        },
                    ));
                }
            }
        }
    }
    // In file order, then source order: what a file ends up holding does
    // not depend on how the groups were hashed.
    adds.sort_by_key(|(dst, _)| *dst);
    for (dst, m) in adds {
        all_facts[dst].module_types.push(m);
    }
}

/// Type the parameters of untyped closures passed to a bare call
/// ([`FileFacts::closure_args`]) from the callee's declared callback type:
/// `each((x) => x.run())` with `void each(void Function(Foo) cb)` types `x`
/// as `Foo` inside the closure, as `(Foo x) => …` would have.
///
/// Conservative by construction: the callee is matched by name among the
/// same language's definitions, and every definition of that name must
/// declare the same concrete callback parameter types at that position
/// (an overload that does not, a type parameter such as `T`, or an arity
/// that does not match the closure leaves the closure untyped, with the
/// reading it had).
pub fn settle_closure_args(all_facts: &mut [FileFacts]) {
    if !all_facts.iter().any(|f| !f.closure_args.is_empty()) {
        return;
    }
    let wanted: std::collections::HashSet<(&str, &str)> = all_facts
        .iter()
        .flat_map(|f| {
            f.closure_args
                .iter()
                .map(|c| (f.language.as_str(), c.callee.as_str()))
        })
        .collect();
    // (language, name, index) -> the callback's parameter types, or `None`
    // once two definitions disagree. `spoke` counts the definitions that
    // have a parameter at that position; one that has none disagrees with
    // one that does, so a key is used only when every definition of the
    // name (`seen`) spoke for it.
    type Key = (String, String, u32);
    let mut index: HashMap<Key, Option<Vec<String>>> = HashMap::new();
    let mut spoke: HashMap<Key, u32> = HashMap::new();
    let mut seen: HashMap<(String, String), u32> = HashMap::new();
    for f in all_facts.iter() {
        for d in &f.definitions {
            if !wanted.contains(&(f.language.as_str(), d.simple_name.as_str())) {
                continue;
            }
            *seen
                .entry((f.language.clone(), d.simple_name.clone()))
                .or_default() += 1;
            let types = callback_params_of(&f.language, &d.signature_hint);
            for (i, t) in types.into_iter().enumerate() {
                let key = (f.language.clone(), d.simple_name.clone(), i as u32);
                *spoke.entry(key.clone()).or_default() += 1;
                match index.get_mut(&key) {
                    None => {
                        index.insert(key, t);
                    }
                    Some(prev) if *prev != t => *prev = None,
                    Some(_) => {}
                }
            }
        }
    }
    for f in all_facts.iter_mut() {
        if f.closure_args.is_empty() {
            continue;
        }
        let lang = f.language.clone();
        let mut add = Vec::new();
        for c in &f.closure_args {
            let key = (lang.clone(), c.callee.clone(), c.arg_index);
            let all = seen
                .get(&(lang.clone(), c.callee.clone()))
                .copied()
                .unwrap_or(0);
            if all == 0 || spoke.get(&key).copied().unwrap_or(0) != all {
                continue;
            }
            let Some(Some(types)) = index.get(&key) else {
                continue;
            };
            if types.len() != c.params.len() {
                continue;
            }
            for (name, ty) in c.params.iter().zip(types) {
                if ty.is_empty() || name == "_" {
                    continue;
                }
                add.push(cgg_core::ScopedType {
                    name: name.clone(),
                    type_name: ty.clone(),
                    start_byte: c.start_byte,
                    end_byte: c.end_byte,
                });
            }
        }
        f.scoped_types.extend(add);
    }
}

/// Per positional parameter of `sig`: `Some(types)` when it is declared
/// as a callback type, the nominal types of the callback's parameters
/// (an empty string for one that is not a concrete class); `None` for a
/// parameter of any other type.
fn callback_params_of(lang: &str, sig: &str) -> Vec<Option<Vec<String>>> {
    let Some(params) = param_list(sig) else {
        return Vec::new();
    };
    let generics = def_type_params(sig);
    let mut out = Vec::new();
    for piece in split_top_level(params, |c| c == ',', false) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        // Dart named parameters are not positional.
        if lang == "dart" && piece.starts_with('{') {
            break;
        }
        let piece = piece.trim_start_matches('[').trim_end_matches(']');
        let piece = strip_default_value(piece).trim();
        let ty = if lang == "scala" {
            match piece.split_once(':') {
                Some((_, t)) => t.trim(),
                None => {
                    out.push(None);
                    continue;
                }
            }
        } else {
            // Type-first: everything before the name.
            match piece.rfind(|c: char| c.is_whitespace()) {
                Some(at) => piece[..at].trim(),
                None => {
                    out.push(None);
                    continue;
                }
            }
        };
        out.push(callback_param_types(lang, ty).map(|ts| {
            ts.into_iter()
                .map(|t| concrete_class(lang, t, &generics).unwrap_or_default())
                .collect()
        }));
    }
    out
}

/// The parameter types of the callback type `ty`, as written: Scala
/// `Foo => R` / `(Foo, Bar) => R`, and the named constructors of
/// [`cgg_core::stdlib::CALLBACK_TYPE_CONSTRUCTORS`].
fn callback_param_types<'a>(lang: &str, ty: &'a str) -> Option<Vec<&'a str>> {
    let ty = cgg_core::declared_type(lang, ty)?.trim();
    if lang == "scala" {
        let arrow = ty.find("=>")?;
        let lhs = ty[..arrow].trim();
        if lhs.is_empty() {
            return None; // by-name `=> R`
        }
        let lhs = lhs
            .strip_prefix('(')
            .and_then(|l| l.strip_suffix(')'))
            .unwrap_or(lhs);
        return Some(
            split_top_level(lhs, |c| c == ',', false)
                .into_iter()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect(),
        );
    }
    for &(l, head, last_is_result) in cgg_core::stdlib::CALLBACK_TYPE_CONSTRUCTORS {
        if l != lang {
            continue;
        }
        let Some(at) = find_word(ty, head) else {
            continue;
        };
        let open = at + head.len();
        let bytes = ty.as_bytes();
        let close = match bytes.get(open) {
            Some(b'(') => matching_paren(bytes, open)?,
            Some(b'<') => {
                let mut depth = 0i32;
                let mut end = None;
                for (i, c) in ty[open..].char_indices() {
                    match c {
                        '<' => depth += 1,
                        '>' => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(open + i);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                end?
            }
            _ => continue,
        };
        let mut args: Vec<&str> =
            split_top_level(&ty[open + 1..close], |c| c == ',', false)
                .into_iter()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
        if last_is_result {
            args.pop();
        }
        // Dart names its callback parameters: `Function(Foo item)`.
        if lang == "dart" {
            for a in &mut args {
                if let Some(w) = param_words(a).first() {
                    *a = w;
                }
            }
        }
        return Some(args);
    }
    None
}

/// Index of `word` in `s` standing alone (not part of a longer name).
fn find_word(s: &str, word: &str) -> Option<usize> {
    let is_id = |c: char| c.is_alphanumeric() || c == '_';
    s.match_indices(word).map(|(i, _)| i).find(|&i| {
        !s[..i].chars().next_back().is_some_and(is_id)
            && !s[i + word.len()..].chars().next().is_some_and(is_id)
    })
}

/// The declared type parameters of a definition (`def f[T, U](…)`,
/// `void F<T>(…)`, `R f<R>(…)`): names that are never a concrete class.
pub(crate) fn def_type_params(sig: &str) -> Vec<&str> {
    let Some(params) = param_list(sig) else {
        return Vec::new();
    };
    let head = &sig[..params.as_ptr() as usize - sig.as_ptr() as usize];
    let Some(open) = head.rfind(['[', '<']) else {
        return Vec::new();
    };
    head[open + 1..]
        .trim_end_matches(['(', ' '])
        .trim_end_matches([']', '>'])
        .split(',')
        .filter_map(|t| {
            t.trim()
                .trim_start_matches(['+', '-'])
                .split([' ', ':', '<'])
                .next()
                .map(str::trim)
        })
        .filter(|t| !t.is_empty())
        .collect()
}

/// `ty` as a concrete class name: nullability peeled, type arguments cut,
/// capitalised, not one of the definition's type parameters, not a
/// one-letter name.
fn concrete_class(lang: &str, ty: &str, generics: &[&str]) -> Option<String> {
    let ty = cgg_core::declared_type(lang, ty)?;
    let ty = ty.split(['<', '[', '(', ' ']).next()?.trim();
    let last = ty.rsplit('.').next().unwrap_or(ty);
    if last.chars().count() < 2
        || !last.starts_with(char::is_uppercase)
        || generics.contains(&ty)
        || cgg_core::stdlib::is_top_type(lang, last)
        || !ty
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
    {
        return None;
    }
    Some(ty.to_string())
}

/// Settle each Kotlin bare call made inside a `x.run { … }` /
/// `x.apply { … }` / `with(x) { … }` lambda (`RefRecord::implicit_receiver`,
/// receiver already typed): when the type `x` was typed as declares a
/// member of that name, the call is that member's, through the receiver;
/// otherwise it is a call to an enclosing scope, and goes back to being
/// the bare call it was written as (WS14b).
pub fn settle_implicit_receivers(all_facts: &mut [FileFacts]) {
    if !all_facts
        .iter()
        .any(|f| f.references.iter().any(|r| r.implicit_receiver))
    {
        return;
    }
    let mut members: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    for f in all_facts.iter().filter(|f| f.language == "kotlin") {
        for d in &f.definitions {
            if let Some(owner) = crate::names::owner_from_qn(&d.qualified_name) {
                members.insert((owner.to_string(), d.simple_name.clone()));
            }
        }
    }
    for f in all_facts.iter_mut() {
        for r in f.references.iter_mut().filter(|r| r.implicit_receiver) {
            let ty = r.receiver_hint.rsplit('.').next().unwrap_or("");
            let ty = ty.split('<').next().unwrap_or(ty).trim_end_matches('?');
            if !members.contains(&(ty.to_string(), r.name.clone())) {
                r.receiver_hint.clear();
                r.typed_receiver = false;
                r.implicit_receiver = false;
            }
        }
    }
}

/// `Outer<?>.Inner<T> x` as `Outer.Inner x`.
fn without_type_arguments(ty: &str) -> String {
    let mut depth = 0usize;
    ty.chars()
        .filter(|c| {
            let inside = depth > 0 || *c == '<';
            match c {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                _ => {}
            }
            !inside
        })
        .collect()
}

/// Parameter `(enclosing_start_byte, name, type)` triples from one
/// definition's `signature_hint`.
///
/// Returns owned strings rather than writing borrowed ones into a map: the
/// caller needs them to outlive its borrow of `facts`, and owning them
/// there is what lets the caller free them. See the call site.
pub(crate) fn collect_param_types(
    def: &DefRecord,
    lang: &str,
) -> Vec<(u32, String, String)> {
    let cpp = lang == "cpp";
    let rust = lang == "rust";
    let mut out = Vec::new();
    // Parse parameter types from signature_hint.
    // Patterns we recognize:
    //   Rust:   `fn foo(x: Service, y: &Helper)`
    //   Python: `def foo(self, x: Service, y: Helper):`
    //   Java:   `public void foo(Service x, Helper y)`
    //   TS:     `foo(x: Service, y: Helper)`
    //   Go:     `func foo(x Service, y *Helper)`
    //   Kotlin: `fun foo(x: Service, y: Helper)`
    //   C#:     `void Foo(Service x, Helper y)`
    let sig = &def.signature_hint;
    // Ruby and Elixir parameters carry no type: `key: 1` is a default or a
    // pattern, and a `def` without parentheses shows its body's first call
    // here (`k = K.new(k: 1)`).
    if sig.is_empty() || matches!(lang, "ruby" | "elixir") {
        return out;
    }

    let Some(params_str) = param_list(sig) else {
        return out;
    };

    // Only a comma outside every bracket separates two parameters. A
    // split on every comma read `Map<String, Handler> h` as a parameter
    // `Map<String` and a parameter `Handler> h`, typing `h` as one of its
    // own type arguments (FINDINGS A2).
    let generics = if rust {
        rust_def_generic_bounds(def)
    } else {
        Vec::new()
    };
    for param in param_pieces(params_str, rust) {
        let param = param.trim();
        if param.is_empty() {
            continue;
        }
        // Java's `Outer<?>.Inner<T> x` is an `Outer.Inner`.
        let plain;
        let param = if lang == "java" && param.contains(">.") {
            plain = without_type_arguments(param);
            plain.as_str()
        } else {
            param
        };

        // Try "name: Type" pattern (Rust, Python, TS, Kotlin)
        let colon = if rust {
            parse_colon_param_rust(param)
        } else {
            parse_colon_param(lang, param).map(|(n, t)| (n, t, false))
        };
        if let Some((name, ty, locked)) = colon {
            // `b: &mut B` in `fn f<B: Backend>` (or `where B: Backend`)
            // is read as its one trait bound, like `b: &mut impl Backend`.
            let ty = match generics.iter().find(|(p, _)| p == ty) {
                Some((_, Some(bound))) => bound.as_str(),
                // Zig's `list: *m.List(u8)` is a call, whole.
                _ if lang == "zig" && ty.contains('(') => {
                    param.split_once(':').map_or(ty, |(_, t)| t.trim())
                }
                _ => ty,
            };
            if locked {
                out.push((
                    def.start_byte,
                    format!("{name}{GUARD_SUFFIX}"),
                    ty.to_string(),
                ));
            }
            out.push((def.start_byte, name.to_string(), ty.to_string()));
            continue;
        }

        // Try "Type name" pattern (Java, C#, C++, Go). C++ gets the parser
        // that understands `const StreamOutput *stream`, modifiers and
        // defaults; every other plugin keeps the parser it was written
        // against, because the C++ one rejects `ContainerBuilder $container`
        // and cost PHP its typed receivers corpus-wide.
        if cpp {
            if let Some((name, ty, pointee)) = parse_type_first_param_cpp(param) {
                if let Some(p) = pointee {
                    out.push((
                        def.start_byte,
                        format!("{name}{DEREF_SUFFIX}"),
                        p.to_string(),
                    ));
                }
                if let Some(ty) = ty {
                    out.push((def.start_byte, name.to_string(), ty.to_string()));
                }
            }
        } else if let Some((name, ty)) = parse_type_first_param(lang, param) {
            out.push((def.start_byte, name.to_string(), ty.to_string()));
        }
    }
    out
}

/// Go's receiver and parameters with a named type, as `(start, name,
/// type)`: the receiver of `func (s *Server) Handle(…)` (`s` → `Server`),
/// a same-package type written bare (`q *Server`, `r client`), and a
/// package-qualified one (`t *util.T`, `a, b jobs.Runner`). A qualifier
/// is kept: the resolver follows it through the file's imports to the one
/// package it names (`modules`), where the bare `T` would match every
/// type of that name in the tree. Go writes the name first, which the
/// generic type-first parser reads back to front (`q *Server` as a type
/// `q`), so this is Go's only parameter reader. A predeclared type
/// (`int`, `error`, [`cgg_core::stdlib::GO_PREDECLARED_TYPES`]), one of
/// the function's own type parameters, and any composite type (slice,
/// map, channel, function, interface literal) type nothing.
pub(crate) fn go_param_types(def: &DefRecord) -> Vec<(u32, String, String)> {
    let mut out = Vec::new();
    let sig = def.signature_hint.trim();
    let sig = sig.strip_prefix("func").map_or(sig, str::trim_start);
    // A method's receiver list (`func (s *Server) Handle(…)`) comes
    // first; the parameters are the list after the name.
    // `func Map[T any, U Shape](…)` and `func (b *Box[T]) Get(…)`: `T`
    // and `U` are type parameters.
    let bracket_words = |s: &str| -> Vec<String> {
        match (s.find('['), s.find('(')) {
            (Some(open), paren) if paren.is_none_or(|p| open < p) => {
                let end = paren.unwrap_or(s.len());
                let close = s[open..].find(']').map_or(end, |c| open + c);
                param_pieces(&s[open + 1..close], false)
                    .into_iter()
                    .filter_map(|p| p.split_whitespace().next())
                    .map(str::to_string)
                    .collect()
            }
            _ => Vec::new(),
        }
    };
    let mut type_params: Vec<String> = Vec::new();
    let sig = match sig.starts_with('(') {
        true => match matching_paren(sig.as_bytes(), 0) {
            Some(close) => {
                type_params.extend(bracket_words(&sig[1..close]));
                go_typed_names(&sig[1..close], &[], def.start_byte, &mut out);
                &sig[close + 1..]
            }
            None => return out,
        },
        false => sig,
    };
    type_params.extend(bracket_words(sig));
    let type_params: Vec<&str> = type_params.iter().map(String::as_str).collect();
    let Some(params) = param_list(sig) else {
        return out;
    };
    go_typed_names(params, &type_params, def.start_byte, &mut out);
    out
}

/// The `(start, name, type)` of each parameter in one Go parameter list
/// (see [`go_param_types`]). Names declared without a type take the next
/// one's (`a, b T`).
fn go_typed_names(
    params: &str,
    type_params: &[&str],
    start: u32,
    out: &mut Vec<(u32, String, String)>,
) {
    let mut pending: Vec<&str> = Vec::new();
    for piece in param_pieces(params, false) {
        let words = param_words(piece.trim());
        match words.as_slice() {
            [name] if is_plain_ident(name) => pending.push(name),
            [name, ty] if is_plain_ident(name) => {
                let ty = ty.trim_start_matches('*');
                // A generic instantiation (`Box[T]`) is its type.
                let ty = ty.split('[').next().unwrap_or(ty);
                let named = match ty.split_once('.') {
                    Some((pkg, t)) => {
                        is_plain_ident(pkg)
                            && pkg.starts_with(|c: char| c.is_lowercase())
                            && is_plain_ident(t)
                            && t.starts_with(char::is_uppercase)
                    }
                    None => {
                        is_plain_ident(ty)
                            // `map[K]V`, `func(…)`, `chan T`, `struct{…}`.
                            && !matches!(ty, "map" | "func" | "chan" | "struct" | "interface")
                            && !cgg_core::stdlib::GO_PREDECLARED_TYPES.contains(&ty)
                            && !type_params.contains(&ty)
                    }
                };
                if named {
                    for n in pending.drain(..).chain(std::iter::once(*name)) {
                        // `_` names no variable.
                        if n != "_" {
                            out.push((start, n.to_string(), ty.to_string()));
                        }
                    }
                }
                pending.clear();
            }
            _ => pending.clear(),
        }
    }
}

/// The text inside a signature's parameter list: the first parenthesised
/// group at the top level that is not an annotation's argument list
/// (`@SuppressWarnings("x")`, `@get:JvmName("y")`; a C# `[Attr(…)]` or PHP
/// `#[…]` is skipped as a bracketed group) nor a keyword's (Rust
/// `pub(crate)`, C/C++ `__attribute__((…))`, `decltype(…)`, see
/// [`is_modifier_args`]). It used to be everything from
/// the first `(` to the last `)`, which started inside a leading
/// annotation; only splitting on every comma, which this replaces, ever
/// recovered the parameters behind it. A list that never closes (a
/// truncated signature) runs to the last `)`, as it did.
pub(crate) fn param_list(sig: &str) -> Option<&str> {
    param_list_span(sig).map(|(open, end)| &sig[open + 1..end])
}

/// The parameter types a signature declares, written without
/// annotations, modifiers or names (`@QueryParam("q") final String q` is
/// `String`; Kotlin/Scala/Swift/TS `q: String` is `String`), whitespace
/// removed. Tells apart overloads of one parameter count.
pub(crate) fn declared_param_types(sig: &str) -> Option<Vec<String>> {
    let list = param_list(sig)?;
    let mut out = Vec::new();
    for p in split_top_level(list, |c| c == ',', false) {
        let mut p = p.trim();
        if p.is_empty() {
            continue;
        }
        // Annotations and attributes: `@Name`, `@Name(…)`, `[Attr(…)]`.
        loop {
            if let Some(rest) = p.strip_prefix('@') {
                let name_end = rest
                    .find(|c: char| {
                        !(c.is_alphanumeric() || matches!(c, '_' | '.' | ':'))
                    })
                    .unwrap_or(rest.len());
                let mut rest = rest[name_end..].trim_start();
                if rest.starts_with('(') {
                    let close = matching_paren(rest.as_bytes(), 0)?;
                    rest = rest[close + 1..].trim_start();
                }
                p = rest;
            } else if p.starts_with('[') {
                let close = p.find(']')?;
                p = p[close + 1..].trim_start();
            } else {
                break;
            }
        }
        let p = p.split('=').next().unwrap_or(p).trim();
        let ty = match p.split_once(':') {
            Some((_, t)) if !p.contains("::") => t.trim().to_string(),
            _ => {
                let words: Vec<&str> = p
                    .split_whitespace()
                    .filter(|w| {
                        !matches!(*w, "final" | "ref" | "out" | "in" | "params" | "this")
                    })
                    .collect();
                match words.split_last() {
                    Some((_, ty)) if !ty.is_empty() => ty.join(""),
                    _ => words.join(""),
                }
            }
        };
        out.push(ty.chars().filter(|c| !c.is_whitespace()).collect());
    }
    Some(out)
}

/// How many parameters a signature declares, read off [`param_list`].
pub(crate) fn declared_param_count(sig: &str) -> Option<usize> {
    let list = param_list(sig)?;
    Some(
        split_top_level(list, |c| c == ',', false)
            .iter()
            .filter(|p| !p.trim().is_empty())
            .count(),
    )
}

/// The byte positions of [`param_list`]'s opening parenthesis and of its
/// end (the closing parenthesis).
pub(crate) fn param_list_span(sig: &str) -> Option<(usize, usize)> {
    let bytes = sig.as_bytes();
    let mut depth = 0u32; // `[` / `{` nesting
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            // Only `"`: a `'` is a Rust lifetime as often as a quote.
            b'"' => {
                i = skip_quoted(bytes, i);
                continue;
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'(' if depth == 0 => {
                let close = matching_paren(bytes, i);
                if !is_modifier_args(&sig[..i]) {
                    let end = close.or_else(|| sig.rfind(')').filter(|&c| c > i))?;
                    return Some((i, end));
                }
                i = close?;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Languages that overload by parameter count and whose plugins record a
/// call's argument count ([`cgg_core::RefRecord::arity`]).
/// Groovy (WS23) records it for method calls too, except one passing
/// named arguments or a spread; C# (WS28) for every call, constructions
/// and delegation included; Kotlin (WS28) for every call, a trailing
/// lambda counted, except one passing a spread; TypeScript (WS28) for
/// every call and `new`, except one passing a spread; QL for every
/// predicate call (it overloads by arity). Swift also records
/// its argument labels (`RefRecord::arg_labels`).
pub(crate) const OVERLOAD_ARITY_LANGS: &[&str] = &[
    "java",
    // Apex overloads like Java and is extracted by the Java walker, which
    // sets the arity.
    "apex",
    // Solidity overloads too; its plugin records no argument count, so a
    // call reaches the whole set (see `cross_file`'s expansion).
    "solidity",
    "scala",
    "cpp",
    "csharp",
    "groovy",
    "swift",
    "kotlin",
    "typescript",
    "ql",
    // A class's methods and constructors; a command passes no count.
    "powershell",
];

/// Whether a callable declared with signature `sig` can take `arity`
/// positional arguments: `Some(false)` only when its parameter list is
/// read whole and provably cannot (too few or too many, after defaults,
/// varargs — `T...`, Scala `T*`, a C++ pack — and implicit lists).
/// `None` when the list cannot be read.
pub(crate) fn accepts_arity(sig: &str, arity: u32) -> Option<bool> {
    let (required, max) = arity_range(sig)?;
    Some(arity >= required && max.is_none_or(|m| arity <= m))
}

/// The argument counts a callable declared with `sig` accepts: the
/// required count and the most (`None` when variadic). `None` when the
/// parameter list cannot be read. See [`accepts_arity`].
pub(crate) fn arity_range(sig: &str) -> Option<(u32, Option<u32>)> {
    let list = param_list(sig)?;
    let trimmed = list.trim();
    // An implicit / `using` list is supplied by the compiler.
    if trimmed.starts_with("implicit ") || trimmed.starts_with("using ") {
        return Some((0, Some(0)));
    }
    let params: Vec<&str> = split_top_level(list, |c| c == ',', false)
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if params.len() == 1 && params[0] == "void" {
        return Some((0, Some(0)));
    }
    let mut required = 0u32;
    let mut max = 0u32;
    let mut variadic = false;
    for (i, p) in params.iter().enumerate() {
        // TypeScript's `this: T` types the receiver; it takes no argument.
        if p.starts_with("this:") || p.starts_with("this :") {
            continue;
        }
        max += 1;
        // `T...`, Scala `x: T*`, C# `params T[] x`, Kotlin `vararg x: T`,
        // TypeScript `...rest`.
        if p.contains("...")
            || (p.contains(':') && p.trim_end().ends_with('*'))
            || p.starts_with("params ")
            || p.starts_with("vararg ")
            || p.contains(" vararg ")
        {
            variadic = true;
            continue;
        }
        // A C# extension method's `this T x` is the receiver of
        // `x.M(…)` and the first argument of `C.M(x, …)`.
        if i == 0 && p.starts_with("this ") {
            continue;
        }
        // A default value, or TypeScript's optional `x?: T`.
        if !has_top_level_eq(p) && !optional_marker(p) {
            required += 1;
        }
    }
    Some((required, (!variadic).then_some(max)))
}

/// Whether a callable declared with `sig` provably cannot take `arity`
/// arguments, read strictly: [`accepts_arity`] says no, the parameter
/// list closes (a signature cut short proves nothing) and holds no
/// comment, whose commas would be miscounted as parameters (a Kotlin
/// constructor's KDoc'd properties). Used where a "no" removes every
/// candidate rather than narrowing among them.
pub(crate) fn rejects_arity(sig: &str, arity: u32) -> bool {
    let Some((open, end)) = param_list_span(sig) else {
        return false;
    };
    if matching_paren(sig.as_bytes(), open) != Some(end) {
        return false;
    }
    let list = &sig[open..end];
    // The parentheses read may be an attribute's (`@available(iOS 13, *)
    // func f(…)`), not the parameter list.
    let head = sig[..open].trim_end();
    let word =
        head.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '.');
    // A list opening `using `/`implicit ` reads as Scala's compiler-
    // supplied clause, which a Swift label (`using serializer: S`) is not.
    // A Scala bound (`? <: Any`) reads as an open `<`, and a curried
    // `f(a)(b)` takes more than its first list.
    let inner = list.trim_start_matches('(').trim_start();
    if list.contains("/*")
        || list.contains("//")
        || word.ends_with('@')
        || inner.starts_with("using ")
        || inner.starts_with("implicit ")
        || list.contains("<:")
        || list.contains(">:")
        || sig[end + 1..].trim_start().starts_with('(')
    {
        return false;
    }
    accepts_arity(sig, arity) == Some(false)
}

/// Kotlin and Scala: an override inherits the default values its base
/// declaration gives (`override fun update(t: T, read: Boolean)` takes
/// `update(t)` when the interface declares `read: Boolean = false`), so
/// its own parameter list does not bound the calls it takes.
pub(crate) fn override_inherits_defaults(language: &str, sig: &str) -> bool {
    matches!(language, "kotlin" | "scala")
        && sig
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|w| w == "override")
}

/// Whether two declarations provably take no argument count in common:
/// both parameter lists read whole (a list that never closes — a
/// signature cut short — proves nothing) and their [`arity_range`]s do
/// not meet.
pub(crate) fn arity_ranges_disjoint(a: &str, b: &str) -> bool {
    let closed = |sig: &str| {
        param_list_span(sig)
            .is_some_and(|(open, end)| matching_paren(sig.as_bytes(), open) == Some(end))
    };
    if !closed(a) || !closed(b) {
        return false;
    }
    let (Some((a_lo, a_hi)), Some((b_lo, b_hi))) = (arity_range(a), arity_range(b))
    else {
        return false;
    };
    a_hi.is_some_and(|h| h < b_lo) || b_hi.is_some_and(|h| h < a_lo)
}

/// A Java parameter's erased type, one entry per parameter. The `text`
/// is the type as erased and normalized (`int x[]` and `int[] x` are
/// both `int[]`; `java.util.List<String>` is `java.util.List`), plus the
/// evidence [`overrides_are_incompatible`] may act on:
///
/// * `primitive` — a primitive or an array of one. A bare primitive is
///   never a type variable's substitution, but an array of one is a
///   reference type: `double[]` may stand where `T` was declared.
/// * `concrete` — the spelling names a type no substitution can change:
///   a primitive, or one with a `.` qualifier. A bare identifier may be
///   a class *or* a type variable (`Element`), so it stays unknown: two
///   differing bare identifiers keep the pair possible rather than
///   deleting a real override.
///
/// The whole list is `None` when the parameter list cannot be read.
pub(crate) fn java_param_erasures(sig: &str) -> Option<Vec<JavaErasure>> {
    let list = param_list(sig)?;
    let trimmed = list.trim();
    if trimmed.is_empty() || trimmed == "void" {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for raw in split_top_level(list, |c| c == ',', false) {
        let p = strip_java_param_prefix(raw.trim());
        if p.is_empty() {
            return None;
        }
        // Array brackets may legally follow the name too (`int x[]`);
        // take them off first so the last-whitespace split sees only
        // `Type name`, then put them back on the type.
        let (p, dims) = strip_java_param_dims(p);
        let p = strip_java_param_annotation_suffix(p).trim();
        let ty = match p.split_once("...") {
            Some((t, _)) => format!("{}[]", strip_java_param_annotation_suffix(t.trim())),
            None => {
                // `Type name`: the type is everything before the last
                // whitespace; the variable name follows it.
                let cut = p.rfind(char::is_whitespace)?;
                strip_java_param_annotation_suffix(p[..cut].trim()).to_string()
            }
        };
        let mut ty = strip_java_generics(&ty);
        for _ in 0..dims {
            ty.push_str("[]");
        }
        let text: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
        if text.is_empty() {
            return None;
        }
        let element = text.trim_end_matches("[]");
        if element.is_empty() {
            return None;
        }
        let primitive = is_java_primitive(element);
        let concrete = primitive || element.contains('.');
        let dims = (text.len() - element.len()) / 2;
        out.push(JavaErasure {
            text,
            concrete,
            primitive,
            dims,
        });
    }
    Some(out)
}

/// A Java parameter's erased type and what it proves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JavaErasure {
    /// The erased, whitespace-free type (`int[]`, `java.util.List`).
    pub text: String,
    /// A type with a qualifier: always a real type, never a type variable.
    pub concrete: bool,
    /// A primitive or an array of one.
    pub primitive: bool,
    /// Array dimensions (`int[][]` is 2).
    pub dims: usize,
}

impl JavaErasure {
    /// Whether `self` proves the pair cannot be the same erasure: one
    /// side names a type the other provably cannot be. Equal spellings
    /// are handled before this by the caller.
    pub(crate) fn proves_distinct(&self, other: &JavaErasure) -> bool {
        match (self.primitive, other.primitive) {
            // Two primitive types (or arrays of them) that differ.
            (true, true) => true,
            // A primitive (array) against a reference type: a named type
            // is never it, and a type variable `T` (or `T[]`) can stand
            // for it only when the primitive side has more dimensions —
            // `T` is `double[]` when `T := double[]`, but `T` is never
            // `double` and `T[]` never `double[]`.
            (true, false) => other.concrete || self.dims <= other.dims,
            (false, true) => self.concrete || other.dims <= self.dims,
            // Two named types cannot be the same class.
            (false, false) => self.concrete && other.concrete,
        }
    }
}

/// Java's primitive types — `String` and `object` are not among them.
fn is_java_primitive(ty: &str) -> bool {
    matches!(
        ty,
        "int" | "char" | "byte" | "short" | "long" | "float" | "double" | "boolean"
    )
}

/// Strip trailing type annotations (`String @A`, `String @A(1)`) off a
/// parameter fragment. A type annotation sits between the type and the
/// name, so it must not join the type text.
fn strip_java_param_annotation_suffix(mut p: &str) -> &str {
    loop {
        let t = p.trim_end();
        let body = match t.strip_suffix(')') {
            Some(b) => match b.rfind('(') {
                Some(open) => &b[..open],
                None => return p,
            },
            None => t,
        };
        let Some(at) = body.rfind('@') else {
            return p;
        };
        let name = body[at + 1..].trim();
        let plausible = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if !plausible || (at > 0 && !body[..at].ends_with(char::is_whitespace)) {
            return p;
        }
        p = &body[..at];
    }
}

/// Strip array brackets written after the parameter name, with any
/// whitespace or annotations in between (`int x[]`, `int x []`,
/// `int x @A []`). Returns the rest and the dimension count.
fn strip_java_param_dims(mut p: &str) -> (&str, usize) {
    let mut dims = 0;
    loop {
        let t = p.trim_end();
        let Some(before) = t.strip_suffix(']') else {
            return (p, dims);
        };
        let Some(open) = before.rfind('[') else {
            return (p, dims);
        };
        let inner = before[open + 1..].trim();
        if !inner.is_empty() && !inner.starts_with('@') {
            return (p, dims);
        }
        p = &before[..open];
        dims += 1;
    }
}

/// Drop a Java parameter's annotations and `final` modifier.
fn strip_java_param_prefix(mut p: &str) -> &str {
    loop {
        p = p.trim_start();
        if let Some(rest) = p.strip_prefix('@') {
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '(')
                .unwrap_or(rest.len());
            let rest = rest[end..].trim_start();
            if let Some(args) = rest.strip_prefix('(') {
                let close = args.find(')').unwrap_or(args.len());
                p = args[close.min(args.len())..].trim_start_matches(')');
            } else {
                p = rest;
            }
            continue;
        }
        match p.strip_prefix("final") {
            Some(rest) if rest.starts_with(char::is_whitespace) => {
                p = rest;
                continue;
            }
            _ => return p,
        }
    }
}

/// Remove Java type arguments (erasure), leaving arrays and the rest.
fn strip_java_generics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Whether a Swift function declared with `sig` can take a call writing
/// these argument labels ([`cgg_core::RefRecord::arg_labels`]): each
/// argument, in order, matches the next parameter whose external label it
/// writes (`_` for an unlabeled one), skipping parameters with a default;
/// a variadic parameter takes the unlabeled arguments that follow it; a
/// trailing closure (`{`) takes any next parameter. Every parameter left
/// over must have a default. `None` when the list cannot be read or a
/// parameter's label cannot be.
fn swift_accepts_labels(sig: &str, labels: &[String]) -> Option<bool> {
    if labels.is_empty() {
        return None;
    }
    let list = param_list(sig)?;
    struct P {
        label: String,
        optional: bool,
        variadic: bool,
    }
    let mut params: Vec<P> = Vec::new();
    for p in split_top_level(list, |c| c == ',', false) {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let (head, ty) = p.split_once(':')?;
        let words: Vec<&str> = head
            .split_whitespace()
            .filter(|w| !w.starts_with('@'))
            .collect();
        let label = match words.as_slice() {
            [name] => *name,
            [.., label, _name] => *label,
            [] => return None,
        };
        params.push(P {
            label: label.to_string(),
            optional: has_top_level_eq(p),
            variadic: ty
                .split('=')
                .next()
                .unwrap_or(ty)
                .trim_end()
                .ends_with("..."),
        });
    }
    let mut i = 0usize;
    let mut in_variadic = false;
    for l in labels {
        if l == "{" {
            in_variadic = false;
            if i >= params.len() {
                return Some(false);
            }
            // The first parameter it must fill, defaulted ones skipped;
            // with none left, the next defaulted one.
            i = match params[i..].iter().position(|p| !(p.optional || p.variadic)) {
                Some(k) => i + k + 1,
                None => i + 1,
            };
            continue;
        }
        if in_variadic && l == "_" {
            continue;
        }
        loop {
            let Some(p) = params.get(i) else {
                return Some(false);
            };
            if p.label == *l {
                i += 1;
                in_variadic = p.variadic;
                break;
            }
            if p.optional || p.variadic {
                i += 1;
                continue;
            }
            return Some(false);
        }
    }
    Some(params[i..].iter().all(|p| p.optional || p.variadic))
}

/// Whether a Kotlin function declared with `sig` can take a call writing
/// these arguments ([`cgg_core::RefRecord::arg_labels`]): a named one
/// fills the parameter of the name, the others fill in order (a `vararg`
/// takes any number), and a trailing lambda is the last parameter's,
/// which a value type cannot be. Every parameter left over must have a
/// default. `None` for an `override`, which writes neither its defaults
/// nor necessarily its overridden names, and for a list that cannot be
/// read.
fn kotlin_accepts_labels(sig: &str, labels: &[String]) -> Option<bool> {
    if labels.is_empty() || override_inherits_defaults("kotlin", sig) {
        return None;
    }
    let (open, end) = param_list_span(sig)?;
    if matching_paren(sig.as_bytes(), open) != Some(end) {
        return None;
    }
    let list = &sig[open + 1..end];
    if list.contains("//") || list.contains("/*") {
        return None;
    }
    struct P<'a> {
        name: &'a str,
        ty: &'a str,
        optional: bool,
        vararg: bool,
        filled: bool,
    }
    let mut params: Vec<P> = Vec::new();
    for p in split_top_level(list, |c| c == ',', false) {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let (head, ty) = p.split_once(':')?;
        params.push(P {
            name: head.split_whitespace().last()?,
            ty: ty.split('=').next().unwrap_or(ty).trim(),
            optional: has_top_level_eq(p),
            vararg: head.split_whitespace().any(|w| w == "vararg"),
            filled: false,
        });
    }
    let mut next = 0usize;
    for l in labels {
        let slot = match l.as_str() {
            "{" => {
                let last = params.len().checked_sub(1);
                last.filter(|&i| {
                    !params[i].filled
                        && !cgg_core::stdlib::kotlin_value_type(
                            params[i].ty.trim_end_matches('?'),
                        )
                })
            }
            "_" => {
                let at = next;
                if !params.get(at).is_some_and(|p| p.vararg) {
                    next += 1;
                }
                (at < params.len()).then_some(at)
            }
            name => params.iter().position(|p| p.name == name && !p.filled),
        };
        let Some(i) = slot else { return Some(false) };
        params[i].filled = true;
    }
    Some(params.iter().all(|p| p.filled || p.optional || p.vararg))
}

/// The languages whose calls record their argument labels, for telling
/// overloads apart ([`accepts_labels`]).
pub(crate) const LABEL_LANGS: &[&str] = &["swift", "kotlin"];

/// Whether a function declared with `sig` can take a call writing these
/// argument labels; `None` when that cannot be told.
pub(crate) fn accepts_labels(lang: &str, sig: &str, labels: &[String]) -> Option<bool> {
    match lang {
        "swift" => swift_accepts_labels(sig, labels),
        "kotlin" => kotlin_accepts_labels(sig, labels),
        _ => None,
    }
}

/// TypeScript's optional parameter, `x?: T` (its name, before the type's
/// `:`, ends in `?`); a nullable type (`x: Int?`, `int? x`) is not one.
fn optional_marker(p: &str) -> bool {
    p.split_once(':')
        .is_some_and(|(name, _)| name.trim_end().ends_with('?'))
}

/// A `=` at bracket depth 0 that is not part of `==`, `<=`, `>=`, `!=`,
/// `=>`: a parameter's default value.
fn has_top_level_eq(p: &str) -> bool {
    let b = p.as_bytes();
    let mut depth = 0i32;
    for i in 0..b.len() {
        match b[i] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            b'=' if depth <= 0 => {
                let prev = if i > 0 { b[i - 1] } else { b' ' };
                let next = b.get(i + 1).copied().unwrap_or(b' ');
                if !matches!(prev, b'=' | b'<' | b'>' | b'!')
                    && !matches!(next, b'=' | b'>')
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Keywords whose parenthesised argument can stand in front of a
/// parameter list: Rust's visibility restriction, C/C++ attributes and
/// type operators.
const MODIFIER_KEYWORDS: &[&str] = &[
    "pub",
    "__attribute__",
    "__declspec",
    "alignas",
    "_Alignas",
    "decltype",
    "__typeof__",
];

/// Whether the text in front of a `(` makes the group a modifier's
/// arguments rather than a parameter list: an annotation name (`@Name`,
/// `@a.b.Name`, `@get:Name`) or one of [`MODIFIER_KEYWORDS`].
fn is_modifier_args(before: &str) -> bool {
    let head = before.trim_end();
    let name_start = head
        .char_indices()
        .rev()
        .find(|&(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$')))
        .map_or(0, |(i, c)| i + c.len_utf8());
    if name_start < head.len() && MODIFIER_KEYWORDS.contains(&&head[name_start..]) {
        return true;
    }
    name_start > 0 && name_start < head.len() && head[..name_start].ends_with('@')
}

/// Index of the `)` closing the `(` at `open`, skipping string literals
/// and nested brackets of every kind but `<>` (an operator in a default
/// value as often as a bracket).
pub(crate) fn matching_paren(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0u32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = skip_quoted(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (bytes[i] == b')').then_some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Index just past the `"` string literal starting at `at`, honouring
/// backslash escapes; the end of input if it never closes.
fn skip_quoted(bytes: &[u8], at: usize) -> usize {
    let quote = bytes[at];
    let mut i = at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            c if c == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// `s` cut at every character `is_sep` accepts that is not nested inside
/// `<…>`, `(…)`, `[…]`, `{…}` or a string literal. Empty pieces are kept;
/// callers skip them.
///
/// A `>` that is the second half of an arrow (`->`, `=>`) closes nothing,
/// and `<<` / `<=` are operators (in a default value), not openers. `>>`
/// needs no special case: it closes two levels, as it does in
/// `Box<Map<K, V>>`. A closer with nothing open is ignored, so an
/// unbalanced default value (`x = a > b`) cannot drive the depth negative
/// and glue the following parameters together.
///
/// A `"` always opens a string. A `'` does only outside Rust, where it
/// marks a lifetime (`&'a T`), and only in value position (after `=`, an
/// opening bracket, a comma, a colon, or at the start): `x'` is a primed
/// identifier in Haskell-family languages, not a quote.
fn split_top_level(s: &str, is_sep: impl Fn(char) -> bool, rust: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0u32;
    let mut start = 0usize;
    let mut prev: Option<char> = None;
    // Last character that was not whitespace, for the quote rule.
    let mut prev_solid: Option<char> = None;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                skip_string(&mut chars, '"');
            }
            '\'' if !rust
                && prev_solid
                    .is_none_or(|p| matches!(p, '=' | '(' | '[' | '{' | ',' | ':')) =>
            {
                skip_string(&mut chars, '\'');
            }
            '<' if chars.peek().is_some_and(|&(_, n)| n == '<' || n == '=') => {
                chars.next();
            }
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if matches!(prev, Some('-' | '=')) => {}
            '>' | ')' | ']' | '}' => depth = depth.saturating_sub(1),
            c if depth == 0 && is_sep(c) => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
        prev = Some(c);
        if !c.is_whitespace() {
            prev_solid = Some(c);
        }
    }
    out.push(&s[start..]);
    out
}

/// The parameters of a list written between parentheses.
pub(crate) fn split_params(list: &str) -> impl Iterator<Item = &str> {
    split_top_level(list, |c| c == ',', false)
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// Advance past a string literal whose opening `quote` was just read,
/// honouring backslash escapes. An unterminated literal runs to the end.
fn skip_string(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>, quote: char) {
    while let Some((_, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == quote {
            return;
        }
    }
}

/// Mirrors the Rust plugin's guard marker: `x#guard` is the type `x`'s
/// lock guard dereferences to.
const GUARD_SUFFIX: &str = "#guard";

use cgg_core::rust_types::SMART_POINTERS_AND_LOCKS as RUST_WRAPPERS;

/// Rust `name: Type`, seeing through wrapper chains: `x: Arc<Mutex<dyn
/// Reporter>>` is a `Reporter`, not an `Arc`. The generic `parse_colon_param`
/// cuts at the first `<`, which typed every such parameter as the std
/// wrapper — a type with no methods of interest, so its call sites became
/// unresolvable. Paths are kept (`a::Store`): the resolver needs them to
/// tell a workspace type from an external one. Up to three wrappers deep.
fn parse_colon_param_rust(param: &str) -> Option<(&str, &str, bool)> {
    let (name, _) = parse_colon_param("rust", param)?;
    let (_, rest) = param.split_once(':')?;
    let mut ty = rest.trim();
    let mut locked = false;
    for _ in 0..=3 {
        ty = ty.trim_start_matches('&').trim_start();
        if ty.starts_with('\'') {
            ty = ty.split_once(' ').map_or(ty, |(_, t)| t).trim_start();
        }
        for kw in ["mut ", "dyn ", "impl "] {
            ty = ty.strip_prefix(kw).unwrap_or(ty).trim_start();
        }
        let Some(open) = ty.find('<') else { break };
        let head = &ty[..open];
        if !RUST_WRAPPERS.contains(&head.rsplit("::").next().unwrap_or(head)) {
            break;
        }
        let Some(close) = ty.rfind('>') else { break };
        if close <= open {
            break;
        }
        locked |= cgg_core::rust_types::LOCK_WRAPPERS
            .contains(&head.rsplit("::").next().unwrap_or(head));
        ty = &ty[open + 1..close];
    }
    // `State<AppState>`: kept whole, see `deref_wrapper_split`.
    if cgg_core::rust_types::deref_wrapper_split(ty.trim()).is_some() {
        return Some((name, ty.trim(), locked));
    }
    // `dyn Store + Send + 'static` -> `Store`; `Store<T>` -> `Store`.
    let ty = ty
        .split(['<', '[', ',', ')', '+'])
        .next()
        .unwrap_or(ty)
        .trim();
    if ty.is_empty()
        || is_primitive(ty)
        || !ty
            .rsplit("::")
            .next()
            .is_some_and(|l| l.starts_with(char::is_uppercase))
    {
        return None;
    }
    Some((name, ty, locked))
}

/// `fn f<B: Backend, T>(…) -> R where T: Store + Send`: each of the
/// function's own type parameters with its one non-marker trait bound
/// (`None` with none or several), the `where` clause's bounds of a
/// parameter joined to the list's. Bounds on anything else (`Self`, an
/// `impl`'s parameters) are not read.
fn rust_fn_generic_bounds(sig: &str) -> Vec<(String, Option<String>)> {
    let bytes = sig.as_bytes();
    let Some(fn_at) = sig
        .match_indices("fn ")
        .map(|(i, _)| i)
        .find(|&i| i == 0 || bytes[i - 1] == b' ')
    else {
        return Vec::new();
    };
    let rest = &sig[fn_at + 3..];
    let name_len = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let Some(after) = rest[name_len..].trim_start().strip_prefix('<') else {
        return Vec::new();
    };
    let mut depth = 1i32;
    let mut close = None;
    for (i, c) in after.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if i > 0 && after.as_bytes()[i - 1] == b'-' => {}
            '>' | ')' | ']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return Vec::new();
    };
    let split = |src: &str| -> Vec<(String, String)> {
        let mut parts = Vec::new();
        let (mut d, mut start) = (0i32, 0usize);
        let b = src.as_bytes();
        for (i, c) in src.char_indices() {
            match c {
                '<' | '(' | '[' => d += 1,
                '>' if i > 0 && b[i - 1] == b'-' => {}
                '>' | ')' | ']' => d -= 1,
                ',' if d == 0 => {
                    parts.push(&src[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&src[start..]);
        parts
            .into_iter()
            .filter_map(|p| {
                let p = p.trim();
                let (n, b) = p.split_once(':').unwrap_or((p, ""));
                // `B: Backend`, never `B::Item: Clone` or `for<'a> …`.
                (!n.trim().is_empty() && !b.starts_with(':'))
                    .then(|| (n.trim().to_string(), b.trim().to_string()))
            })
            .collect()
    };
    let mut params = split(&after[..close]);
    if let Some((_, clause)) = after[close..].split_once(" where ") {
        for (n, b) in split(clause) {
            if let Some(p) = params.iter_mut().find(|(p, _)| *p == n) {
                if !b.is_empty() {
                    p.1 = if p.1.is_empty() {
                        b
                    } else {
                        format!("{} + {b}", p.1)
                    };
                }
            }
        }
    }
    let list: Vec<String> = params
        .iter()
        .map(|(n, b)| {
            if b.is_empty() {
                n.clone()
            } else {
                format!("{n}: {b}")
            }
        })
        .collect();
    cgg_lang::plugins::rust::rust_generic_bounds(&list.join(", "))
}

/// A Rust definition's type parameters with their one real bound
/// ([`rust_fn_generic_bounds`]), its own first, then those of the `impl`
/// block it is written in ([`DefRecord::impl_generics`]): `b: &B` in a
/// method of `impl<B: Backend> S<B>` reads as `Backend`. A parameter the
/// function declares itself hides the block's of the same name.
fn rust_def_generic_bounds(def: &DefRecord) -> Vec<(String, Option<String>)> {
    let mut out = rust_fn_generic_bounds(&def.signature_hint);
    if def.impl_generics.is_empty() {
        return out;
    }
    let own: std::collections::HashSet<String> =
        out.iter().map(|(n, _)| n.clone()).collect();
    let mut block: Vec<(String, Option<String>)> = Vec::new();
    for (n, b) in cgg_lang::plugins::rust::rust_generic_bounds(&def.impl_generics) {
        // `where Self: Trait` bounds the implementing type, which is no
        // parameter: `a: &Self` stays the impl's own type.
        if own.contains(&n) || n == "Self" {
            continue;
        }
        match block.iter_mut().find(|(p, _)| *p == n) {
            Some(slot) => {
                // `impl<B: X> … where B: Y` — two real bounds, no one type.
                slot.1 = match (slot.1.take(), b) {
                    (Some(a), Some(c)) if a != c => None,
                    (a, c) => a.or(c),
                };
            }
            None => block.push((n, b)),
        }
    }
    out.extend(block);
    out
}

/// Rust: settle the pattern bindings the plugin recorded as
/// [`cgg_core::ARG_VAR_PREFIX`]`Some:x` / `Ok:x` (`if let Some(m) = x`):
/// `m` has the type `x`'s declared `Option<T>` / `Result<T, _>` holds —
/// `x` a parameter of the enclosing function, or a `let` before the
/// pattern in it. A binding whose source is not typed that way is dropped,
/// leaving `m` as untyped as it was. With `defer_chains`, a binding whose
/// source is a `let` of a method chain not yet settled
/// ([`settle_rust_method_call_locals`]) is left for a later pass.
fn settle_unwrapped_bindings(
    facts: &mut FileFacts,
    spans: &SpanIndex,
    defer_chains: bool,
) {
    if !facts
        .local_types
        .iter()
        .any(|lt| lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX))
    {
        return;
    }
    // What each `Option<T>` field of a method's struct holds, keyed by
    // the method's start (`self.cache#some` -> `Cache`; see
    // [`cgg_core::OPTION_PAYLOAD_SUFFIX`]).
    let payloads: HashMap<(u32, &str), &str> = facts
        .local_types
        .iter()
        .filter_map(|lt| {
            let field = lt.var_name.strip_suffix(cgg_core::OPTION_PAYLOAD_SUFFIX)?;
            field
                .starts_with("self.")
                .then_some(((lt.scope_byte, field), lt.type_name.as_str()))
        })
        .collect();
    let mut settled: Vec<Option<String>> = Vec::with_capacity(facts.local_types.len());
    for (i, lt) in facts.local_types.iter().enumerate() {
        let Some((wrapper, src)) = lt
            .type_name
            .strip_prefix(cgg_core::ARG_VAR_PREFIX)
            .and_then(|r| r.split_once(':'))
            // A method chain is settled after these, by
            // [`settle_rust_method_call_locals`].
            .filter(|(w, _)| *w != RUST_CALL_MARK && *w != RUST_WRAPPED_MARK)
        else {
            settled.push(None);
            continue;
        };
        let enclosing = enclosing_def(facts, spans, lt.scope_byte);
        let param_type = enclosing
            .and_then(|d| rust_param_decl_type(&d.signature_hint, src))
            .map(str::to_string);
        // The latest `let` of the source before the pattern in the same
        // function: a plain one, or a method chain's.
        let latest_let = || {
            facts.local_types[..i].iter().rev().find(|o| {
                o.var_name == src
                    && o.scope_byte < lt.scope_byte
                    && (!o.type_name.starts_with(cgg_core::ARG_VAR_PREFIX)
                        || is_rust_call_marker(&o.type_name)
                        || wrapped_chain_type(&o.type_name).is_some())
                    && enclosing.is_some_and(|d| {
                        d.start_byte <= o.scope_byte && o.scope_byte < d.end_byte
                    })
            })
        };
        if defer_chains
            && param_type.is_none()
            && latest_let().is_some_and(|o| is_rust_call_marker(&o.type_name))
        {
            settled.push(None);
            continue;
        }
        // The declared type of the source: a parameter, else the latest
        // plain `let` of it before the pattern in the same function.
        let declared: Option<String> = param_type.or_else(|| {
            latest_let()
                .map(|o| match wrapped_chain_type(&o.type_name) {
                    Some(t) => t.to_string(),
                    None => o.type_name.clone(),
                })
                .filter(|t| !t.is_empty() && !t.starts_with(cgg_core::ARG_VAR_PREFIX))
            // The `let`'s own type, `Option<T>` / `Result<T, E>` as
            // declared or as its chain settled.
        });
        let inner = declared.and_then(|t| unwrap_option_like(&t, wrapper));
        // `if let Some(c) = &self.cache`, `let c = self.cache.as_mut()
        // .unwrap()`: the field's `Option` payload, in a method of the
        // struct declaring it.
        let inner = inner.or_else(|| {
            if !src.starts_with("self.") || wrapper == "Ok" {
                return None;
            }
            let d = enclosing?;
            payloads.get(&(d.start_byte, src)).map(|t| t.to_string())
        });
        let ty = inner.and_then(|t| {
            let param = format!("x: {t}");
            parse_colon_param_rust(&param).map(|(_, ty, _)| ty.to_string())
        });
        settled.push(Some(ty.unwrap_or_default()));
    }
    let mut keep = Vec::with_capacity(facts.local_types.len());
    for (mut lt, s) in std::mem::take(&mut facts.local_types)
        .into_iter()
        .zip(settled)
    {
        match s {
            None => keep.push(lt),
            Some(ty) if !ty.is_empty() => {
                // `Some:`/`Ok:` mark a pattern; `Unwrap:` a `let`.
                let pattern = lt
                    .type_name
                    .strip_prefix(cgg_core::ARG_VAR_PREFIX)
                    .is_some_and(|r| !r.starts_with("Unwrap:"));
                if pattern {
                    facts
                        .rust_pattern_locals
                        .push((lt.var_name.clone(), lt.scope_byte));
                }
                lt.type_name = ty;
                keep.push(lt);
            }
            Some(_) => {}
        }
    }
    // The last pass: a chain left wrapped types nothing as a receiver.
    if !defer_chains {
        for lt in &mut keep {
            if wrapped_chain_type(&lt.type_name).is_some() {
                lt.type_name.clear();
            }
        }
    }
    facts.local_types = keep;
}

/// The `Option`/`Result` type a [`RUST_WRAPPED_MARK`] entry carries.
fn wrapped_chain_type(ty: &str) -> Option<&str> {
    ty.strip_prefix(cgg_core::ARG_VAR_PREFIX)?
        .strip_prefix(RUST_WRAPPED_MARK)?
        .strip_prefix(':')
}

/// The plugin's marker for a `let` bound to a method chain
/// ([`cgg_core::ARG_VAR_PREFIX`]`Call:<base>|<step>|…`).
const RUST_CALL_MARK: &str = "Call";

/// What one Rust method declaration says about the value a call of it
/// produces, for [`settle_rust_method_call_locals`].
#[derive(Debug, Clone)]
struct RustMethodRet {
    file: cgg_core::FileId,
    /// The declared return type as written; `None` without one (`()`).
    ret: Option<String>,
    /// `async fn`: the call is a future of `ret` until awaited.
    is_async: bool,
    /// The method's and its `impl` block's type parameters with their one
    /// real bound ([`rust_def_generic_bounds`]).
    generics: Vec<(String, Option<String>)>,
}

/// Rust methods (definitions taking `self`) by `(owner type, method
/// name)`, the owner reduced to its bare name ([`crate::names::owner_from_qn`]):
/// inherent and trait-impl methods of a type, and a trait's own
/// declarations and default methods under the trait.
#[derive(Debug, Default)]
pub struct RustMethodIndex {
    by_owner_method: HashMap<(String, String), Vec<RustMethodRet>>,
    /// The functions without `self` a chain starts at
    /// ([`cgg_core::RUST_FN_BASE`]), by their own name, with their path.
    functions: HashMap<String, Vec<(String, RustMethodRet)>>,
    /// The types [`Self::by_owner_method`] has methods of.
    owners: std::collections::HashSet<String>,
    /// The crate roots the tree's definitions sit in (`codegraph_core`):
    /// a type path headed by one names a type of the tree.
    crates: std::collections::HashSet<String>,
}

/// Index every Rust method of the run for [`settle_rust_method_call_locals`];
/// empty when no `let` is bound to a method chain.
pub fn rust_method_index(all_facts: &[FileFacts]) -> RustMethodIndex {
    let wanted = all_facts.iter().any(|f| {
        f.language == "rust"
            && f.local_types
                .iter()
                .any(|lt| is_rust_call_marker(&lt.type_name))
    });
    let mut idx = RustMethodIndex::default();
    if !wanted {
        return idx;
    }
    let called: std::collections::HashSet<&str> = all_facts
        .iter()
        .filter(|f| f.language == "rust")
        .flat_map(|f| &f.local_types)
        .filter(|lt| is_rust_call_marker(&lt.type_name))
        .filter_map(|lt| {
            let (_, path) = lt.type_name.split_once(cgg_core::RUST_FN_BASE)?;
            path.split('|').next()?.rsplit("::").next()
        })
        .collect();
    for f in all_facts.iter().filter(|f| f.language == "rust") {
        for d in &f.definitions {
            if let Some(root) = d.qualified_name.split("::").next()
                && !idx.crates.contains(root)
            {
                idx.crates.insert(root.to_string());
            }
            let takes_self =
                crate::cross_file::rust_takes_self(&d.signature_hint) == Some(true);
            if !takes_self && !called.contains(d.simple_name.as_str()) {
                continue;
            }
            let head = d.signature_hint.split("fn ").next().unwrap_or("");
            let returns = || RustMethodRet {
                file: f.file,
                ret: rust_declared_return(&d.signature_hint).map(str::to_string),
                is_async: d.variant == cgg_core::DefVariant::AsyncFunction
                    || head.split_whitespace().any(|w| w == "async"),
                generics: rust_def_generic_bounds(d),
            };
            if !takes_self {
                if !d.attributes.iter().any(|a| a == "macro") {
                    idx.functions
                        .entry(d.simple_name.clone())
                        .or_default()
                        .push((d.qualified_name.clone(), returns()));
                }
                continue;
            }
            let Some(owner) = crate::names::owner_from_qn(&d.qualified_name) else {
                continue;
            };
            if !idx.owners.contains(owner) {
                idx.owners.insert(owner.to_string());
            }
            idx.by_owner_method
                .entry((owner.to_string(), d.simple_name.clone()))
                .or_default()
                .push(returns());
        }
    }
    idx
}

fn is_rust_call_marker(ty: &str) -> bool {
    ty.strip_prefix(cgg_core::ARG_VAR_PREFIX).is_some_and(|r| {
        r.strip_prefix(RUST_CALL_MARK)
            .is_some_and(|r| r.starts_with(':'))
    })
}

/// A Rust signature's declared return type as written (`&mut SharedVec`,
/// `Result<Conn, Error>`); `None` without one.
fn rust_declared_return(sig: &str) -> Option<&str> {
    let params = param_list(sig)?;
    let after = params.as_ptr() as usize - sig.as_ptr() as usize + params.len() + 1;
    let rest = sig.get(after..)?;
    let arrow = rest.trim_start().strip_prefix("->")?;
    let t = return_type_text(arrow).trim();
    (!t.is_empty()).then_some(t)
}

/// A Rust type with references, lifetimes, `mut` and the pointers whose
/// contents every method call reaches (`Arc`, `Rc`, `Box`, `Pin`, `Cow`)
/// taken off: `&'a mut Arc<Store>` is `Store`. Locks are kept: their
/// contents are reached through a guard.
fn peel_rust_pointers(mut t: &str) -> &str {
    for _ in 0..8 {
        t = t.trim();
        if let Some(r) = t.strip_prefix('&') {
            t = r.trim_start();
            if t.starts_with('\'') {
                t = t.split_once(' ').map_or("", |(_, r)| r);
            }
            t = t.trim_start().strip_prefix("mut ").unwrap_or(t);
            continue;
        }
        let Some(open) = t.find('<') else { break };
        let head = t[..open].trim();
        let last = head.rsplit("::").next().unwrap_or(head);
        if !cgg_core::rust_types::POINTER_WRAPPERS.contains(&last) || !t.ends_with('>') {
            break;
        }
        let args = &t[open + 1..t.len() - 1];
        let first = split_top_level(args, |c| c == ',', true)
            .into_iter()
            .find(|a| !a.trim().starts_with('\''))
            .unwrap_or("");
        t = first;
    }
    t.trim()
}

/// The bare type name a method lookup keys on: the last path segment,
/// type arguments and `dyn`/`impl` taken off (`a::Store<T>` is `Store`).
fn rust_owner_key(t: &str) -> &str {
    let t = t.trim();
    let t = t
        .strip_prefix("dyn ")
        .or_else(|| t.strip_prefix("impl "))
        .unwrap_or(t)
        .trim();
    let head = t.split(['<', ' ', '+', '(', '[']).next().unwrap_or(t);
    head.rsplit("::").next().unwrap_or(head)
}

/// One type parameter read as its one real bound: `B` with `B: Backend`
/// is `Backend`. `Err(())` for a parameter with none or several (nothing
/// to type), `Ok(None)` for a name that is no parameter.
fn rust_generic_substitute(
    t: &str,
    generics: &[(String, Option<String>)],
) -> Result<Option<String>, ()> {
    let key = t.trim();
    match generics.iter().find(|(p, _)| p == key) {
        Some((_, Some(bound))) => Ok(Some(bound.clone())),
        Some((_, None)) => Err(()),
        None => Ok(None),
    }
}

/// Rust: type the `let`s the plugin recorded as a method chain over
/// `self`, `self.<field>` or a variable ([`cgg_core::ARG_VAR_PREFIX`]`Call:
/// <base>|<step>|…`, `let inner = self.as_inner();`), from what each
/// method in the chain is declared to return.
///
/// The base is typed as the calling method's own type (`self`), the
/// field's declared type (`self.<field>`), or the variable's: a parameter
/// of the enclosing function, else the latest typed `let` of it before
/// the chain that is still in scope. Each method step is looked up by
/// the current type's bare name and the method's (the caller's own file's
/// declarations first, else every declaration of the run, which must
/// agree); `Self` is the current type, a type parameter its one bound, and
/// references and `Arc`/`Rc`/`Box`/`Pin`/`Cow` are seen through. `Option`
/// and `Result` are taken off only by a `?` or an `unwrap`/`expect`; an
/// `async` method's result only by `.await`; a guard (`lock()`, `read()`,
/// `borrow()`) is what its lock holds. `clone`/`to_owned` with no
/// declaration of their own keep the type. Anything else — a method the
/// tree does not declare, declarations that disagree, a type that is a
/// container, a primitive, `()` or an unbounded parameter — leaves the
/// local untyped: its entry stays, with no type, so a call through it
/// never takes another function's reading of the name (the file-wide
/// fallback of Strategy 3). A settled type holds only where the `let` is
/// in scope ([`FileFacts::rust_pattern_locals`]). With `defer`, a chain
/// over a binding not yet settled itself is left for a later pass.
fn settle_rust_method_call_locals(
    facts: &mut FileFacts,
    spans: &SpanIndex,
    methods: &RustMethodIndex,
    defer: bool,
) {
    if !facts
        .local_types
        .iter()
        .any(|lt| is_rust_call_marker(&lt.type_name))
    {
        return;
    }
    // The bindings are read while the entries are rewritten in place.
    let mut scope_only = FileFacts::new(facts.file, facts.path.clone(), "rust");
    scope_only.locals = facts.locals.clone();
    let bindings = RustBindings::build(&scope_only);
    let mut settled: Vec<usize> = Vec::new();
    for i in 0..facts.local_types.len() {
        let lt = &facts.local_types[i];
        let Some(chain) = lt
            .type_name
            .strip_prefix(cgg_core::ARG_VAR_PREFIX)
            .and_then(|r| r.strip_prefix(RUST_CALL_MARK))
            .and_then(|r| r.strip_prefix(':'))
        else {
            continue;
        };
        let Some((at, chain)) = chain
            .split_once(':')
            .and_then(|(n, rest)| Some((n.parse::<u32>().ok()?, rest)))
        else {
            facts.local_types[i].type_name = String::new();
            settled.push(i);
            continue;
        };
        let mut parts = chain.split('|');
        let base = parts.next().unwrap_or("");
        if defer
            && facts.local_types[..i]
                .iter()
                .rev()
                .find(|o| o.var_name == base && o.scope_byte < at)
                .is_some_and(|o| {
                    o.type_name.starts_with(cgg_core::ARG_VAR_PREFIX)
                        && wrapped_chain_type(&o.type_name).is_none()
                })
        {
            continue;
        }
        let steps: Vec<&str> = parts.collect();
        let element = steps.last().is_some_and(|s| s.starts_with('#'))
            || base.starts_with(cgg_core::RUST_UNIT_BASE);
        let ty = rust_chain_type(facts, spans, &bindings, methods, i, at, base, &steps)
            .unwrap_or_else(|| if element { UNTYPED_ELEMENT } else { "" }.to_string());
        // Later chains read this one's type through the entry itself.
        facts.local_types[i].type_name = ty;
        settled.push(i);
    }
    for i in settled {
        let lt = &facts.local_types[i];
        if lt.type_name == UNTYPED_ELEMENT {
            continue;
        }
        facts
            .rust_pattern_locals
            .push((lt.var_name.clone(), lt.scope_byte));
    }
    facts
        .local_types
        .retain(|lt| lt.type_name != UNTYPED_ELEMENT);
}

/// Stands for the type of a tuple's element no chain settled: the name is
/// as untyped as one a pattern the plugin does not read binds.
const UNTYPED_ELEMENT: &str = "#";

/// What a `?` or `unwrap()` takes out of `Option<T>`, `Result<T, E>` or
/// any `…Result<T>` alias: `T`. `None` for any other type.
fn rust_unwrapped(ty: &str) -> Option<String> {
    let open = ty.find('<')?;
    let head = ty[..open].trim();
    let head = head.rsplit("::").next().unwrap_or(head);
    if !(head == "Option" || head.ends_with("Result")) || !ty.ends_with('>') {
        return None;
    }
    let first = split_top_level(&ty[open + 1..ty.len() - 1], |c| c == ',', true)
        .into_iter()
        .next()?
        .trim()
        .to_string();
    (!first.is_empty()).then_some(first)
}

/// `(Self, Box<Self>)` with `Self` written as `owner`.
fn with_self_named(ty: &str, owner: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(ty.len() + owner.len());
    let mut rest = ty;
    while let Some(at) = rest.find("Self") {
        let whole = !rest[..at].ends_with(word) && !rest[at + 4..].starts_with(word);
        out.push_str(&rest[..at]);
        out.push_str(if whole { owner } else { "Self" });
        rest = &rest[at + 4..];
    }
    out + rest
}

/// What the declarations a call may mean are declared to return, `Self`
/// read as `owner`, and whether awaited: the caller's own file's first,
/// else every one, which must agree.
fn rust_agreed_return(
    decls: &[RustMethodRet],
    caller_file: cgg_core::FileId,
    owner: &str,
) -> Option<(String, bool)> {
    let own: Vec<&RustMethodRet> =
        decls.iter().filter(|d| d.file == caller_file).collect();
    let pick: Vec<&RustMethodRet> = if own.is_empty() {
        decls.iter().collect()
    } else {
        own
    };
    let mut agreed: Option<(String, bool)> = None;
    for d in pick {
        let ret = d.ret.as_deref()?;
        let peeled_ret = peel_rust_pointers(ret);
        let head = rust_owner_key(peeled_ret);
        // `Self::Output`: an associated type, not one to look up.
        if peeled_ret.starts_with("Self::") {
            return None;
        }
        // A tuple naming a type parameter in an element, or `Self`.
        let words = || peeled_ret.split(|c: char| !c.is_alphanumeric() && c != '_');
        let tuple = peeled_ret.starts_with('(');
        if tuple && words().any(|w| d.generics.iter().any(|(p, _)| p == w)) {
            return None;
        }
        let named;
        let peeled_ret = if tuple && words().any(|w| w == "Self") {
            if owner.is_empty() || peeled_ret.contains("Self::") {
                return None;
            }
            named = with_self_named(peeled_ret, owner);
            named.as_str()
        } else {
            peeled_ret
        };
        let ty = if head == "Self" {
            owner.to_string()
        } else {
            match rust_generic_substitute(peeled_ret, &d.generics) {
                Ok(Some(b)) => b,
                Ok(None) => {
                    // `T::Output`, `Vec<T>`: a parameter in a
                    // path or argument is no type to look up.
                    let first = peeled_ret.split("::").next().unwrap_or("");
                    if d.generics.iter().any(|(p, _)| p == first)
                        && peeled_ret.contains("::")
                    {
                        return None;
                    }
                    peeled_ret.to_string()
                }
                Err(()) => return None,
            }
        };
        match &agreed {
            None => agreed = Some((ty, d.is_async)),
            Some((t, a)) if *t == ty && *a == d.is_async => {}
            Some(_) => return None,
        }
    }
    agreed
}

/// What the function a chain starts at (`pair`, `t::pair`, `A::two`) is
/// declared to return: the path's function where the file's `use`s and the
/// tree's paths place it, a bare name of no `use` the file's own first.
fn rust_function_return(
    facts: &FileFacts,
    methods: &RustMethodIndex,
    path: &str,
    self_type: Option<&str>,
) -> Option<(String, bool)> {
    let name = path.rsplit("::").next().unwrap_or(path);
    let known = methods.functions.get(name)?;
    let (head, rest) = path.split_once("::").unwrap_or((path, ""));
    // The one path a `use` gives the head, written out.
    let mut uses = facts.imports.iter().filter(|i| {
        matches!(i.kind.as_str(), "use" | "pub-use")
            && if i.alias.is_empty() {
                i.path.rsplit("::").next() == Some(head)
            } else {
                i.alias == head
            }
    });
    let used = uses.next();
    if uses.any(|u| used.is_some_and(|f| f.path != u.path)) {
        return None;
    }
    let full = match used {
        Some(u) if rest.is_empty() => u.path.trim().to_string(),
        Some(u) => format!("{}::{rest}", u.path.trim()),
        None => path.to_string(),
    };
    let mut segments: Vec<&str> = full.split("::").collect();
    while segments.len() > 1 && matches!(segments[0], "crate" | "self" | "super" | "") {
        segments.remove(0);
    }
    segments.pop();
    let owner = match segments.last() {
        Some(&"Self") => Some(self_type?),
        Some(o) if o.starts_with(char::is_uppercase) => Some(*o),
        _ => None,
    };
    let module = format!("::{}", segments.join("::"));
    let named: Vec<RustMethodRet> = known
        .iter()
        .filter(|(qn, _)| {
            let of = crate::names::split_last_segment(qn).map_or("", |(o, _)| o);
            match owner {
                Some(o) => crate::names::owner_from_qn(qn) == Some(o),
                None => {
                    !crate::names::owner_from_qn(qn)
                        .is_some_and(|o| o.starts_with(char::is_uppercase))
                        && (segments.is_empty() || format!("::{of}").ends_with(&module))
                }
            }
        })
        .map(|(_, r)| r.clone())
        .collect();
    let caller = facts.file;
    rust_agreed_return(&named, caller, owner.unwrap_or(""))
        .filter(|(t, _)| owner.is_some() || rust_owner_key(t) != "Self")
}

/// The type [`settle_rust_method_call_locals`] gives one chain, `None`
/// when it cannot say.
#[allow(clippy::too_many_arguments)]
fn rust_chain_type(
    facts: &FileFacts,
    spans: &SpanIndex,
    bindings: &RustBindings<'_>,
    methods: &RustMethodIndex,
    idx: usize,
    at: u32,
    base: &str,
    steps: &[&str],
) -> Option<String> {
    use cgg_core::rust_types::{CLONING_METHODS, GUARD_METHODS, LOCK_WRAPPERS};
    let enclosing = enclosing_def(facts, spans, at);
    // The innermost method around the `let` (a closure inside it sees its
    // `self`).
    let method = || {
        facts
            .definitions
            .iter()
            .filter(|d| d.start_byte <= at && at < d.end_byte)
            .filter(|d| {
                crate::cross_file::rust_takes_self(&d.signature_hint) == Some(true)
            })
            .max_by_key(|d| (d.start_byte, std::cmp::Reverse(d.end_byte)))
    };
    let mut pending_async = false;
    if let Some(path) = base.strip_prefix(cgg_core::RUST_UNIT_BASE) {
        let mut segments = path.rsplit("::");
        let name = segments.next()?;
        // `Shape::Circle`, or a `use` of it, is a variant.
        let variant =
            |p: Option<&str>| p.is_some_and(|p| p.starts_with(char::is_uppercase));
        let brought_as_variant = facts.imports.iter().any(|i| {
            let mut segments = i.path.rsplit("::");
            matches!(segments.next(), Some(l) if l == name || l == "*")
                && variant(segments.next())
        });
        return (!variant(segments.next())
            && !brought_as_variant
            && methods.owners.contains(name))
        .then(|| name.to_string());
    }
    // (type, the type a guard taken from it holds)
    let (mut cur, mut guard_of): (String, Option<String>) = if let Some(path) =
        base.strip_prefix(cgg_core::RUST_FN_BASE)
    {
        if enclosing.is_some_and(|enc| bindings.shadowed_since(path, enc.start_byte, at))
        {
            return None;
        }
        let own = method().or(enclosing);
        let own = own.and_then(|m| crate::names::owner_from_qn(&m.qualified_name));
        let (ty, is_async) = rust_function_return(facts, methods, path, own)?;
        pending_async = is_async;
        (ty, None)
    } else if base == "self" {
        let m = method()?;
        (
            crate::names::owner_from_qn(&m.qualified_name)?.to_string(),
            None,
        )
    } else if base.starts_with("self.") {
        let m = method()?;
        let field = |name: &str| {
            facts
                .local_types
                .iter()
                .find(|o| o.var_name == name && o.scope_byte == m.start_byte)
                .map(|o| o.type_name.clone())
        };
        let ty = field(base)?;
        (ty, field(&format!("{base}{GUARD_SUFFIX}")))
    } else {
        // A parameter of the enclosing function not re-bound since, else
        // the latest typed `let` of the name in scope.
        let param = enclosing.and_then(|enc| {
            if bindings.shadowed_since(base, enc.start_byte, at) {
                return None;
            }
            let decl = rust_param_decl_type(&enc.signature_hint, base)?;
            let generics = rust_def_generic_bounds(enc);
            let peeled = peel_rust_pointers(decl);
            let ty = match rust_generic_substitute(peeled, &generics) {
                Ok(Some(b)) => b,
                Ok(None) => peeled.to_string(),
                Err(()) => return Some(None),
            };
            Some(Some(ty))
        });
        match param {
            Some(Some(ty)) => (ty, None),
            Some(None) => return None,
            None => {
                enclosing?;
                let prior = facts.local_types[..idx].iter().rev().find(|o| {
                    o.var_name == base
                        && o.scope_byte < at
                        && enclosing_def(facts, spans, o.scope_byte)
                            .is_some_and(|d| d.start_byte <= at && at < d.end_byte)
                })?;
                if prior.type_name.is_empty()
                    || prior.type_name.starts_with(cgg_core::ARG_VAR_PREFIX)
                    || bindings.shadowed_since(base, prior.scope_byte, at)
                {
                    return None;
                }
                let guard = facts.local_types[..idx]
                    .iter()
                    .rev()
                    .find(|o| {
                        o.var_name == format!("{base}{GUARD_SUFFIX}")
                            && o.scope_byte == prior.scope_byte
                    })
                    .map(|o| o.type_name.clone());
                (prior.type_name.clone(), guard)
            }
        }
    };
    let caller_file = facts.file;
    let mut absorb = false;
    for step in steps {
        match *step {
            "?" | "!" | ".await" if absorb => {
                absorb = false;
            }
            ".await" => {
                if !pending_async {
                    return None;
                }
                pending_async = false;
            }
            "?" | "!" => {
                if pending_async {
                    return None;
                }
                cur = rust_unwrapped(peel_rust_pointers(&cur))?;
            }
            // An element of the tuple yielded (`let (a, b) = x.split();`).
            m if m.starts_with('#') => {
                if pending_async {
                    return None;
                }
                let at: usize = m[1..].parse().ok()?;
                let tuple = cur.trim().strip_prefix('(')?.strip_suffix(')')?;
                cur = split_top_level(tuple, |c| c == ',', true)
                    .get(at)?
                    .trim()
                    .to_string();
            }
            m => {
                if pending_async {
                    return None;
                }
                absorb = false;
                let peeled = peel_rust_pointers(&cur).to_string();
                let key = rust_owner_key(&peeled);
                if GUARD_METHODS.contains(&m) {
                    if let Some(g) = guard_of.take() {
                        cur = g;
                        absorb = true;
                        continue;
                    }
                    if LOCK_WRAPPERS.contains(&key)
                        && let Some(open) = peeled.find('<')
                        && peeled.ends_with('>')
                    {
                        cur = peeled[open + 1..peeled.len() - 1].trim().to_string();
                        absorb = true;
                        continue;
                    }
                    // A type read through its lock already (a field or
                    // pattern of `Arc<Mutex<T>>` is recorded as `T`), with
                    // no lock method of its own: the guard derefs to it.
                    if !methods
                        .by_owner_method
                        .contains_key(&(key.to_string(), m.to_string()))
                    {
                        absorb = true;
                        continue;
                    }
                }
                guard_of = None;
                // A path whose head is no part of the tree's own module
                // tree names an outside type, whatever methods a same-named
                // type of the tree has.
                if peeled.contains("::")
                    && !peeled.split("::").next().is_some_and(|h| {
                        matches!(h, "crate" | "self" | "super" | "Self")
                            || methods.crates.contains(h)
                    })
                {
                    return None;
                }
                let Some(decls) = methods
                    .by_owner_method
                    .get(&(key.to_string(), m.to_string()))
                else {
                    if CLONING_METHODS.contains(&m) {
                        continue;
                    }
                    return None;
                };
                let (ty, is_async) = rust_agreed_return(decls, caller_file, &peeled)?;
                cur = ty;
                pending_async = is_async;
            }
        }
    }
    if pending_async {
        return None;
    }
    let ty = peel_rust_pointers(&cur);
    let key = rust_owner_key(ty);
    let generic = enclosing
        .is_some_and(|enc| rust_def_generic_bounds(enc).iter().any(|(p, _)| p == key));
    let ok = key.starts_with(char::is_uppercase)
        && key != "Self"
        && !generic
        && !is_primitive(key)
        && !cgg_core::rust_types::is_return_wrapper(key)
        && !LOCK_WRAPPERS.contains(&key)
        && !ty.starts_with("impl ")
        && !ty.starts_with('(')
        && !ty.starts_with('[');
    if !ok && cgg_core::rust_types::is_return_wrapper(key) && !generic {
        // An `Option<T>` / `Result<T, E>` the chain leaves wrapped: no
        // receiver type, but what a later `if let Some(x)` / `Ok(x)` over
        // the local unwraps (`settle_unwrapped_bindings`).
        return Some(format!(
            "{}{RUST_WRAPPED_MARK}:{}",
            cgg_core::ARG_VAR_PREFIX,
            ty.trim()
        ));
    }
    let ty = ty.trim_start_matches("dyn ").trim();
    // `Main<crate::tests::Flash, Map>` is no path, as its arguments' `::`
    // would have a receiver read.
    let head = ty.split('<').next().unwrap_or(ty);
    let ty = if !head.contains("::")
        && ty.contains("::")
        && cgg_core::rust_types::deref_wrapper_split(ty).is_none()
    {
        head
    } else {
        ty
    };
    ok.then(|| ty.to_string())
}

/// The type [`rust_chain_type`] gives a chain ending in an `Option` /
/// `Result` it does not unwrap, for [`settle_unwrapped_bindings`] only.
const RUST_WRAPPED_MARK: &str = "Wrapped";

/// `Option<&T>` (for `Some`) / `Result<T, E>` (for `Ok`), either (for
/// `Unwrap`, an `.unwrap()`/`.expect(..)`), references first stripped:
/// the `T`. `None` for any other shape.
fn unwrap_option_like(ty: &str, wrapper: &str) -> Option<String> {
    let ty = ty.trim().trim_start_matches('&').trim_start();
    let ty = ty.strip_prefix("mut ").unwrap_or(ty).trim_start();
    let wants: &[&str] = match wrapper {
        "Some" => &["Option"],
        "Ok" => &["Result"],
        "Unwrap" => &["Option", "Result"],
        _ => return None,
    };
    let open = ty.find('<')?;
    let head = ty[..open].trim();
    let head = head.rsplit("::").next().unwrap_or(head);
    if !wants.contains(&head) || !ty.ends_with('>') {
        return None;
    }
    let args = &ty[open + 1..ty.len() - 1];
    let first = split_top_level(args, |c| c == ',', true)
        .into_iter()
        .next()?
        .trim()
        .to_string();
    (!first.is_empty()).then_some(first)
}

/// A Rust parameter's type exactly as declared (`String`, `&str`,
/// `&'a [u8]`), unlike [`parse_colon_param_rust`], which keeps only types
/// worth a method lookup.
fn rust_param_decl_type<'a>(sig: &'a str, name: &str) -> Option<&'a str> {
    let list = param_list(sig)?;
    param_pieces(list, true).into_iter().find_map(|p| {
        let (n, ty) = p.split_once(':')?;
        let n = n.trim().trim_start_matches("mut ").trim();
        (n == name).then(|| ty.trim()).filter(|t| !t.is_empty())
    })
}

/// A Rust type compared as [`cgg_core::RefRecord::arg_type`]: no
/// whitespace, no lifetimes, `&mut` read as `&`.
fn compact_rust_type(ty: &str) -> String {
    let mut out = String::with_capacity(ty.len());
    let mut chars = ty.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            while chars
                .peek()
                .is_some_and(|n| n.is_alphanumeric() || *n == '_')
            {
                chars.next();
            }
            continue;
        }
        if !c.is_whitespace() {
            out.push(c);
        }
    }
    out.replace("&mut", "&")
}

/// `self.cache.unwrap()`, `self.cache.as_ref().unwrap()`,
/// `self.cache.as_mut().expect("…")` -> the `self.<field>` whose `Option`
/// payload the value is. `None` for anything else.
fn rust_option_payload_base(rh: &str) -> Option<&str> {
    let mut rh = if let Some(stripped) = rh.strip_suffix(".unwrap()") {
        stripped
    } else if let Some(idx) = rh.rfind(".expect(")
        && rh.ends_with(')')
    {
        &rh[..idx]
    } else {
        return None;
    };
    for adapter in [
        ".as_ref()",
        ".as_mut()",
        ".as_deref()",
        ".as_deref_mut()",
        ".take()",
        ".clone()",
    ] {
        if let Some(stripped) = rh.strip_suffix(adapter) {
            rh = stripped;
            break;
        }
    }
    let field = rh.strip_prefix("self.")?;
    (!field.is_empty() && field.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then_some(rh)
}

/// `x.lock()`, `self.inner.write().unwrap()`, `cell.borrow_mut()` -> the
/// receiver the guard was taken from (`x`, `self.inner`, `cell`). `None`
/// for anything else. The plugin peels `.await`/`?` off a receiver before
/// it gets here.
fn rust_guard_base(rh: &str) -> Option<&str> {
    let mut rh = rh;
    if let Some(stripped) = rh.strip_suffix(".unwrap()") {
        rh = stripped;
    } else if let Some(idx) = rh.rfind(".expect(")
        && rh.ends_with(')')
    {
        rh = &rh[..idx];
    }
    const GUARDS: &[&str] = &[
        ".lock()",
        ".read()",
        ".write()",
        ".borrow()",
        ".borrow_mut()",
        ".try_lock()",
        ".try_read()",
        ".try_write()",
        ".blocking_lock()",
    ];
    let base = GUARDS.iter().find_map(|g| rh.strip_suffix(g))?;
    let plain = base
        .strip_prefix("self.")
        .unwrap_or(base)
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_');
    (plain && !base.is_empty()).then_some(base)
}

/// `name: Type` (Python, TypeScript, Kotlin, Swift, Scala, Rust …) as
/// `(name, type)`. The type is the one a method call on the parameter
/// reaches ([`cgg_core::declared_type`]): `x: Optional[Foo]`, `x: Foo |
/// None`, `x: "Foo"`, `x: Foo?` are all a `Foo`. A default value is not
/// part of the type (`x: Foo = None` used to type `x` as `Foo = None`), and
/// a TypeScript optional parameter's `?` is not part of its name. A union
/// of several real types (`x: Foo | Bar`) leaves the parameter untyped:
/// choosing one member would be a guess, and the reading it gets instead
/// is the one an unannotated parameter gets.
fn parse_colon_param<'a>(lang: &str, param: &'a str) -> Option<(&'a str, &'a str)> {
    // "x: Service" or "x: &Service" or "x: *Service". The separator is a
    // lone `:` — never half of a `::` path separator, which a C++ or C#
    // type-first parameter (`ns::Foo x`, `global::A.B y`) contains and
    // which made `ns` the parameter's name.
    let bytes = param.as_bytes();
    let at = (0..bytes.len()).find(|&i| {
        bytes[i] == b':'
            && (i == 0 || bytes[i - 1] != b':')
            && bytes.get(i + 1) != Some(&b':')
    })?;
    let (name, rest) = (&param[..at], &param[at + 1..]);
    // `x :: xs : List α` (a Lean cons pattern) binds no single name.
    if name.contains("::") {
        return None;
    }
    let name = name
        .trim()
        .trim_start_matches("mut ")
        .trim()
        .rsplit(' ')
        .next()
        .unwrap_or(name.trim())
        .trim_end_matches('?');
    let ty = cgg_core::declared_type(lang, strip_default_value(rest))?;
    let ty = ty
        .trim()
        .trim_start_matches('&')
        .trim_start_matches("mut ")
        .trim_start_matches('*')
        .trim();
    // Take just the type identifier (before any <, [, etc.)
    let ty = cgg_core::js_array_type(lang, ty)
        .or_else(|| swift_literal_type(ty).filter(|_| lang == "swift"))
        .unwrap_or_else(|| ty.split(['<', '[', ',', ')']).next().unwrap_or(ty).trim());
    if name.is_empty() || ty.is_empty() {
        return None;
    }
    // Skip primitive types; Kotlin, Scala and Swift declare extensions on them.
    if is_primitive(ty) && !matches!(lang, "kotlin" | "scala" | "swift") {
        return None;
    }
    Some((name, ty))
}

/// The type a Swift `[Int]` or `[String: Int]` is short for.
pub(crate) fn swift_literal_type(ty: &str) -> Option<&'static str> {
    let of = ty.strip_prefix('[')?;
    let mut depth = 0i32;
    for (i, c) in of.char_indices() {
        match c {
            '[' | '(' | '<' => depth += 1,
            ']' if depth == 0 => {
                // `[Int].Element`
                return of[i + 1..]
                    .trim_start_matches(['?', '!'])
                    .trim()
                    .is_empty()
                    .then_some("Array");
            }
            ']' | ')' => depth -= 1,
            '>' if !of[..i].ends_with('-') => depth -= 1,
            ':' if depth == 0 => return Some("Dictionary"),
            _ => {}
        }
    }
    None
}

/// `s` up to a top-level `=` that starts a default value — not one of
/// `=>`, `==`, `<=`, `>=`, `!=`, and never one inside brackets or a
/// string. Without a default, all of `s`.
fn strip_default_value(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = skip_quoted(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b'>' if i > 0 && matches!(bytes[i - 1], b'-' | b'=') => {}
            b')' | b']' | b'}' | b'>' => depth = (depth - 1).max(0),
            b'=' if depth == 0
                && bytes.get(i + 1).is_none_or(|&n| n != b'>' && n != b'=')
                && (i == 0 || !matches!(bytes[i - 1], b'<' | b'>' | b'!' | b'=')) =>
            {
                return &s[..i];
            }
            _ => {}
        }
        i += 1;
    }
    s
}

/// The parameters of a parameter list: its top-level comma-separated
/// pieces, with a piece that is wholly one `{…}` or `[…]` group — Dart's
/// named (`{Type a, Type b}`) and optional positional (`[Type a]`)
/// parameters — opened up into the parameters it holds.
fn param_pieces(params: &str, rust: bool) -> Vec<&str> {
    let mut out = Vec::new();
    for piece in split_top_level(params, |c| c == ',', rust) {
        let t = piece.trim();
        let wrapped = matches!(
            (t.as_bytes().first(), t.as_bytes().last()),
            (Some(b'{'), Some(b'}')) | (Some(b'['), Some(b']'))
        ) && matching_group(t.as_bytes()) == Some(t.len() - 1);
        if wrapped {
            out.extend(split_top_level(&t[1..t.len() - 1], |c| c == ',', rust));
        } else {
            out.push(piece);
        }
    }
    out
}

/// Index of the bracket closing the `{`/`[` that opens `bytes`.
fn matching_group(bytes: &[u8]) -> Option<usize> {
    let mut depth = 0u32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = skip_quoted(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whitespace-separated words of a parameter, a bracketed type argument
/// list staying one word: `Map<String, Handler> h` is `Map<String,
/// Handler>` and `h`.
fn param_words(param: &str) -> Vec<&str> {
    split_top_level(param, char::is_whitespace, false)
        .into_iter()
        .filter(|w| !w.is_empty())
        .collect()
}

/// Words in front of a type-first parameter's type that are not the
/// type: modifiers (Java/Dart `final`, Dart `required`/`covariant`, C#
/// `ref`/`in`/`params`/`this`, PHP promoted-property visibility).
const TYPE_FIRST_MODIFIERS: &[&str] = &[
    "final",
    "const",
    "var",
    "val",
    "required",
    "covariant",
    "late",
    "readonly",
    "public",
    "private",
    "protected",
    "ref",
    "in",
    "params",
    "this",
    "scoped",
];

/// The pre-0.9 parser for every language except C++, reading words
/// bracket-aware (see [`param_words`]). The declared type is everything
/// between the modifiers and the name, read through
/// [`cgg_core::declared_type`]: `Foo? x`, `?Foo $x`, `Foo|null $x` and
/// `Nullable<Foo> x` are all a `Foo`. Annotations and attributes in front
/// of the type (`@Nullable Foo x`, `[FromBody] Foo x`) are skipped, and a
/// default value is not part of the parameter (`Foo x = null` named the
/// parameter `null`).
fn parse_type_first_param<'a>(lang: &str, param: &'a str) -> Option<(&'a str, &'a str)> {
    // "Service x" or "final Service x" or "Service<T> x"
    let param = strip_default_value(param).trim();
    let parts = param_words(param);
    let mut start = 0;
    while start < parts.len()
        && (TYPE_FIRST_MODIFIERS.contains(&parts[start])
            || parts[start].starts_with('@')
            || parts[start].starts_with('['))
    {
        start += 1;
    }
    if parts.len() < start + 2 {
        return None;
    }
    let name = parts[parts.len() - 1];
    // The type's words, as one slice of `param`: `Foo | null $x` is one
    // union, not a `Foo` followed by noise.
    let first = parts[start];
    let last = parts[parts.len() - 2];
    let ty_start = first.as_ptr() as usize - param.as_ptr() as usize;
    let ty_end = last.as_ptr() as usize - param.as_ptr() as usize + last.len();
    let ty = cgg_core::declared_type(lang, &param[ty_start..ty_end])?;
    // Words after the type that are not the name (Solidity `Foo memory
    // x`) keep the reading they always had: the first word.
    let ty = param_words(ty).first().copied().unwrap_or(ty);
    // `Map<String, Handler>` is a `Map`: the declared type is the generic
    // itself, never one of its arguments, and it is named without them —
    // as `parse_colon_param` names `m: Map<K, V>`, and as the Java and
    // Kotlin plugins name a generic local.
    let ty = ty.split('<').next().unwrap_or("").trim();
    if ty.is_empty() || name.is_empty() {
        return None;
    }
    // A fully qualified type (`com.x.Foo f`) is named by its last segment.
    let named = if matches!(lang, "java" | "apex" | "csharp" | "groovy") {
        ty.rsplit('.').next().unwrap_or(ty)
    } else {
        ty
    };
    // `_Store store`: a private Dart class.
    let private = lang == "dart" && cgg_lang::receiver::dart_type_name(named);
    if !named.starts_with(char::is_uppercase) && !private {
        return None;
    }
    // A Groovy `String` has the methods of its own type and those the tree
    // extends it with, never another class's of the name.
    if is_primitive(ty) && !(lang == "groovy" && ty == "String") {
        return None;
    }
    Some((name, ty))
}

/// `(name, declared type, pointee)` of a C++ parameter. The declared type
/// is the class itself (`QMap<Key, H> m` → `QMap`); the pointee is what
/// `m->f()` reaches — a class template's first argument (`sk_sp<Kernel>`,
/// `std::unique_ptr<Kernel>` → `Kernel`), or nothing for a raw pointer,
/// through which `->` reaches the declared type.
fn parse_type_first_param_cpp(param: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    // "Service x", "final Service x", "Service<T> x",
    // "const StreamOutput *stream", "Module* module".
    let param = strip_default_suffix(param);
    let parts = param_words(param);
    let mut start = 0;
    while start < parts.len() && is_param_modifier(parts[start]) {
        start += 1;
    }
    if parts.len() - start < 2 {
        return None;
    }
    let name = param_name_token(parts.last()?)?;
    let ty_tok = parts[start];
    let ty = nominal_type_token(ty_tok).filter(|t| !is_primitive(t));
    let raw_pointer =
        ty_tok.ends_with('*') || parts[start + 1..].iter().any(|w| w.contains('*'));
    let pointee = if raw_pointer {
        None
    } else {
        template_pointee(ty_tok.trim_end_matches(['*', '&']))
            .and_then(nominal_type_token)
            .filter(|t| !is_primitive(t))
    };
    if ty.is_none() && pointee.is_none() {
        return None;
    }
    Some((name, ty, pointee))
}

fn strip_default_suffix(param: &str) -> &str {
    let mut depth = 0i32;
    for (i, ch) in param.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            '=' if depth == 0 => return param[..i].trim(),
            _ => {}
        }
    }
    param
}

fn is_param_modifier(tok: &str) -> bool {
    matches!(
        tok,
        "final"
            | "const"
            | "volatile"
            | "var"
            | "val"
            | "unsigned"
            | "signed"
            | "static"
            | "extern"
            | "mutable"
            | "register"
            | "typename"
            | "inline"
            | "virtual"
            | "explicit"
    )
}

/// `Widget*` → `Widget`, `QMap<Key, Handler>` → `QMap`,
/// `std::unique_ptr<Kernel>` → `unique_ptr` (dropped: not a nominal type).
/// A class template is its own type, never one of its arguments; what
/// `->` reaches through it is recorded separately (see
/// [`parse_type_first_param_cpp`]).
fn nominal_type_token(tok: &str) -> Option<&str> {
    let mut tok = tok.trim_matches(|c: char| c == '*' || c == '&').trim();
    // A pointee arrives with its qualifiers (`shared_ptr<const Robot>`),
    // which the word-level modifier skip never saw.
    while let Some(rest) = tok
        .strip_prefix("const ")
        .or_else(|| tok.strip_prefix("volatile "))
    {
        tok = rest.trim_start();
    }
    // `std::map<std::string, H>`'s last scope segment is `map<…>`, not the
    // `string, H>` a plain `rsplit("::")` lands on.
    let tok = last_scope_segment(tok);
    let tok = tok.split('<').next().unwrap_or(tok).trim();
    let tok = tok.trim_matches(|c: char| c == '*' || c == '&');
    if tok.is_empty() || !tok.starts_with(char::is_uppercase) {
        return None;
    }
    Some(tok)
}

fn param_name_token(tok: &str) -> Option<&str> {
    let tok = tok.trim_matches(|c: char| c == '*' || c == '&');
    if tok.is_empty() {
        return None;
    }
    if !tok.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(tok)
}

/// Type of `base->field->...` / `base.field...`.
///
/// `this` is the enclosing method's class. Anything else is a parameter, a
/// local, a field of that class, or an object-like macro already resolved to
/// a type. Each
/// later piece must be a field of the type so far.
#[allow(clippy::too_many_arguments)]
fn member_chain_type<'f>(
    rh: &str,
    arrow: bool,
    facts: &'f FileFacts,
    spans: &SpanIndex,
    site_byte: u32,
    type_map: &HashMap<(u32, &str), &str>,
    fields: &HashMap<String, HashMap<String, String>>,
    macros: &HashMap<String, String>,
    bound: &dyn Fn(&str, bool) -> CppBound<'f>,
    is_local: &dyn Fn(&str) -> bool,
) -> Option<String> {
    // Each piece with the operator that follows it: `a->b.c` is `a` `->`,
    // `b` `.`, then `c` followed by the call's own operator. A piece
    // followed by `->` is dereferenced: declared as a class template, it
    // reaches its `#deref` type (see `DEREF_SUFFIX`).
    let mut pieces: Vec<(&str, bool)> = Vec::new();
    let mut rest = rh;
    loop {
        let arrow_at = rest.find("->");
        let dot_at = rest.find('.');
        let (at, len, deref) = match (arrow_at, dot_at) {
            (Some(a), Some(d)) if a < d => (a, 2, true),
            (Some(a), None) => (a, 2, true),
            (_, Some(d)) => (d, 1, false),
            (None, None) => break,
        };
        pieces.push((rest[..at].trim(), deref));
        rest = &rest[at + len..];
    }
    pieces.push((rest.trim(), arrow));
    if pieces.len() < 2 {
        return None;
    }
    let (base, base_deref) = pieces[0];
    let enclosing = enclosing_def(facts, spans, site_byte);
    let deref_name = |n: &str| format!("{n}{DEREF_SUFFIX}");
    let mut ty = if base == "this" {
        enclosing.and_then(|d| {
            crate::names::owner_from_qn(&d.qualified_name).map(str::to_string)
        })?
    } else if let CppBound::Typed(local_ty) | CppBound::Guess(local_ty) =
        bound(base, base_deref)
    {
        local_ty.to_string()
    } else if matches!(bound(base, base_deref), CppBound::Untyped) {
        return None;
    } else if let Some(enc) = enclosing
        && let Some(&param_ty) = base_deref
            .then(|| deref_name(base))
            .and_then(|k| type_map.get(&(enc.start_byte, k.as_str())).copied())
            .as_ref()
            .or_else(|| type_map.get(&(enc.start_byte, base)))
    {
        param_ty.to_string()
    } else if let Some(local_ty) = base_deref
        .then(|| deref_name(base))
        .and_then(|k| lookup_local_type(facts, spans, site_byte, &k))
        .or_else(|| lookup_local_type(facts, spans, site_byte, base))
    {
        local_ty.to_string()
    } else if let Some(of) = enclosing
        .and_then(|d| crate::names::owner_from_qn(&d.qualified_name))
        .and_then(|o| fields.get(o.rsplit("::").next().unwrap_or(o)))
        && let Some(field_ty) = base_deref
            .then(|| of.get(&deref_name(base)))
            .flatten()
            .or_else(|| of.get(base))
        && !is_local(base)
    {
        // `d.b.c()` for `this->d.b.c()`.
        field_ty.clone()
    } else {
        macros.get(base)?.clone()
    };
    for &(field, deref) in &pieces[1..] {
        if !is_plain_ident(field) {
            return None;
        }
        let of_ty = fields.get(&ty)?;
        ty = deref
            .then(|| of_ty.get(&deref_name(field)))
            .flatten()
            .or_else(|| of_ty.get(field))?
            .clone();
    }
    Some(ty)
}

pub(crate) fn is_plain_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn find_constructor_assignments(facts: &FileFacts) -> HashMap<String, String> {
    // Look for refs that are constructor calls and try to find the
    // variable they're assigned to. We use a heuristic: if a RefRecord
    // has no receiver_hint and its name starts with uppercase (looks
    // like a type), it's likely a constructor call. We then look for
    // other refs in the same function that use that type name as a
    // receiver.
    //
    // Actually, we can do better: scan the definitions for constructor
    // variants and map their simple_name to qualified_name prefix.
    // Then for any ref whose name matches a type, we know that variable
    // assignments of that type exist.
    //
    // Simplest approach: collect all type names from definitions (class
    // names = any def whose qualified_name has the type as a segment).
    let mut type_names: std::collections::HashSet<&str> =
        std::collections::HashSet::new();
    for d in &facts.definitions {
        // Each segment of the qualified name that starts with uppercase
        // is likely a type name.
        for seg in d.qualified_name.split([':', '.']) {
            if seg.starts_with(char::is_uppercase) && !seg.is_empty() {
                type_names.insert(seg);
            }
        }
    }

    // Now scan refs: if a ref has name matching a type_name and no
    // receiver (bare call like `Foo()` or `new Foo()`), it's a
    // constructor. We can't easily find the variable name from the
    // AST at this point (we only have RefRecords), so we rely on
    // the parameter-type approach for most cases.
    //
    // For the common pattern where the variable name matches the type
    // (lowercased), we can infer: `service.run()` -> type `Service`.
    let mut map = HashMap::new();
    // Sorted. `type_names` is a HashSet and the inserts below are
    // last-write-wins, so two type names whose lowercase forms collide
    // (`HttpClient`/`HTTPClient`, `Repo`/`REPO`) fought for the same key
    // and the winner depended on hash order.
    let mut type_names_sorted: Vec<&&str> = type_names.iter().collect();
    type_names_sorted.sort_unstable();
    for ty in type_names_sorted {
        // `ty[..1]` panics whenever the first character is multi-byte,
        // and identifiers may legally be non-ASCII in Python, Java, C#
        // and Rust. Split on the first *character* instead of the first
        // byte.
        let mut chars = ty.chars();
        let lower = match chars.next() {
            Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
            None => continue,
        };
        map.insert(lower, ty.to_string());
        // Also try full lowercase
        map.insert(ty.to_lowercase(), ty.to_string());
    }
    map
}

/// A Go local type the plugin recorded for a value made through a
/// package: the call (`jobs.NewRunner()`) or the qualified type
/// (`jobs.Runner`). The older readings never carry a qualifier.
fn go_package_made(ty: &str) -> bool {
    ty.ends_with(')') || ty.contains('.')
}

/// The simple names of the Go functions of the run that declare a result
/// type (WS27; see [`ReturnTypeIndex::with_go_results`]).
pub fn go_result_functions(all_facts: &[FileFacts]) -> std::collections::HashSet<String> {
    all_facts
        .iter()
        .filter(|f| f.language == "go")
        .flat_map(|f| f.definitions.iter())
        .filter(|d| crate::modules::go_result_type(&d.signature_hint).is_some())
        .map(|d| d.simple_name.clone())
        .collect()
}

/// The type name a Kotlin function's signature writes after its parameter
/// list, `?` dropped; `None` for its own type parameter or anything but a
/// plain, possibly dotted, name.
pub(crate) fn kotlin_written_return(sig: &str) -> Option<&str> {
    let ret = kotlin_return_text(sig)?;
    let ret = ret.split('<').next()?.trim();
    let plain = !ret.is_empty()
        && ret
            .split('.')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'));
    (plain && !kotlin_type_params(sig).contains(&ret)).then_some(ret)
}

/// The return type a Kotlin function's signature writes, `?` dropped.
pub(crate) fn kotlin_return_text(sig: &str) -> Option<&str> {
    let (_, end) = param_list_span(sig)?;
    let rest = sig[end + 1..].trim_start().strip_prefix(':')?;
    Some(return_type_text(rest).trim().trim_end_matches('?').trim())
}

/// A Kotlin signature's parameters, each its name and its type as written,
/// a default value dropped.
pub(crate) fn kotlin_params(sig: &str) -> Option<Vec<(&str, &str)>> {
    let list = param_list(sig)?;
    split_top_level(list, |c| c == ',', false)
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            // The name is the last word before the first `:` outside an
            // annotation's arguments.
            let (head, ty) = p.split_once(':')?;
            let name = head.split_whitespace().last()?;
            let ty = split_top_level(ty, |c| c == '=', false)
                .first()
                .map_or(ty, |t| *t);
            Some((name, ty.trim()))
        })
        .collect()
}

/// Kotlin (WS35): for each of `facts.definitions`, whether it is a
/// top-level function — named directly under the file's package (or with
/// no package), not an extension (`fun Foo.f()`), and not nested in
/// another definition's span (a local function, a member of an `object`).
fn kotlin_top_level_defs(facts: &FileFacts) -> Vec<bool> {
    let defs = &facts.definitions;
    let mut order: Vec<usize> = (0..defs.len()).collect();
    order.sort_by_key(|&i| (defs[i].start_byte, std::cmp::Reverse(defs[i].end_byte), i));
    let mut nested = vec![false; defs.len()];
    let mut reach = 0u32;
    for &i in &order {
        nested[i] = defs[i].start_byte < reach;
        reach = reach.max(defs[i].end_byte);
    }
    defs.iter()
        .enumerate()
        .map(|(i, d)| {
            let package_level =
                match d.qualified_name.strip_suffix(d.simple_name.as_str()) {
                    Some("") => true,
                    Some(q) => q
                        .strip_suffix('.')
                        .is_some_and(|p| facts.packages.iter().any(|k| k == p)),
                    None => false,
                };
            d.variant != cgg_core::DefVariant::Constructor
                && !nested[i]
                && package_level
                && !kotlin_extension(&d.signature_hint)
        })
        .collect()
}

/// Kotlin (WS35): how many definitions of each name in the run are
/// functions other than top-level ones ([`kotlin_top_level_defs`]):
/// members, extensions, local functions. A bare call of such a name may
/// be one of them, so its result is typed only from the calling class's
/// own member, and only when that member is the one definition of the name
/// that is not top-level.
pub fn kotlin_scoped_counts(all_facts: &[FileFacts]) -> HashMap<String, usize> {
    let mut out: HashMap<String, usize> = HashMap::new();
    for facts in all_facts.iter().filter(|f| f.language == "kotlin") {
        let top = kotlin_top_level_defs(facts);
        for (i, d) in facts.definitions.iter().enumerate() {
            if !top[i] && d.variant != cgg_core::DefVariant::Constructor {
                *out.entry(d.simple_name.clone()).or_default() += 1;
            }
        }
    }
    out
}

/// Whether a Kotlin function signature declares an extension: the name in
/// front of the parameter list is written through a receiver type
/// (`fun Foo.f()`, `fun <T> List<T>.f()`).
fn kotlin_extension(sig: &str) -> bool {
    let Some((open, _)) = param_list_span(sig) else {
        return false;
    };
    sig[..open]
        .split_whitespace()
        .last()
        .is_some_and(|t| t.contains('.'))
}

/// The type parameters a Kotlin declaration names in the first `<…>` in
/// front of its parameter list or body (`fun <T, Item : Base> f(…)`,
/// `class Box<out Item>(…)`): their names, variance and bounds dropped.
pub(crate) fn kotlin_type_params(sig: &str) -> Vec<&str> {
    let stop = sig.find(['(', ':', '{', '=']).unwrap_or(sig.len());
    let Some(open) = sig[..stop].find('<') else {
        return Vec::new();
    };
    let bytes = sig.as_bytes();
    let mut depth = 0i32;
    let mut close = None;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return Vec::new();
    };
    split_top_level(&sig[open + 1..close], |c| c == ',', false)
        .into_iter()
        .filter_map(|p| {
            p.split([':', ' '])
                .map(str::trim)
                .find(|w| !w.is_empty() && !matches!(*w, "in" | "out" | "reified"))
        })
        .collect()
}

/// A Go local recorded as a bare call's result (`x := f()`, type `f()`)
/// is kept only when some Go function `f` declares a result type, and
/// `f` is not itself a parameter or local in scope there (a function
/// value, not the package function the type would name) (WS27). The
/// receiver keeps its other readings otherwise (the receiver-name guess).
fn drop_go_calls_through_locals(
    facts: &mut FileFacts,
    has_result: &dyn Fn(&str) -> bool,
) {
    let bare_callee = |ty: &str| {
        ty.strip_suffix("()")
            .filter(|f| {
                !f.is_empty() && f.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
            .map(str::to_string)
    };
    if !facts
        .local_types
        .iter()
        .any(|lt| bare_callee(&lt.type_name).is_some())
    {
        return;
    }
    let locals = crate::scope::FileLocals::build(facts);
    // `x := newHandler()` where this file declares `newHandler` with a
    // result type whose methods this file also declares: the local has
    // that type here, read as the plain type so the same-file link binds
    // it (a registrar argument, `r.Post("/", x.Create())`, is linked
    // there and nowhere else).
    let own_result = |f: &str| -> Option<String> {
        let def = facts.definitions.iter().find(|d| {
            d.simple_name == f
                && d.variant == cgg_core::DefVariant::FreeFunction
                && d.qualified_name.matches('.').count() <= 1
        })?;
        let ty = crate::modules::go_result_type(&def.signature_hint)?;
        let owner = format!(".{ty}.");
        (!ty.contains('.')
            && facts
                .definitions
                .iter()
                .any(|d| d.qualified_name.contains(&owner)))
        .then_some(ty)
    };
    for lt in facts.local_types.iter_mut() {
        if let Some(f) = bare_callee(&lt.type_name)
            && !locals.binds(&f, lt.scope_byte)
            && let Some(ty) = own_result(&f)
        {
            lt.type_name = ty;
        }
    }
    // `n := NewServer()` reads `NewServer`'s declared result; with none
    // declared, the constructor's name still says what it makes
    // (`NewServer` → `Server`), as it did before the result was read.
    for lt in facts.local_types.iter_mut() {
        if let Some(f) = bare_callee(&lt.type_name)
            && !has_result(&f)
            && !locals.binds(&f, lt.scope_byte)
            && let Some(rest) = f.strip_prefix("New").or_else(|| f.strip_prefix("new"))
            && rest.starts_with(char::is_uppercase)
        {
            lt.type_name = rest.to_string();
        }
    }
    facts.local_types.retain(|lt| {
        bare_callee(&lt.type_name)
            .is_none_or(|f| has_result(&f) && !locals.binds(&f, lt.scope_byte))
    });
}

/// The function a TypeScript local's call marker names (`f()` for `const
/// x = f()` or `ReturnType<typeof f>`, `await f()` under `await` or
/// `Awaited<…>`), and whether the result is awaited.
fn ts_call_marker(ty: &str) -> Option<(&str, bool)> {
    let ty = ty
        .strip_suffix(cgg_core::facts::TS_DECLARED_CALL_MARKER)
        .unwrap_or(ty);
    let (rest, awaited) = match ty.strip_prefix("await ") {
        Some(r) => (r, true),
        None => (ty, false),
    };
    let f = rest.strip_suffix("()")?;
    (!f.is_empty()
        && f.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
    .then_some((f, awaited))
}

/// TypeScript: a local (or `this.` field) the plugin recorded as a bare
/// call's result ([`ts_call_marker`]) takes the class the function's
/// return annotation names: the calling file's own functions of the name
/// when it declares any, else, when the name is not imported from outside
/// the tree, every TypeScript function of the name, which must agree.
/// `Promise<T>` is `T` for an awaited result and nothing otherwise; a
/// computed or non-class return types nothing. A local whose function is a
/// value in scope (a parameter, a local) or whose return is unread is
/// dropped, and keeps the untyped reading it had before.
fn settle_ts_call_locals(facts: &mut FileFacts, ts: &TsClassIndex) {
    if !facts
        .local_types
        .iter()
        .any(|lt| ts_call_marker(&lt.type_name).is_some())
    {
        return;
    }
    let locals = crate::scope::FileLocals::build(facts);
    let mut own: HashMap<&str, Option<&str>> = HashMap::new();
    for d in &facts.definitions {
        if d.variant == cgg_core::DefVariant::FreeFunction {
            let ret = Some(d.declared_return.as_str()).filter(|r| !r.is_empty());
            own.entry(d.simple_name.as_str())
                .and_modify(|e| {
                    if *e != ret {
                        *e = None;
                    }
                })
                .or_insert(ret);
        }
    }
    // Where the file imports `f` from, when it does.
    // Where the file imports `f` from and the name the module exports it
    // under (`None` for a default or namespace import, whose function's
    // own name the import does not say).
    let import_of = |f: &str| {
        facts.imports.iter().find_map(|imp| {
            if imp.kind != "from-import" {
                return (imp.kind == "import" && imp.alias == f)
                    .then_some((imp.path.as_str(), None));
            }
            imp.alias.split(',').find_map(|a| {
                let a = a.trim();
                let (orig, local) = a
                    .split_once(" as ")
                    .map_or((a, a), |(o, l)| (o.trim(), l.trim()));
                (local == f).then_some((imp.path.as_str(), Some(orig)))
            })
        })
    };
    // A specifier naming tree code: relative, a path alias, or a
    // workspace package.
    let in_tree = |path: &str| {
        path.starts_with('.')
            || path.starts_with('/')
            || path.starts_with("@/")
            || path.starts_with("~/")
            || path.starts_with('#')
            || ts.packages.iter().any(|p| {
                path == p
                    || path
                        .strip_prefix(p.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
    };
    let settled: Vec<Option<String>> = facts
        .local_types
        .iter()
        .map(|lt| {
            let (f, awaited) = ts_call_marker(&lt.type_name)?;
            if locals.binds(f, lt.scope_byte) {
                return Some(String::new());
            }
            let ret = match own.get(f) {
                Some(r) => *r,
                None => match import_of(f) {
                    Some((path, Some(orig))) if in_tree(path) => {
                        ts.returns.get(orig).and_then(|r| r.as_deref())
                    }
                    Some(_) => None,
                    None => ts.returns.get(f).and_then(|r| r.as_deref()),
                },
            };
            // Only a type the tree declares members on: an object-literal
            // `type` alias or an outside type names no class whose methods
            // the call could bind to, and keeps the untyped reading.
            let ty = ret
                .and_then(|r| ts_return_class(facts, r, awaited))
                .filter(|t| ts.members.contains_key(t.rsplit('.').next().unwrap_or(t)));
            // An annotation keeps its old, typeless reading.
            let declared = lt
                .type_name
                .ends_with(cgg_core::facts::TS_DECLARED_CALL_MARKER);
            Some(ty.unwrap_or_else(|| {
                if declared {
                    "ReturnType".to_string()
                } else {
                    String::new()
                }
            }))
        })
        .collect();
    let mut settled = settled.into_iter();
    facts
        .local_types
        .retain_mut(|lt| match settled.next().flatten() {
            None => true,
            Some(ty) if ty.is_empty() => false,
            Some(ty) => {
                lt.type_name = ty;
                true
            }
        });
}

/// The class a TypeScript return annotation names for the call's value:
/// `Promise<T>` (and `PromiseLike<T>`) is `T` when the call was awaited and
/// nothing otherwise; anything else is read as a declaration's type is
/// ([`js_module_class_type`]: one plain class, through `Readonly<…>`, never
/// a computed type).
fn ts_return_class(facts: &FileFacts, ret: &str, awaited: bool) -> Option<String> {
    let ret = ret.trim();
    let outer = ret.split('<').next().unwrap_or(ret).trim();
    let ret = if matches!(outer, "Promise" | "PromiseLike") {
        if !awaited {
            return None;
        }
        let inner = ret[outer.len()..]
            .trim()
            .strip_prefix('<')?
            .strip_suffix('>')?;
        inner.trim()
    } else {
        ret
    };
    js_module_class_type(facts, ret).map(str::to_string)
}

/// Rust `let` bindings by name, each with the span of the innermost
/// callable it was declared in, sorted by position. Built once per file.
#[derive(Default)]
struct RustLets<'a> {
    by_name: HashMap<&'a str, Vec<RustLet<'a>>>,
}

/// `(let position, enclosing callable span, type)`.
type RustLet<'a> = (u32, Option<(u32, u32)>, &'a str);

impl<'a> RustLets<'a> {
    fn build(facts: &'a FileFacts, spans: &SpanIndex) -> Self {
        let mut by_name: HashMap<&'a str, Vec<RustLet<'a>>> = HashMap::new();
        for lt in &facts.local_types {
            if lt.var_name.starts_with("self.") {
                continue;
            }
            let span = enclosing_def(facts, spans, lt.scope_byte)
                .map(|d| (d.start_byte, d.end_byte));
            by_name.entry(lt.var_name.as_str()).or_default().push((
                lt.scope_byte,
                span,
                lt.type_name.as_str(),
            ));
        }
        for v in by_name.values_mut() {
            // Stable: equal positions keep extraction order, and the last
            // of them wins below exactly as the file-wide map's did.
            v.sort_by_key(|(b, _, _)| *b);
        }
        RustLets { by_name }
    }

    /// The type of the latest `let name` before `site` that is in scope
    /// there: declared inside a callable that also contains `site` (the
    /// site's own, or one it is nested in — a closure sees its parent's
    /// locals). `None` when no such `let` exists.
    fn visible(
        &self,
        name: &str,
        site: u32,
        site_fn: Option<(u32, u32)>,
    ) -> Option<&'a str> {
        self.visible_at(name, site, site_fn).map(|(_, ty)| ty)
    }

    /// [`Self::visible`], with the position of the `let` it found.
    fn visible_at(
        &self,
        name: &str,
        site: u32,
        site_fn: Option<(u32, u32)>,
    ) -> Option<(u32, &'a str)> {
        let lets = self.by_name.get(name)?;
        site_fn?;
        lets.iter()
            .rev()
            .filter(|(b, _, _)| *b <= site)
            .find(|(_, span, _)| span.is_some_and(|(s, e)| s <= site && site < e))
            .map(|(b, _, ty)| (*b, *ty))
    }
}

/// Rust bindings by name, from the scope-spanned [`FileFacts::locals`]:
/// `(declaration byte, scope start, scope end)`. What decides whether a
/// type recorded for a name still applies at a site.
struct RustBindings<'a> {
    by_name: HashMap<&'a str, Vec<(u32, u32, u32)>>,
}

impl<'a> RustBindings<'a> {
    fn build(facts: &'a FileFacts) -> Self {
        let mut by_name: HashMap<&'a str, Vec<(u32, u32, u32)>> = HashMap::new();
        for b in &facts.locals {
            by_name.entry(b.name.as_str()).or_default().push((
                b.decl_byte,
                b.start_byte,
                b.end_byte,
            ));
        }
        Self { by_name }
    }

    fn of(&self, name: &str) -> &[(u32, u32, u32)] {
        let base = name.strip_suffix(GUARD_SUFFIX).unwrap_or(name);
        self.by_name.get(base).map_or(&[], |v| v.as_slice())
    }

    /// Whether the type recorded for `name` at `typed_at` (a `let`, or a
    /// function's start for its parameters) is hidden at `site` by a
    /// later binding: `let mut r = Router::build(); let mut r =
    /// r.finish(); r.recognize()` — the second `r` has a type cgg did not
    /// record, and the first one's no longer applies. The binding in
    /// scope at the site that was declared last is the one the site
    /// sees; the typed one is shadowed when another binding of `name`
    /// was declared between `typed_at` and it. Nothing recorded for the
    /// name (locals are skipped in minified files) shadows nothing.
    fn shadowed_since(&self, name: &str, typed_at: u32, site: u32) -> bool {
        let bs = self.of(name);
        let Some(seen) = bs
            .iter()
            .filter(|(d, s, e)| *s <= site && site < *e && *d >= typed_at)
            .map(|(d, _, _)| *d)
            .max()
        else {
            return false;
        };
        bs.iter().any(|(d, _, _)| *d >= typed_at && *d < seen)
    }
}

/// A file's local declarations and scope-spanned bindings by name, for
/// the WS23 scoped lookups (built once per file, on first use).
pub(crate) struct LocalIndex<'a> {
    types: HashMap<&'a str, Vec<&'a cgg_core::LocalType>>,
    binds: HashMap<&'a str, Vec<&'a cgg_core::LocalBinding>>,
}

impl<'a> LocalIndex<'a> {
    pub(crate) fn build(facts: &'a FileFacts) -> Self {
        let mut types: HashMap<&'a str, Vec<&'a cgg_core::LocalType>> = HashMap::new();
        for lt in &facts.local_types {
            types.entry(lt.var_name.as_str()).or_default().push(lt);
        }
        let mut binds: HashMap<&'a str, Vec<&'a cgg_core::LocalBinding>> = HashMap::new();
        for b in &facts.locals {
            binds.entry(b.name.as_str()).or_default().push(b);
        }
        Self { types, binds }
    }

    fn types(&self, name: &str) -> &[&'a cgg_core::LocalType] {
        self.types.get(name).map_or(&[], Vec::as_slice)
    }

    fn binds(&self, name: &str) -> &[&'a cgg_core::LocalBinding] {
        self.binds.get(name).map_or(&[], Vec::as_slice)
    }
}

/// What a bare name is bound to at a site (see [`bound_local`]).
enum BoundLocal<'a> {
    /// A local whose declaration names its type; empty when what it names
    /// is no class (`int x`, `Foo[] x`).
    Typed(&'a str),
    /// A local or parameter whose type cgg does not know.
    Untyped,
    /// No local or parameter: a field or a file-level name.
    Free,
}

/// The local or parameter `name` is bound to at `site`, by the plugin's
/// scope-spanned [`FileFacts::locals`], with the type its own declaration
/// gives it.
fn bound_local<'a>(
    facts: &FileFacts,
    locals: &crate::scope::FileLocals,
    ix: &LocalIndex<'a>,
    site: u32,
    name: &str,
) -> BoundLocal<'a> {
    let Some(b) = locals.binding_decl_at(name, site) else {
        return BoundLocal::Free;
    };
    declared_as(ix, name, &b)
        .filter(|lt| call_result_callee(&facts.language, &lt.type_name).is_none())
        .map_or(BoundLocal::Untyped, |lt| {
            BoundLocal::Typed(lt.type_name.as_str())
        })
}

/// The type record of the declaration that makes the binding `b` of `name`:
/// it starts where the binding's does, or inside it (`if (o instanceof T
/// x)`), and before its scope.
pub(crate) fn declared_as<'a>(
    ix: &LocalIndex<'a>,
    name: &str,
    b: &crate::scope::Binding,
) -> Option<&'a cgg_core::LocalType> {
    ix.types(name)
        .iter()
        .copied()
        .filter(|lt| b.decl <= lt.scope_byte && lt.scope_byte <= b.start)
        .max_by_key(|lt| lt.scope_byte)
}

/// `site`, or the site where the value `name` holds there was read under the
/// same name: every copy `name = name` in scope is stepped out of.
fn before_own_copies(
    copies: &[&cgg_core::ValueCopy],
    locals: &crate::scope::FileLocals,
    site: u32,
    name: &str,
) -> u32 {
    let mut site = site;
    // Each step leaves one binding of the name; bounded all the same.
    for _ in 0..8 {
        let Some(copy) = locals.binding_decl_at(name, site).and_then(|b| {
            copies
                .iter()
                .find(|c| b.decl == c.decl_byte && b.start == c.start_byte)
        }) else {
            break;
        };
        site = copy.value_byte;
    }
    site
}

/// The type written for a local `name` of `def` that the locals table leaves
/// out, since it is named after the member it reads (`final Db db = o.db`):
/// the last such declaration before `site`.
fn aliasing_local_type<'a>(
    ix: &LocalIndex<'a>,
    def: &DefRecord,
    site: u32,
    name: &str,
) -> Option<&'a str> {
    ix.types(name)
        .iter()
        .filter(|lt| def.start_byte <= lt.scope_byte && lt.scope_byte <= site)
        .filter(|lt| {
            !ix.binds(name)
                .iter()
                .any(|b| b.decl_byte <= lt.scope_byte && lt.scope_byte <= b.start_byte)
        })
        .max_by_key(|lt| lt.scope_byte)
        .map(|lt| lt.type_name.as_str())
}

/// What the scopes around a C++ site bind a name to (see
/// [`cpp_bound_local`]).
#[derive(Clone, Copy)]
enum CppBound<'a> {
    /// A lambda's parameter or a local, and the type it is declared with.
    Typed(&'a str),
    /// One whose declaration names no class (`auto x`), and the type every
    /// other `x` of the file that has one is declared with.
    Guess(&'a str),
    /// One of which not even that is known.
    Untyped,
    /// The calling function's own parameter, a field, a global, or a name
    /// the locals table does not hold.
    Unknown,
}

/// The type of the C++ lambda parameter or local `name` is bound to at
/// `site`; `arrow` when it is read through `->`.
fn cpp_bound_local<'a>(
    facts: &'a FileFacts,
    locals: &crate::scope::FileLocals,
    ix: &LocalIndex<'a>,
    spans: &SpanIndex,
    name: &str,
    arrow: bool,
    site: u32,
) -> CppBound<'a> {
    let Some(b) = locals.binding_decl_at(name, site) else {
        return CppBound::Unknown;
    };
    let deref = arrow.then(|| format!("{name}{DEREF_SUFFIX}"));
    let keys = || deref.as_deref().into_iter().chain([name]);
    let ty = if b.param {
        if enclosing_def(facts, spans, site).is_none_or(|d| d.start_byte == b.start) {
            return CppBound::Unknown;
        }
        keys().find_map(|key| {
            facts
                .scoped_types
                .iter()
                .find(|st| st.start_byte == b.start && st.name == key)
                .map(|st| st.type_name.as_str())
        })
    } else {
        keys().find_map(|key| {
            ix.types(key)
                .iter()
                .find(|lt| lt.scope_byte == b.decl)
                .map(|lt| lt.type_name.as_str())
        })
    };
    ty.filter(|ty| call_result_callee(&facts.language, ty).is_none())
        .map(CppBound::Typed)
        .or_else(|| agreed_local_type(facts, ix, name).map(CppBound::Guess))
        .unwrap_or(CppBound::Untyped)
}

/// Whether the locals table holds the local `name` declared at `decl` and
/// it is not in scope at `site` (its block has ended).
fn cpp_out_of_scope(ix: &LocalIndex<'_>, name: &str, decl: u32, site: u32) -> bool {
    let mut of_decl = ix
        .binds(name)
        .iter()
        .filter(|b| !b.param && b.decl_byte == decl)
        .peekable();
    of_decl.peek().is_some()
        && !of_decl.any(|b| b.start_byte <= site && site < b.end_byte)
}

/// Languages whose untyped locals keep the type the file's other locals of
/// the name agree on, as a guess.
const GUESSED_LOCAL_LANGS: &[&str] =
    &["java", "apex", "python", "groovy", "csharp", "kotlin"];

/// The type every declaration of `name` in the file that names a class
/// gives it, when they agree.
fn agreed_local_type<'a>(
    facts: &FileFacts,
    ix: &LocalIndex<'a>,
    name: &str,
) -> Option<&'a str> {
    let mut types = ix
        .types(name)
        .iter()
        .map(|lt| lt.type_name.as_str())
        .filter(|ty| !ty.is_empty() && call_result_callee(&facts.language, ty).is_none());
    let first = types.next()?;
    types.all(|t| t == first).then_some(first)
}

/// The types declared outside every function (fields, module-level names),
/// by name, the last one winning.
fn file_level_types_of<'a>(
    facts: &'a FileFacts,
    ix: &LocalIndex<'_>,
) -> HashMap<&'a str, &'a str> {
    let mut functions: Vec<(u32, u32)> = facts
        .definitions
        .iter()
        // A Kotlin class is a constructor spanning its body; an
        // initializer spans the field it initializes; a C# program's
        // statements declare what its local functions read.
        .filter(|d| {
            !(facts.language == "kotlin"
                && d.variant == cgg_core::DefVariant::Constructor)
                && d.simple_name != cgg_core::STATIC_INITIALIZER_NAME
                && d.simple_name != cgg_core::INSTANCE_INITIALIZER_NAME
                && d.simple_name != cgg_core::TOP_LEVEL_STATEMENTS_NAME
        })
        .map(|d| (d.start_byte, d.end_byte))
        .collect();
    functions.sort_unstable();
    // The outermost ones, disjoint and in order.
    functions.dedup_by(|next, kept| {
        let nested = next.0 < kept.1;
        if nested {
            kept.1 = kept.1.max(next.1);
        }
        nested
    });
    let in_function = |byte: u32| {
        functions
            .partition_point(|(start, _)| *start <= byte)
            .checked_sub(1)
            .is_some_and(|i| byte < functions[i].1)
    };
    facts
        .local_types
        .iter()
        .filter(|lt| {
            !lt.type_name.is_empty()
                && call_result_callee(&facts.language, &lt.type_name).is_none()
                && !ix
                    .binds(&lt.var_name)
                    .iter()
                    .any(|b| b.decl_byte == lt.scope_byte)
                && !in_function(lt.scope_byte)
        })
        .map(|lt| (lt.var_name.as_str(), lt.type_name.as_str()))
        .collect()
}

/// The type of the JS/TS local `name` at `site` (WS23): the latest
/// declaration of it before the site that the plugin's scope-spanned
/// [`FileFacts::locals`] say is the binding in scope there, read from its
/// annotation (`const t: Svc`) or its construction (`const t = new
/// Svc()`). A constructed `let`/`var` assigned anywhere in its scope types
/// nothing; neither does a type that is not one plain class name (an
/// array, a union of several types, a function or object type, a
/// qualified name), nor a file without recorded bindings (minified).
fn js_local_type<'a>(
    facts: &'a FileFacts,
    ts: &TsClassIndex,
    ix: &LocalIndex<'a>,
    site: u32,
    name: &str,
) -> Option<&'a str> {
    // A module-level declaration has no binding in the locals table: it
    // is read by `module_binding_type`, never matched to some function's
    // parameter or local of the name declared after it.
    let module_level = |lt: &cgg_core::LocalType| {
        facts
            .module_types
            .iter()
            .any(|m| m.decl_byte == lt.scope_byte && m.var_name == lt.var_name)
    };
    let mut decls: Vec<&'a cgg_core::LocalType> = ix
        .types(name)
        .iter()
        .copied()
        .filter(|lt| {
            lt.scope_byte <= site
                && lt.type_name != cgg_core::REASSIGNED_LOCAL
                && !module_level(lt)
        })
        .collect();
    if decls.is_empty() {
        return None;
    }
    decls.sort_by_key(|lt| std::cmp::Reverse(lt.scope_byte));
    let (decl, span) = decls.into_iter().find_map(|lt| {
        visible_binding_span(ix, name, lt.scope_byte, site).map(|span| (lt, span))
    })?;
    let reassigned = ix.types(name).iter().any(|lt| {
        lt.type_name == cgg_core::REASSIGNED_LOCAL
            && span.0 <= lt.scope_byte
            && lt.scope_byte < span.1
    });
    if reassigned {
        return None;
    }
    js_module_qualified_class(facts, &decl.type_name)
        .or_else(|| js_plain_class_type(facts, &decl.type_name))
        .or_else(|| js_namespace_class(facts, ts, &decl.type_name))
}

/// `A.B.C`, the whole of a declared or constructed type, where `A` is a
/// namespace in sight or a name the file imports: kept as written, for the
/// scope lookup of [`crate::ts_namespaces::settle_typed`] or the module's.
/// Not an imported type a class of the tree implements (`implements
/// L.Layer`): a value of it may be that class, which only its name finds.
fn js_namespace_class<'a>(
    facts: &FileFacts,
    ts: &TsClassIndex,
    written: &'a str,
) -> Option<&'a str> {
    let ty = cgg_core::declared_type(&facts.language, written)?;
    let ty = ty.split('<').next().unwrap_or(ty).trim();
    let (head, _) = ty.split_once('.')?;
    let (_, class) = ty.rsplit_once('.')?;
    (ty.split('.').all(is_plain_ident)
        && class.starts_with(char::is_uppercase)
        && (ts.namespaces.contains(head)
            || facts
                .ts_scopes
                .iter()
                .any(|s| s.path.split('.').next() == Some(head))
            || crate::ts_namespaces::imports_name(facts, head)
                && !ts.qualified_bases.contains(ty)))
    .then_some(ty)
}

/// `ns.Svc`, constructed as `new ns.Svc()` where `ns` is a module the file
/// imports (`import * as ns`, `const ns = require(…)`): kept as written,
/// so the module pass looks the class up in the file `ns` names.
fn js_module_qualified_class<'a>(facts: &FileFacts, written: &'a str) -> Option<&'a str> {
    let (head, class) = written.split_once('.')?;
    (is_plain_ident(head)
        && is_plain_ident(class)
        && class.starts_with(char::is_uppercase)
        && facts
            .imports
            .iter()
            .any(|imp| imp.kind == "import" && imp.alias == head && !imp.path.is_empty()))
    .then_some(written)
}

/// A JS/TS declaration's type when it is one plain class name (`Svc`,
/// `Svc<T>`, `Svc | null`): not a union of several types, a function or
/// object type, a qualified name or a primitive. `Svc[]` is an `Array`.
fn js_plain_class_type<'a>(facts: &FileFacts, written: &'a str) -> Option<&'a str> {
    let ty = cgg_core::declared_type(&facts.language, written)?;
    if let Some(array) = cgg_core::js_array_type(&facts.language, ty) {
        return Some(array);
    }
    let ty = ty.split('<').next().unwrap_or(ty).trim();
    (is_plain_ident(ty) && ty.starts_with(char::is_uppercase) && !is_primitive(ty))
        .then_some(ty)
}

/// A module-level binding's class ([`js_plain_class_type`]), reading a
/// member-preserving wrapper (`Readonly<Svc>`) as what it wraps and
/// refusing a computed type (`ReturnType<typeof make>`,
/// [`cgg_core::stdlib::TS_TYPE_OPERATORS`]), which names no class.
pub(crate) fn js_module_class_type<'a>(
    facts: &FileFacts,
    written: &'a str,
) -> Option<&'a str> {
    let mut ty = cgg_core::declared_type(&facts.language, written)?.trim();
    if let Some(array) = cgg_core::js_array_type(&facts.language, ty) {
        return Some(array);
    }
    for _ in 0..4 {
        let Some((outer, rest)) = ty.split_once('<') else {
            break;
        };
        if !cgg_core::stdlib::TS_MEMBER_PRESERVING_TYPES.contains(&outer.trim()) {
            break;
        }
        let inner = rest.trim_end().strip_suffix('>').unwrap_or(rest);
        ty = inner.split(',').next().unwrap_or(inner).trim();
    }
    let outer = ty.split('<').next().unwrap_or(ty).trim();
    if cgg_core::stdlib::TS_TYPE_OPERATORS.contains(&outer) {
        return None;
    }
    js_plain_class_type(facts, ty)
}

/// The module-level binding (see [`FileFacts::module_types`]) `name` means
/// at `site`, when no local or parameter of the name hides it there: none
/// in scope at the site, and none the callable around the site declares
/// further on (a `var` hoists, a `let` shadows from its block's start).
/// The innermost scope's declarations (a namespace's over the file's);
/// `None` when they disagree on the type. (A plugin records none in a
/// minified file, which has no scope evidence.)
fn module_binding_type<'a>(
    facts: &'a FileFacts,
    ix: &LocalIndex<'_>,
    site: u32,
    name: &str,
    enclosing: Option<&DefRecord>,
) -> Option<&'a cgg_core::ModuleType> {
    let visible = facts
        .module_types
        .iter()
        .filter(|m| m.var_name == name && m.start_byte <= site && site < m.end_byte);
    let inner = visible.clone().map(|m| m.end_byte - m.start_byte).min()?;
    let mut found: Option<&'a cgg_core::ModuleType> = None;
    for m in visible.filter(|m| m.end_byte - m.start_byte == inner) {
        match found {
            Some(f) if f.type_name != m.type_name => return None,
            Some(f) if m.mutable && !f.mutable => found = Some(m),
            Some(_) => {}
            None => found = Some(m),
        }
    }
    let hidden = ix.binds(name).iter().any(|b| {
        (b.start_byte <= site && site < b.end_byte)
            || enclosing.is_some_and(|d| {
                d.start_byte <= b.decl_byte
                    && b.decl_byte < d.end_byte
                    && site < b.end_byte
            })
    });
    if hidden {
        return None;
    }
    found
}

/// The scope span of the binding of `name` in scope at `site`, when it is
/// the declaration starting at `decl_at` (see [`local_decl_visible`]).
/// `None` when another binding is the one in scope, or when the file
/// records no binding of `name`.
fn visible_binding_span(
    ix: &LocalIndex<'_>,
    name: &str,
    decl_at: u32,
    site: u32,
) -> Option<(u32, u32)> {
    let mut visible: Option<&cgg_core::LocalBinding> = None;
    let mut first_after: Option<u32> = None;
    for &b in ix.binds(name) {
        if b.start_byte <= site
            && site < b.end_byte
            && b.decl_byte <= site
            && visible.is_none_or(|v| b.decl_byte > v.decl_byte)
        {
            visible = Some(b);
        }
        if b.decl_byte >= decl_at {
            first_after = Some(first_after.map_or(b.decl_byte, |v| v.min(b.decl_byte)));
        }
    }
    let v = visible?;
    (Some(v.decl_byte) == first_after).then_some((v.start_byte, v.end_byte))
}

/// Languages whose bare call results type a receiver (WS23; Kotlin
/// WS35): the call as a receiver (`make().work()`) and a local the plugin
/// recorded as a call's result (`var t = make()`, type `make()`).
const CALL_RESULT_LANGS: &[&str] = &[
    "java", "apex", "csharp", "dart", "groovy", "c", "cpp", "objc", "kotlin", "scala",
    "swift",
];

/// The function a receiver written as a bare call names: `make()`,
/// `Make(a, b)` → `make`/`Make`; ObjC `[F make]` → `make`. `None` for
/// anything else (a member call `a.make()`, a construction).
fn call_result_callee<'a>(lang: &str, rh: &'a str) -> Option<&'a str> {
    if lang == "objc" {
        let inner = rh.strip_prefix('[')?.strip_suffix(']')?;
        let mut words = inner.split_whitespace();
        let (_recv, sel) = (words.next()?, words.next()?);
        return (words.next().is_none() && is_plain_ident(sel)).then_some(sel);
    }
    if !rh.ends_with(')') {
        return None;
    }
    let open = rh.find('(')?;
    let name = &rh[..open];
    (is_plain_ident(name) && matching_paren(rh.as_bytes(), open) == Some(rh.len() - 1))
        .then_some(name)
}

/// The callee of the call-result local ([`CALL_RESULT_LANGS`]) `name`
/// that is in scope at `site_byte`: the latest such declaration before the
/// site in the calling function, else at the file's top level. A later
/// declaration of the name with a written type hides it.
fn lookup_call_local<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    ix: &LocalIndex<'a>,
    site_byte: u32,
    name: &str,
) -> Option<&'a str> {
    lookup_call_local_decl(facts, spans, ix, site_byte, name)
        .and_then(|lt| call_result_callee(&facts.language, &lt.type_name))
}

/// [`lookup_call_local`]'s declaration itself.
fn lookup_call_local_decl<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    ix: &LocalIndex<'a>,
    site_byte: u32,
    name: &str,
) -> Option<&'a cgg_core::LocalType> {
    let enclosing = enclosing_def(facts, spans, site_byte);
    let in_enclosing =
        |b: u32| enclosing.is_some_and(|d| d.start_byte <= b && b < d.end_byte);
    // The calling function's declarations before the site, latest first,
    // then the file's top-level ones: the first whose binding is the one
    // in scope (an inner block's that has ended is not).
    let mut decls: Vec<&cgg_core::LocalType> = ix
        .types(name)
        .iter()
        .copied()
        .filter(|lt| lt.scope_byte <= site_byte)
        .filter(|lt| {
            in_enclosing(lt.scope_byte)
                || !facts.definitions.iter().any(|d| {
                    d.start_byte <= lt.scope_byte
                        && lt.scope_byte < d.end_byte
                        && !d.is_object_initializer()
                        && !runs_groovy_fields(facts, d)
                })
        })
        .collect();
    decls.sort_by_key(|lt| {
        (
            !in_enclosing(lt.scope_byte),
            std::cmp::Reverse(lt.scope_byte),
        )
    });
    // Groovy (WS27): a declaration no binding records is a field (`def
    // property = property()` in a class body), visible wherever no local
    // or parameter of its name is.
    let groovy = facts.language == "groovy";
    let lt = decls.into_iter().find(|lt| {
        if groovy && !ix.binds(name).iter().any(|b| b.decl_byte == lt.scope_byte) {
            groovy_field_visible(ix, name, site_byte)
        } else {
            local_decl_visible(ix, name, lt.scope_byte, site_byte)
        }
    })?;
    call_result_callee(&facts.language, &lt.type_name).map(|_| lt)
}

/// Whether `d` stands for the values of a Groovy class's fields: what is
/// declared directly in it is a field, which the class's methods see.
fn runs_groovy_fields(facts: &FileFacts, d: &DefRecord) -> bool {
    facts.language == "groovy"
        && matches!(
            d.simple_name.as_str(),
            cgg_core::STATIC_INITIALIZER_NAME | cgg_core::INSTANCE_INITIALIZER_NAME
        )
}

/// Whether a Groovy declaration no binding of the file's locals records
/// (a field) is the name in scope at `site`: no local or parameter of the
/// name holds the site.
fn groovy_field_visible(ix: &LocalIndex<'_>, name: &str, site: u32) -> bool {
    !ix.binds(name)
        .iter()
        .any(|b| b.start_byte <= site && site < b.end_byte)
}

/// Whether the declaration of `name` that starts at `decl_at` is the
/// binding of `name` in scope at `site`, by the plugin's scope-spanned
/// [`FileFacts::locals`]: the binding visible there (the latest declared
/// whose scope holds the site) is the first one declared at or after
/// `decl_at`. An inner block's own `x`, a loop variable or a closure
/// parameter of the name hides the declaration. A file that records no
/// binding of `name` (a language without a locals table, a minified
/// file) cannot tell, and the declaration stands.
fn local_decl_visible(ix: &LocalIndex<'_>, name: &str, decl_at: u32, site: u32) -> bool {
    let mut any = false;
    let mut visible: Option<u32> = None;
    let mut first_after: Option<u32> = None;
    for &b in ix.binds(name) {
        any = true;
        if b.start_byte <= site && site < b.end_byte && b.decl_byte <= site {
            visible = Some(visible.map_or(b.decl_byte, |v| v.max(b.decl_byte)));
        }
        if b.decl_byte >= decl_at {
            first_after = Some(first_after.map_or(b.decl_byte, |v| v.min(b.decl_byte)));
        }
    }
    !any || visible.is_some() && visible == first_after
}

fn lookup_local_type<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    site_byte: u32,
    name: &str,
) -> Option<&'a str> {
    let call_result = |ty: &str| {
        CALL_RESULT_LANGS.contains(&facts.language.as_str())
            && call_result_callee(&facts.language, ty).is_some()
    };
    // Kotlin (WS35): a call-result local, read by `lookup_call_local`, is
    // passed over here, as before it was recorded: this lookup does not
    // know a nested function's local has gone out of scope.
    if facts.language == "kotlin" {
        return lookup_local_type_where(facts, spans, site_byte, name, &|lt| {
            !call_result(&lt.type_name)
        })
        .map(|(_, ty)| ty);
    }
    lookup_local_type_any(facts, spans, site_byte, name).filter(|ty| !call_result(ty))
}

/// [`lookup_local_type`], call-result locals included.
fn lookup_local_type_any<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    site_byte: u32,
    name: &str,
) -> Option<&'a str> {
    lookup_local_type_at(facts, spans, site_byte, name).map(|(_, ty)| ty)
}

/// [`lookup_local_type_any`], with where the declaration starts.
fn lookup_local_type_at<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    site_byte: u32,
    name: &str,
) -> Option<(u32, &'a str)> {
    lookup_local_type_where(facts, spans, site_byte, name, &|_| true)
}

/// [`lookup_local_type`] for Go's file-wide reading: a value made by a
/// bare call (`x := f()`, type `f()`) and the untyped entry closing its
/// scope are scoped readings of their own (WS27), not the declaration the
/// file-wide type is checked against.
fn go_declared_local<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    site_byte: u32,
    name: &str,
) -> Option<&'a str> {
    let scoped_bare_call =
        |ty: &str| ty.is_empty() || (go_package_made(ty) && !ty.contains('.'));
    lookup_local_type_where(facts, spans, site_byte, name, &|lt| {
        !scoped_bare_call(&lt.type_name)
    })
    .map(|(_, ty)| ty)
}

/// [`lookup_local_type_at`] over the entries `keep` accepts.
fn lookup_local_type_where<'a>(
    facts: &'a FileFacts,
    spans: &SpanIndex,
    site_byte: u32,
    name: &str,
    keep: &dyn Fn(&cgg_core::LocalType) -> bool,
) -> Option<(u32, &'a str)> {
    let enclosing = enclosing_def(facts, spans, site_byte);
    let mut best_fn: Option<(u32, &'a str)> = None;
    let mut best_file: Option<(u32, &'a str)> = None;
    for lt in &facts.local_types {
        if lt.var_name != name || lt.scope_byte > site_byte || !keep(lt) {
            continue;
        }
        let inside_enclosing = enclosing
            .is_some_and(|d| d.start_byte <= lt.scope_byte && lt.scope_byte < d.end_byte);
        if inside_enclosing {
            if best_fn.is_none_or(|(b, _)| lt.scope_byte >= b) {
                best_fn = Some((lt.scope_byte, lt.type_name.as_str()));
            }
            continue;
        }
        let inside_other = facts.definitions.iter().any(|d| {
            d.start_byte <= lt.scope_byte
                && lt.scope_byte < d.end_byte
                && d.simple_name != cgg_core::TOP_LEVEL_STATEMENTS_NAME
                && !d.is_object_initializer()
                && !runs_groovy_fields(facts, d)
        });
        if !inside_other && best_file.is_none_or(|(b, _)| lt.scope_byte >= b) {
            best_file = Some((lt.scope_byte, lt.type_name.as_str()));
        }
    }
    best_fn.or(best_file)
}

/// The calling function at `byte`: the innermost definition containing
/// it, minted closures ([`DefRecord::is_minted_closure`]) skipped. A
/// closure handed to a registration call is written in the function
/// around it and sees that function's parameters and locals; read as
/// its own scope, it lost them (`files.CreateVersion` in a Go handler
/// stopped resolving). Its own parameters are read first where they
/// matter ([`innermost_minted`]). An object's initializer
/// ([`DefRecord::is_object_initializer`]) is no function either: its
/// values are the file's. A Scala one reads the object's fields, which the
/// plugin records for it as for a method.
pub(crate) fn enclosing_def<'f>(
    facts: &'f FileFacts,
    spans: &SpanIndex,
    byte: u32,
) -> Option<&'f DefRecord> {
    spans
        .enclosing_filtered(&facts.definitions, byte, &|d| {
            !d.is_minted_closure()
                && (facts.language == "scala" || !d.is_object_initializer())
        })
        .map(|i| &facts.definitions[i])
}

/// The innermost minted closure containing `byte`, when it is inside the
/// calling function [`enclosing_def`] found (or at top level): the scope
/// whose own parameters shadow that function's.
fn innermost_minted<'f>(
    facts: &'f FileFacts,
    byte: u32,
    calling: Option<&DefRecord>,
) -> Option<&'f DefRecord> {
    facts
        .definitions
        .iter()
        .filter(|d| d.is_minted_closure() && d.start_byte <= byte && byte < d.end_byte)
        .filter(|d| {
            calling
                .is_none_or(|c| c.start_byte <= d.start_byte && d.end_byte <= c.end_byte)
        })
        .min_by_key(|d| (d.end_byte - d.start_byte, std::cmp::Reverse(d.start_byte)))
}

/// The declared return type of `sig`, read as the type a method call on
/// the returned value reaches ([`cgg_core::declared_type`]): `-> Optional[Foo]`,
/// `-> Foo?`, `): Foo | undefined` and `-> "Foo"` all return a `Foo`. A
/// union of several real types returns nothing typed (it used to return
/// its first member).
fn extract_return_type<'a>(lang: &str, sig: &'a str) -> Option<&'a str> {
    // Java/C#/Dart/Groovy/C/C++: `public Service getService()`, the type
    // in front of the name (WS23); ObjC: `- (Service *)service`. A C++
    // trailing `auto f() -> T` is read by the `->` branch below.
    if TYPE_FIRST_RETURN_LANGS.contains(&lang)
        && let Some(ret) = type_first_return(lang, sig)
    {
        return Some(ret);
    }
    // Dart `static Db get instance => …`.
    if lang == "dart"
        && let Some((before, _)) = sig.split_once(" get ")
        && !before.contains(['(', '='])
    {
        return nominal_return(lang, param_words(before).last()?);
    }
    // Kotlin (WS35): `fun make(): Tool` — the type after the parameter
    // list, read as the type-first languages read theirs: `?` stripped, a
    // container or generic (`List<Tool>`) untyped, never a one-letter type
    // parameter, a top type or an awaitable. An expression body with no
    // declared type (`fun make() = …`) returns nothing typed.
    if lang == "kotlin" {
        let (_, end) = param_list_span(sig)?;
        let rest = sig[end + 1..].trim_start().strip_prefix(':')?;
        let ret = return_type_text(rest).trim().trim_end_matches('?').trim();
        if ret.contains(['<', '(', '-', '?']) || kotlin_type_params(sig).contains(&ret) {
            return None;
        }
        return nominal_return(lang, ret);
    }
    if lang == "swift" {
        return swift_return(sig);
    }
    // Rust: `fn foo() -> Config`
    if let Some(pos) = sig.find("->") {
        let ret = return_type_text(&sig[pos + 2..]);
        let ret = cgg_core::declared_type(lang, ret)?;
        let ret = ret
            .trim_start_matches('&')
            .trim_start_matches("mut ")
            .trim();
        let ret = ret
            .split(['<', '[', '{', ',', ' '])
            .next()
            .unwrap_or(ret)
            .trim();
        if !ret.is_empty() && ret.starts_with(char::is_uppercase) {
            return Some(ret);
        }
    }
    // TS/Kotlin/Swift/Scala: `fun foo(): Config` or `foo(): Config`. (A
    // Java/C# type-first return was read by the first branch above.)
    if let Some(pos) = sig.find("): ") {
        let ret = return_type_text(&sig[pos + 3..]);
        let ret = cgg_core::declared_type(lang, ret)?;
        let ret = ret.split(['<', '{', ' ', '?']).next().unwrap_or(ret).trim();
        if !ret.is_empty() && ret.starts_with(char::is_uppercase) {
            return Some(ret);
        }
    }
    // Go: `func Foo() Config {` — return type after ) and before {
    if let Some(paren_close) = sig.rfind(')') {
        let after = sig[paren_close + 1..].trim();
        let after = after.trim_start_matches('*');
        let ret = after.split(['{', ',', ' ']).next().unwrap_or("").trim();
        if !ret.is_empty() && ret.starts_with(char::is_uppercase) && !is_primitive(ret) {
            return Some(ret);
        }
    }
    None
}

/// The return type a Python or Java signature declares, as written,
/// qualifier and type arguments included (`httpx.Client`, `Hub<T>`);
/// `None` for a type parameter of the callable's own.
pub(crate) fn written_return_type<'a>(lang: &str, sig: &'a str) -> Option<&'a str> {
    let ty = if lang == "java" {
        let sig = sig.trim();
        let (open, _) = param_list_span(sig)?;
        let head = sig[..open].trim_end();
        let before = head
            .trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'));
        *param_words(before.trim_end())
            .iter()
            .rev()
            .find(|w| !w.starts_with(['@', '<']))?
    } else {
        let (_, end) = param_list_span(sig)?;
        let rest = sig[end + 1..].trim_start();
        return_type_text(rest.strip_prefix("->")?)
    };
    let stem = ty.split(['<', '[']).next().unwrap_or(ty).trim();
    if stem.is_empty()
        || RETURN_TYPE_MODIFIERS.contains(&stem)
        || def_type_params(sig).contains(&stem)
    {
        return None;
    }
    // Java `<T> T get(…)`: written once as a parameter, once as the type.
    let own_param = lang == "java"
        && sig[..sig.find('(').unwrap_or(0)]
            .split(['<', '>', ',', ' '])
            .filter(|w| *w == stem)
            .count()
            > 1;
    (!own_param).then_some(ty)
}

/// The class a Swift signature declares after its parameter list (`func
/// f(_ g: () -> A) async throws -> T`).
fn swift_return(sig: &str) -> Option<&str> {
    let (_, close) = param_list_span(sig)?;
    let mut rest = sig[close + 1..].trim_start();
    for effect in ["async", "throws", "rethrows"] {
        rest = rest.strip_prefix(effect).unwrap_or(rest).trim_start();
    }
    if rest.starts_with('(') {
        rest = rest[matching_paren(rest.as_bytes(), 0)? + 1..].trim_start();
    }
    named_return("swift", sig, return_type_text(rest.strip_prefix("->")?))
}

/// The class a return type written `ty` names; `None` for a type parameter
/// of the function `sig` declares.
fn named_return<'a>(lang: &str, sig: &str, ty: &'a str) -> Option<&'a str> {
    let ty = cgg_core::declared_type(lang, ty)?;
    let ty = ty.split(['<', '[']).next().unwrap_or(ty).trim();
    let nominal = ty.chars().count() > 1
        && ty.starts_with(char::is_uppercase)
        && ty
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
        && !def_type_params(sig).contains(&ty)
        && !cgg_core::stdlib::is_top_type(lang, ty);
    nominal.then_some(ty)
}

/// Languages that write a function's return type in front of its name
/// (or, ObjC, in the parentheses after `-`/`+`).
const TYPE_FIRST_RETURN_LANGS: &[&str] = &[
    "java", "apex", "csharp", "dart", "groovy", "c", "cpp", "objc",
];

/// Words in front of a type-first function's name that are not its
/// return type.
const RETURN_TYPE_MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "final",
    "abstract",
    "synchronized",
    "native",
    "default",
    "strictfp",
    "virtual",
    "override",
    "sealed",
    "async",
    "extern",
    "unsafe",
    "new",
    "partial",
    "readonly",
    "inline",
    "constexpr",
    "consteval",
    "explicit",
    "friend",
    "external",
    "factory",
    "operator",
    "def",
    "void",
    "auto",
    "var",
    "dynamic",
    "struct",
    "class",
    "enum",
    "union",
    "typename",
    "const",
    "volatile",
    "register",
    "transient",
];

/// The declared return type of a type-first signature (see
/// [`TYPE_FIRST_RETURN_LANGS`]), as the named type a method call on the
/// result reaches: `public static Tool make()` → `Tool`, `const Other&
/// other()` → `Other`, `List<Tool> many()` → `List`, `- (Tool *)make` →
/// `Tool`. `void`, `auto`, `def`, `dynamic` and a primitive return nothing
/// typed, nor does a top type (`Object`, [`cgg_core::stdlib::TOP_TYPES`])
/// or an awaitable (`Task<Tool>`, `Future<Tool>`): what a call on it
/// reaches depends on whether the call site awaits it
/// ([`cgg_core::stdlib::AWAITABLE_TYPES`]).
fn type_first_return<'a>(lang: &str, sig: &'a str) -> Option<&'a str> {
    let sig = sig.trim();
    if lang == "objc" {
        let rest = sig.strip_prefix(['-', '+'])?.trim_start();
        let rest = rest.strip_prefix('(')?;
        let close = rest.find(')')?;
        return nominal_return(lang, rest[..close].trim());
    }
    let (open, _) = param_list_span(sig)?;
    let head = sig[..open].trim_end();
    // The callable's name: `make`, `Factory::make`, `~T`, `operator()`.
    let name_start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | ':' | '~' | '$'))
        .last()
        .map(|(i, _)| i)?;
    let before = head[..name_start].trim_end();
    // `Tool *make`, `const Other &other`: the pointer belongs to the type.
    let before = before.trim_end_matches(['*', '&', ' ']);
    let words = param_words(before);
    let ty = words
        .iter()
        .rev()
        .find(|w| !w.starts_with('@') && !w.starts_with('['))
        .copied()?;
    // A Java/C# generic method's type parameters (`<T> T pick(…)`) are
    // not its return type, nor is anything inside a C++ `template<…>`.
    if ty.starts_with('<') || ty.ends_with('>') && ty.starts_with("template") {
        return None;
    }
    nominal_return(lang, ty)
}

/// [`type_first_return`]'s reading of one written type.
fn nominal_return<'a>(lang: &str, ty: &'a str) -> Option<&'a str> {
    let ty = ty.trim().trim_end_matches(['*', '&', '?', ' ', '^']);
    let ty = cgg_core::declared_type(lang, ty)?;
    let ty = ty.trim_start_matches("const ").trim();
    if RETURN_TYPE_MODIFIERS.contains(&ty) {
        return None;
    }
    let head = ty.split('<').next().unwrap_or(ty).trim();
    let head = last_scope_segment(head);
    let head = head.rsplit('.').next().unwrap_or(head);
    let head = head.trim_end_matches(['*', '&', '?']);
    // A one-letter name is a type parameter far more often than a class
    // (`<T> T pick()`, `template <class T> T get()`).
    if head.chars().count() < 2
        || !head.chars().all(|c| c.is_alphanumeric() || c == '_')
        || cgg_core::stdlib::is_awaitable_type(lang, head)
        // `Object make()` says nothing about the class of what it returns.
        || cgg_core::stdlib::is_top_type(lang, head)
    {
        return None;
    }
    Some(head)
}

/// The return-type text at the start of `s`: up to a top-level body
/// (`{`), expression body (`=`, `=>`), Python body colon, or Rust `where`
/// clause, trimmed.
fn return_type_text(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = skip_quoted(bytes, i);
                continue;
            }
            b'(' | b'[' | b'<' => depth += 1,
            b'>' if i > 0 && matches!(bytes[i - 1], b'-' | b'=') => {}
            b')' | b']' | b'>' => depth = (depth - 1).max(0),
            b'{' | b'=' if depth == 0 => return s[..i].trim(),
            b':' if depth == 0
                && bytes.get(i + 1) != Some(&b':')
                && (i == 0 || bytes[i - 1] != b':') =>
            {
                return s[..i].trim();
            }
            _ => {}
        }
        i += 1;
    }
    if let Some(w) = s.find(" where ") {
        return s[..w].trim();
    }
    s.trim()
}

/// A Zig parameter type with its optional, pointer and `const` markers
/// removed (`?*const Surface` → `Surface`), so the receiver is the type
/// the resolver can follow through the file's imports.
fn zig_peel_type(mut ty: &str) -> &str {
    loop {
        let t = ty.trim_start();
        let next = t
            .strip_prefix('?')
            .or_else(|| t.strip_prefix('*'))
            .or_else(|| t.strip_prefix("const "))
            .or_else(|| t.strip_prefix("volatile "));
        match next {
            Some(n) => ty = n,
            None => return t.trim(),
        }
    }
}

fn is_primitive(ty: &str) -> bool {
    matches!(
        ty,
        "int"
            | "i32"
            | "i64"
            | "u32"
            | "u64"
            | "f32"
            | "f64"
            | "bool"
            | "str"
            | "String"
            | "string"
            | "void"
            | "char"
            | "byte"
            | "short"
            | "long"
            | "float"
            | "double"
            | "usize"
            | "isize"
            | "u8"
            | "i8"
            | "u16"
            | "i16"
            | "number"
            | "boolean"
            | "any"
            | "object"
            | "Int"
            | "Long"
            | "Float"
            | "Double"
            | "Boolean"
            | "Unit"
            | "Nothing"
            | "Void"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use cgg_core::{DefVariant, LocalType, RefRecord};
    use std::path::PathBuf;

    fn mk_facts(defs: Vec<DefRecord>, refs: Vec<RefRecord>) -> FileFacts {
        let mut f = FileFacts::new(FileId::new(0), PathBuf::from("/tmp/test.rs"), "rust");
        f.definitions = defs;
        f.references = refs;
        f
    }

    fn mk_def(qn: &str, sig: &str, start: u32, end: u32) -> DefRecord {
        DefRecord {
            simple_name: qn.rsplit("::").next().unwrap_or(qn).to_string(),
            qualified_name: qn.to_string(),
            variant: DefVariant::FreeFunction,
            start_line: 1,
            end_line: 10,
            start_byte: start,
            end_byte: end,
            signature_hint: sig.to_string(),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        }
    }

    /// WS13: `let x = Type::f(..)` is typed `Type` only when `f` returns
    /// it. Another named return type retypes the local; a primitive
    /// leaves it untyped; a type with no declaration of `f` in the tree
    /// (an external constructor) keeps the reading.
    #[test]
    fn assoc_call_locals_follow_the_declared_return_type() {
        let lib = mk_facts(
            vec![
                mk_def("app::Loader::new", "pub fn new(p: String) -> Self", 0, 10),
                mk_def(
                    "app::Loader::load",
                    "pub fn load(p: &str) -> Config",
                    10,
                    20,
                ),
                mk_def(
                    "app::Loader::open",
                    "fn open(p: &str) -> io::Result<Loader>",
                    20,
                    30,
                ),
                mk_def("app::Loader::count", "fn count() -> usize", 30, 40),
                mk_def("app::Loader::ctx", "fn ctx() -> web::Data<Ctx>", 50, 60),
                mk_def(
                    "app::Loader::wrap",
                    "fn wrap(cb: impl Fn(u8) -> Config) -> Option<Arc<Self>>",
                    40,
                    50,
                ),
            ],
            vec![],
        );
        let mut user = FileFacts::new(FileId::new(1), PathBuf::from("/tmp/u.rs"), "rust");
        for (var, ty, f) in [
            ("a", "Loader", "new"),
            ("b", "Loader", "load"),
            ("c", "app::Loader", "open"),
            ("d", "Loader", "count"),
            ("e", "Loader", "wrap"),
            ("g", "File", "open"),
            ("k", "Loader", "ctx"),
        ] {
            user.local_types.push(cgg_core::LocalType {
                var_name: var.into(),
                type_name: ty.into(),
                scope_byte: 100,
                type_module: String::new(),
            });
            user.assoc_call_locals.push(cgg_core::AssocCallLocal {
                var_name: var.into(),
                scope_byte: 100,
                assoc_fn: f.into(),
            });
        }
        // Typed some other way (a parameter): never revisited.
        user.local_types.push(cgg_core::LocalType {
            var_name: "h".into(),
            type_name: "Loader".into(),
            scope_byte: 100,
            type_module: String::new(),
        });
        let mut all = vec![lib, user];
        settle_assoc_call_locals(&mut all);
        let ty = |v: &str| {
            all[1]
                .local_types
                .iter()
                .find(|lt| lt.var_name == v)
                .map(|lt| lt.type_name.as_str())
        };
        assert_eq!(ty("a"), Some("Loader"));
        assert_eq!(ty("b"), Some("Config"));
        assert_eq!(ty("c"), Some("app::Loader"));
        assert_eq!(ty("d"), None);
        assert_eq!(ty("e"), Some("Loader"));
        assert_eq!(ty("g"), Some("File"));
        assert_eq!(ty("h"), Some("Loader"));
        assert_eq!(ty("k"), Some("Data<Ctx>"));
        assert!(all[1].assoc_call_locals.is_empty());
    }

    /// WS13: `let mut r = Builder::new(); let mut r = r.finish();` — the
    /// second `r` has no recorded type, and the first one's no longer
    /// applies after it. A same-named binding in a block the site is not
    /// in leaves the typed one visible; inside that block it is hidden.
    #[test]
    fn an_untyped_rust_rebinding_ends_the_typed_one() {
        let mut f = mk_facts(vec![mk_def("m::run", "fn run()", 0, 500)], vec![]);
        let bind = |decl: u32, start: u32, end: u32| cgg_core::LocalBinding {
            name: "r".into(),
            start_byte: start,
            end_byte: end,
            decl_byte: decl,
            param: false,
        };
        // typed `let r` at 10 (decl 18, in scope 40..500), a block-local
        // `r` (decl 60, in scope 70..90), the shadowing `let r` (decl
        // 108, in scope 130..500).
        f.locals = vec![bind(18, 40, 500), bind(60, 70, 90), bind(108, 130, 500)];
        let b = RustBindings::build(&f);
        assert!(!b.shadowed_since("r", 10, 50));
        assert!(!b.shadowed_since("r", 10, 95));
        assert!(b.shadowed_since("r", 10, 80));
        assert!(b.shadowed_since("r", 10, 200));
        assert!(b.shadowed_since("r#guard", 10, 200));
        assert!(!b.shadowed_since("q", 10, 200));
    }

    /// WS13, end to end: a parameter re-bound by an untyped `let` loses
    /// its declared type after the `let`; a name with no `let` visible
    /// keeps the file-wide reading it always had.
    #[test]
    fn rust_receivers_follow_the_binding_in_scope() {
        let call = |name: &str, recv: &str, byte: u32| RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            site_byte: byte,
            ..Default::default()
        };
        let mut f = mk_facts(
            vec![
                mk_def("m::a", "fn a(args: Stream)", 0, 100),
                mk_def("m::b", "fn b()", 100, 200),
                mk_def("m::c", "fn c(specs: &[S])", 200, 300),
            ],
            vec![
                call("run", "args", 40),
                call("run", "args", 90),
                call("go", "spec", 150),
                call("go", "spec", 260),
            ],
        );
        let bind = |name: &str, decl: u32, start: u32, end: u32| cgg_core::LocalBinding {
            name: name.into(),
            start_byte: start,
            end_byte: end,
            decl_byte: decl,
            param: false,
        };
        f.locals = vec![
            bind("args", 5, 5, 100),
            bind("args", 60, 70, 100),
            bind("spec", 110, 130, 200),
            bind("spec", 240, 250, 300),
        ];
        f.local_types.push(cgg_core::LocalType {
            var_name: "spec".into(),
            type_name: "ColorSpec".into(),
            scope_byte: 105,
            type_module: String::new(),
        });
        propagate_types(&mut f);
        let hints: Vec<&str> = f
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(hints, vec!["Stream", "args", "ColorSpec", "ColorSpec"]);
    }

    /// Two declarations of `f` on same-named types that disagree leave
    /// the local untyped rather than pick one.
    #[test]
    fn disagreeing_assoc_declarations_leave_the_local_untyped() {
        let lib = mk_facts(
            vec![
                mk_def("a::Store::get", "fn get() -> Self", 0, 10),
                mk_def("b::Store::get", "fn get() -> Entry", 10, 20),
            ],
            vec![],
        );
        let mut user = FileFacts::new(FileId::new(1), PathBuf::from("/tmp/u.rs"), "rust");
        user.local_types.push(cgg_core::LocalType {
            var_name: "s".into(),
            type_name: "Store".into(),
            scope_byte: 5,
            type_module: String::new(),
        });
        user.assoc_call_locals.push(cgg_core::AssocCallLocal {
            var_name: "s".into(),
            scope_byte: 5,
            assoc_fn: "get".into(),
        });
        let mut all = vec![lib, user];
        settle_assoc_call_locals(&mut all);
        assert!(all[1].local_types.is_empty());
    }

    /// FINDINGS A5, Go: a parameter of a package-qualified type keeps its
    /// qualifier (`t *util.T` → `util.T`), names declared together share
    /// the type, unqualified and composite types stay untyped, and a
    /// method's receiver list is not its parameters.
    #[test]
    fn a_scope_separator_is_not_a_name_type_colon() {
        // `ns::Foo x` (C++) / `global::A.B y` (C#) are type-first; only a
        // lone `:` separates a name from its type.
        assert_eq!(parse_colon_param("cpp", "ns::Foo x"), None);
        assert_eq!(parse_colon_param("cpp", "const ns::Foo& y"), None);
        assert_eq!(
            parse_colon_param("rust", "x: a::Store"),
            Some(("x", "a::Store"))
        );
        assert_eq!(
            parse_colon_param("kotlin", "svc: Service"),
            Some(("svc", "Service"))
        );
        assert_eq!(parse_colon_param("lean", "x :: xs : List α"), None);
    }

    #[test]
    fn go_parameters_of_a_package_type_keep_the_package() {
        let d = mk_def(
            "main.use",
            "func (s *Server) use(t *util.T, a, b jobs.Runner, n int, xs []util.T, q Local)",
            0,
            100,
        );
        let got: Vec<(String, String)> = go_param_types(&d)
            .into_iter()
            .map(|(_, n, t)| (n, t))
            .collect();
        assert_eq!(
            got,
            vec![
                ("s".to_string(), "Server".to_string()),
                ("t".to_string(), "util.T".to_string()),
                ("a".to_string(), "jobs.Runner".to_string()),
                ("b".to_string(), "jobs.Runner".to_string()),
                ("q".to_string(), "Local".to_string()),
            ]
        );
    }

    /// WS35: Kotlin's declared return type follows the parameter list.
    #[test]
    fn kotlin_return_types_are_read_after_the_parameter_list() {
        let ret = |sig| extract_return_type("kotlin", sig);
        assert_eq!(ret("fun make(): Tool"), Some("Tool"));
        assert_eq!(
            ret("override suspend fun make(a: Int): app.Tool?"),
            Some("Tool")
        );
        assert_eq!(ret("fun make()"), None);
        assert_eq!(ret("fun many(): List<Tool>"), None);
        assert_eq!(ret("fun f(): (Int) -> Tool"), None);
        assert_eq!(ret("fun <T> pick(x: T): T"), None);
        assert_eq!(ret("fun <Item : Base> pick(x: Item): Item"), None);
        assert_eq!(ret("fun any(): Any"), None);
        assert!(kotlin_extension("fun Foo.make(): Tool"));
        assert!(kotlin_extension("fun <T> List<T>.make(): Tool"));
        assert!(!kotlin_extension("fun <T> make(x: List<T>): Tool"));
        assert_eq!(
            kotlin_type_params("class Box<out Item, reified K : Map<A, B>>(val x: Int)"),
            vec!["Item", "K"]
        );
        assert!(kotlin_type_params("class Box(val x: List<Int>)").is_empty());
    }

    /// WS23 gap 26: type-first languages declare the return type in front
    /// of the name. Modifiers, annotations, pointers and generic arguments
    /// are not it; `void`/`def`/`auto`, a top type, an awaitable and a
    /// one-letter type parameter type nothing.
    #[test]
    fn type_first_return_types_are_read_in_front_of_the_name() {
        fn ret<'a>(lang: &str, sig: &'a str) -> Option<&'a str> {
            extract_return_type(lang, sig)
        }
        assert_eq!(
            ret("java", "@Override public static Tool make()"),
            Some("Tool")
        );
        assert_eq!(
            ret("java", "public <T> List<T> many(int n) throws IOException"),
            Some("List")
        );
        // A Java `Optional` is the receiver of `.get()`, not a `Tool`.
        assert_eq!(
            ret("java", "public Optional<Tool> find()"),
            Some("Optional")
        );
        assert_eq!(ret("java", "Object any()"), None);
        assert_eq!(ret("java", "<T> T pick(T a)"), None);
        assert_eq!(ret("java", "void run()"), None);
        assert_eq!(
            ret("csharp", "[HttpGet] public async Task<Tool> MakeAsync()"),
            None
        );
        assert_eq!(ret("csharp", "public Tool? Find(string id)"), Some("Tool"));
        assert_eq!(ret("dart", "Tool make() => Tool()"), Some("Tool"));
        assert_eq!(ret("dart", "Future<Tool> load() async"), None);
        assert_eq!(ret("groovy", "def dyn()"), None);
        assert_eq!(ret("groovy", "static Tool make()"), Some("Tool"));
        assert_eq!(ret("cpp", "static const Other& other()"), Some("Other"));
        assert_eq!(ret("cpp", "Tool* Factory::make(int n)"), Some("Tool"));
        assert_eq!(ret("cpp", "ns::Gear *gear()"), Some("Gear"));
        assert_eq!(ret("cpp", "auto make() -> Tool"), Some("Tool"));
        assert_eq!(ret("cpp", "Factory::Factory(int n)"), None);
        assert_eq!(ret("objc", "+ (Tool *)make"), Some("Tool"));
        assert_eq!(ret("objc", "- (void)work"), None);
        // Not a type-first language: the name-first readers apply.
        assert_eq!(ret("kotlin", "fun make(): Tool"), Some("Tool"));
    }

    /// WS23 gap 26: a receiver written as a bare call names its callee;
    /// a member call, a construction-shaped text with trailing text, or a
    /// chained call does not.
    #[test]
    fn call_result_receivers_name_their_callee() {
        assert_eq!(call_result_callee("java", "make()"), Some("make"));
        assert_eq!(call_result_callee("csharp", "Make(a, (b))"), Some("Make"));
        assert_eq!(call_result_callee("java", "a.make()"), None);
        assert_eq!(call_result_callee("java", "make().other()"), None);
        assert_eq!(call_result_callee("java", "(make())"), None);
        assert_eq!(call_result_callee("objc", "[F make]"), Some("make"));
        assert_eq!(call_result_callee("objc", "[F make:x]"), None);
    }

    /// WS23 gap 10: a Go receiver and same-package parameters are typed
    /// name-first. Predeclared types, type parameters, composite types
    /// and `_` type nothing.
    #[test]
    fn go_receivers_and_bare_parameter_types_are_read_name_first() {
        let read = |sig: &str| -> Vec<(String, String)> {
            go_param_types(&mk_def("main.f", sig, 0, 100))
                .into_iter()
                .map(|(_, n, t)| (n, t))
                .collect()
        };
        let pair = |n: &str, t: &str| (n.to_string(), t.to_string());
        assert_eq!(read("func (c client) Ping()"), vec![pair("c", "client")]);
        assert_eq!(
            read("func (b *Box[T]) Get(x T, e error, s string) T"),
            vec![pair("b", "Box")]
        );
        assert_eq!(
            read("func Map[T any, U Shape](xs []T, f func(T) U, u U, k Key) U"),
            vec![pair("k", "Key")]
        );
        assert_eq!(
            read(
                "func f(_ *Server, m map[string]Server, ch chan Server, i interface{ zip() })"
            ),
            Vec::<(String, String)>::new()
        );
        assert_eq!(
            read("func (*Server) Anon(p *Peer)"),
            vec![pair("p", "Peer")]
        );
    }

    /// FINDINGS A5, Go: `r := jobs.NewRunner()` types `r` only where that
    /// `:=` is in scope. The same short name in another function is not
    /// that call's result, so it is left as written.
    #[test]
    fn go_package_made_locals_are_scoped_to_their_function() {
        let defs = vec![
            mk_def("main.a", "func a()", 0, 100),
            mk_def("main.b", "func b()", 100, 200),
            mk_def("main.c", "func c()", 200, 300),
        ];
        let call = |byte: u32| RefRecord {
            name: "M".into(),
            receiver_hint: "r".into(),
            site_line: 1,
            site_byte: byte,
            ..Default::default()
        };
        let mut facts = mk_facts(defs, vec![call(50), call(150), call(250)]);
        facts.language = "go".into();
        facts.local_types = vec![
            LocalType {
                var_name: "r".into(),
                type_name: "jobs.NewRunner()".into(),
                scope_byte: 10,
                type_module: String::new(),
            },
            LocalType {
                var_name: "r".into(),
                type_name: "other.Open()".into(),
                scope_byte: 110,
                type_module: String::new(),
            },
        ];
        propagate_types(&mut facts);
        let got: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(got, vec!["jobs.NewRunner()", "other.Open()", "r"]);
    }

    /// WS27: a Groovy `def` field holding a bare call's result (`def
    /// property = make()`, a declaration no local binding records) types
    /// its name in every method where no local or parameter of that name
    /// is in scope; a parameter of the name hides it.
    #[test]
    fn groovy_def_field_types_its_name_where_no_local_hides_it() {
        let defs = vec![
            mk_def("make", "Tool make()", 0, 20),
            mk_def("m1", "def m1()", 50, 150),
            mk_def("m2", "def m2(property)", 150, 250),
        ];
        let call = |byte: u32| RefRecord {
            name: "go".into(),
            receiver_hint: "property".into(),
            site_line: 1,
            site_byte: byte,
            ..Default::default()
        };
        let mut facts = mk_facts(defs, vec![call(100), call(200)]);
        facts.language = "groovy".into();
        facts.local_types = vec![LocalType {
            var_name: "property".into(),
            type_name: "make()".into(),
            scope_byte: 30,
            type_module: String::new(),
        }];
        facts.locals = vec![cgg_core::LocalBinding {
            name: "property".into(),
            start_byte: 150,
            end_byte: 250,
            decl_byte: 150,
            param: true,
        }];
        propagate_types(&mut facts);
        let got: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(got, vec!["Tool", "property"]);
        assert!(facts.references[0].weak_receiver_type, "a guess");
    }

    /// WS27: `v := f()` with `f` a local in scope calls a function
    /// value: its `f()` reading is dropped; `c := g()` with no local `g`
    /// keeps its own.
    #[test]
    fn go_call_result_through_a_local_is_dropped() {
        let mut facts = mk_facts(vec![mk_def("main.h", "func h()", 0, 200)], vec![]);
        facts.language = "go".into();
        let lt = |v: &str, ty: &str, at: u32| LocalType {
            var_name: v.into(),
            type_name: ty.into(),
            scope_byte: at,
            type_module: String::new(),
        };
        facts.local_types = vec![lt("v", "f()", 60), lt("c", "g()", 80)];
        facts.locals = vec![cgg_core::LocalBinding {
            name: "f".into(),
            start_byte: 40,
            end_byte: 200,
            decl_byte: 20,
            param: false,
        }];
        drop_go_calls_through_locals(&mut facts, &|_| true);
        let got: Vec<&str> = facts
            .local_types
            .iter()
            .map(|l| l.var_name.as_str())
            .collect();
        assert_eq!(got, vec!["c"]);
    }

    /// WS27: a Go receiver retyped from a declaration is marked, so a
    /// local named like the type's package (the parameter `pubsub
    /// pubsub.PS` itself, or another one) does not hide the package.
    #[test]
    fn go_receiver_retyped_under_its_own_name_is_marked() {
        let defs = vec![mk_def(
            "main.f",
            "func f(pubsub pubsub.PS, s *Server)",
            0,
            100,
        )];
        let call = |recv: &str, byte: u32| RefRecord {
            name: "M".into(),
            receiver_hint: recv.into(),
            site_line: 1,
            site_byte: byte,
            ..Default::default()
        };
        let mut facts = mk_facts(defs, vec![call("pubsub", 50), call("s", 60)]);
        facts.language = "go".into();
        propagate_types(&mut facts);
        let got: Vec<(&str, bool)> = facts
            .references
            .iter()
            .map(|r| (r.receiver_hint.as_str(), r.retyped_receiver))
            .collect();
        assert_eq!(got, vec![("pubsub.PS", true), ("Server", true)]);
    }

    /// R1: a Go value made through a package is typed from the end of its
    /// `:=` (the right side's `pp` is still the package) to the end of its
    /// block (a sibling block's `pp.New()` is the package again). A
    /// variable's existing file-wide reading is untouched.
    #[test]
    fn go_package_made_locals_respect_declaration_and_block() {
        let defs = vec![mk_def("main.f", "func f()", 0, 300)];
        let call = |byte: u32| RefRecord {
            name: "M".into(),
            receiver_hint: "pp".into(),
            site_line: 1,
            site_byte: byte,
            ..Default::default()
        };
        let mut facts = mk_facts(defs, vec![call(40), call(80), call(150)]);
        facts.language = "go".into();
        facts.local_types = vec![
            // `pp, err := pp.New()` spanning 30..60, in a block ending at 100.
            LocalType {
                var_name: "pp".into(),
                type_name: "pp.New()".into(),
                scope_byte: 60,
                type_module: String::new(),
            },
            LocalType {
                var_name: "pp".into(),
                type_name: String::new(),
                scope_byte: 100,
                type_module: String::new(),
            },
        ];
        propagate_types(&mut facts);
        let got: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(got, vec!["pp", "pp.New()", "pp"]);
    }

    /// WS19 gap 4: the return-type map is keyed by language and name,
    /// and a name is typed only when every definition of it in the
    /// language declares the same type. It used to be keyed by the bare
    /// name, first definition wins: a Swift `make() -> Service` typed a
    /// Python `service = make()`, and of two Python `make`s whichever was
    /// read first decided for both.
    #[test]
    fn the_return_type_map_is_per_language_and_needs_agreement() {
        let file = |id: u32, lang: &str, defs: Vec<DefRecord>| {
            let mut f =
                FileFacts::new(FileId::new(id), PathBuf::from(format!("f{id}")), lang);
            f.definitions = defs;
            f
        };
        let all = vec![
            file(
                0,
                "swift",
                vec![mk_def("make", "func make() -> Service", 0, 10)],
            ),
            file(
                1,
                "python",
                vec![mk_def("make", "def make() -> Worker", 0, 10)],
            ),
            file(
                2,
                "python",
                vec![mk_def("make", "def make() -> Service", 0, 10)],
            ),
            file(
                3,
                "python",
                vec![mk_def("load", "def load() -> Config", 0, 10)],
            ),
            file(
                4,
                "python",
                vec![mk_def("load", "def load() -> Config", 0, 10)],
            ),
            // An untyped definition leaves the name's type unknown.
            file(5, "rust", vec![mk_def("open", "fn open() -> Conn", 0, 10)]),
            file(6, "rust", vec![mk_def("open", "fn open()", 0, 10)]),
        ];
        let map = build_return_type_map(&all);
        assert_eq!(map.get(&("swift", "make")), Some(&"Service"));
        assert_eq!(map.get(&("python", "make")), None, "{map:?}");
        assert_eq!(map.get(&("python", "load")), Some(&"Config"));
        assert_eq!(map.get(&("rust", "open")), None, "{map:?}");
    }

    /// WS19 gap 4: a receiver is typed only from its own language's
    /// functions, and a function the calling file defines is read from
    /// that definition, not the run-wide map. Near miss: a name only
    /// another file of the language defines still types it.
    #[test]
    fn strategy_four_reads_the_callers_language_and_file_first() {
        let mut ret: HashMap<(&str, &str), &str> = HashMap::new();
        ret.insert(("swift", "make"), "Service");
        ret.insert(("python", "build"), "Service");
        let index = ReturnTypeIndex::build(&ret);
        let call = |name: &str, recv: &str, at: u32| RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            site_byte: at,
            ..Default::default()
        };
        let run = |own: Vec<DefRecord>, called: &str| {
            let mut defs = vec![mk_def("main", "def main()", 0, 100)];
            defs.extend(own);
            let mut facts =
                mk_facts(defs, vec![call(called, "", 10), call("run", "service", 20)]);
            facts.language = "python".into();
            propagate_types_with_returns(&mut facts, &index);
            (
                facts.references[1].receiver_hint.clone(),
                facts.references[1].weak_receiver_type,
            )
        };
        // Swift's `make` says nothing about a Python call of `make`.
        assert_eq!(run(vec![], "make").0, "service");
        // Python's `build` does (weakly, as ever).
        assert_eq!(run(vec![], "build"), ("Service".to_string(), true));
        // The file's own untyped `build` is the one it calls.
        let own = mk_def("build", "def build()", 200, 300);
        assert_eq!(run(vec![own], "build").0, "service");
        // The file's own typed `make` types it.
        let own = mk_def("make", "def make() -> Service", 200, 300);
        assert_eq!(run(vec![own], "make"), ("Service".to_string(), true));
    }

    /// FINDINGS R14: an Erlang receiver is the module of `m:f(…)`; the
    /// return-type heuristic that turns a `file` receiver into a `File`
    /// some function returns never applies to it. The near miss: the same
    /// shape in another language is still rewritten.
    #[test]
    fn erlang_module_receivers_are_never_typed() {
        let mut ret: HashMap<(&str, &str), &str> = HashMap::new();
        ret.insert(("erlang", "file"), "File");
        ret.insert(("python", "file"), "File");
        let index = ReturnTypeIndex::build(&ret);
        for (lang, want) in [("erlang", "file"), ("python", "File")] {
            let defs = vec![mk_def("m:run", "run(Fd) -> ok", 0, 100)];
            let refs = vec![
                RefRecord {
                    name: "file".into(),
                    site_byte: 10,
                    ..Default::default()
                },
                RefRecord {
                    name: "file:position".into(),
                    receiver_hint: "file".into(),
                    site_byte: 20,
                    ..Default::default()
                },
            ];
            let mut facts = mk_facts(defs, refs);
            facts.language = lang.into();
            propagate_types_with_returns(&mut facts, &index);
            assert_eq!(facts.references[1].receiver_hint, want, "{lang}");
        }
    }

    /// WS26: the return-type heuristic types a receiver by a function
    /// called earlier in the file. A value reference to that function
    /// (`mapT(mapEntry)`) calls nothing, so it types nothing; the call
    /// itself still does.
    #[test]
    fn a_value_reference_is_not_a_call_for_the_return_type_heuristic() {
        let mut ret: HashMap<(&str, &str), &str> = HashMap::new();
        ret.insert(("python", "make_entry"), "Entry");
        let index = ReturnTypeIndex::build(&ret);
        for (value_ref, want) in [(true, "entry"), (false, "Entry")] {
            let defs = vec![mk_def("run", "def run()", 0, 100)];
            let refs = vec![
                RefRecord {
                    name: "make_entry".into(),
                    site_byte: 10,
                    value_ref,
                    ..Default::default()
                },
                RefRecord {
                    name: "save".into(),
                    receiver_hint: "entry".into(),
                    site_byte: 20,
                    ..Default::default()
                },
            ];
            let mut facts = mk_facts(defs, refs);
            facts.language = "python".into();
            propagate_types_with_returns(&mut facts, &index);
            assert_eq!(facts.references[1].receiver_hint, want, "{value_ref}");
        }
    }

    #[test]
    fn param_type_rewrites_receiver() {
        let defs = vec![
            mk_def("Foo::run", "fn run(&self)", 0, 100),
            mk_def("main", "fn main(svc: Service)", 100, 200),
        ];
        let refs = vec![RefRecord {
            name: "run".into(),
            receiver_hint: "svc".into(),
            site_line: 5,
            site_byte: 150,
            ..Default::default()
        }];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "Service");
    }

    #[test]
    fn cpp_pointer_and_reference_params_use_the_nominal_type() {
        let defs = vec![mk_def(
            "shout",
            "void shout(const StreamOutput *stream, Module* module, ConfigValue &result)",
            0,
            120,
        )];
        let refs = vec![
            RefRecord {
                name: "printf".into(),
                receiver_hint: "stream".into(),
                site_line: 2,
                site_byte: 40,
                ..Default::default()
            },
            RefRecord {
                name: "add_module".into(),
                receiver_hint: "module".into(),
                site_line: 3,
                site_byte: 60,
                ..Default::default()
            },
            RefRecord {
                name: "as_bool".into(),
                receiver_hint: "result".into(),
                site_line: 4,
                site_byte: 80,
                ..Default::default()
            },
        ];
        let mut facts = mk_facts(defs, refs);
        facts.language = "cpp".into();
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "StreamOutput");
        assert_eq!(facts.references[1].receiver_hint, "Module");
        assert_eq!(facts.references[2].receiver_hint, "ConfigValue");
    }

    #[test]
    fn cpp_field_chain_rewrites_to_the_field_type() {
        let defs = vec![mk_def("Kernel::add_module", "void add_module(int)", 0, 100)];
        let refs = vec![
            RefRecord {
                name: "printf".into(),
                receiver_hint: "kernel->streams".into(),
                site_line: 2,
                site_byte: 40,
                ..Default::default()
            },
            RefRecord {
                name: "printf".into(),
                receiver_hint: "this->streams".into(),
                site_line: 3,
                site_byte: 20,
                ..Default::default()
            },
        ];
        let mut facts = mk_facts(defs, refs);
        facts.language = "cpp".into();
        facts.local_types.push(cgg_core::LocalType {
            var_name: "kernel".into(),
            type_name: "Kernel".into(),
            scope_byte: 0,
            type_module: String::new(),
        });
        let mut fields: HashMap<String, HashMap<String, String>> = HashMap::new();
        fields
            .entry("Kernel".into())
            .or_default()
            .insert("streams".into(), "StreamOutput".into());
        propagate_types_with_fields(
            &mut facts,
            &ReturnTypeIndex::default(),
            &fields,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(facts.references[0].receiver_hint, "StreamOutput");
        assert_eq!(facts.references[1].receiver_hint, "StreamOutput");
    }

    #[test]
    fn locals_of_the_same_name_are_scoped_to_the_enclosing_function() {
        let defs = vec![
            mk_def("a", "void a()", 0, 50),
            mk_def("b", "void b()", 50, 100),
        ];
        let refs = vec![
            RefRecord {
                name: "printf".into(),
                receiver_hint: "stream".into(),
                site_line: 2,
                site_byte: 20,
                ..Default::default()
            },
            RefRecord {
                name: "add_module".into(),
                receiver_hint: "stream".into(),
                site_line: 6,
                site_byte: 70,
                ..Default::default()
            },
        ];
        let mut facts = mk_facts(defs, refs);
        facts.language = "cpp".into();
        facts.local_types.push(cgg_core::LocalType {
            var_name: "stream".into(),
            type_name: "StreamOutput".into(),
            scope_byte: 10,
            type_module: String::new(),
        });
        facts.local_types.push(cgg_core::LocalType {
            var_name: "stream".into(),
            type_name: "Kernel".into(),
            scope_byte: 60,
            type_module: String::new(),
        });
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "StreamOutput");
        assert_eq!(facts.references[1].receiver_hint, "Kernel");
    }

    /// The corpus-wide regression the scoping caused when it ran for every
    /// language: PHP alone lost 8,142 typed-receiver edges. Outside C++ the
    /// file-wide, last-write-wins lookup stays exactly as it was.
    #[test]
    fn locals_outside_cpp_keep_the_file_wide_lookup() {
        let defs = vec![
            mk_def("a", "void a()", 0, 50),
            mk_def("b", "void b()", 50, 100),
        ];
        let refs = vec![
            RefRecord {
                name: "printf".into(),
                receiver_hint: "stream".into(),
                site_line: 2,
                site_byte: 20,
                ..Default::default()
            },
            RefRecord {
                name: "add_module".into(),
                receiver_hint: "stream".into(),
                site_line: 6,
                site_byte: 70,
                ..Default::default()
            },
        ];
        let mut facts = mk_facts(defs, refs);
        // Rust is scoped too since its `scope_byte` is the `let` itself
        // (`rust_locals_resolve_to_the_let_in_scope`); this guards the rest.
        facts.language = "java".into();
        facts.local_types.push(cgg_core::LocalType {
            var_name: "stream".into(),
            type_name: "StreamOutput".into(),
            scope_byte: 10,
            type_module: String::new(),
        });
        facts.local_types.push(cgg_core::LocalType {
            var_name: "stream".into(),
            type_name: "Kernel".into(),
            scope_byte: 60,
            type_module: String::new(),
        });
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "Kernel");
        assert_eq!(facts.references[1].receiver_hint, "Kernel");
    }

    #[test]
    fn cpp_object_like_macros_type_as_their_expansion() {
        let defs = vec![mk_def("init", "void init()", 0, 200)];
        let refs = vec![
            RefRecord {
                name: "add_module".into(),
                receiver_hint: "THEKERNEL".into(),
                site_line: 2,
                site_byte: 40,
                ..Default::default()
            },
            RefRecord {
                name: "printf".into(),
                receiver_hint: "THEKERNEL->streams".into(),
                site_line: 3,
                site_byte: 60,
                ..Default::default()
            },
            RefRecord {
                name: "on_idle".into(),
                receiver_hint: "THEROBOT".into(),
                site_line: 4,
                site_byte: 80,
                ..Default::default()
            },
        ];
        let mut facts = mk_facts(defs, refs);
        facts.language = "cpp".into();
        let mut fields: HashMap<String, HashMap<String, String>> = HashMap::new();
        fields
            .entry("Kernel".into())
            .or_default()
            .insert("instance".into(), "Kernel".into());
        fields
            .entry("Kernel".into())
            .or_default()
            .insert("streams".into(), "StreamOutput".into());
        fields
            .entry("Kernel".into())
            .or_default()
            .insert("robot".into(), "Robot".into());
        let mut replacements = HashMap::new();
        replacements.insert("THEKERNEL".into(), "Kernel::instance".into());
        replacements.insert("THEROBOT".into(), "THEKERNEL->robot".into());
        let macros = resolve_macro_types(&replacements, &fields);
        assert_eq!(macros.get("THEKERNEL").map(String::as_str), Some("Kernel"));
        assert_eq!(macros.get("THEROBOT").map(String::as_str), Some("Robot"));
        propagate_types_with_fields(
            &mut facts,
            &ReturnTypeIndex::default(),
            &fields,
            &macros,
            &HashMap::new(),
        );
        assert_eq!(facts.references[0].receiver_hint, "Kernel");
        assert_eq!(facts.references[1].receiver_hint, "StreamOutput");
        assert_eq!(facts.references[2].receiver_hint, "Robot");
    }

    #[test]
    fn java_style_type_first_param() {
        let defs = vec![
            mk_def("Helper.add", "public int add(int a)", 0, 50),
            mk_def("Main.run", "public void run(Helper h)", 50, 150),
        ];
        let refs = vec![RefRecord {
            name: "add".into(),
            receiver_hint: "h".into(),
            site_line: 3,
            site_byte: 100,
            ..Default::default()
        }];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "Helper");
    }

    /// `(name, type)` pairs `collect_param_types` reads off `sig` in `lang`.
    fn lang_params(lang: &str, sig: &str) -> Vec<(String, String)> {
        let d = mk_def("f", sig, 0, 10);
        collect_param_types(&d, lang)
            .into_iter()
            .map(|(_, n, t)| (n, t))
            .collect()
    }

    /// FINDINGS C3: an optional, nullable or forward-referenced annotation
    /// types the parameter as the class it names; a union of two real
    /// types leaves it untyped (never its first member).
    #[test]
    fn optional_and_nullable_parameters_are_their_type() {
        assert_eq!(
            lang_params(
                "python",
                "def f(a: Optional[Foo], b: Foo | None, c: \"Foo\", d: Union[Foo, None], \
                 e: typing.Optional[Foo] = None, g: Foo = None, h: Foo | Bar, i: Union[Foo, Bar])"
            ),
            pairs(&[
                ("a", "Foo"),
                ("b", "Foo"),
                ("c", "Foo"),
                ("d", "Foo"),
                ("e", "Foo"),
                ("g", "Foo"),
            ])
        );
        assert_eq!(
            lang_params(
                "typescript",
                "function f(a: Foo | undefined, b?: Foo, c: null | Foo, d: Foo | Bar, e: Foo = new Foo())"
            ),
            pairs(&[("a", "Foo"), ("b", "Foo"), ("c", "Foo"), ("e", "Foo")])
        );
        assert_eq!(
            lang_params("kotlin", "fun f(a: Foo?, b: List<Foo>?)"),
            pairs(&[("a", "Foo"), ("b", "List")])
        );
        assert_eq!(
            lang_params("swift", "func f(a: Foo?, b: Foo!, with c: Optional<Foo>)"),
            pairs(&[("a", "Foo"), ("b", "Foo"), ("c", "Foo")])
        );
        assert_eq!(
            lang_params("scala", "def f(a: Foo | Null, b: Foo | Bar)"),
            pairs(&[("a", "Foo")])
        );
        // Near miss: a container is the container, not its element.
        assert_eq!(
            lang_params("python", "def f(a: list[Foo], b: Optional[list[Foo]])"),
            pairs(&[("a", "list"), ("b", "list")])
        );
    }

    #[test]
    fn nullable_type_first_parameters_are_their_type() {
        assert_eq!(
            lang_params(
                "csharp",
                "void F(Foo? a, Nullable<Pt> b, ref Foo c, this Foo d, Foo e = null)"
            ),
            pairs(&[
                ("a", "Foo"),
                ("b", "Pt"),
                ("c", "Foo"),
                ("d", "Foo"),
                ("e", "Foo")
            ])
        );
        assert_eq!(
            lang_params(
                "php",
                "function f(?Foo $a, Foo|null $b, null|Foo $c, Foo|Bar $d, private ?Foo $e)"
            ),
            pairs(&[("$a", "Foo"), ("$b", "Foo"), ("$c", "Foo"), ("$e", "Foo")])
        );
        assert_eq!(
            lang_params("dart", "void f(Foo? a, {required Foo b, Foo? c})"),
            pairs(&[("a", "Foo"), ("b", "Foo"), ("c", "Foo")])
        );
        assert_eq!(
            lang_params(
                "java",
                "void f(@Nullable Foo a, final @NonNull Bar b, int c)"
            ),
            pairs(&[("a", "Foo"), ("b", "Bar")])
        );
    }

    #[test]
    fn optional_return_types_are_their_type() {
        assert_eq!(
            extract_return_type("python", "def f() -> Optional[Foo]"),
            Some("Foo")
        );
        assert_eq!(
            extract_return_type("python", "def f() -> \"Foo\""),
            Some("Foo")
        );
        assert_eq!(
            extract_return_type("python", "def f() -> Foo | None"),
            Some("Foo")
        );
        assert_eq!(
            extract_return_type("swift", "func f() -> Foo?"),
            Some("Foo")
        );
        assert_eq!(
            extract_return_type("kotlin", "fun f(): Foo? = null"),
            Some("Foo")
        );
        assert_eq!(
            extract_return_type("typescript", "function f(): Foo | undefined"),
            Some("Foo")
        );
        assert_eq!(
            extract_return_type("php", "function f(): ?Foo"),
            Some("Foo")
        );
        // Near misses: a union of two real types is not its first member;
        // a container is the container; Rust keeps its wrapper reading.
        assert_eq!(
            extract_return_type("typescript", "function f(): Foo | Bar"),
            None
        );
        assert_eq!(
            extract_return_type("python", "def f() -> List[Foo]"),
            Some("List")
        );
        assert_eq!(extract_return_type("python", "def f() -> None"), None);
        assert_eq!(
            extract_return_type("rust", "fn f() -> Result<Config, Error>"),
            Some("Result")
        );
    }

    #[test]
    fn a_typed_closure_parameter_types_its_receiver_only_in_the_closure() {
        let defs = vec![mk_def("Main.run", "void run(Bar x)", 0, 200)];
        let refs = vec![
            RefRecord {
                name: "go".into(),
                receiver_hint: "x".into(),
                site_byte: 50,
                ..Default::default()
            },
            RefRecord {
                name: "go".into(),
                receiver_hint: "x".into(),
                site_byte: 150,
                ..Default::default()
            },
        ];
        let mut facts = mk_facts(defs, refs);
        facts.language = "dart".into();
        facts.scoped_types.push(cgg_core::ScopedType {
            name: "x".into(),
            type_name: "Foo".into(),
            start_byte: 40,
            end_byte: 80,
        });
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "Foo");
        // Outside the closure, the method's own parameter.
        assert_eq!(facts.references[1].receiver_hint, "Bar");
    }

    fn closure_file(
        lang: &str,
        defs: Vec<DefRecord>,
        callee: &str,
        n: usize,
    ) -> FileFacts {
        let mut f = mk_facts(defs, Vec::new());
        f.language = lang.into();
        f.closure_args.push(cgg_core::ClosureArg {
            callee: callee.into(),
            arg_index: 0,
            params: (0..n).map(|i| format!("p{i}")).collect(),
            start_byte: 1000,
            end_byte: 1100,
        });
        f
    }

    fn scoped_of(f: &FileFacts) -> Vec<(String, String)> {
        f.scoped_types
            .iter()
            .map(|s| (s.name.clone(), s.type_name.clone()))
            .collect()
    }

    #[test]
    fn an_untyped_closure_takes_the_callees_declared_callback_types() {
        let mut all = vec![
            closure_file(
                "scala",
                vec![mk_def(
                    "withTempDir",
                    "def withTempDir(f: File => Unit): Unit",
                    0,
                    50,
                )],
                "withTempDir",
                1,
            ),
            closure_file(
                "dart",
                vec![mk_def(
                    "pair",
                    "void pair(void Function(Foo a, Bar b) cb)",
                    0,
                    50,
                )],
                "pair",
                2,
            ),
            closure_file(
                "csharp",
                vec![mk_def("Map", "R Map<R>(Func<Foo, R> f)", 0, 50)],
                "Map",
                1,
            ),
            // Near misses: a type parameter, a top type, an arity that does
            // not match, and two overloads that disagree.
            closure_file(
                "scala",
                vec![mk_def("each", "def each[T](f: T => Unit): Unit", 0, 50)],
                "each",
                1,
            ),
            closure_file(
                "scala",
                vec![mk_def("anyOf", "def anyOf(f: Any => Unit): Unit", 0, 50)],
                "anyOf",
                1,
            ),
            closure_file(
                "dart",
                vec![mk_def("one", "void one(void Function(Foo) cb)", 0, 50)],
                "one",
                2,
            ),
            closure_file(
                "csharp",
                vec![
                    mk_def("Run", "void Run(Action<Foo> f)", 0, 50),
                    mk_def("Run", "void Run(Action<Bar> f)", 60, 90),
                ],
                "Run",
                1,
            ),
        ];
        settle_closure_args(&mut all);
        assert_eq!(scoped_of(&all[0]), pairs(&[("p0", "File")]));
        assert_eq!(scoped_of(&all[1]), pairs(&[("p0", "Foo"), ("p1", "Bar")]));
        assert_eq!(scoped_of(&all[2]), pairs(&[("p0", "Foo")]));
        for f in &all[3..] {
            assert_eq!(
                scoped_of(f),
                Vec::<(String, String)>::new(),
                "{:?}",
                f.closure_args
            );
        }
    }

    /// `(name, type)` pairs `collect_param_types` reads off `sig`.
    fn params(sig: &str, cpp: bool, rust: bool) -> Vec<(String, String)> {
        let d = mk_def("f", sig, 0, 10);
        let lang = match (cpp, rust) {
            (true, _) => "cpp",
            (_, true) => "rust",
            _ => "java",
        };
        collect_param_types(&d, lang)
            .into_iter()
            .map(|(_, n, t)| (n, t))
            .collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(n, t)| ((*n).to_string(), (*t).to_string()))
            .collect()
    }

    #[test]
    fn a_generic_parameter_is_its_generic_type_not_an_argument() {
        // FINDINGS A2: the list was split on every comma, so the piece
        // after the comma inside `<…>` read as a parameter of the
        // argument's type — `h` typed `Handler`, `r` typed `Integer`.
        // Java / C# (type-first).
        assert_eq!(
            params(
                "void lookup(Map<String, Handler> h, Helper x)",
                false,
                false
            ),
            pairs(&[("h", "Map"), ("x", "Helper")])
        );
        assert_eq!(
            params("void g(Repo<String, Integer> r)", false, false),
            pairs(&[("r", "Repo")])
        );
        assert_eq!(
            params(
                "void g(final Box<Map<String, Integer>> b, Crate c)",
                false,
                false
            ),
            pairs(&[("b", "Box"), ("c", "Crate")])
        );
        assert_eq!(
            params(
                "void Lookup(Dictionary<string, Handler> handlers)",
                false,
                false
            ),
            pairs(&[("handlers", "Dictionary")])
        );
        // `name: Type` languages already cut at `<`; the phantom second
        // piece is gone, and a function type's own parameters (`b: B`)
        // are not this function's.
        assert_eq!(
            params(
                "function f(handlers: Map<string, Handler>, cb: (a: A, b: B) => void, x: Foo)",
                false,
                false
            ),
            pairs(&[("handlers", "Map"), ("cb", "(a: A"), ("x", "Foo")])
        );
        // A comma or bracket inside a string default splits nothing.
        assert_eq!(
            params(
                "def f(self, m: Dict[str, Foo], sep=\",<\", y: Bar)",
                false,
                false
            ),
            pairs(&[("m", "Dict"), ("y", "Bar")])
        );
    }

    #[test]
    fn a_cpp_template_parameter_is_never_typed_as_its_argument() {
        // `std::map<std::string, Handler>` used to type `handlers` as
        // `Handler>` (the piece after the comma). A class template is its
        // own type; what `->` reaches through it is a separate `#deref`
        // entry, read only for `p->f()`.
        assert_eq!(
            params("void f(QMap<Key, Handler> handlers, Widget w)", true, false),
            pairs(&[
                ("handlers#deref", "Key"),
                ("handlers", "QMap"),
                ("w", "Widget")
            ])
        );
        assert_eq!(
            params("void f(vector<Widget> ws)", true, false),
            pairs(&[("ws#deref", "Widget")])
        );
        assert_eq!(
            params(
                "void f(unique_ptr<Handler> h, const sk_sp<Kernel>& k, QSharedPointer<Kernel> q)",
                true,
                false
            ),
            pairs(&[
                ("h#deref", "Handler"),
                ("k#deref", "Kernel"),
                ("q#deref", "Kernel"),
                ("q", "QSharedPointer"),
            ])
        );
        // A raw pointer to a template: `->` reaches the template itself.
        assert_eq!(
            params("void f(QMap<Key, Handler>* m)", true, false),
            pairs(&[("m", "QMap")])
        );
        // The scope path is read outside the argument list.
        assert_eq!(nominal_type_token("Foo<Bar>::Inner&"), Some("Inner"));
        assert_eq!(nominal_type_token("std::map<std::string, Handler>"), None);
        assert_eq!(nominal_type_token("std::shared_ptr<const Robot>"), None);
        assert_eq!(nominal_type_token("const Robot"), Some("Robot"));
    }

    #[test]
    fn a_cpp_arrow_call_reaches_the_pointee_and_a_dot_call_the_template() {
        let defs = vec![mk_def(
            "run",
            "void run(sk_sp<DisplayList> dl, QSharedPointer<Kernel> k)",
            0,
            200,
        )];
        let call = |name: &str, recv: &str, byte: u32, arrow: bool| RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            site_line: 2,
            site_byte: byte,
            arrow,
            ..Default::default()
        };
        let refs = vec![
            call("Dispatch", "dl", 40, true),
            call("reset", "dl", 60, false),
            call("start", "k", 80, true),
            call("data", "k", 100, false),
        ];
        let mut facts = mk_facts(defs, refs);
        facts.language = "cpp".into();
        propagate_types(&mut facts);
        let hints: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        // `dl.reset()` is the smart pointer's own method: left untyped,
        // never read as `DisplayList::reset`.
        assert_eq!(hints, vec!["DisplayList", "dl", "Kernel", "QSharedPointer"]);
    }

    #[test]
    fn rust_parameters_split_only_between_parameters() {
        // A wrapper chain whose innermost type has two arguments used to
        // be cut inside it, leaving `Arc` (not even unwrapped).
        assert_eq!(
            params(
                "fn f(s: Arc<RwLock<HashMap<String, Session>>>, cb: impl Fn(A, B) -> C, h: &Helper)",
                false,
                true
            ),
            pairs(&[
                ("s#guard", "HashMap"),
                ("s", "HashMap"),
                ("cb", "Fn(A"),
                ("h", "Helper"),
            ])
        );
        // Lifetimes are not quotes.
        assert_eq!(
            params("fn f<'a>(x: &'a Foo<'a, T>, y: Bar)", false, true),
            pairs(&[("x", "Foo"), ("y", "Bar")])
        );
    }

    #[test]
    fn plain_parameter_lists_are_unchanged() {
        // Near miss: no brackets, nothing to respect.
        assert_eq!(
            params("public void run(Service x, final Helper y)", false, false),
            pairs(&[("x", "Service"), ("y", "Helper")])
        );
        assert_eq!(
            params("fun run(x: Service, y: Helper)", false, false),
            pairs(&[("x", "Service"), ("y", "Helper")])
        );
        assert_eq!(
            params(
                "void shout(const StreamOutput *stream, Module* module)",
                true,
                false
            ),
            pairs(&[("stream", "StreamOutput"), ("module", "Module")])
        );
    }

    #[test]
    fn the_parameter_list_is_found_behind_annotations() {
        // An annotation's argument list used to open the "parameter list".
        assert_eq!(
            param_list(
                "@SuppressWarnings(\"x\") private <T> Object f(Object a, AttributeEntry<T> e)"
            ),
            Some("Object a, AttributeEntry<T> e")
        );
        assert_eq!(
            params(
                "@SuppressWarnings(\"deprecation\") private <T> Object f(Object a, AttributeEntry<T> entry)",
                false,
                false
            ),
            pairs(&[("a", "Object"), ("entry", "AttributeEntry")])
        );
        assert_eq!(
            param_list("@get:JvmName(\"y\") @Deprecated(\"(z\") fun g(x: Foo)"),
            Some("x: Foo")
        );
        assert_eq!(
            param_list("[HttpGet(\"{id}\")] public IActionResult Get(int id)"),
            Some("int id")
        );
        assert_eq!(
            param_list("fn f<'a>(x: &'a Foo) -> impl Fn(A)"),
            Some("x: &'a Foo")
        );
        assert_eq!(
            param_list("pub(crate) async fn f(h: &Helper, c: &Data<Ctx>)"),
            Some("h: &Helper, c: &Data<Ctx>")
        );
        assert_eq!(param_list("pub(in crate::a) fn g(x: X)"), Some("x: X"));
        assert_eq!(
            param_list("__attribute__((noinline)) static void h(Foo* f)"),
            Some("Foo* f")
        );
        assert_eq!(
            param_list("def f(self, a=(1, 2), b: Foo = None)"),
            Some("self, a=(1, 2), b: Foo = None")
        );
        // Near miss: no parameter list at all.
        assert_eq!(param_list("class Foo"), None);
    }

    #[test]
    fn dart_named_and_optional_parameter_groups_hold_parameters() {
        assert_eq!(
            params(
                "Foo make(Bar b, {FileSystem fs, Logger? log, Terminal Function(Platform)? t})",
                false,
                false
            ),
            pairs(&[
                ("b", "Bar"),
                ("fs", "FileSystem"),
                ("log", "Logger"),
                ("t", "Terminal")
            ])
        );
        assert_eq!(
            params("void f([Baz z])", false, false),
            pairs(&[("z", "Baz")])
        );
        // Near miss: a destructuring pattern with a type is one parameter.
        assert_eq!(
            params("fn f([a, b]: [u8; 2], c: Cfg)", false, true),
            pairs(&[("c", "Cfg")])
        );
    }

    #[test]
    fn accepts_arity_reads_defaults_varargs_and_packs() {
        let f = |s: &str, n| accepts_arity(s, n);
        // WS28: a C# extension method's `this` parameter is the receiver
        // or the first argument; Kotlin `vararg`; TypeScript `x?:`, rest
        // and `this:`.
        let ext = "public static string Pad(this string s, int n)";
        assert_eq!(f(ext, 1), Some(true));
        assert_eq!(f(ext, 2), Some(true));
        assert_eq!(f(ext, 3), Some(false));
        assert_eq!(f("fun log(vararg xs: Any)", 4), Some(true));
        assert_eq!(f("fun f(a: Int, b: Int = 0, g: () -> Unit)", 2), Some(true));
        assert_eq!(
            f("fun f(a: Int, b: Int = 0, g: () -> Unit)", 1),
            Some(false)
        );
        assert_eq!(f("find(id: string, opts?: FindOptions)", 1), Some(true));
        assert_eq!(f("find(id: string, opts?: FindOptions)", 3), Some(false));
        assert_eq!(
            f("on(this: Emitter, ev: string, ...fns: Fn[])", 1),
            Some(true)
        );
        assert_eq!(f("on(this: Emitter, ev: string)", 2), Some(false));
        // Swift labels pick among same-count overloads.
        let l = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let sl = |s: &str, v: &[&str]| swift_accepts_labels(s, &l(v));
        assert_eq!(sl("init(count: Int)", &["count"]), Some(true));
        assert_eq!(sl("init(data: Data)", &["count"]), Some(false));
        assert_eq!(
            sl("static func removeItem(at url: URL) -> Bool", &["at"]),
            Some(true)
        );
        assert_eq!(
            sl(
                "static func removeItem(atPath path: String) -> Bool",
                &["at"]
            ),
            Some(false)
        );
        assert_eq!(
            sl(
                "init(adapters: [A] = [], retriers: [R] = [], interceptors: [I] = [])",
                &["adapters", "retriers"]
            ),
            Some(true)
        );
        assert_eq!(
            sl("init(adapter: A, retrier: R)", &["adapters", "retriers"]),
            Some(false)
        );
        assert_eq!(
            sl("func f(_ a: Int, b: Int = 0, c: () -> Void)", &["_", "{"]),
            Some(true)
        );
        assert_eq!(
            sl(
                "func log(_ items: Any..., sep: String = \" \")",
                &["_", "_", "sep"]
            ),
            Some(true)
        );
        assert_eq!(sl("func g(x: Int)", &["x", "y"]), Some(false));
        // Near misses: a nullable type is no optional parameter.
        assert_eq!(f("fun g(x: Int?)", 0), Some(false));
        assert_eq!(f("void G(int? x)", 0), Some(false));
        assert_eq!(
            f("public ISE(String formatText, Object... arguments)", 1),
            Some(true)
        );
        // C# `params` takes any count; a default makes a parameter optional.
        assert_eq!(f("public JArray(params object[] content)", 3), Some(true));
        assert_eq!(f("public P(int a, string b = \"x\")", 1), Some(true));
        assert_eq!(f("public P(int a, string b = \"x\")", 3), Some(false));
        assert_eq!(
            f(
                "public ISE(Throwable t, String formatText, Object... arguments)",
                1
            ),
            Some(false)
        );
        assert_eq!(
            f("public CalculatedField(CalculatedField other)", 0),
            Some(false)
        );
        assert_eq!(f("public CalculatedField()", 0), Some(true));
        assert_eq!(
            f(
                "Result status(int status, File content, boolean inline, FileMimeTypes m)",
                2
            ),
            Some(false)
        );
        assert_eq!(
            f("def toSQLValue(v: Int, radix: Int = 10): String", 1),
            Some(true)
        );
        assert_eq!(f("def apply(xs: Int*): Seq[Int]", 4), Some(true));
        assert_eq!(f("def run(implicit ec: Ctx): Unit", 0), Some(true));
        assert_eq!(
            f(
                "int to_buffer(char* first, char* last, T v, fmt f, int p)",
                3
            ),
            Some(false)
        );
        assert_eq!(
            f(
                "template <typename... AV> std::string cat(AV const&... args)",
                7
            ),
            Some(true)
        );
        assert_eq!(f("int f(void)", 0), Some(true));
        assert_eq!(
            f("void g(Map<String, Integer> m, @Ann(x = 1) int y)", 2),
            Some(true)
        );
        assert_eq!(f("def size: Int", 0), None);
    }

    #[test]
    fn java_primitive_array_may_stand_for_a_type_variable() {
        let one = |s: &str| java_param_erasures(s).unwrap().remove(0);
        let distinct = |a: &str, b: &str| one(a).proves_distinct(&one(b));
        // `T` may be `double[]`; never `double`, and `T[]` never `double[]`.
        assert!(!distinct("void f(double[] in)", "void f(T in)"));
        assert!(!distinct("void f(T in)", "void f(double[][] in)"));
        assert!(distinct("void f(double in)", "void f(T in)"));
        assert!(distinct("void f(double[] in)", "void f(T[] in)"));
        // A named type is never a primitive array; two primitives differ.
        assert!(distinct("void f(int[] in)", "void f(java.util.List in)"));
        assert!(distinct("void f(int[] in)", "void f(long[] in)"));
    }

    #[test]
    fn java_param_erasures_keep_only_settled_evidence() {
        let texts = |s: &str| {
            java_param_erasures(s)
                .map(|v| v.into_iter().map(|p| p.text).collect::<Vec<_>>())
        };
        let kinds = |s: &str| {
            java_param_erasures(s).map(|v| {
                v.into_iter()
                    .map(|p| (p.concrete, p.primitive))
                    .collect::<Vec<_>>()
            })
        };
        // Erasure drops type arguments and annotations; varargs is an
        // array; the last whitespace separates the name.
        assert_eq!(
            texts("void f(List<String> v, @NonNull final int[] n)"),
            Some(vec!["List".into(), "int[]".into()])
        );
        assert_eq!(
            texts("void f(String... args)"),
            Some(vec!["String[]".into()])
        );
        assert_eq!(texts("void f()"), Some(vec![]));
        assert_eq!(texts("int f(void)"), Some(vec![]));
        // Array brackets may follow the name: same erasure either way.
        assert_eq!(texts("void f(int x[])"), Some(vec!["int[]".into()]));
        assert_eq!(
            texts("void f(int a[][], String b @A [], List<String> c[])"),
            Some(vec!["int[][]".into(), "String[]".into(), "List[]".into()])
        );
        // A primitive (or its array) is proof; a bare name may be a type
        // variable, so it is not — however long it is.
        assert_eq!(
            kinds("void f(int n, Element e, T[] ts, java.util.List<X> l)"),
            Some(vec![
                (true, true),
                (false, false),
                (false, false),
                (true, false)
            ])
        );
        assert_eq!(
            kinds("void f(java.util.List<String> v)"),
            Some(vec![(true, false)])
        );
        assert_eq!(kinds("void f(boolean[] flags)"), Some(vec![(true, true)]));
        // An unreadable list is `None`; a name with no type is not read.
        assert_eq!(texts("void f"), None);
        assert_eq!(texts("void f(value)"), None);
    }

    #[test]
    fn declared_param_types_drop_annotations_modifiers_and_names() {
        let t = |s: &str| super::declared_param_types(s).unwrap();
        assert_eq!(
            t(
                r#"List<D> read(@QueryParam("q") @DefaultValue("") String q, final Map<String, Integer> m)"#
            ),
            vec!["String", "Map<String,Integer>"]
        );
        assert_eq!(
            t("fun f(a: Int, b: List<String> = listOf())"),
            vec!["Int", "List<String>"]
        );
        assert_eq!(t("void M([FromBody] Dto d, ref int n)"), vec!["Dto", "int"]);
        assert_eq!(t("void none()"), Vec::<String>::new());
    }

    #[test]
    fn split_top_level_respects_brackets_strings_and_arrows() {
        let s = |x: &str, rust: bool| -> Vec<String> {
            split_top_level(x, |c| c == ',', rust)
                .into_iter()
                .map(|p| p.trim().to_string())
                .collect()
        };
        assert_eq!(s("a: A<B, C>, d: D", false), vec!["a: A<B, C>", "d: D"]);
        assert_eq!(s("a: A<B<C, D>>, e", false), vec!["a: A<B<C, D>>", "e"]);
        assert_eq!(s("f: (A, B) -> C, g", true), vec!["f: (A, B) -> C", "g"]);
        assert_eq!(s("f: (a, b) => c, g", false), vec!["f: (a, b) => c", "g"]);
        assert_eq!(s("x = \"a,b\", y", false), vec!["x = \"a,b\"", "y"]);
        assert_eq!(s("x = ',', y", false), vec!["x = ','", "y"]);
        assert_eq!(s("x = a << 2, y", false), vec!["x = a << 2", "y"]);
        assert_eq!(s("x = a > b, y", false), vec!["x = a > b", "y"]);
        assert_eq!(s("x: &'a A, y: &'b B", true), vec!["x: &'a A", "y: &'b B"]);
        assert_eq!(s("x' y, z", false), vec!["x' y", "z"]);
    }

    #[test]
    fn lowercase_variable_matches_type() {
        let defs = vec![
            mk_def("Service.run", "fn run(&self)", 0, 50),
            mk_def("main", "fn main()", 50, 150),
        ];
        let refs = vec![RefRecord {
            name: "run".into(),
            receiver_hint: "service".into(),
            site_line: 3,
            site_byte: 100,
            ..Default::default()
        }];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "Service");
    }

    #[test]
    fn uppercase_receiver_not_rewritten() {
        let defs = vec![mk_def("Foo.bar", "fn bar()", 0, 50)];
        let refs = vec![RefRecord {
            name: "bar".into(),
            receiver_hint: "Foo".into(),
            site_line: 1,
            site_byte: 10,
            ..Default::default()
        }];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        // Already uppercase — should not be touched
        assert_eq!(facts.references[0].receiver_hint, "Foo");
    }

    #[test]
    fn self_not_rewritten() {
        let defs = vec![mk_def("Foo.bar", "fn bar(&self)", 0, 50)];
        let refs = vec![RefRecord {
            name: "baz".into(),
            receiver_hint: "self".into(),
            site_line: 1,
            site_byte: 10,
            ..Default::default()
        }];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "self");
    }

    /// A Rust function's own type parameters with their one real bound,
    /// from the parameter list and the `where` clause together.
    #[test]
    fn rust_function_generic_bounds_join_the_where_clause() {
        let b = |sig: &str| rust_fn_generic_bounds(sig);
        assert_eq!(
            b(
                "pub async fn f<B: Backend + Send, T>(b: &mut B, t: T) -> bool where T: Store"
            ),
            vec![
                ("B".to_string(), Some("Backend".to_string())),
                ("T".to_string(), Some("Store".to_string())),
            ]
        );
        // Two real bounds, a projection bound and a `Self` bound read as
        // none; a function with no list has none.
        assert_eq!(
            b("fn g<B: Backend>(b: B) where B: Audit, B::Item: Clone, Self: Sized"),
            vec![("B".to_string(), None)]
        );
        assert_eq!(
            b("fn h<F: Fn(u32) -> u32, 'a, const N: usize>(f: F)"),
            vec![("F".to_string(), Some("Fn".to_string()))]
        );
        assert!(b("fn plain(x: u32)").is_empty());
    }

    /// A Rust variant binding takes the payload type its variant
    /// declares, and stays untyped when two enums of that name disagree
    /// on it, or none declares the field.
    #[test]
    fn rust_variant_bindings_settle_from_declared_payloads() {
        let payload = |owner: &str, field: &str, ty: &str| cgg_core::FieldType {
            owner: owner.into(),
            field: field.into(),
            type_name: ty.into(),
        };
        let binding = |var: &str, mark: &str| LocalType {
            var_name: var.into(),
            type_name: format!("{}Variant:{mark}", cgg_core::ARG_VAR_PREFIX),
            scope_byte: 0,
            type_module: String::new(),
        };
        let mut a = FileFacts::new(FileId::new(0), PathBuf::from("/t/a.rs"), "rust");
        a.field_types = vec![
            payload("Span::Status", "0", "Status"),
            payload("Cmd::Run", "opts", "Opts"),
        ];
        let mut b = FileFacts::new(FileId::new(1), PathBuf::from("/t/b.rs"), "rust");
        b.field_types = vec![payload("Cmd::Run", "opts", "Settings")];
        b.local_types = vec![
            binding("st", "Span::Status#0"),
            binding("o", "Cmd::Run#opts"),
            binding("x", "Span::Status#1"),
        ];
        let mut all = vec![a, b];
        settle_rust_variant_bindings(&mut all);
        let got: Vec<(&str, &str)> = all[1]
            .local_types
            .iter()
            .map(|l| (l.var_name.as_str(), l.type_name.as_str()))
            .collect();
        assert_eq!(got, vec![("st", "Status")]);
    }

    // F10, annotation side: `parse_colon_param` cut at the first `<`, so
    // `Arc<Mutex<dyn Reporter>>` typed the parameter as `Arc`.
    #[test]
    fn rust_params_see_through_wrapper_chains() {
        let sig = "async fn drive(reporter: Arc<Mutex<dyn Reporter + Send>>, \
                   p: &mut dyn Printer, s: Arc<rules::Scheduler>, n: Box<u32>)";
        let defs = vec![mk_def("app::drive", sig, 0, 400)];
        let r = |name: &str, hint: &str, byte| RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let refs = vec![
            r("update", "reporter", 300),
            r("print", "p", 310),
            r("spawn", "s", 320),
            r("pow", "n", 330),
        ];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        let hints: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(hints, ["Reporter", "Printer", "rules::Scheduler", "n"]);
    }

    // A lock guard derefs to what the lock holds: `reporter.lock()` on
    // `reporter: Arc<Mutex<dyn Reporter>>` is a `Reporter`. A guard taken
    // from something not declared through a lock is left alone.
    #[test]
    fn rust_lock_guards_type_as_their_contents() {
        let sig = "async fn drive(reporter: Arc<Mutex<dyn Reporter>>, file: File)";
        let defs = vec![mk_def("app::drive", sig, 0, 400)];
        let r = |hint: &str, byte| RefRecord {
            name: "update".into(),
            receiver_hint: hint.into(),
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let refs = vec![
            r("reporter.lock()", 300),
            r("reporter.lock().unwrap()", 310),
            r("file.read()", 320),
        ];
        let mut facts = mk_facts(defs, refs);
        propagate_types(&mut facts);
        let hints: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(hints, ["Reporter", "Reporter", "file.read()"]);
    }

    // Rust locals are scoped: the latest visible `let` wins, not the last
    // one written anywhere in the file.
    #[test]
    fn rust_locals_resolve_to_the_let_in_scope() {
        let defs = vec![
            mk_def("m::a", "fn a()", 0, 100),
            mk_def("m::b", "fn b()", 100, 200),
        ];
        let r = |byte| RefRecord {
            name: "get".into(),
            receiver_hint: "map".into(),
            site_line: 5,
            site_byte: byte,
            ..Default::default()
        };
        let mut facts = mk_facts(defs, vec![r(50), r(150)]);
        for (ty, at) in [("HeaderMap", 10), ("http::HeaderMap", 110)] {
            facts.local_types.push(LocalType {
                var_name: "map".into(),
                type_name: ty.into(),
                scope_byte: at,
                type_module: String::new(),
            });
        }
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "HeaderMap");
        assert_eq!(facts.references[1].receiver_hint, "http::HeaderMap");
    }

    #[test]
    fn self_field_rewrites_to_the_declared_type() {
        let defs = vec![mk_def("App.connect", "def connect(self):", 0, 100)];
        let refs = vec![RefRecord {
            name: "open".into(),
            receiver_hint: "self.controller".into(),
            site_line: 5,
            site_byte: 50,
            ..Default::default()
        }];
        let mut facts = mk_facts(defs, refs);
        facts.local_types.push(LocalType {
            var_name: "self.controller".into(),
            type_name: "Controller".into(),
            scope_byte: 0,
            type_module: String::new(),
        });
        propagate_types(&mut facts);
        assert_eq!(facts.references[0].receiver_hint, "Controller");
    }

    /// WS14b: inside `b.apply { … }` a call the type of `b` declares stays
    /// on `b`; one it does not (an enclosing class's member) becomes the
    /// bare call it was written as. A lambda in an object expression sees
    /// the enclosing function's parameter types.
    #[test]
    fn implicit_receivers_settle_by_the_receivers_members() {
        let mut box_file = mk_facts(
            vec![DefRecord {
                simple_name: "open".into(),
                qualified_name: "ex.Box.open".into(),
                ..Default::default()
            }],
            vec![],
        );
        box_file.language = "kotlin".into();
        let implicit = |name: &str, at: u32| RefRecord {
            name: name.into(),
            receiver_hint: "b".into(),
            site_byte: at,
            implicit_receiver: true,
            ..Default::default()
        };
        let mut user = mk_facts(
            vec![
                mk_def("ex.go", "fun go(b: Box)", 0, 100),
                mk_def("ex.go.inner", "override fun inner()", 10, 90),
            ],
            vec![implicit("open", 20), implicit("member", 30)],
        );
        user.language = "kotlin".into();
        propagate_types_with_returns(&mut user, &ReturnTypeIndex::default());
        let mut all = vec![box_file, user];
        settle_implicit_receivers(&mut all);
        let got: Vec<(&str, &str, bool)> = all[1]
            .references
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.implicit_receiver,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![("open", "Box", true), ("member", "", false)],
            "{got:?}"
        );
    }

    /// WS16 (j): `if let Some(m) = meter` with `meter: Option<&ChangeMeter>`
    /// types `m` as `ChangeMeter` — and so hides another function's `let m:
    /// Row` that the file-wide fallback would otherwise apply. A source with
    /// no `Option` type leaves the binding untyped (dropped).
    #[test]
    fn unwrapped_pattern_bindings_take_the_options_inner_type() {
        let defs = vec![
            mk_def(
                "k::upsert",
                "fn upsert(meter: Option<&ChangeMeter>, n: u32)",
                0,
                100,
            ),
            mk_def("k::rows", "fn rows()", 100, 200),
            mk_def("k::plain", "fn plain(meter: u32)", 200, 300),
        ];
        let call = |byte: u32| RefRecord {
            name: "record_only".into(),
            receiver_hint: "m".into(),
            site_line: 1,
            site_byte: byte,
            ..Default::default()
        };
        let mut facts = mk_facts(defs, vec![call(50), call(250)]);
        facts.language = "rust".into();
        let marker = format!("{}Some:meter", cgg_core::ARG_VAR_PREFIX);
        facts.local_types = vec![
            LocalType {
                var_name: "m".into(),
                type_name: marker.clone(),
                scope_byte: 20,
                type_module: String::new(),
            },
            LocalType {
                var_name: "m".into(),
                type_name: "Row".into(),
                scope_byte: 120,
                type_module: String::new(),
            },
            LocalType {
                var_name: "m".into(),
                type_name: marker,
                scope_byte: 220,
                type_module: String::new(),
            },
        ];
        propagate_types(&mut facts);
        let got: Vec<&str> = facts
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(got[0], "ChangeMeter");
        assert!(
            facts
                .local_types
                .iter()
                .all(|lt| !lt.type_name.starts_with(cgg_core::ARG_VAR_PREFIX))
        );
        assert_eq!(facts.local_types.len(), 2, "{:?}", facts.local_types);
    }

    /// WS16 (h): a call's variable argument is typed where the call is,
    /// from the declared parameter or the visible `let`; an untyped one
    /// leaves the argument's type unknown.
    #[test]
    fn variable_arguments_are_typed_at_the_call() {
        let defs = vec![mk_def(
            "k::f",
            "fn f(id: String, name: &'a str, d: Doc)",
            0,
            100,
        )];
        let arg = |v: &str, byte: u32| RefRecord {
            name: "from".into(),
            receiver_hint: "DocId".into(),
            path_receiver: true,
            site_line: 1,
            site_byte: byte,
            arg_type: Some(format!("{}{v}", cgg_core::ARG_VAR_PREFIX)),
            ..Default::default()
        };
        let mut facts = mk_facts(
            defs,
            vec![
                arg("id", 10),
                arg("name", 20),
                arg("owned", 40),
                arg("other", 50),
            ],
        );
        facts.language = "rust".into();
        facts.local_types = vec![LocalType {
            var_name: "owned".into(),
            type_name: "String".into(),
            scope_byte: 30,
            type_module: String::new(),
        }];
        propagate_types(&mut facts);
        let got: Vec<Option<&str>> = facts
            .references
            .iter()
            .map(|r| r.arg_type.as_deref())
            .collect();
        assert_eq!(
            got,
            vec![Some("String"), Some("&str"), Some("String"), None]
        );
    }
}
