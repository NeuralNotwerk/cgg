//! Framework entry-point detection.
//!
//! Runs after every other resolver, over the finished graph plus the
//! per-file facts, and answers one question: *where does control enter
//! this tree from outside it?*
//!
//! The pipeline is two passes.
//!
//! 1. **Detection.** Which frameworks are actually in use, from import
//!    prefixes, file-path conventions, and — for ecosystems with no
//!    import records at all — the presence of a signature call.
//!    Detection is the gate that makes the matchers safe: `get` is a
//!    route verb in a file that imports Flask and a map lookup
//!    everywhere else.
//!
//! 2. **Matching.** For each detected framework, apply its matchers to
//!    the graph. Attribute matches read `CallableNode::attributes`;
//!    registrar matches read the `context`/`route` slots on
//!    `RefRecord`; base-type matches read `DefRecord::base_types`.
//!
//! The output is [`FrameworkOutcome`] — a list of entries the driver
//! turns into nodes, plus the coverage disclosure that states what this
//! run could *not* do. The second half is not optional. A partial list
//! that reads as complete is worse than no list, and naming the gaps is
//! what makes the recognised half usable.

pub use cgg_core::frameworks::rules;

pub mod angularjs;
pub mod aspnet;
pub mod channels;
pub mod csharp_di;
pub mod cypress;
pub mod deploy;
pub mod dotnet;
mod go_types;
pub mod graphql;
pub mod haml;
pub mod http;
pub mod inversify;
pub mod jinja;
pub mod jsp_tags;
pub(crate) mod jvm;
pub mod lombok;
mod routes;
pub mod salesforce;
pub mod serverless_plugins;
pub mod shared_state;
pub mod spring;
pub mod trpc;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use rayon::prelude::*;

use cgg_core::frameworks::{
    EntryShape, FrameworkCoverage, FrameworkEntry, FrameworkRule, RecognisedFramework,
    SeenFramework, TrustKind, UncoveredLanguage,
};
use cgg_core::graph::{CallableKind, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{DefVariant, FileFacts, RefRecord, STRING_REF_HINT, VALUE_REF_HINT};
use cgg_lang::plugins::elixir::expansions;

use crate::deadcode::roots::{attribute_key, attribute_string_arg, attribute_verb};

/// What the framework pass produced.
#[derive(Debug, Default)]
pub struct FrameworkOutcome {
    /// Entries in deterministic order: by target callable id, then by
    /// framework id. Node minting order follows this, so ids are stable
    /// across runs.
    pub entries: Vec<FrameworkEntry>,
    pub coverage: FrameworkCoverage,
    /// Bodiless declarations a rule matched, whose entries moved to their
    /// in-tree implementations (`redirect_abstract_entries`), as (label,
    /// declaration): the host calls through them, so dead code roots them,
    /// but no entry node or channel key stands on them.
    pub declaration_roots: Vec<(String, CallableId)>,
}

/// Run detection and matching.
///
/// `user_rules` are appended to the built-in table and take precedence
/// on a tie, so a user can cover a framework cgg does not know without
/// waiting for a release.
pub fn detect(
    graph: &Graph,
    facts: &[FileFacts],
    user_rules: &[FrameworkRule],
) -> FrameworkOutcome {
    detect_with_templates(
        graph,
        facts,
        user_rules,
        &[],
        &[],
        &[],
        &cgg_lang::spring::SpringConfig::default(),
        &[],
        &crate::factories::FactoryTargets::new(),
        &[],
        &[],
    )
}

/// [`detect`], plus the Lambda handlers the deployment `templates` name
/// (`cgg_lang::deploy`), and the paths below their root of the walked
/// files cgg extracted nothing from (`unparsed`), where a rule's
/// configuration file may sit (`.mocharc.json`), and the classes and
/// functions JVM configuration files name (`cgg_lang::jvm_config`).
#[allow(clippy::too_many_arguments)]
pub fn detect_with_templates(
    graph: &Graph,
    facts: &[FileFacts],
    user_rules: &[FrameworkRule],
    templates: &[deploy::DeployTemplate],
    markup: &[salesforce::MarkupDoc],
    ng_templates: &[cgg_lang::angularjs::Template],
    spring_cfg: &cgg_lang::spring::SpringConfig,
    sls_manifests: &[serverless_plugins::Manifest],
    factories: &crate::factories::FactoryTargets,
    unparsed: &[String],
    jvm_config: &[cgg_lang::jvm_config::NamedEntries],
) -> FrameworkOutcome {
    let mut all: Vec<FrameworkRule> = user_rules
        .iter()
        .map(|r| FrameworkRule {
            user_authored: true,
            ..r.clone()
        })
        .collect();
    all.extend(rules::builtin());

    let _sp = cgg_core::profile::span("frameworks::total");
    let vocab = crate::heads::WorkspaceVocab::build(graph, facts);
    let evidence = {
        let _s = cgg_core::profile::span("frameworks::detect-scan");
        Detection::scan(graph, facts, &all, &vocab, unparsed)
    };
    let import_heads = {
        let _s = cgg_core::profile::span("frameworks::import-heads");
        ImportHeads::build(facts, &vocab)
    };
    drop(vocab);
    let called_in_file = callees_within_their_file(graph);
    let in_tree_imports = {
        let _s = cgg_core::profile::span("frameworks::in-tree-imports");
        InTreeImports::build(facts)
    };
    let mock_names = python_mock_bindings(facts);
    let decl_clients = DeclarativeClients::build(facts);
    let constant_paths = constant_paths_of(facts);
    let mut name_indexes: HashMap<String, NameIndex> = HashMap::new();
    let mut base_indexes: HashMap<String, BaseTypeIndex> = HashMap::new();
    let mut reg_indexes: HashMap<String, RegistrarIndex> = HashMap::new();

    // Build every per-language index up front. They are shared by all
    // rules of that language, so this must happen before the rules fan
    // out — and it is cheap next to matching.
    {
        let _si = cgg_core::profile::span("frameworks::index-build");
        for rule in &all {
            if !evidence.is_active(&rule.id, &rule.language) {
                continue;
            }
            name_indexes
                .entry(rule.language.clone())
                .or_insert_with(|| NameIndex::build(graph, &rule.language));
            base_indexes
                .entry(rule.language.clone())
                .or_insert_with(|| BaseTypeIndex::build(facts, &rule.language));
            reg_indexes
                .entry(rule.language.clone())
                .or_insert_with(|| RegistrarIndex::build(facts, &rule.language));
        }
    }

    // Rules are independent: each reads the shared read-only indexes and
    // produces its own entries. `par_iter().flat_map().collect()`
    // preserves rule order, so the entry sequence — and every node id
    // minted from it — is identical to the serial form.
    let active: Vec<&FrameworkRule> = all
        .iter()
        .filter(|r| evidence.is_active(&r.id, &r.language))
        .collect();
    let harness = HarnessChoice::build(facts, &active, &evidence);
    let otp_modules = otp_callback_modules(facts);
    let go_embeds = active
        .iter()
        .any(|r| r.language == "go" && !r.base_types.is_empty())
        .then(|| go_types::GoEmbeds::build(facts));
    let go_sets = active
        .iter()
        .any(|r| r.language == "go" && !r.interfaces.is_empty())
        .then(|| crate::go_iface::GoMethodSets::build(graph, facts));
    let cs_scope = active
        .iter()
        .any(|r| r.language == "csharp")
        .then(|| dotnet::CsScope::build(facts));
    let mut entries: Vec<FrameworkEntry> = active
        .par_iter()
        .flat_map_iter(|rule| {
            let rule = *rule;
            let names = &name_indexes[&rule.language];
            let bases = &base_indexes[&rule.language];
            let regs = &reg_indexes[&rule.language];
            let mut entries: Vec<FrameworkEntry> = Vec::new();

            {
                let _s = cgg_core::profile::span("frameworks::match-attributes");
                match_attributes(
                    graph,
                    bases,
                    rule,
                    &evidence,
                    &in_tree_imports,
                    &mock_names,
                    &decl_clients,
                    &constant_paths,
                    cs_scope.as_ref(),
                    &mut entries,
                );
                if let Some(scope) = &cs_scope {
                    dotnet::match_test_classes(graph, scope, rule, &mut entries);
                }
                if rules::attributes_need_module_container(&rule.id, &rule.language) {
                    keep_in_gating_modules(graph, facts, rule, &mut entries);
                }
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-base-types");
                match_base_types(
                    graph,
                    facts,
                    bases,
                    rule,
                    &|base, at| {
                        accepts_base(rule, &evidence, &in_tree_imports, base, at)
                            && !is_the_trees(cs_scope.as_ref(), rule, at, base)
                            && bases.pattern_admits(rule, base)
                    },
                    &evidence,
                    &mut entries,
                );
                jvm::match_host_constructed(
                    graph,
                    bases,
                    rule,
                    &|base, at| {
                        accepts_base(rule, &evidence, &in_tree_imports, base, at)
                            && !is_the_trees(cs_scope.as_ref(), rule, at, base)
                    },
                    &mut entries,
                );
                dotnet::match_outside_overrides(
                    graph,
                    bases,
                    rule,
                    &evidence,
                    &mut entries,
                );
                if let Some(embeds) = &go_embeds {
                    go_types::match_embeds(graph, embeds, rule, &evidence, &mut entries);
                }
                go_types::match_fields(graph, facts, rule, &mut entries);
                if let Some(sets) = &go_sets {
                    go_types::match_interfaces(
                        graph,
                        sets,
                        rule,
                        &evidence,
                        &mut entries,
                    );
                }
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-methods");
                match_methods(graph, bases, rule, &evidence, &otp_modules, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-registrars");
                match_registrars(
                    graph,
                    facts,
                    regs,
                    names,
                    rule,
                    &called_in_file,
                    &harness,
                    &evidence,
                    &in_tree_imports,
                    factories,
                    &import_heads,
                    &mut entries,
                );
                route_registrations_by_file(graph, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-self-modules");
                match_self_modules(graph, facts, rule, &called_in_file, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-visibility");
                match_visibility(graph, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-observers");
                match_observer_callbacks(graph, facts, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-member-sources");
                match_member_sources(graph, facts, names, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-signatures");
                match_signature_methods(graph, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-parameter-types");
                match_parameter_types(graph, rule, &mut entries);
                jvm::match_parameter_annotations(graph, rule, &evidence, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-containers");
                match_container_attributes(graph, facts, rule, &evidence, &mut entries);
                match_service_impls(graph, facts, bases, rule, &evidence, &mut entries);
            }
            {
                let _s =
                    cgg_core::profile::span("frameworks::match-container-constructors");
                match_container_constructors(graph, facts, rule, &evidence, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-markup");
                match_markup_bindings(graph, facts, names, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-file-routes");
                match_file_routes(graph, facts, rule, &mut entries);
            }
            {
                let _s = cgg_core::profile::span("frameworks::match-object-members");
                match_object_members(graph, facts, rule, &evidence, &mut entries);
            }
            entries.into_iter()
        })
        .collect();

    // Lambda handlers named in deployment templates. Before dedup, so a
    // template's entry (its function name as route, its event source as
    // kind) replaces the name-convention match on the same handler.
    let (deployed, unmatched) = deploy::entries(graph, facts, templates);
    entries.extend(deployed);
    let markup_entries = salesforce::entries(graph, markup);
    entries.extend(markup_entries);
    entries.extend(angularjs::entries(graph, facts, ng_templates));
    // Servlets, filters, listeners, beans and interceptors named in XML.
    entries.extend(spring::xml_entries(graph, facts, spring_cfg));
    entries.extend(jvm::config_entries(graph, facts, jvm_config));
    entries.extend(csharp_di::entries(graph, facts));
    entries.extend(serverless_plugins::entries(graph, facts, sls_manifests));
    // tRPC procedures and GraphQL resolvers, routed by procedure path and
    // field coordinate for the channel linker.
    {
        let active = |id: &str, lang: &str| evidence.is_active(id, lang);
        entries.extend(trpc::entries(graph, facts, &active));
        entries.extend(graphql::entries(graph, facts, &active));
    }
    graphql::key_routes(&mut entries, graph, facts);
    routes::extend(&mut entries, graph, facts, &|id, lang, file| {
        evidence.file_carries(id, lang, file)
    });
    // Handlers keyed by `channel-serve` refs no rule enters (Flutter
    // method-call handlers, Wails bound methods).
    entries.extend(channels::serve_entries(graph, facts));
    entries.extend(channels::queue_entries(graph, facts));

    // Code under `#if 0` runs under no framework either.
    entries.retain(|e| {
        graph
            .callables
            .get(&e.target)
            .is_none_or(|c| !c.attributes.iter().any(|a| a == cgg_core::DISABLED_CODE))
    });

    let declaration_roots = redirect_abstract_entries(graph, facts, &mut entries);
    yield_targets(&mut entries, graph);
    most_specific_rule(&mut entries, graph, &all, &evidence);
    // Rules that matched something before dedup: one whose every match
    // went to another rule's entry on the same handler (the `aws-lambda`
    // name convention under a powertools decorator) is not a gap.
    let matched: HashSet<(String, String)> = entries
        .iter()
        .filter_map(|e| {
            graph
                .callables
                .get(&e.target)
                .map(|c| (e.framework.clone(), c.language.clone()))
        })
        .collect();
    dedup(&mut entries, graph);
    let mut coverage = evidence.into_coverage(&all, &entries, graph, &matched);
    deploy::add_coverage(&mut coverage, &entries, &unmatched, graph);
    FrameworkOutcome {
        entries,
        coverage,
        declaration_roots,
    }
}

// ---------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------

/// Per-(framework, language) detection evidence.
struct Detection {
    /// (id, language) -> number of files carrying a marker.
    hits: BTreeMap<(String, String), u32>,
    /// Files per language that cgg analyzed, for the "no rules" line.
    files_by_language: BTreeMap<String, u32>,
    /// (id, language, file) for every file that itself carries a marker.
    file_hits: HashSet<(String, String, FileId)>,
    /// The members of `file_hits` a file holds only through a module it
    /// `use`s ([`elixir_use_evidence`]), not by a marker of its own.
    derived: HashSet<(String, String, FileId)>,
    /// Rules held only through their JS/TS twin's evidence
    /// ([`share_twin_evidence`]): active, with no file of their own.
    shared: HashSet<(String, String)>,
    /// Rules detected by nothing but their `detect_paths`.
    path_only: HashSet<(String, String)>,
}

/// The other half of the JavaScript/TypeScript pair: one project writes
/// both, so a framework one of them imports or configures is the other's.
fn twin_language(language: &str) -> Option<&'static str> {
    match language {
        "javascript" => Some("typescript"),
        "typescript" => Some("javascript"),
        _ => None,
    }
}

/// Activate each JS/TS rule whose twin (same id, the other language) has
/// evidence, where the tree holds files of its language: a TypeScript
/// suite under a `jest.config.js`, a `.ts` router module whose app is
/// built in a `.js` file. Such a rule has no hits of its own; what a
/// single file must carry (`Detection::file_carries`) is unchanged.
///
/// Only a test harness, which its own arbitration (`HarnessChoice`) keeps
/// to test files, and a router rule that judges the receiver of a file
/// without its evidence (`rules::router_receiver_tokens`). Any other
/// rule's verbs (`on`) would claim every emitter of the other language.
fn share_twin_evidence(
    all: &[FrameworkRule],
    files_by_language: &BTreeMap<String, u32>,
    hits: &mut BTreeMap<(String, String), u32>,
) -> HashSet<(String, String)> {
    let mut shared = HashSet::new();
    for r in all {
        let Some(twin) = twin_language(&r.language) else {
            continue;
        };
        if r.kind != TrustKind::Test
            && rules::router_receiver_tokens(&r.id, &r.language).is_empty()
        {
            continue;
        }
        let key = (r.id.clone(), r.language.clone());
        if files_by_language.contains_key(&r.language)
            && !hits.contains_key(&key)
            && hits.contains_key(&(r.id.clone(), twin.to_string()))
        {
            shared.insert(key);
        }
    }
    for key in &shared {
        hits.insert(key.clone(), 0);
    }
    shared
}

/// Whether a `detect_paths` marker names one file (`urls.py`,
/// `.mocharc.json`), not a directory or a pattern: the only kind a file
/// of another language, or one cgg does not parse, can answer.
/// (`*.install` is also a Debian packaging file.)
fn is_literal_path(marker: &str) -> bool {
    !marker.contains('*') && !marker.ends_with('/')
}

impl Detection {
    fn scan(
        graph: &Graph,
        facts: &[FileFacts],
        all: &[FrameworkRule],
        vocab: &crate::heads::WorkspaceVocab,
        unparsed: &[String],
    ) -> Self {
        let mut hits: BTreeMap<(String, String), u32> = BTreeMap::new();
        let mut files_by_language: BTreeMap<String, u32> = BTreeMap::new();
        let mut file_hits: HashSet<(String, String, FileId)> = HashSet::new();
        // Rules some file imports: a rule whose paths are shared with
        // another framework (`config/routes.rb` is Hanami's too) counts its
        // path hits only where the tree imports it somewhere.
        let mut imported_rules: HashSet<(String, String)> = HashSet::new();

        // Rules some file proves by more than its path.
        let mut beyond_path: HashSet<(String, String)> = HashSet::new();

        let own_vocabulary = OwnVocabulary::build(graph);

        // Index rules by language so each file is compared only against
        // the rules that could possibly apply to it.
        let mut by_lang: HashMap<&str, Vec<(usize, &FrameworkRule)>> = HashMap::new();
        for (i, r) in all.iter().enumerate() {
            by_lang.entry(r.language.as_str()).or_default().push((i, r));
        }

        // (language, import prefix) -> rule indices. Built once.
        let mut prefix_index: HashMap<(&str, Cow<'_, str>), Vec<usize>> = HashMap::new();
        // `detect` entries holding a `*` are name patterns, matched against
        // every segment of an import: a generated stub's naming convention
        // (`*GrpcKt`, `*_pb2_grpc`), which is all a service file imports.
        let mut pattern_index: HashMap<&str, Vec<(usize, &str)>> = HashMap::new();
        for (i, r) in all.iter().enumerate() {
            for p in &r.detect {
                if p.contains('*') {
                    pattern_index
                        .entry(r.language.as_str())
                        .or_default()
                        .push((i, p.as_str()));
                    continue;
                }
                prefix_index
                    .entry((r.language.as_str(), import_folded(&r.language, p)))
                    .or_default()
                    .push(i);
            }
        }

        // Attributes per file, read from the *graph* — the same place
        // `match_attributes` reads them. Detecting from `facts` instead
        // would let a marker-only rule detect on a file whose matcher
        // then finds nothing, or the reverse.
        let mut attrs_by_file: HashMap<FileId, Vec<&str>> = HashMap::new();
        for c in graph.callables.values() {
            if c.attributes.is_empty() {
                continue;
            }
            attrs_by_file
                .entry(c.file)
                .or_default()
                .extend(c.attributes.iter().map(|a| a.as_str()));
        }

        // A container's own attribute (`#[pymethods] impl`) is a marker
        // on the file just as one on a callable is.
        for f in facts {
            for c in &f.attributed_containers {
                attrs_by_file
                    .entry(f.file)
                    .or_default()
                    .extend(c.attributes.iter().map(|a| a.as_str()));
            }
        }

        for f in facts {
            *files_by_language.entry(f.language.clone()).or_default() += 1;
            let Some(candidates) = by_lang.get(f.language.as_str()) else {
                continue;
            };

            // Below the root: a marker directory (`app/controllers/`) the
            // tree sits in is not the tree's.
            let path = normalize_path(&f.path_below_root());
            let mut call_names: HashSet<&str> = HashSet::new();
            // The same, of calls written with no receiver.
            let mut bare_calls: HashSet<&str> = HashSet::new();
            for r in &f.references {
                if r.receiver_hint != VALUE_REF_HINT && r.receiver_hint != STRING_REF_HINT
                {
                    call_names.insert(r.name.as_str());
                    if r.receiver_hint.is_empty() {
                        bare_calls.insert(r.name.as_str());
                    }
                }
            }
            // `angular.module`: a `detect_calls` entry with a receiver
            // matches only calls through that receiver.
            let qualified_calls: HashSet<String> = f
                .references
                .iter()
                .filter(|r| !r.receiver_hint.is_empty())
                .map(|r| format!("{}.{}", r.receiver_hint, r.name))
                .collect();

            // Which rules this file's imports could possibly match,
            // looked up rather than scanned. The table went from 51
            // rules to several hundred, and the old form was
            // `rules x prefixes x imports` per file — on a TypeScript
            // tree that is ~40 rules times ~30 imports for every file,
            // which measured as a ~9% whole-run regression. Every prefix
            // that can match a path is a cut of that path at a separator,
            // so the candidates are a map lookup per cut instead.
            let mut import_hits: HashSet<usize> = HashSet::new();
            // A C# base written with its namespace names the framework with
            // no `using`, as the base a `.razor` file gives its code-behind
            // does (`cgg_lang::plugins::markup`).
            if f.language == "csharp" {
                for b in f.classes.iter().flat_map(|c| &c.base_types) {
                    let b = b.split(['<', '(']).next().unwrap_or(b);
                    for key in prefix_keys(b).filter(|k| k.len() < b.len()) {
                        if let Some(ids) =
                            prefix_index.get(&("csharp", Cow::Borrowed(key)))
                        {
                            import_hits.extend(ids.iter().copied());
                        }
                    }
                }
            }
            // What an in-tree `use` brings in is the file's evidence
            // through that module ([`elixir_use_evidence`]).
            for imp in expansions(f)
                .filter(|(_, brought)| !brought)
                .map(|(i, _)| i)
            {
                let raw = imp.path.trim().trim_matches(|c| c == '"' || c == '\'');
                // An import of the tree's own module is not a framework,
                // whatever it is called: ai-doc-gen's `agents/` package is
                // not the OpenAI Agents SDK (`agents`). Python only: its
                // top-level module names are not globally unique the way
                // a JVM or C# package, a Go module path, an npm or a crate
                // name is — one of those the tree declares IS the
                // framework (its own repository).
                let in_tree =
                    f.language == "python" && vocab.declares_import(&f.language, raw);
                let head = raw.split('.').next().unwrap_or(raw);
                if let Some(patterns) = pattern_index.get(f.language.as_str()) {
                    for (i, pat) in patterns {
                        if import_segments(raw).any(|seg| name_pattern_matches(pat, seg))
                        {
                            import_hits.insert(*i);
                        }
                    }
                }
                let folded = import_folded(&f.language, raw);
                let excluded = |i: &usize| {
                    rules::detect_excludes(&all[*i].id, &all[*i].language)
                        .iter()
                        .any(|p| import_covers(&f.language, raw, p))
                };
                if let Some(package) = registry_package(&f.language, raw) {
                    for key in prefix_keys(&package) {
                        if let Some(ids) =
                            prefix_index.get(&(f.language.as_str(), Cow::Borrowed(key)))
                        {
                            import_hits.extend(ids.iter().copied());
                        }
                    }
                }
                for key in prefix_keys(&folded)
                    .filter(|k| !cut_at_scheme(&f.language, &folded, k))
                {
                    if let Some(ids) =
                        prefix_index.get(&(f.language.as_str(), Cow::Borrowed(key)))
                    {
                        import_hits.extend(ids.iter().copied().filter(|i| {
                            (!in_tree || own_vocabulary.defines(head, &all[*i]))
                                && !excluded(i)
                        }));
                    }
                }
                // `from aiohttp import web` imports the module
                // `aiohttp.web`: a prefix naming a submodule
                // (`aiohttp.web`, `http.server`) is met by a from-import
                // of it out of its package.
                if f.language == "python" && imp.kind == "from-import" && !in_tree {
                    for (_, orig) in import_names("python", imp) {
                        let sub = format!("{raw}.{orig}");
                        for key in prefix_keys(&sub).filter(|k| k.len() > raw.len()) {
                            if let Some(ids) = prefix_index
                                .get(&(f.language.as_str(), Cow::Borrowed(key)))
                            {
                                import_hits.extend(ids.iter().copied());
                            }
                        }
                    }
                }
                // A Rust crate re-exporting a framework (`use
                // shuttle_axum::axum::routing::get`) names it after a
                // `::` rather than at the head.
                if f.language == "rust" {
                    for (i, _) in raw.match_indices("::") {
                        for key in prefix_keys(&raw[i + 2..]) {
                            if let Some(ids) = prefix_index
                                .get(&(f.language.as_str(), Cow::Borrowed(key)))
                            {
                                import_hits.extend(ids.iter().copied());
                            }
                        }
                    }
                }
            }
            // Rust names a crate without a `use` through a path: an
            // attribute's (`#[tauri::command]`), a call's
            // (`rocket::build()`) or a macro's.
            if f.language == "rust" {
                for key in rust_paths(f, attrs_by_file.get(&f.file))
                    .into_iter()
                    .flat_map(prefix_keys)
                {
                    if let Some(ids) =
                        prefix_index.get(&(f.language.as_str(), Cow::Borrowed(key)))
                    {
                        import_hits.extend(ids.iter().copied());
                    }
                }
            }
            // C#: what the project's SDK opens in every file.
            for ns in &f.implicit_usings {
                for key in prefix_keys(ns) {
                    if let Some(ids) =
                        prefix_index.get(&(f.language.as_str(), Cow::Borrowed(key)))
                    {
                        import_hits.extend(ids.iter().copied());
                    }
                }
            }
            // A JVM file sees its own package's types without importing
            // them: a class in `org.springframework.batch.core` names
            // `JobParametersValidator` bare. A C# file sees the types of
            // its namespace and the namespaces enclosing it the same way.
            if matches!(f.language.as_str(), "java" | "kotlin" | "csharp") {
                for pkg in &f.packages {
                    for key in prefix_keys(pkg.trim()) {
                        if let Some(ids) =
                            prefix_index.get(&(f.language.as_str(), Cow::Borrowed(key)))
                        {
                            import_hits.extend(ids.iter().copied());
                        }
                    }
                }
            }

            for (ri, rule) in candidates {
                let mut hit = import_hits.contains(ri)
                    || (rules::evidence_from_includes(&rule.id, &rule.language)
                        && includes_vendored(f, &rule.detect));
                if hit {
                    imported_rules.insert((rule.id.clone(), rule.language.clone()));
                }
                let mut by_path = false;
                if !hit {
                    by_path = rule.detect_paths.iter().any(|p| path_matches(&path, p));
                    hit = by_path;
                }
                if !hit {
                    let calls = rules::detect_calls_for(&rule.id, &rule.language);
                    let quals = rules::registrar_qualifiers(&rule.id, &rule.language);
                    let bare = rules::detect_calls_bare_only(&rule.id, &rule.language);
                    hit = calls.iter().any(|c| {
                        if let Some(quals) = quals {
                            // Only bare or through the library's namespace
                            // (`signal`, `std::signal`), as the registrar.
                            f.references.iter().any(|r| {
                                r.name == *c
                                    && r.receiver_hint != VALUE_REF_HINT
                                    && r.receiver_hint != STRING_REF_HINT
                                    && quals.contains(&r.receiver_hint.trim_matches(':'))
                            })
                        } else if c.contains('.') {
                            qualified_calls.contains(*c)
                        } else if bare {
                            // A function of the file's own is not the
                            // framework's global.
                            bare_calls.contains(c)
                                && !f.definitions.iter().any(|d| d.simple_name == *c)
                        } else {
                            call_names.contains(c)
                        }
                    });
                }
                if !hit
                    && let Some((name, param, call)) =
                        rules::detect_hook(&rule.id, &rule.language)
                {
                    // The registrar capture keeps the callee as written,
                    // where an annotated parameter retypes the call's own.
                    hit = f.references.iter().any(|r| r.context == call)
                        && f.definitions.iter().any(|d| {
                            d.simple_name == name
                                && d.signature_hint
                                    .split_once('(')
                                    .and_then(|(_, rest)| rest.split_once(')'))
                                    .is_some_and(|(params, _)| {
                                        params
                                            .split(':')
                                            .next()
                                            .is_some_and(|p| p.trim() == param)
                                    })
                        });
                }
                // A class declared with one of the rule's bases written
                // namespace-qualified (`class Weather < RubyLLM::Tool`) is
                // evidence on its own: Rails autoloads the gem, so no file
                // requires it.
                if !hit {
                    hit = declares_qualified_base(f, &rule.base_types);
                }
                if !hit {
                    let bases = rules::detect_bases(&rule.id, &rule.language);
                    if !bases.is_empty() {
                        let bases: Vec<String> =
                            bases.iter().map(|b| b.to_string()).collect();
                        hit = declares_qualified_base(f, &bases);
                    }
                }
                // A marker-only rule (CUDA's `__global__`) has no import
                // to gate on — the marker on the definition IS the
                // evidence. Treating it as unconditionally detected made
                // every repository with a C++ file report CUDA as a
                // coverage gap, which is the opposite of disclosure.
                if !hit
                    && rule.detect.is_empty()
                    && rule.detect_paths.is_empty()
                    && rules::detect_calls_for(&rule.id, &rule.language).is_empty()
                {
                    let containers: Vec<String> =
                        rules::container_attributes_for(&rule.id, &rule.language)
                            .iter()
                            .map(|a| a.to_string())
                            .collect();
                    hit = attrs_by_file.get(&f.file).is_some_and(|attrs| {
                        attrs.iter().any(|a| {
                            matches_ci_or_pattern(&containers, attribute_key(a))
                                || matches_ci_or_pattern(&containers, attribute_verb(a))
                                || matches_ci_or_pattern(
                                    &rule.attributes,
                                    attribute_key(a),
                                )
                                || matches_ci_or_pattern(
                                    &rule.attributes,
                                    attribute_verb(a),
                                )
                        })
                    });
                    // Nor does a markup rule: a binding in the file's
                    // sibling markup is the evidence.
                    if !hit {
                        let kinds = rules::markup_kinds_for(&rule.id, &rule.language);
                        hit = f
                            .markup_bindings
                            .iter()
                            .any(|b| kinds.contains(&b.kind.as_str()));
                    }
                    // Nor does a rule whose methods are fixed symbols an
                    // engine calls (libFuzzer's `LLVMFuzzerTestOneInput`):
                    // defining one, by its exact name, is the evidence.
                    // Only the exact names count: a pattern a rule carries
                    // beside them (`*_IRQHandler` beside CMSIS's
                    // `SysTick_Handler`) rides on that detection but is
                    // never evidence on its own.
                    if !hit && rule.methods.iter().any(|m| !m.contains('*')) {
                        // Case as the matcher compares it: Fortran's
                        // `subroutine umat` is Abaqus's `UMAT`.
                        let exact =
                            rules::methods_case_sensitive(&rule.id, &rule.language);
                        // An owner-qualified name (`love.update`) is matched
                        // against the qualified name.
                        hit = f.definitions.iter().any(|d| {
                            rule.methods.iter().any(|m| {
                                !m.contains('*')
                                    && (if exact {
                                        *m == d.simple_name
                                    } else {
                                        m.eq_ignore_ascii_case(&d.simple_name)
                                    } || owner_qualified_matches(
                                        m,
                                        &d.qualified_name,
                                    ))
                            })
                        });
                    }
                    // A visibility rule has nothing to import either: the
                    // keyword on the definition is the evidence.
                    if !hit {
                        let want =
                            rules::visibility_entries_for(&rule.id, &rule.language);
                        hit = !want.is_empty()
                            && f.definitions
                                .iter()
                                .any(|d| eq_any_ci(want, &d.visibility));
                    }
                }
                if hit {
                    if !by_path {
                        beyond_path.insert((rule.id.clone(), rule.language.clone()));
                    }
                    *hits
                        .entry((rule.id.clone(), rule.language.clone()))
                        .or_default() += 1;
                    file_hits.insert((rule.id.clone(), rule.language.clone(), f.file));
                }
            }
        }

        // A marker naming one configuration file (`jest.config.ts` over a
        // JavaScript suite, `.mocharc.json`) is the tree's evidence
        // whatever language it is written in. It is no file's own.
        let mut by_file_name: HashMap<String, Vec<(&str, String)>> = HashMap::new();
        for (language, path) in facts
            .iter()
            .map(|f| (f.language.as_str(), normalize_path(&f.path_below_root())))
            .chain(unparsed.iter().map(|p| ("", normalize_path(p))))
        {
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            by_file_name.entry(name).or_default().push((language, path));
        }
        for r in all {
            if !r.detect_paths.iter().any(|p| is_literal_path(p))
                || !files_by_language.contains_key(&r.language)
            {
                continue;
            }
            let key = (r.id.clone(), r.language.clone());
            if rules::detect_paths_need_import(&r.id, &r.language)
                && !imported_rules.contains(&key)
            {
                continue;
            }
            let n = r
                .detect_paths
                .iter()
                .filter(|p| is_literal_path(p))
                .filter_map(|p| {
                    let named = by_file_name.get(p.rsplit('/').next()?)?;
                    Some(
                        named
                            .iter()
                            .filter(|(l, path)| *l != r.language && path_matches(path, p))
                            .count(),
                    )
                })
                .sum::<usize>();
            if n > 0 {
                *hits.entry(key).or_default() += n as u32;
            }
        }

        // A gem the Gemfile or gemspec declares: Bundler requires it for the
        // whole tree, so it activates the rule. It is no file's own evidence.
        // A gem's own development dependency (Rails, to test against) says
        // only which harness runs its tests.
        for f in facts.iter().filter(|f| f.language == "ruby") {
            for v in f.view_refs.iter().filter(|v| v.kind == cgg_lang::GEM_KIND) {
                for r in all.iter().filter(|r| r.language == "ruby") {
                    if !r.detect.contains(&v.name)
                        || (!v.detail.is_empty() && r.kind != TrustKind::Test)
                    {
                        continue;
                    }
                    let key = (r.id.clone(), r.language.clone());
                    imported_rules.insert(key.clone());
                    beyond_path.insert(key.clone());
                    *hits.entry(key).or_default() += 1;
                }
            }
        }

        let path_only: Vec<(String, String, FileId)> = file_hits
            .iter()
            .filter(|(id, lang, _)| {
                rules::detect_paths_need_import(id, lang)
                    && !imported_rules.contains(&(id.clone(), lang.clone()))
            })
            .cloned()
            .collect();
        for key in path_only {
            file_hits.remove(&key);
            let rk = (key.0, key.1);
            if let Some(n) = hits.get_mut(&rk) {
                *n -= 1;
                if *n == 0 {
                    hits.remove(&rk);
                }
            }
        }

        // A file whose shared marker another rule claims (`__global__` in
        // a HIP source) is that rule's evidence, not this one's: the
        // yielding rule neither matches there (`match_attributes`) nor
        // counts as detected by it.
        let yielded: Vec<(String, String, FileId)> = file_hits
            .iter()
            .filter(|(id, lang, file)| {
                rules::attributes_yield_to(id, lang).iter().any(|other| {
                    file_hits.contains(&(other.to_string(), lang.clone(), *file))
                })
            })
            .cloned()
            .collect();
        for key in yielded {
            file_hits.remove(&key);
            let rk = (key.0, key.1);
            if let Some(n) = hits.get_mut(&rk) {
                *n -= 1;
                if *n == 0 {
                    hits.remove(&rk);
                }
            }
        }

        // A C/C++ file reaches a library through its own headers
        // (`#include "common.h"`, which includes `<sycl/sycl.hpp>`): for a
        // rule whose registrars need file evidence, an include of the
        // rule's `detect` path anywhere in the file's `#include "…"`
        // closure is the file's evidence. Only files calling one of those
        // verbs are followed, and only for those rules: a shared marker's
        // rule (`hip`) keeps its own-file reading, since a portability
        // header names every backend behind its `#if`s.
        let gated: Vec<&FrameworkRule> = all
            .iter()
            .filter(|r| {
                matches!(r.language.as_str(), "c" | "cpp")
                    && (!r.registrars.is_empty()
                        && rules::registrars_need_file_evidence(&r.id, &r.language)
                        || rules::evidence_from_includes(&r.id, &r.language))
            })
            .collect();
        if !gated.is_empty() {
            let calls_verb = |f: &FileFacts, r: &FrameworkRule| {
                f.language == r.language
                    && !file_hits.contains(&(r.id.clone(), r.language.clone(), f.file))
                    && (f.references.iter().any(|x| {
                        r.registrars
                            .iter()
                            .any(|v| v == &x.name || x.context.ends_with(v.as_str()))
                    }) || f.definitions.iter().any(|d| {
                        r.methods.contains(&d.simple_name)
                            || d.attributes.iter().any(|a| {
                                r.attributes.iter().any(|m| m == attribute_key(a))
                            })
                    }))
            };
            let want = |f: &FileFacts| gated.iter().any(|r| calls_verb(f, r));
            let closures = crate::cross_file::c_include_closures(facts, &want);
            if !closures.is_empty() {
                let by_id: HashMap<FileId, &FileFacts> =
                    facts.iter().map(|f| (f.file, f)).collect();
                let names = |f: &FileFacts, r: &FrameworkRule| {
                    if rules::evidence_from_includes(&r.id, &r.language) {
                        return includes_vendored(f, &r.detect);
                    }
                    f.imports.iter().any(|imp| {
                        let raw = imp
                            .path
                            .trim()
                            .trim_matches(|c| c == '"' || c == '<' || c == '>');
                        r.detect.iter().any(|p| {
                            raw == p.as_str()
                                || raw
                                    .strip_prefix(p.as_str())
                                    .is_some_and(|rest| rest.starts_with('/'))
                        })
                    })
                };
                let mut found = Vec::new();
                for (file, closure) in &closures {
                    let Some(f) = by_id.get(file) else { continue };
                    for r in &gated {
                        if calls_verb(f, r)
                            && closure
                                .iter()
                                .filter_map(|c| by_id.get(c))
                                .any(|c| names(c, r))
                        {
                            found.push((r.id.clone(), r.language.clone(), *file));
                        }
                    }
                }
                for (id, language, file) in found {
                    // No file of the rule's own language need name the
                    // library itself (`.cpp` cases over a `.h` that does).
                    if rules::evidence_from_includes(&id, &language) {
                        beyond_path.insert((id.clone(), language.clone()));
                        *hits.entry((id.clone(), language.clone())).or_default() += 1;
                    }
                    file_hits.insert((id, language, file));
                }
            }
        }

        // A detected rule's fixed registration files (Rails'
        // `config/routes/*.rb`, which `draw(:admin)` loads and which
        // require nothing) carry its evidence: the path is the marker.
        for r in all {
            let paths = rules::registrar_paths_for(&r.id, &r.language);
            if paths.is_empty() || !hits.contains_key(&(r.id.clone(), r.language.clone()))
            {
                continue;
            }
            for f in facts.iter().filter(|f| f.language == r.language) {
                let path = normalize_path(&f.path_below_root());
                if paths.iter().any(|g| path_matches(&path, g)) {
                    file_hits.insert((r.id.clone(), r.language.clone(), f.file));
                }
            }
        }

        for r in all {
            let calls = rules::evidence_calls_for(&r.id, &r.language);
            if calls.is_empty() || !hits.contains_key(&(r.id.clone(), r.language.clone()))
            {
                continue;
            }
            for f in facts.iter().filter(|f| f.language == r.language) {
                if f.references
                    .iter()
                    .any(|x| calls.contains(&x.name.as_str()))
                {
                    file_hits.insert((r.id.clone(), r.language.clone(), f.file));
                }
            }
        }

        // A Ruby module runs in what mixes it in.
        ruby_mixin_evidence(facts, all, graph, &mut file_hits);
        // An Elixir module that `use`s one of the tree's own modules runs
        // that module's `__using__` macro, which is where a Phoenix app
        // writes `use Phoenix.Router` (`use MyAppWeb, :router`): the used
        // module's evidence is the user's.
        let derived = elixir_use_evidence(facts, all, &mut file_hits);
        // A Dart `part` file shares its library's imports.
        dart_part_evidence(facts, &mut file_hits);

        // Files the walker classified but that produced no facts still
        // count toward per-language totals.
        for fr in graph.files.values() {
            if !facts.iter().any(|f| f.file == fr.id) {
                *files_by_language.entry(fr.language.clone()).or_default() += 1;
            }
        }

        let path_only = hits
            .keys()
            .filter(|k| !beyond_path.contains(*k))
            .cloned()
            .collect();
        let shared = share_twin_evidence(all, &files_by_language, &mut hits);

        Self {
            hits,
            files_by_language,
            file_hits,
            derived,
            shared,
            path_only,
        }
    }

    /// Whether `file` itself carries one of the rule's markers.
    fn file_carries(&self, id: &str, language: &str, file: FileId) -> bool {
        self.file_hits
            .contains(&(id.to_string(), language.to_string(), file))
    }

    /// How closely `file` carries a rule's evidence: 2 its own marker, 1
    /// only through a module it `use`s, 0 none.
    fn evidence_tier(&self, id: &str, language: &str, file: FileId) -> u8 {
        let key = (id.to_string(), language.to_string(), file);
        if !self.file_hits.contains(&key) {
            0
        } else if self.derived.contains(&key) {
            1
        } else {
            2
        }
    }

    /// Whether `file` carries `rule`'s evidence for a marker written
    /// through `head` (`app` of `@app.task`, a bare registrar's verb, a
    /// base type's first segment): the file's own, or — Python, JS/TS —
    /// that of the tree's own module `head` is imported from, following
    /// re-exports a few hops.
    fn carries_for(
        &self,
        rule: &FrameworkRule,
        file: FileId,
        head: &str,
        imports: &InTreeImports,
    ) -> bool {
        if self.file_carries(&rule.id, &rule.language, file) {
            return true;
        }
        let mut frontier: Vec<(FileId, String)> = vec![(file, head.to_string())];
        let mut seen: HashSet<(FileId, String)> = HashSet::new();
        for _ in 0..IN_TREE_HOPS {
            let mut next = Vec::new();
            for key in frontier {
                if !seen.insert(key.clone()) {
                    continue;
                }
                for (src, name) in imports.bound.get(&key).into_iter().flatten() {
                    if self.file_carries(&rule.id, &rule.language, *src) {
                        return true;
                    }
                    if name != "*" && name != "default" {
                        next.push((*src, name.clone()));
                    }
                }
            }
            frontier = next;
        }
        false
    }

    /// Whether `file` carries `rule`'s evidence, its own or through any
    /// name it imports from one of the tree's modules (Ghost's `const
    /// express = require('../shared/express')`).
    fn carries_through_imports(
        &self,
        rule: &FrameworkRule,
        file: FileId,
        imports: &InTreeImports,
    ) -> bool {
        self.file_carries(&rule.id, &rule.language, file)
            || imports
                .names
                .get(&file)
                .into_iter()
                .flatten()
                .any(|n| self.carries_for(rule, file, n, imports))
    }

    fn is_active(&self, id: &str, language: &str) -> bool {
        self.hits
            .contains_key(&(id.to_string(), language.to_string()))
    }

    fn into_coverage(
        self,
        all: &[FrameworkRule],
        entries: &[FrameworkEntry],
        graph: &Graph,
        matched: &HashSet<(String, String)>,
    ) -> FrameworkCoverage {
        let mut cov = FrameworkCoverage::new();

        // Keyed by language, not just id. A framework with a rule per
        // language (Express has JavaScript and TypeScript ones) would
        // otherwise report the *combined* total on both rows — Ghost
        // printed "express 349 entries" twice for one set of 349, which
        // overstates the surface and invites summing it to 698.
        let mut counts: BTreeMap<(&str, &str), u32> = BTreeMap::new();
        for e in entries {
            let lang = graph
                .callables
                .get(&e.target)
                .map(|c| c.language.as_str())
                .unwrap_or_default();
            *counts.entry((e.framework.as_str(), lang)).or_default() += 1;
        }

        for ((id, language), files) in &self.hits {
            let rule = all.iter().find(|r| r.id == *id && r.language == *language);
            let Some(rule) = rule else { continue };
            let n = *counts.get(&(id.as_str(), language.as_str())).unwrap_or(&0);
            // A rule active only through its JS/TS twin's evidence, or
            // through a configuration file the twin's suite runs under, is
            // no gap of its own.
            if n == 0 {
                let key = (id.clone(), language.clone());
                let twin_entries = twin_language(language)
                    .and_then(|t| counts.get(&(id.as_str(), t)))
                    .is_some_and(|n| *n > 0);
                if self.shared.contains(&key)
                    || (self.path_only.contains(&key) && twin_entries)
                {
                    continue;
                }
            }

            if rule.has_matchers() {
                cov.recognised.push(RecognisedFramework {
                    id: id.clone(),
                    language: language.clone(),
                    kind: rule.kind,
                    entries: n,
                });
            } else {
                let gap = rules::gap_for(id, language);
                cov.seen_no_rules.push(SeenFramework {
                    id: id.clone(),
                    language: language.clone(),
                    files: *files,
                    reason: if gap.is_empty() {
                        "cgg has no entry rules for this framework".to_string()
                    } else {
                        gap.to_string()
                    },
                });
            }
        }
        // A recognised framework that produced nothing is reported as a
        // gap too. Zero entries beside a name reads as "there are none",
        // and on a framework cgg claims to understand that is the most
        // dangerous line in the table.
        //
        // Except the anonymous globals harness when a named harness of its
        // language took the test files: it stood in for nothing there.
        let named_harness: HashSet<String> = cov
            .recognised
            .iter()
            .filter(|r| {
                r.kind == TrustKind::Test
                    && r.entries > 0
                    && rules::harness_globals_rank(&r.id, &r.language) != 1
            })
            .map(|r| r.language.clone())
            .collect();
        cov.recognised.retain(|r| {
            r.entries > 0
                || rules::harness_globals_rank(&r.id, &r.language) != 1
                || !named_harness.contains(&r.language)
        });
        // A rule whose matches all merged into another rule's entries
        // found its handlers; it just does not name them. Nor is a rule
        // the table names as silent when empty a gap.
        cov.recognised.retain(|r| {
            r.entries > 0
                || !(matched.contains(&(r.id.clone(), r.language.clone()))
                    || rules::silent_when_empty(&r.id, &r.language))
        });
        let mut i = 0;
        while i < cov.recognised.len() {
            if cov.recognised[i].entries == 0 {
                let r = cov.recognised.remove(i);
                let files = *self
                    .hits
                    .get(&(r.id.clone(), r.language.clone()))
                    .unwrap_or(&0);
                let reason = match rules::gap_for(&r.id, &r.language) {
                    "" => "detected, but no entry point matched its rules".to_string(),
                    gap => gap.to_string(),
                };
                cov.seen_no_rules.push(SeenFramework {
                    id: r.id,
                    language: r.language,
                    files,
                    reason,
                });
            } else {
                i += 1;
            }
        }

        let covered = rules::languages_with_rules();
        for (language, files) in &self.files_by_language {
            if !covered.contains(&language.as_str()) {
                cov.no_markers.push(UncoveredLanguage {
                    language: language.clone(),
                    files: *files,
                });
            }
        }

        cov.recognised.sort_by(|a, b| {
            b.entries
                .cmp(&a.entries)
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.language.cmp(&b.language))
        });
        cov.seen_no_rules
            .sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.language.cmp(&b.language)));
        cov.no_markers.sort_by(|a, b| {
            b.files
                .cmp(&a.files)
                .then_with(|| a.language.cmp(&b.language))
        });

        cov.nodes_minted = entries.iter().filter(|e| e.node).count() as u32;
        cov.root_marks_only = entries.iter().filter(|e| !e.node).count() as u32;
        cov
    }
}

/// Copies each Dart library's framework evidence to its `part` files,
/// which cannot import and share the library's imports. A part is tied to
/// its library by either side: the library's `part 'x.dart'` or the
/// part's `part of 'lib.dart'` (relative URIs, or the package's own
/// `package:` URI; `part of name;` is not followed).
fn dart_part_evidence(
    facts: &[FileFacts],
    file_hits: &mut HashSet<(String, String, FileId)>,
) {
    let dart: Vec<&FileFacts> = facts.iter().filter(|f| f.language == "dart").collect();
    if !dart.iter().any(|f| {
        f.imports
            .iter()
            .any(|i| i.kind == "part" || i.kind == "part-of")
    }) {
        return;
    }
    let by_path: HashMap<String, FileId> = dart
        .iter()
        .map(|f| (normalize_path(&f.path_in_tree()), f.file))
        .collect();
    let resolve = |f: &FileFacts, uri: &str| -> Option<FileId> {
        let uri = uri.trim().trim_matches(|c| c == '"' || c == '\'');
        // The package's own `package:app/x.dart` is its `lib/x.dart`,
        // when exactly one file of the tree is.
        if let Some(rest) = uri.strip_prefix("package:") {
            let (_, below) = rest.split_once('/')?;
            let tail = format!("lib/{below}");
            let mut hits = by_path
                .iter()
                .filter(|(p, _)| p.as_str() == tail || p.ends_with(&format!("/{tail}")));
            let first = hits.next()?;
            return hits.next().is_none().then_some(*first.1);
        }
        if uri.contains(':') {
            return None;
        }
        let path = normalize_path(&f.path_in_tree());
        let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        by_path.get(&join_rel(dir, uri)?).copied()
    };
    // (part, library)
    let mut parts: BTreeSet<(FileId, FileId)> = BTreeSet::new();
    for f in &dart {
        for imp in &f.imports {
            match imp.kind.as_str() {
                "part" => {
                    if let Some(p) = resolve(f, &imp.path) {
                        parts.insert((p, f.file));
                    }
                }
                "part-of" => {
                    if let Some(l) = resolve(f, &imp.path) {
                        parts.insert((f.file, l));
                    }
                }
                _ => {}
            }
        }
    }
    let mut by_file: HashMap<FileId, Vec<(String, String)>> = HashMap::new();
    for (id, lang, file) in file_hits.iter() {
        if lang == "dart" {
            by_file
                .entry(*file)
                .or_default()
                .push((id.clone(), lang.clone()));
        }
    }
    for (part, library) in parts {
        if part == library {
            continue;
        }
        for (id, lang) in by_file.get(&library).into_iter().flatten() {
            file_hits.insert((id.clone(), lang.clone(), part));
        }
    }
}

/// How many in-tree `use` hops [`elixir_use_evidence`] follows: an app's
/// `MyAppWeb` is one, a shared `MyApp.Schema` that `use`s another a
/// second.
const ELIXIR_USE_HOPS: usize = 3;

/// Copies each Elixir file's framework evidence to the files that `use`
/// a module it declares. `use M` expands `M.__using__/1` in the caller,
/// so what that macro writes (`use Phoenix.Router`) is the caller's code.
/// Only `use`: an `import` or `alias` of an in-tree module brings in its
/// functions, never its own imports.
///
/// Where `elixir::expand_uses` read what the `use` expands to, those lines
/// are the evidence, not the whole of the used file: `use MyAppWeb,
/// :controller` makes no LiveView.
fn elixir_use_evidence(
    facts: &[FileFacts],
    all: &[FrameworkRule],
    file_hits: &mut HashSet<(String, String, FileId)>,
) -> HashSet<(String, String, FileId)> {
    let mut derived: HashSet<(String, String, FileId)> = HashSet::new();
    let mut declared: HashMap<&str, Vec<FileId>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "elixir") {
        for imp in f.imports.iter().filter(|i| i.kind == "elixir-module") {
            declared.entry(imp.path.as_str()).or_default().push(f.file);
        }
    }
    if declared.is_empty() {
        return derived;
    }
    let rules: Vec<&FrameworkRule> =
        all.iter().filter(|r| r.language == "elixir").collect();
    // Import path → the rules it is evidence of.
    let mut named: HashMap<&str, Vec<&FrameworkRule>> = HashMap::new();
    // The `use`s read through.
    let mut read: HashSet<(FileId, u32)> = HashSet::new();
    for f in facts.iter().filter(|f| f.language == "elixir") {
        for (imp, _) in expansions(f).filter(|(_, brought)| *brought) {
            read.insert((f.file, imp.site_byte));
            let hit = named.entry(imp.path.as_str()).or_insert_with(|| {
                rules
                    .iter()
                    .copied()
                    .filter(|r| {
                        r.detect
                            .iter()
                            .any(|p| import_covers("elixir", &imp.path, p))
                    })
                    .collect()
            });
            for r in hit {
                let key = (r.id.clone(), r.language.clone(), f.file);
                if !file_hits.contains(&key) {
                    derived.insert(key.clone());
                    file_hits.insert(key);
                }
            }
        }
    }
    // (user file, used module's files), each pair once.
    let mut uses: BTreeSet<(FileId, FileId)> = BTreeSet::new();
    for f in facts.iter().filter(|f| f.language == "elixir") {
        for imp in f
            .imports
            .iter()
            .filter(|i| i.kind == "use" && !read.contains(&(f.file, i.site_byte)))
        {
            for g in declared.get(imp.path.as_str()).into_iter().flatten() {
                if *g != f.file {
                    uses.insert((f.file, *g));
                }
            }
        }
    }
    if uses.is_empty() {
        return derived;
    }
    let mut by_file: HashMap<FileId, Vec<(String, String)>> = HashMap::new();
    for (id, lang, file) in file_hits.iter() {
        if lang == "elixir" {
            by_file
                .entry(*file)
                .or_default()
                .push((id.clone(), lang.clone()));
        }
    }
    for _ in 0..ELIXIR_USE_HOPS {
        let mut added = Vec::new();
        for (user, used) in &uses {
            for (id, lang) in by_file.get(used).into_iter().flatten() {
                let key = (id.clone(), lang.clone(), *user);
                if !file_hits.contains(&key) {
                    added.push(key);
                }
            }
        }
        if added.is_empty() {
            break;
        }
        for (id, lang, file) in added {
            by_file
                .entry(file)
                .or_default()
                .push((id.clone(), lang.clone()));
            derived.insert((id.clone(), lang.clone(), file));
            file_hits.insert((id, lang, file));
        }
    }
    derived
}

/// Hands a Ruby file's evidence to the files of the modules it mixes in
/// (`include Hooks` in a model: the `included do before_save :x end` of
/// `Hooks` runs in it; `extend DocMethods` in a Grape API), and a class's
/// to the files of the classes deriving it (`class Admin < App`, `App` a
/// `Sinatra::Base`). Only for the rules whose registrar verbs a file must
/// carry evidence for, and never from or into a test file: a spec's
/// `include Rack::Test` helpers request routes.
fn ruby_mixin_evidence(
    facts: &[FileFacts],
    all: &[FrameworkRule],
    graph: &Graph,
    file_hits: &mut HashSet<(String, String, FileId)>,
) {
    let mut by_file: HashMap<FileId, BTreeSet<&str>> = HashMap::new();
    for r in all.iter().filter(|r| {
        r.language == "ruby"
            && r.kind != TrustKind::Test
            && !r.registrars.is_empty()
            && rules::registrar_paths_for(&r.id, &r.language).is_empty()
    }) {
        for f in facts.iter().filter(|f| f.language == "ruby") {
            if file_hits.contains(&(r.id.clone(), r.language.clone(), f.file)) {
                by_file.entry(f.file).or_default().insert(&r.id);
            }
        }
    }
    if by_file.is_empty() {
        return;
    }
    let files: Vec<&FileFacts> = facts
        .iter()
        .filter(|f| {
            f.language == "ruby"
                && graph
                    .files
                    .get(&f.file)
                    .is_some_and(|r| r.test_role.is_none())
        })
        .collect();
    let refs = |f: &'_ FileFacts, kind: &'static str| {
        f.view_refs
            .iter()
            .filter(move |v| v.kind == kind)
            .map(|v| (v.name.clone(), v.detail.clone()))
            .collect::<Vec<_>>()
    };
    let mut declared: HashMap<String, Vec<FileId>> = HashMap::new();
    for f in &files {
        for (name, _) in refs(f, cgg_lang::RUBY_MODULE_KIND) {
            declared.entry(name).or_default().push(f.file);
        }
        for c in &f.classes {
            declared.entry(c.class_qn.clone()).or_default().push(f.file);
        }
    }
    // (evidence of, evidence for), each pair once.
    let mut links: BTreeSet<(FileId, FileId)> = BTreeSet::new();
    for f in &files {
        for (name, detail) in refs(f, cgg_lang::RUBY_ANCESTOR_KIND) {
            let (how, scope) = detail.split_once('\n').unwrap_or((&detail, ""));
            // A constant is looked up from the enclosing modules out.
            let mut at = scope;
            let found = loop {
                let full = match (name.strip_prefix("::"), at) {
                    (Some(top), _) => top.to_string(),
                    (None, "") => name.clone(),
                    _ => format!("{at}::{name}"),
                };
                if let Some(g) = declared.get(&full) {
                    break Some(g);
                }
                if at.is_empty() || name.starts_with("::") {
                    break None;
                }
                at = at.rsplit_once("::").map_or("", |(outer, _)| outer);
            };
            for g in found.into_iter().flatten().filter(|g| **g != f.file) {
                links.insert(if how == "super" {
                    (*g, f.file)
                } else {
                    (f.file, *g)
                });
            }
        }
    }
    let mut next: HashMap<FileId, Vec<FileId>> = HashMap::new();
    for (from, to) in links {
        next.entry(from).or_default().push(to);
    }
    let mut work: Vec<(FileId, &str)> = by_file
        .iter()
        .flat_map(|(f, ids)| ids.iter().map(|id| (*f, *id)))
        .collect();
    while let Some((from, id)) = work.pop() {
        for to in next.get(&from).into_iter().flatten() {
            if by_file.entry(*to).or_default().insert(id) {
                file_hits.insert((id.to_string(), "ruby".to_string(), *to));
                work.push((*to, id));
            }
        }
    }
}

/// The names a Python tree defines under each module name, for telling a
/// framework's own repository from a package that merely shares a
/// framework's name: `src/flask/` defines `route` and `View`, the names
/// the flask rule looks for; ai-doc-gen's `agents/` defines none of the
/// Agents SDK's.
struct OwnVocabulary {
    /// Directory name or file stem → simple names and owner types
    /// defined in a file under it.
    by_segment: HashMap<String, HashSet<String>>,
}

impl OwnVocabulary {
    fn build(graph: &Graph) -> Self {
        let mut by_segment: HashMap<String, HashSet<String>> = HashMap::new();
        let mut segs_of: HashMap<FileId, Vec<String>> = HashMap::new();
        for c in graph.callables.values() {
            if c.language != "python" || c.synthetic {
                continue;
            }
            let segs = segs_of.entry(c.file).or_insert_with(|| {
                graph
                    .files
                    .get(&c.file)
                    .map(|f| {
                        // The tree's own directories, its root's name too:
                        // what a module path can start with.
                        let p = normalize_path(&f.path_in_tree());
                        p.trim_end_matches(".py")
                            .split('/')
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            });
            let owner = crate::names::owner_from_qn(&c.qualified_name)
                .map(|o| last_segment(o).to_string());
            for seg in segs.iter() {
                let e = by_segment.entry(seg.clone()).or_default();
                e.insert(c.simple_name.clone());
                if let Some(o) = &owner {
                    e.insert(o.clone());
                }
            }
        }
        Self { by_segment }
    }

    /// Whether the tree's module `head` defines one of `rule`'s marker
    /// names: an attribute or registrar verb, or a base type.
    fn defines(&self, head: &str, rule: &FrameworkRule) -> bool {
        let Some(names) = self.by_segment.get(head) else {
            return false;
        };
        rule.attributes
            .iter()
            .chain(&rule.registrars)
            .chain(&rule.base_types)
            .map(|m| last_segment(m))
            .any(|m| !m.contains('*') && names.contains(m))
    }
}

// ---------------------------------------------------------------------
// Per-file evidence
// ---------------------------------------------------------------------

/// Where a Python or JS/TS file's imported names come from, when the
/// module is one of the tree's own files: `(file, local name)` →
/// `(source file, the name there)`.
///
/// A decorator or registrar is usually written through a name the file
/// imports from its own project, not from the framework:
/// `from .celeryconf import app` then `@app.task`, `from . import bp`
/// then `@bp.route`, `import { tool } from "@/lib/ai"`. The file
/// carries no framework import of its own, but the module the name
/// comes from does.
#[derive(Default)]
struct InTreeImports {
    bound: HashMap<(FileId, String), Vec<(FileId, String)>>,
    /// The local names each file binds through an in-tree import.
    names: HashMap<FileId, Vec<String>>,
}

/// How many re-export hops [`InTreeImports`] follows.
const IN_TREE_HOPS: u8 = 3;

const JS_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];

impl InTreeImports {
    fn build(facts: &[FileFacts]) -> Self {
        // Path keys, extension and `__init__`/`index` dropped, `/`-joined:
        // the exact key for relative specifiers, every suffix for absolute
        // and aliased ones.
        let mut exact: HashMap<String, Vec<FileId>> = HashMap::new();
        let mut suffix: HashMap<String, Vec<FileId>> = HashMap::new();
        for f in facts {
            if !matches!(f.language.as_str(), "python" | "javascript" | "typescript") {
                continue;
            }
            // Inside the tree: a suffix key must not be completed by the
            // directories the tree sits in.
            let path = normalize_path(&f.path_in_tree());
            let Some(key) = module_key(&path) else {
                continue;
            };
            exact.entry(key.clone()).or_default().push(f.file);
            let segs: Vec<&str> = key.split('/').collect();
            for i in 0..segs.len() {
                suffix.entry(segs[i..].join("/")).or_default().push(f.file);
            }
        }
        let mut out = InTreeImports::default();
        for f in facts {
            let lang = f.language.as_str();
            if !matches!(lang, "python" | "javascript" | "typescript") {
                continue;
            }
            let path = normalize_path(&f.path_in_tree());
            let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            for imp in &f.imports {
                let spec = imp.path.trim().trim_matches(|c| c == '"' || c == '\'');
                let targets: Vec<FileId> = if lang == "python" {
                    py_targets(dir, spec, &exact, &suffix)
                } else {
                    js_targets(dir, spec, &exact, &suffix)
                };
                for (local, orig) in import_names(lang, imp) {
                    // `from .. import celeryconf` names a submodule as
                    // often as a member of the package.
                    if lang == "python" && imp.kind == "from-import" {
                        let sub = if spec.chars().all(|c| c == '.') {
                            format!("{spec}{orig}")
                        } else {
                            format!("{spec}.{orig}")
                        };
                        for t in py_targets(dir, &sub, &exact, &suffix) {
                            if t != f.file {
                                out.bound
                                    .entry((f.file, local.clone()))
                                    .or_default()
                                    .push((t, "*".to_string()));
                            }
                        }
                    }
                    if targets.is_empty() {
                        continue;
                    }
                    out.names.entry(f.file).or_default().push(local.clone());
                    let e = out.bound.entry((f.file, local)).or_default();
                    for t in &targets {
                        if *t != f.file {
                            e.push((*t, orig.clone()));
                        }
                    }
                }
            }
        }
        out
    }
}

/// `a/b/c.py` → `a/b/c`, `a/b/__init__.py` → `a/b`, `a/b/index.ts` →
/// `a/b`; `None` for a file that is not a module.
fn module_key(path: &str) -> Option<String> {
    let (stem, ext) = path.rsplit_once('.')?;
    if ext != "py" && !JS_EXTENSIONS.contains(&ext) {
        return None;
    }
    let stem = stem.strip_suffix(".d").unwrap_or(stem);
    let stem = stem
        .strip_suffix("/__init__")
        .or_else(|| stem.strip_suffix("/index"))
        .unwrap_or(stem);
    let stem = stem.trim_start_matches("./");
    (!stem.is_empty()).then(|| stem.to_string())
}

/// Join `dir` and a relative path, resolving `.` and `..`.
fn join_rel(dir: &str, rel: &str) -> Option<String> {
    let root = if dir.starts_with('/') { "/" } else { "" };
    let mut segs: Vec<&str> = dir
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            // Climbing past a leading `..` (a root given as `../x`)
            // keeps it; climbing past an absolute root is no path.
            ".." => match segs.last() {
                Some(s) if *s != ".." => {
                    segs.pop();
                }
                _ if root.is_empty() => segs.push(".."),
                _ => return None,
            },
            p => segs.push(p),
        }
    }
    Some(format!("{root}{}", segs.join("/")))
}

fn py_targets(
    dir: &str,
    spec: &str,
    exact: &HashMap<String, Vec<FileId>>,
    suffix: &HashMap<String, Vec<FileId>>,
) -> Vec<FileId> {
    if spec.is_empty() {
        return Vec::new();
    }
    if spec.starts_with('.') {
        let level = spec.chars().take_while(|c| *c == '.').count();
        let rest = spec[level..].replace('.', "/");
        let up = "../".repeat(level - 1);
        let Some(key) = join_rel(dir, &format!("{up}{rest}")) else {
            return Vec::new();
        };
        return exact.get(&key).cloned().unwrap_or_default();
    }
    suffix
        .get(&spec.replace('.', "/"))
        .cloned()
        .unwrap_or_default()
}

fn js_targets(
    dir: &str,
    spec: &str,
    exact: &HashMap<String, Vec<FileId>>,
    suffix: &HashMap<String, Vec<FileId>>,
) -> Vec<FileId> {
    let strip_ext = |s: &str| -> String {
        match s.rsplit_once('.') {
            Some((stem, ext)) if JS_EXTENSIONS.contains(&ext) => stem.to_string(),
            _ => s.to_string(),
        }
    };
    if spec.starts_with("./") || spec.starts_with("../") {
        let Some(key) = join_rel(dir, &strip_ext(spec)) else {
            return Vec::new();
        };
        return exact.get(&key).cloned().unwrap_or_default();
    }
    // A path alias (`@/lib/ai`, `~/lib/ai`, `#lib/ai`, `$lib/ai`): the
    // rest after its first segment, matched as a path suffix. A bare
    // package name is a dependency, never the tree's.
    let rest =
        if let Some(r) = spec.strip_prefix("@/").or_else(|| spec.strip_prefix("~/")) {
            r
        } else if spec.starts_with(['#', '$']) {
            match spec.split_once('/') {
                Some((_, r)) => r,
                None => return Vec::new(),
            }
        } else {
            return Vec::new();
        };
    suffix.get(&strip_ext(rest)).cloned().unwrap_or_default()
}

/// The names one import record binds, as `(local, name in the module)`.
fn import_names(lang: &str, imp: &cgg_core::ImportRecord) -> Vec<(String, String)> {
    let mut out = Vec::new();
    match imp.kind.as_str() {
        "from-import" | "re-export" => {
            for item in imp.alias.split(',') {
                let item = item.trim().trim_matches(|c| c == '(' || c == ')').trim();
                if item.is_empty() || item == "*" {
                    continue;
                }
                let (orig, local) = match item.split_once(" as ") {
                    Some((o, l)) => (o.trim(), l.trim()),
                    None => (item, item),
                };
                out.push((local.to_string(), orig.to_string()));
            }
        }
        "import" => {
            let alias = imp.alias.trim();
            if lang == "python" {
                // `import pkg.mod as m` binds `m`; `import pkg.mod` binds
                // `pkg`, which is not the module's own name.
                if !alias.is_empty() && !imp.path.contains(',') {
                    out.push((alias.to_string(), "*".to_string()));
                }
            } else if !alias.is_empty() {
                out.push((alias.to_string(), "*".to_string()));
            }
        }
        _ => {}
    }
    out
}

/// The names an import path is made of, for `detect` patterns: each
/// `/`-separated component whole (`helloworld.grpc.pb.h`) and each segment
/// between `.`, `/`, `:` and `\\` (`GreeterGrpcKt` of
/// `com.x.GreeterGrpcKt.GreeterCoroutineImplBase`).
fn import_segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .chain(path.split(['.', '/', ':', '\\']))
        .filter(|s| !s.is_empty())
}

/// Whether `f` declares a class (on a method record or a class record)
/// whose base is written exactly as one of `wanted` that names a
/// namespace with `::` or `\\` (`RubyLLM::Tool`, `\\Laravel\\Mcp\\Server\\Tool`).
/// A bare or dotted name is too common to prove a framework.
fn declares_qualified_base(f: &FileFacts, wanted: &[String]) -> bool {
    if !wanted.iter().any(|w| is_qualified(w)) {
        return false;
    }
    let written = |b: &String| qualified_base_named(b, wanted);
    f.definitions
        .iter()
        .any(|d| d.base_types.iter().any(written))
        || f.classes.iter().any(|c| c.base_types.iter().any(written))
}

fn is_qualified(name: &str) -> bool {
    let name = name.trim_start_matches(['\\', ':']);
    name.contains("::") || name.contains('\\')
}

/// Whether `base`, as written, is one of the `wanted` bases spelled with
/// its namespace (`RubyLLM::Tool`, `ActiveRecord::Migration[8.0]`, its
/// arguments dropped): such a base names the framework itself, which is
/// evidence wherever it is written.
fn qualified_base_named(base: &str, wanted: &[String]) -> bool {
    let b = base
        .split(['[', '(', '<'])
        .next()
        .unwrap_or(base)
        .trim()
        .trim_start_matches(['\\', ':']);
    is_qualified(b)
        && wanted
            .iter()
            .filter(|w| is_qualified(w))
            .any(|w| w.trim_start_matches(['\\', ':']).eq_ignore_ascii_case(b))
}

/// Whether an import path is, or is under, `prefix`.
///
/// Segment-aware so `next` does not match `nextcloud` and `express` does
/// not match `expresso`, while `flask` still matches `flask.views` and
/// `github.com/gin-gonic/gin` matches itself with a version suffix.
/// Every prefix of `path` that [`import_matches`] would accept: the
/// whole path, and the path cut at each separator. Looking these up in
/// the prefix index is equivalent to testing the path against every
/// rule's prefixes, without visiting the rules that cannot match.
fn prefix_keys(path: &str) -> impl Iterator<Item = &str> {
    std::iter::once(path).chain(
        path.char_indices()
            .filter(|&(i, c)| matches!(c, '.' | '/' | ':' | '\\') || (c == '@' && i > 0))
            .map(move |(i, _)| &path[..i]),
    )
}

/// The paths a Rust file writes in attributes and calls and the crates it
/// names with `extern crate`, less those through a module it declares itself (`mod rocket;`).
fn rust_paths<'a>(
    f: &'a FileFacts,
    attributes: Option<&Vec<&'a str>>,
) -> BTreeSet<&'a str> {
    let mut paths: BTreeSet<&str> = attributes
        .into_iter()
        .flatten()
        .map(|a| attribute_key(a))
        .filter(|k| k.contains("::"))
        .collect();
    for r in &f.references {
        if r.path_receiver {
            paths.insert(r.receiver_hint.as_str());
        } else if r.macro_call && r.name.contains("::") {
            paths.insert(r.name.as_str());
        }
    }
    paths.extend(f.rust_extern_crates.iter().map(String::as_str));
    let own: HashSet<&str> = f
        .imports
        .iter()
        .filter(|i| i.path.strip_prefix("self::") == Some(i.alias.as_str()))
        .map(|i| i.alias.as_str())
        .collect();
    paths.retain(|p| !own.contains(p.split("::").next().unwrap_or(p)));
    paths
}

/// Whether a C or C++ file includes one of the headers `detect` names,
/// directly or under a directory of its own (`external/catch.hpp`,
/// `../unity/unity.h`): `detect` matches the include from some path
/// segment on.
fn includes_vendored(f: &FileFacts, detect: &[String]) -> bool {
    f.imports.iter().any(|imp| {
        let raw = imp.path.trim();
        std::iter::once(raw)
            .chain(raw.match_indices('/').map(|(i, _)| &raw[i + 1..]))
            .any(|tail| detect.iter().any(|p| import_matches(tail, p)))
    })
}

/// The predicate the prefix index replaces. Kept as the definition of
/// what "this import proves this framework" means, and pinned to the
/// index by `prefix_index_agrees_with_import_matches` — an index that
/// silently diverged from it would make rules stop firing with no
/// symptom other than a coverage table quietly claiming less.
fn import_matches(path: &str, prefix: &str) -> bool {
    let p = path.trim().trim_matches(|c| c == '"' || c == '\'');
    if p == prefix {
        return true;
    }
    if let Some(rest) = p.strip_prefix(prefix) {
        // `@` is a version pin (`https://deno.land/x/oak@v12.1.0/mod.ts`,
        // `jsr:@oak/oak@^17`), except in first position, where it opens
        // an npm scope and is part of the name.
        return rest.starts_with(['.', '/', ':', '\\'])
            || (!prefix.is_empty() && rest.starts_with('@'));
    }
    // Rust `use axum::routing::get` arrives as `axum::routing::get`;
    // Go module paths may carry a `/v2` major-version suffix.
    p.split(['.', '/', ':', '\\'])
        .next()
        .is_some_and(|head| head == prefix)
}

/// `path` as its language compares import names: folded where they ignore
/// case (`use illuminate\\routing\\Router`, `USE Iso_Fortran_Env`).
fn import_folded<'a>(language: &str, path: &'a str) -> Cow<'a, str> {
    if rules::IMPORTS_IGNORE_CASE.contains(&language) {
        Cow::Owned(path.to_ascii_lowercase())
    } else {
        Cow::Borrowed(path)
    }
}

/// Whether `key`, a cut of the JS/TS specifier `path`, stops before a
/// scheme's `:`: `bun:test` is a module of its own, not one under `bun`.
fn cut_at_scheme(language: &str, path: &str, key: &str) -> bool {
    twin_language(language).is_some()
        && path
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// Module CDNs, by what precedes the package in their URLs.
const MODULE_CDNS: &[&str] = &[
    "https://deno.land/x/",
    "https://esm.sh/",
    "https://esm.run/",
    "https://unpkg.com/",
    "https://cdn.skypack.dev/",
    "https://cdn.jsdelivr.net/npm/",
    "https://jsr.io/",
];

/// The package a JS/TS specifier names through a registry scheme or a
/// module CDN: `express@4` of Deno's `npm:express@4`, `@hono/hono` of
/// `jsr:@hono/hono`, `hono@v3/mod.ts` of `https://deno.land/x/hono@v3/mod.ts`
/// and `https://esm.sh/hono@v3/mod.ts`. Deno's older standard-library URLs
/// (`https://deno.land/std@0.200.0/http/server.ts`) are its JSR packages
/// (`@std/http/server.ts`).
///
/// Also the package a Solidity import reaches by its place in the project:
/// `forge-std/src/Test.sol` of `../lib/forge-std/src/Test.sol`, where
/// Foundry and npm keep their dependencies.
fn registry_package<'a>(language: &str, path: &'a str) -> Option<Cow<'a, str>> {
    if language == "solidity" {
        let kept = ["node_modules/", "lib/"].iter().find_map(|dir| {
            path.match_indices(dir)
                .filter(|(i, _)| *i == 0 || path.as_bytes()[i - 1] == b'/')
                .last()
                .map(|(i, _)| &path[i + dir.len()..])
        })?;
        return (!kept.is_empty()).then_some(Cow::Borrowed(kept));
    }
    twin_language(language)?;
    if let Some(rest) = path
        .strip_prefix("npm:")
        .or_else(|| path.strip_prefix("jsr:"))
    {
        let rest = rest.trim_start_matches('/');
        return (!rest.is_empty()).then_some(Cow::Borrowed(rest));
    }
    if let Some(rest) = path.strip_prefix("https://deno.land/std") {
        // `/http/server.ts`, or `@0.200.0/http/server.ts`.
        let (version, module) = rest.split_once('/')?;
        return (version.is_empty() || version.starts_with('@'))
            .then(|| Cow::Owned(format!("@std/{module}")));
    }
    let rest = MODULE_CDNS.iter().find_map(|c| path.strip_prefix(c))?;
    // esm.sh pins its build (`v135/`, `stable/`) and marks externals (`*`)
    // before the package.
    let rest = match rest.split_once('/') {
        Some((pin, r))
            if pin == "stable"
                || pin.strip_prefix('v').is_some_and(|n| {
                    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                }) =>
        {
            r
        }
        _ => rest,
    };
    let rest = rest.trim_start_matches('*');
    (!rest.is_empty()).then_some(Cow::Borrowed(rest))
}

/// [`import_matches`] by `language`'s own rules ([`import_folded`],
/// [`cut_at_scheme`], [`registry_package`]), as the prefix index reads imports.
fn import_covers(language: &str, path: &str, prefix: &str) -> bool {
    let p = path.trim().trim_matches(|c| c == '"' || c == '\'');
    registry_package(language, p).is_some_and(|q| import_matches(&q, prefix))
        || !cut_at_scheme(language, p, prefix)
            && import_matches(
                &import_folded(language, p),
                &import_folded(language, prefix),
            )
}

fn normalize_path(p: &str) -> String {
    p.replace('\\', "/")
}

/// Whether a file path matches a convention marker (`config/routes.rb`,
/// `urls.py`, `routes/web.php`). Suffix match on path segments, so
/// `app/urls.py` matches `urls.py` but `myurls.py` does not. A marker
/// ending in `/` names a directory, which may sit anywhere in the path
/// (`app/controllers/` matches `src/app/controllers/x.rb`). A `*` inside
/// a marker segment matches any run of characters within one segment
/// (`lua/*/init.lua`, `apisix/plugins/*.lua`).
///
/// Every position is tried, not only the last: `lua/` must match
/// `x/lua/oil/init.lua`, whose last `lua` is the file extension.
fn path_matches(path: &str, marker: &str) -> bool {
    let dir = marker.ends_with('/');
    let want: Vec<&str> = marker.split('/').filter(|s| !s.is_empty()).collect();
    if want.is_empty() {
        return false;
    }
    let have: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let window_matches = |start: usize| {
        want.iter()
            .zip(&have[start..])
            .all(|(w, h)| segment_glob_matches(w, h))
    };
    if dir {
        // The directory must hold something: at least one segment after it.
        (0..have.len().saturating_sub(want.len()))
            .any(|start| start + want.len() < have.len() && window_matches(start))
    } else {
        have.len() >= want.len() && window_matches(have.len() - want.len())
    }
}

/// One path segment against one marker segment, `*` matching any run of
/// characters (none included) within the segment.
fn segment_glob_matches(pattern: &str, segment: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == segment;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if segment.len() < first.len() + last.len()
        || !segment.starts_with(first)
        || !segment.ends_with(last)
    {
        return false;
    }
    let mut rest = &segment[first.len()..segment.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// Whether `file` is one a path-gated rule's method and base-type
/// matchers read ([`rules::method_paths_for`]). A rule with no gate reads
/// every file.
fn file_in_rule_paths(graph: &Graph, rule: &FrameworkRule, file: FileId) -> bool {
    let gate = rules::method_paths_for(&rule.id, &rule.language);
    if gate.is_empty() {
        return true;
    }
    graph.files.get(&file).is_some_and(|f| {
        let path = normalize_path(&f.path_below_root());
        gate.iter().any(|g| path_matches(&path, g))
    })
}

// ---------------------------------------------------------------------
// Matchers
// ---------------------------------------------------------------------

/// Whether a rule's bare registrars and base types need per-file
/// evidence ([`rules::FILE_SCOPED_EVIDENCE`]). A rule detected by path,
/// by call or by its marker alone has no import to ask for.
///
/// Not a test harness: its base classes are reached through the
/// framework's own subclasses (`django.test.TestCase` is a
/// `unittest.TestCase`) that no import of the tree names, and its cases
/// hang off one harness node whatever the file imports
/// ([`rules::test_bases_need_evidence`] names the exceptions).
fn file_scoped(rule: &FrameworkRule) -> bool {
    (rule.kind != TrustKind::Test
        || rules::test_bases_need_evidence(&rule.id, &rule.language))
        && !rule.detect.is_empty()
        && rules::FILE_SCOPED_EVIDENCE.contains(&rule.language.as_str())
}

/// Whether a base type or annotation is one the language makes visible in
/// every file without an import (`Runnable`, `AutoCloseable`, Rust's
/// `Drop`): [`cgg_core::stdlib::IMPLICIT_IMPORTS`]. Written qualified, it
/// must name the implicit package itself (`java.lang.Runnable`), never a
/// lookalike of another package's.
fn implicitly_imported(language: &str, marker: &str) -> bool {
    let m = marker.trim().trim_start_matches(['@', '#', '[']);
    let m = m.split(['<', '[', '(']).next().unwrap_or(m).trim();
    let last = m.rsplit(['.', ':']).next().unwrap_or(m);
    let qualifier = m
        .strip_suffix(last)
        .unwrap_or("")
        .trim_end_matches(['.', ':']);
    let implicit_qualifier = qualifier.is_empty()
        || matches!(
            qualifier,
            "java.lang" | "kotlin" | "Thread" | "std::prelude"
        )
        || qualifier.starts_with("kotlin.");
    implicit_qualifier && cgg_core::stdlib::implicitly_imported(language, last)
}

/// The name a marker is written through: `app` of `app.task`, `tools` of
/// `tools.BaseTool`, `rig` of `rig::tool::Tool`, the whole of a bare one.
fn marker_head(marker: &str) -> &str {
    let m = marker.trim().trim_start_matches(['@', '#', '[']);
    let m = m.split(['<', '[', '(']).next().unwrap_or(m);
    m.split(['.', ':']).next().unwrap_or(m).trim()
}

/// Whether one of `rule`'s registrars names `context` with its receiver:
/// `server.resource` matches `server.resource` and `app.server.resource`,
/// never a bare `resource` entry.
fn names_receiver(rule: &FrameworkRule, context: &str) -> bool {
    let ctx = context.to_ascii_lowercase();
    rule.registrars.iter().any(|reg| {
        let reg = reg.to_ascii_lowercase();
        reg.contains(['.', ':'])
            && (ctx == reg
                || ctx
                    .strip_suffix(reg.as_str())
                    .is_some_and(|head| head.ends_with(['.', ':'])))
    })
}

/// Registrar verbs that collide with ordinary vocabulary.
///
/// `get`, `add` and `use` name HTTP routes *and* map lookups, list
/// appends and dependency injection. Detection gates them to projects
/// that use the framework at all, but inside such a project every
/// `session.get(k)` still looks like a route.
///
/// A match on one of these needs corroboration: either the call carries
/// an identity (a route string), or it is receiver-less — axum's
/// `get(handler)` is a free function, `crate_ids.get(id)` is not.
/// Distinctive verbs (`HandleFunc`, `RegisterWorkflow`, `add_action`)
/// need neither, because nothing else is called that.
const AMBIGUOUS_VERBS: &[&str] = &[
    "get", "post", "put", "delete", "patch", "head", "options", "add", "all", "use",
    "route", "match", "handle", "process", "on", "view", "resource", "any", "list",
    "create", "update",
];

/// Whether a marker list contains `needle`, comparing case-insensitively.
///
/// Go writes `GET`, Rails writes `get` and NestJS writes `Get` for the
/// same concept; a case-sensitive compare would need three copies of
/// every verb list.
fn contains_ci(list: &[String], needle: &str) -> bool {
    list.iter().any(|m| m.eq_ignore_ascii_case(needle))
}

/// [`contains_ci`], plus naming-convention patterns: `test*` matches a
/// name that starts with `test` and continues (`test_x`, `testFoo`,
/// `test1`), and `*_test` one that ends with `_test` after a non-empty
/// stem. Patterns compare case-sensitively — the case IS the convention
/// (`go test` runs `TestFoo`, never `testFoo`) — and a prefix pattern
/// refuses a continuation that starts with a lowercase letter, so `Test*`
/// does not take `Testing` and `test*` does not take `tests`. An infix
/// pattern `get*R` needs both ends around a non-empty middle, with the
/// prefix's word boundary (`getHomeR`, never `getter` or `getR`).
fn matches_ci_or_pattern(list: &[String], needle: &str) -> bool {
    list.iter().any(|m| name_pattern_matches(m, needle))
}

/// A callable's name against a rule's `methods`: [`name_pattern_matches`],
/// except that an exact name is compared case-sensitively for the rules
/// [`rules::methods_case_sensitive`] lists.
fn method_name_matches(rule: &FrameworkRule, name: &str) -> bool {
    if rules::methods_case_sensitive(&rule.id, &rule.language) {
        return rule.methods.iter().any(|m| {
            if m.contains('*') {
                name_pattern_matches(m, name)
            } else {
                m == name
            }
        });
    }
    matches_ci_or_pattern(&rule.methods, name)
}

/// [`method_name_matches`] for a callable, plus owner-qualified patterns:
/// a method written `owner.name` or `owner:name` (`love.update`,
/// `GM:Think`, `GM:*`) matches a callable whose qualified name ends in
/// that owner (case-sensitive, on a segment boundary) and a name the
/// part after the separator matches. A LÖVE `love.update` and a game
/// object's `Player:update` share a simple name; only the owner tells
/// them apart.
fn callable_matches_methods(
    rule: &FrameworkRule,
    node: &cgg_core::graph::CallableNode,
) -> bool {
    if method_name_matches(rule, &node.simple_name) {
        return true;
    }
    rule.methods
        .iter()
        .any(|m| owner_qualified_matches(m, &node.qualified_name))
}

/// Whether `node` declares parameters and matches the rule's `methods`
/// only through a pattern [`rules::methods_take_no_arguments`] confines
/// to a parameterless method: XCTest runs `testAdds`, never
/// `testHelper:` (`testHelper(x:)`).
fn matched_only_with_arguments(
    rule: &FrameworkRule,
    node: &cgg_core::graph::CallableNode,
) -> bool {
    let no_arg = rules::methods_take_no_arguments(&rule.id, &rule.language);
    if no_arg.is_empty() || !declares_parameters(node) {
        return false;
    }
    let others: Vec<String> = rule
        .methods
        .iter()
        .filter(|m| !no_arg.contains(&m.as_str()))
        .cloned()
        .collect();
    !matches_ci_or_pattern(&others, &node.simple_name)
}

/// Whether a method's declaration names a parameter: an Objective-C
/// selector with a keyword argument (`testHelper:(int)x`), or a
/// parameter list that is not empty (`func testHelper(x: Int)`).
fn declares_parameters(node: &cgg_core::graph::CallableNode) -> bool {
    let sig = node.signature_hint.as_str();
    let after = sig
        .find(node.simple_name.as_str())
        .map(|i| &sig[i + node.simple_name.len()..])
        .unwrap_or(sig);
    if node.language == "objc" {
        return after.trim_start().starts_with(':');
    }
    match after.trim_start().strip_prefix('(') {
        Some(rest) => !rest.trim_start().starts_with(')'),
        None => false,
    }
}

fn owner_qualified_matches(pattern: &str, qualified_name: &str) -> bool {
    let Some(sep) = pattern.rfind(['.', ':']) else {
        return false;
    };
    let (owner, name) = (&pattern[..sep], &pattern[sep + 1..]);
    let owner = owner.trim_end_matches(':');
    if owner.is_empty() || name.is_empty() {
        return false;
    }
    let Some(qsep) = qualified_name.rfind(['.', ':']) else {
        return false;
    };
    let q_owner = qualified_name[..qsep].trim_end_matches(':');
    let q_name = &qualified_name[qsep + 1..];
    let owner_ok = q_owner == owner
        || q_owner
            .strip_suffix(owner)
            .is_some_and(|head| head.ends_with(['.', ':']));
    owner_ok && name_pattern_matches(name, q_name)
}

pub(crate) fn name_pattern_matches(pattern: &str, name: &str) -> bool {
    // An infix pattern needs both ends and a non-empty middle, and the
    // prefix's word boundary as a prefix pattern does: `sqlite3_*_init`,
    // `HAL_*Callback`, yesod's `get*R` (`getHomeR`, never `getR` or
    // `getterR`). Case-sensitive, like the other patterns.
    if let Some((prefix, suffix)) = pattern.split_once('*')
        && !prefix.is_empty()
        && !suffix.is_empty()
        && !suffix.contains('*')
    {
        let bounded = !prefix.ends_with(|c: char| c.is_ascii_alphanumeric());
        return name
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .and_then(|middle| middle.chars().next())
            .is_some_and(|c| bounded || !c.is_ascii_lowercase());
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        // `test_*` already ends at a word boundary; `test*` must not run
        // on into a longer lowercase word.
        let bounded = !prefix.ends_with(|c: char| c.is_ascii_alphanumeric());
        return name
            .strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| bounded || !c.is_ascii_lowercase());
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return name.len() > suffix.len() && name.ends_with(suffix);
    }
    pattern.eq_ignore_ascii_case(name)
}

/// The path of each route annotation written with a constant
/// ([`cgg_lang::jvm_constants::ANNOTATION_ROUTE_KIND`]), by its method's
/// file and first byte and its text.
type ConstantPaths<'a> = HashMap<(FileId, u32, &'a str), &'a str>;

fn constant_paths_of(facts: &[FileFacts]) -> ConstantPaths<'_> {
    facts
        .iter()
        .flat_map(|f| f.view_refs.iter().map(move |v| (f.file, v)))
        .filter(|(_, v)| v.kind == cgg_lang::jvm_constants::ANNOTATION_ROUTE_KIND)
        .map(|(file, v)| ((file, v.site_byte, v.detail.as_str()), v.name.as_str()))
        .collect()
}

/// **Shape A** — a marker on the definition.
///
/// The highest-evidence shape in the set: the framework's own
/// registration syntax is sitting on the callable. Only the precise
/// route string is uncertain, never whether this is an entry point.
#[allow(clippy::too_many_arguments)]
fn match_attributes(
    graph: &Graph,
    idx: &BaseTypeIndex,
    rule: &FrameworkRule,
    evidence: &Detection,
    imports: &InTreeImports,
    mock_names: &HashMap<FileId, Vec<String>>,
    clients: &DeclarativeClients,
    constant_paths: &ConstantPaths<'_>,
    cs_scope: Option<&dotnet::CsScope<'_>>,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.attributes.is_empty() {
        return;
    }
    let cs_scope = cs_scope.filter(|_| rule.language == "csharp");
    let gated: Vec<String> = rules::gated_attributes(&rule.id, &rule.language)
        .iter()
        .map(|a| a.to_string())
        .collect();
    // Attributes that make a test case only in a test file or a class
    // deriving the rule's base (Spock's `string-named`).
    let need_test_class = rules::attributes_need_test_class(&rule.id, &rule.language);
    let need_base = rules::attributes_need_rule_base(&rule.id, &rule.language);
    let in_test_class = |node: &cgg_core::graph::CallableNode, key: &str| {
        if !need_base.contains(&key)
            && graph
                .files
                .get(&node.file)
                .is_some_and(|f| f.test_role.is_some())
        {
            return true;
        }
        let Some(types) = idx.bases.get(&(node.file, node.start_byte)) else {
            return false;
        };
        let context = crate::names::split_last_segment(&node.qualified_name)
            .map(|(o, _)| o)
            .unwrap_or("");
        find_in_base_chain(
            types,
            context,
            node.file,
            &idx.by_owner,
            &rule.base_types,
            rules::LEXICAL_CONSTANT_LANGS.contains(&rule.language.as_str()),
            &|base, _| idx.pattern_admits(rule, base),
        )
        .is_some()
    };
    // A JVM annotation is the framework's only where the file imports it
    // (or writes it qualified): `@Scheduled` over a class of the file's
    // own package is that package's annotation, whatever another file of
    // the tree imports.
    let import_scoped = !rule.detect.is_empty()
        && rules::IMPORT_SCOPED_ATTRIBUTES.contains(&rule.language.as_str());
    // A marker two rules share (`__global__`, CUDA's and HIP's) belongs
    // to one per file: the rule whose evidence the file carries.
    let own_file_only = rules::attributes_need_file_evidence(&rule.id, &rule.language);
    let yields_to = rules::attributes_yield_to(&rule.id, &rule.language);
    // The attribute macros the tree itself defines, for a rule they
    // override.
    let own_macros: HashSet<&str> =
        if rules::attributes_refuse_own_macros(&rule.id, &rule.language) {
            graph
                .callables
                .values()
                .filter(|c| c.language == rule.language)
                .filter(|c| {
                    c.attributes
                        .iter()
                        .any(|a| attribute_key(a) == "proc_macro_attribute")
                })
                .map(|c| c.simple_name.as_str())
                .collect()
        } else {
            HashSet::new()
        };
    let folded_marker = rules::path_attribute_folds_into_verb(&rule.id, &rule.language);
    let route_keyword = rules::attribute_route_keyword(&rule.id, &rule.language);
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        // JAX-RS `@GET @Path("/{id}")` is one handler at one route: the
        // path marker gives the verb its path and mints nothing itself.
        let folded_path: Option<Option<String>> = folded_marker.and_then(|p| {
            let path_attr = node
                .attributes
                .iter()
                .find(|a| attribute_verb(a).eq_ignore_ascii_case(p))?;
            node.attributes
                .iter()
                .any(|a| {
                    let v = attribute_verb(a);
                    !v.eq_ignore_ascii_case(p)
                        && matches_ci_or_pattern(&rule.attributes, v)
                })
                .then(|| attribute_route_arg(path_attr))
        });
        if own_file_only && !evidence.file_carries(&rule.id, &rule.language, node.file) {
            continue;
        }
        if yields_to
            .iter()
            .any(|other| evidence.file_carries(other, &rule.language, node.file))
        {
            continue;
        }
        // A script (`build.gradle.kts`) is compiled with its host's
        // default imports, which no line of the file states.
        let script = || {
            graph
                .files
                .get(&node.file)
                .is_some_and(|f| f.path.extension().is_some_and(|e| e == "kts"))
        };
        let file_imports = !import_scoped
            || evidence.file_carries(&rule.id, &rule.language, node.file)
            || script();
        // A declarative HTTP client's method (`@FeignClient`, Micronaut
        // `@Client`, `@RegisterRestClient`, `@HttpExchange`) sends the
        // request its mapping annotation describes; it serves nothing.
        if rule.kind == TrustKind::Network && clients.contains(node) {
            continue;
        }
        let mocks = mock_names.get(&node.file);
        for attr in &node.attributes {
            let key = attribute_key(attr);
            let verb = attribute_verb(attr);
            if own_macros.contains(key) {
                continue;
            }
            if !need_test_class.is_empty()
                && (need_test_class.contains(&key) || need_test_class.contains(&verb))
                && !in_test_class(node, key)
            {
                continue;
            }
            // `@patch(...)` / `@mock.patch(...)` replace an object for a
            // test; the `patch` verb of an HTTP rule must not read them.
            if mocks.is_some_and(|m| is_mock_decorator(m, key)) {
                continue;
            }
            let listed = matches_ci_or_pattern(&rule.attributes, key)
                || matches_ci_or_pattern(&rule.attributes, verb);
            if !listed && gated.is_empty() {
                continue;
            }
            if let Some(scope) = cs_scope {
                let names = |n: &str| {
                    matches_ci_or_pattern(&rule.attributes, n)
                        || matches_ci_or_pattern(&gated, n)
                };
                let counts = match scope.attribute(rule, node, verb, &names) {
                    dotnet::Attribute::Own => false,
                    dotnet::Attribute::Derived => true,
                    dotnet::Attribute::Outside => {
                        listed
                            || names(verb)
                                && (evidence.file_carries(
                                    &rule.id,
                                    &rule.language,
                                    node.file,
                                ) || rule
                                    .detect
                                    .iter()
                                    .any(|p| import_covers(&rule.language, key, p)))
                    }
                };
                if !counts {
                    continue;
                }
            } else if !listed {
                continue;
            }
            // A PHP docblock annotation is recorded by its class's full
            // name, which says whose it is: `@OA\Get` is no route.
            if rule.language == "php"
                && attr.starts_with('@')
                && key.contains('\\')
                && !rule.detect.is_empty()
                && !rule
                    .detect
                    .iter()
                    .any(|p| import_covers(&rule.language, key, p))
            {
                continue;
            }
            if folded_path.is_some()
                && folded_marker.is_some_and(|p| verb.eq_ignore_ascii_case(p))
            {
                continue;
            }
            // A Kotlin class's annotations sit on its class-node
            // constructor; a route prefix there (`@Path("/items")`,
            // `@RequestMapping`) is the class's, served by no handler.
            if node.language == "kotlin"
                && node.kind == CallableKind::Constructor
                && rule.kind == TrustKind::Network
                && rules::HTTP_PREFIX_ANNOTATIONS
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(verb))
            {
                continue;
            }
            if !file_imports
                && !rule
                    .detect
                    .iter()
                    .any(|p| import_covers(&rule.language, key, p))
                && !evidence.carries_for(rule, node.file, marker_head(key), imports)
                && !implicitly_imported(&rule.language, key)
            {
                continue;
            }
            let route = if rule.kind == TrustKind::Tool {
                tool_route(
                    &attribute_keyed_name(attr).unwrap_or_default(),
                    &attribute_positional_string(attr).unwrap_or_default(),
                    &node.simple_name,
                )
            } else if let Some(key) = route_keyword {
                let path = attribute_keyed_string(attr, key)
                    .unwrap_or_else(|| node.simple_name.clone());
                format!("{verb}(\"{path}\")")
            } else {
                let path = if rule.language == "python"
                    && matches!(rule.kind, TrustKind::Queue | TrustKind::Schedule)
                {
                    task_name(attr)
                } else {
                    match constant_paths.get(&(node.file, node.start_byte, attr.as_str()))
                    {
                        // Written with a constant: its value, or unknown.
                        Some(path) => Some(path.to_string()).filter(|p| !p.is_empty()),
                        None => attribute_route_arg(attr)
                            .or_else(|| folded_path.clone().flatten()),
                    }
                };
                match path {
                    Some(path) => format!("{verb}(\"{path}\")"),
                    None => String::new(),
                }
            };
            out.push(FrameworkEntry {
                framework: rule.id.clone(),
                kind: rule.kind,
                shape: EntryShape::Attribute,
                route,
                target: *id,
                target_name: node.qualified_name.clone(),
                evidence: attr.trim().to_string(),
                file: node.file,
                site_line: node.start_line,
                node: rule.node,
            });
            // No `break`: stacked decorators are one handler serving
            // several routes, and `@app.get("/a")` + `@app.post("/a")`
            // are two entry points. `dedup` keys on the route, so
            // identical markers still collapse.
        }
    }
}

/// Keywords whose value names a Python task (`@app.task(name="mail.send")`,
/// dramatiq's `actor_name=`).
const TASK_NAME_KEYS: &[&str] = &["name", "actor_name", "task_id", "id"];

/// What a Python task decorator calls its task: the string under a name
/// keyword, else the first positional one. Any other string is a setting
/// (`queue="slow"`, huey's `crontab(minute="0")`), which several tasks
/// share.
fn task_name(attr: &str) -> Option<String> {
    TASK_NAME_KEYS
        .iter()
        .find_map(|k| attribute_keyed_string(attr, k))
        .or_else(|| {
            split_top_level_args(attribute_args(attr)?)
                .into_iter()
                .filter(|a| split_keyed(a).is_none())
                .find_map(quoted)
        })
}

/// HTTP method names a route decorator may write before its path
/// (aiohttp's `@routes.route("GET", "/x")`); `*` is any method. The
/// registrar capture steps over the same tokens.
const LEADING_METHOD_TOKENS: &[&str] = &[
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT", "TRACE", "*",
];

/// An attribute's route: its first string argument, or the second when
/// the first is an HTTP method ([`LEADING_METHOD_TOKENS`]) and the second
/// is a URL path.
fn attribute_route_arg(attr: &str) -> Option<String> {
    let first = attribute_string_arg(attr)?;
    if !LEADING_METHOD_TOKENS.contains(&first.as_str()) {
        return Some(first);
    }
    // The text after the first string's closing quote, read as the
    // argument list it continues.
    let open = attr.find('(')?;
    let body = &attr[open + 1..];
    let quote_at = body.find(['"', '\''])?;
    let rest = &body[quote_at + 1..];
    let close = rest.find(&body[quote_at..quote_at + 1])?;
    let after = format!("({}", &rest[close + 1..]);
    // Only a URL path takes the route from the method:
    // `Route(methods: ['GET', 'POST'])` is not routed `POST`.
    Some(
        attribute_string_arg(&after)
            .filter(|p| p.starts_with('/'))
            .unwrap_or(first),
    )
}

// ---------------------------------------------------------------------
// Tool names
// ---------------------------------------------------------------------

/// Keys whose value names a tool rather than describing it. Matches
/// `cgg_lang`'s registrar capture, which fills `RefRecord::name_arg`
/// from the same keys.
const TOOL_NAME_KEYS: &[&str] = &["name", "id", "uri"];

/// The identity of a `tool`-kind entry: what the model calls it by.
///
/// A route rule takes the first string argument, which for a tool is as
/// often its description (`#[tool(description = "…")]`, LangChain4j
/// `@Tool("…")`) or a model id (`Agent('openai:gpt-4o', tools=[…])`) as
/// its name. So: a `name`/`id`/`uri` argument first, then a positional
/// string only when it is shaped like a name, then the callable's own
/// name — the default every tool framework uses. Empty (the node falls
/// back to the target's qualified name) when none applies, as for an
/// inline closure whose synthesized name means nothing to a model.
fn tool_route(keyed: &str, positional: &str, own_name: &str) -> String {
    let keyed = keyed.trim();
    if !keyed.is_empty() {
        return keyed.to_string();
    }
    if tool_name_shaped(positional) {
        return positional.trim().to_string();
    }
    own_name.trim().to_string()
}

/// A base-type tool (`class Search(BaseTool)`, `impl Tool for Search`)
/// is named after its type, so every method the rule enters lands on the
/// one node of that tool.
fn tool_owner_route(qualified_name: &str) -> String {
    crate::names::owner_from_qn(qualified_name)
        .map(|o| last_segment(o).to_string())
        .unwrap_or_default()
}

/// Whether a string reads as a tool name or a resource URI rather than
/// prose or a model id: no whitespace, and no `:` unless it is a URI's
/// `://`.
fn tool_name_shaped(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.len() > 128 || s.contains(char::is_whitespace) {
        return false;
    }
    if s.contains("://") {
        return true;
    }
    s.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['.', ':', '\\', '/']).next().unwrap_or(path)
}

/// The text between an attribute's outermost parentheses.
fn attribute_args(attr: &str) -> Option<&str> {
    let open = attr.find('(')?;
    let close = attr.rfind(')')?;
    (close > open).then(|| &attr[open + 1..close])
}

/// `"x"` / `'x'` → `x`; anything else → `None`.
fn quoted(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s.trim_start_matches(['r', 'b', 'f', 'u', '@']);
    let first = s.chars().next()?;
    (matches!(first, '"' | '\'' | '`') && s.len() >= 2 && s.ends_with(first))
        .then(|| s[1..s.len() - 1].to_string())
}

/// Split `key = value` / `key: value` when the key is a bare (or quoted)
/// identifier. A URI or a `::` path is not a key.
fn split_keyed(arg: &str) -> Option<(String, &str)> {
    let at = arg.find(['=', ':'])?;
    let (k, rest) = arg.split_at(at);
    let v = &rest[1..];
    if v.starts_with(['=', ':', '/']) {
        return None;
    }
    let k = k.trim();
    let k = quoted(k).unwrap_or_else(|| k.to_string());
    (!k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then_some((k, v.trim()))
}

/// The string an attribute passes under a `name`/`id`/`uri` key,
/// directly or inside one options object (`@Tool({ name: 'x' })`).
fn attribute_keyed_name(attr: &str) -> Option<String> {
    fn scan(body: &str, depth: u8) -> Option<String> {
        for arg in split_top_level_args(body) {
            if let Some(inner) = arg.strip_prefix('{').and_then(|a| a.strip_suffix('}')) {
                if depth < 2
                    && let Some(v) = scan(inner, depth + 1)
                {
                    return Some(v);
                }
                continue;
            }
            if let Some((k, v)) = split_keyed(arg)
                && TOOL_NAME_KEYS.iter().any(|n| n.eq_ignore_ascii_case(&k))
                && let Some(v) = quoted(v)
            {
                return Some(v);
            }
        }
        None
    }
    scan(attribute_args(attr)?, 0)
}

/// The string an attribute passes under keyword `key` (`url_path="x"`).
fn attribute_keyed_string(attr: &str, key: &str) -> Option<String> {
    split_top_level_args(attribute_args(attr)?)
        .into_iter()
        .filter_map(split_keyed)
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| quoted(v))
}

/// The first string an attribute passes positionally (Java's implicit
/// `value` counts as positional).
fn attribute_positional_string(attr: &str) -> Option<String> {
    for arg in split_top_level_args(attribute_args(attr)?) {
        let value = match split_keyed(arg) {
            Some((k, v)) if k == "value" => v,
            Some(_) => continue,
            None => arg,
        };
        if let Some(v) = quoted(value) {
            return Some(v);
        }
    }
    None
}

/// Names each Python file binds to a mocking module
/// ([`cgg_core::stdlib::PY_MOCK_MODULES`]): `patch` from `from
/// unittest.mock import patch`, `mock` from `from unittest import mock` or
/// `import mock`, `um` from `import unittest.mock as um`, and
/// `unittest.mock` itself from `import unittest.mock`. Files binding none
/// are absent.
/// The methods of declarative HTTP client interfaces, as the HTTP
/// collector records them (`cgg_lang::http::DECL_CLIENT_KIND`): file ->
/// (first byte, name).
struct DeclarativeClients(HashMap<FileId, Vec<(u32, String)>>);

impl DeclarativeClients {
    fn build(facts: &[FileFacts]) -> Self {
        let mut by_file: HashMap<FileId, Vec<(u32, String)>> = HashMap::new();
        for f in facts {
            for v in &f.view_refs {
                if v.kind == cgg_lang::http::DECL_CLIENT_KIND {
                    by_file
                        .entry(f.file)
                        .or_default()
                        .push((v.site_byte, v.name.clone()));
                }
            }
        }
        Self(by_file)
    }

    /// Whether `node` is one of them: the method of that name whose span
    /// holds the recorded byte.
    fn contains(&self, node: &cgg_core::graph::CallableNode) -> bool {
        self.0.get(&node.file).is_some_and(|list| {
            list.iter().any(|(b, n)| {
                *n == node.simple_name && node.start_byte <= *b && *b < node.end_byte
            })
        })
    }
}

fn python_mock_bindings(facts: &[FileFacts]) -> HashMap<FileId, Vec<String>> {
    let modules = cgg_core::stdlib::PY_MOCK_MODULES;
    let mut out: HashMap<FileId, Vec<String>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "python") {
        let mut bound: Vec<String> = Vec::new();
        for imp in &f.imports {
            let path = imp.path.trim();
            if imp.kind == "from-import" {
                for item in imp.alias.split(',') {
                    let item = item.trim();
                    if item.is_empty() {
                        continue;
                    }
                    let (name, local) = match item.split_once(" as ") {
                        Some((n, a)) => (n.trim(), a.trim()),
                        None => (item, item),
                    };
                    // `from unittest.mock import patch` binds a member of
                    // the module; `from unittest import mock` the module.
                    let whole = format!("{path}.{name}");
                    if modules.contains(&path) || modules.contains(&whole.as_str()) {
                        bound.push(local.to_string());
                    }
                }
            } else if imp.kind == "import" {
                if !imp.alias.is_empty() {
                    if modules.contains(&path) {
                        bound.push(imp.alias.trim().to_string());
                    }
                    continue;
                }
                for item in path.split(',') {
                    let item = item.trim();
                    if modules.contains(&item) {
                        bound.push(item.to_string());
                    }
                }
            }
        }
        if !bound.is_empty() {
            out.insert(f.file, bound);
        }
    }
    out
}

/// Whether a decorator key is reached through a mock binding: the key is
/// the binding (`patch`) or continues it (`patch.object`, `mock.patch`).
fn is_mock_decorator(bound: &[String], key: &str) -> bool {
    bound.iter().any(|b| {
        key == b
            || key
                .strip_prefix(b.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Drop a rule's attribute entries whose function is not inside a module
/// carrying the rule's module attribute ([`rules::module_gate_attribute`]).
fn keep_in_gating_modules(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    entries: &mut Vec<FrameworkEntry>,
) {
    let mut spans: HashMap<FileId, Vec<(u32, u32)>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == rule.language) {
        for c in &f.attributed_containers {
            if c.attributes
                .iter()
                .any(|a| rules::module_gate_attribute(&rule.id, &rule.language, a))
            {
                spans
                    .entry(f.file)
                    .or_default()
                    .push((c.start_byte, c.end_byte));
            }
        }
    }
    entries.retain(|e| {
        e.framework != rule.id
            || graph.callables.get(&e.target).is_some_and(|n| {
                spans.get(&n.file).is_some_and(|v| {
                    v.iter()
                        .any(|(s, end)| *s <= n.start_byte && n.end_byte <= *end)
                })
            })
    });
}

/// **Shape A, on the container** — `#[pymethods] impl Foo { … }` exposes
/// every member of the block although no member carries a marker.
fn match_container_attributes(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    let wanted: Vec<String> = rules::container_attributes_for(&rule.id, &rule.language)
        .iter()
        .map(|a| a.to_string())
        .collect();
    if wanted.is_empty() {
        return;
    }
    // A constructor-only rule's decorator (`@Injectable()`, a name NestJS
    // shares) is its framework's only in a file carrying its evidence.
    let constructors_only = rules::container_constructors_only(&rule.id, &rule.language);
    let named = rules::container_members_named(&rule.id, &rule.language);
    // (file, container span, the attribute that matched, the type's name),
    // in input order.
    let mut spans: HashMap<FileId, Vec<(u32, u32, String, &str)>> = HashMap::new();
    for f in facts.iter().filter(|f| {
        f.language == rule.language
            && (!constructors_only
                || evidence.file_carries(&rule.id, &rule.language, f.file))
    }) {
        for c in &f.attributed_containers {
            let hit = c.attributes.iter().find(|a| {
                matches_ci_or_pattern(&wanted, attribute_key(a))
                    || matches_ci_or_pattern(&wanted, attribute_verb(a))
            });
            if let Some(a) = hit {
                spans.entry(f.file).or_default().push((
                    c.start_byte,
                    c.end_byte,
                    a.trim().to_string(),
                    c.owner.as_str(),
                ));
            }
        }
    }
    if spans.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        let Some(list) = spans.get(&node.file) else {
            continue;
        };
        let Some((_, _, attr, _)) = list.iter().find(|(s, e, _, owner)| {
            *s <= node.start_byte
                && node.end_byte <= *e
                && (named.is_empty()
                    || named.contains(&node.simple_name.as_str())
                        && node
                            .qualified_name
                            .strip_prefix(owner)
                            .and_then(|m| m.strip_prefix('.'))
                            == Some(node.simple_name.as_str()))
        }) else {
            continue;
        };
        if constructors_only && node.kind != CallableKind::Constructor {
            continue;
        }
        if node
            .attributes
            .iter()
            .any(|a| rules::container_member_skipped(&rule.id, &rule.language, a))
        {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::Attribute,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: if constructors_only {
                format!("constructed by the {attr} injector")
            } else {
                format!("member of {attr} block")
            },
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// **Shape A, on a generated trait's impl** — `#[tonic::async_trait] impl
/// Greeter for S { … }`: the methods of the block that take a `Request<…>`
/// and return a `Response<…>` serve that gRPC service
/// ([`rules::service_impl_attributes_for`]). Only in a file using the
/// framework, and never for a trait the tree declares itself, except in the
/// `<service>_server` module of checked-in generated code: `#[async_trait]`
/// sits on every async trait's impl.
fn match_service_impls(
    graph: &Graph,
    facts: &[FileFacts],
    idx: &BaseTypeIndex,
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    let wanted = rules::service_impl_attributes_for(&rule.id, &rule.language);
    if wanted.is_empty() {
        return;
    }
    // Trait name -> whether a generated server module declares it.
    let mut declared: HashMap<&str, bool> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == rule.language) {
        for d in &f.definitions {
            if !f
                .rust_trait_spans
                .iter()
                .any(|(s, e)| *s <= d.start_byte && d.end_byte <= *e)
            {
                continue;
            }
            let Some((owner, _)) = crate::names::split_last_segment(&d.qualified_name)
            else {
                continue;
            };
            let (module, name) = owner.rsplit_once("::").unwrap_or(("", owner));
            *declared.entry(name).or_default() |= module.ends_with("_server");
        }
    }
    let mut spans: HashMap<FileId, Vec<(u32, u32, &str)>> = HashMap::new();
    for f in facts.iter().filter(|f| {
        f.language == rule.language
            && evidence.file_carries(&rule.id, &rule.language, f.file)
    }) {
        for c in &f.attributed_containers {
            if let Some(a) = c
                .attributes
                .iter()
                .find(|a| wanted.contains(&attribute_verb(a)))
            {
                spans.entry(f.file).or_default().push((
                    c.start_byte,
                    c.end_byte,
                    a.trim(),
                ));
            }
        }
    }
    for (id, node) in &graph.callables {
        if node.synthetic || node.language != rule.language {
            continue;
        }
        let Some((_, _, attr)) = spans.get(&node.file).and_then(|v| {
            v.iter()
                .find(|(s, e, _)| *s <= node.start_byte && node.end_byte <= *e)
        }) else {
            continue;
        };
        let Some(service) = idx
            .bases
            .get(&(node.file, node.start_byte))
            .and_then(|b| b.first())
        else {
            continue;
        };
        if declared.get(last_segment(service)) == Some(&false) {
            continue;
        }
        let serves = node
            .signature_hint
            .split_once("->")
            .is_some_and(|(params, ret)| {
                params.contains("Request<") && ret.contains("Response<")
            });
        if !serves {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::Attribute,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!("implements the `{service}` service in an {attr} block"),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// Constructors a framework calls because of an annotation on their class
/// ([`rules::container_constructor_attributes_for`]): a Spring stereotype
/// class is built by the container. Of a class's own constructors, the
/// sole one is that constructor; among several, the one taking no
/// arguments (what Spring falls back to when none is `@Autowired`). In
/// Kotlin the class node is the primary constructor. Only in a file
/// carrying the rule's evidence: `@Component` is also Dagger's and
/// others' name.
fn match_container_constructors(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    let wanted: Vec<String> =
        rules::container_constructor_attributes_for(&rule.id, &rule.language)
            .iter()
            .map(|a| a.to_string())
            .collect();
    if wanted.is_empty() {
        return;
    }
    // (file, class name) -> (span, the attribute), in input order.
    let mut classes: Vec<(FileId, &str, u32, u32, String)> = Vec::new();
    for f in facts.iter().filter(|f| f.language == rule.language) {
        if !evidence.file_carries(&rule.id, &rule.language, f.file) {
            continue;
        }
        for c in &f.attributed_containers {
            if let Some(a) = c.attributes.iter().find(|a| {
                matches_ci_or_pattern(&wanted, attribute_key(a))
                    || matches_ci_or_pattern(&wanted, attribute_verb(a))
            }) {
                classes.push((
                    f.file,
                    c.owner.as_str(),
                    c.start_byte,
                    c.end_byte,
                    a.trim().to_string(),
                ));
            }
        }
    }
    if classes.is_empty() {
        return;
    }
    let mut by_class: BTreeMap<
        usize,
        Vec<(&CallableId, &cgg_core::graph::CallableNode)>,
    > = BTreeMap::new();
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.kind != CallableKind::Constructor {
            continue;
        }
        // The class's own constructors are named after it; a nested
        // class's lie in the span too, under their own name.
        if let Some(i) = classes.iter().position(|(file, owner, s, e, _)| {
            *file == node.file
                && *s <= node.start_byte
                && node.end_byte <= *e
                && node.simple_name == *owner
        }) {
            by_class.entry(i).or_default().push((id, node));
        }
    }
    for (i, mut ctors) in by_class {
        let attr = &classes[i].4;
        ctors.sort_by_key(|(_, n)| n.start_byte);
        let primary = ctors.iter().find(|(_, n)| n.start_byte == classes[i].2);
        let chosen = if rule.language == "kotlin" && primary.is_some() {
            primary.copied()
        } else if ctors.len() == 1 {
            ctors.first().copied()
        } else {
            let no_args: Vec<_> = ctors
                .iter()
                .filter(|(_, n)| !declares_parameters(n))
                .copied()
                .collect();
            (no_args.len() == 1).then(|| no_args[0])
        };
        let Some((id, node)) = chosen else {
            continue;
        };
        if node.synthetic {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::Attribute,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!("constructs a {attr} class"),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// **Shape B, written in markup** — `Click="OnSave"` in the sibling
/// `.xaml` of a code-behind. The handler is the code-behind's own method;
/// the event is the entry's key.
/// A file-system router's entries ([`rules::FILE_ROUTERS`]): each file
/// under a routing directory exports what the framework calls, and the
/// file's place is the route. Route groups (`(marketing)`) and parallel
/// slots (`@modal`) are not path segments; `[id]` stays as written.
fn match_file_routes(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    let Some(router) = rules::FILE_ROUTERS
        .iter()
        .find(|r| r.id == rule.id && r.languages.contains(&rule.language.as_str()))
    else {
        return;
    };
    // Callables of the language by (file, simple name), top-level only.
    let mut by_file: HashMap<(FileId, &str), Vec<CallableId>> = HashMap::new();
    for (id, c) in &graph.callables {
        if c.language == rule.language && !c.synthetic && !c.qualified_name.contains('.')
        {
            by_file
                .entry((c.file, c.simple_name.as_str()))
                .or_default()
                .push(*id);
        }
    }
    // Members of module-level objects, by where they start.
    let member_at: HashMap<(FileId, u32), CallableId> = graph
        .callables
        .iter()
        .filter(|(_, c)| {
            !router.action_objects.is_empty()
                && c.language == rule.language
                && !c.synthetic
        })
        .map(|(id, c)| ((c.file, c.start_byte), *id))
        .collect();
    let dirs_of_files: Vec<String> = facts
        .iter()
        .filter(|f| f.language == rule.language)
        .map(|f| normalize_path(&f.path_below_root()))
        .collect();
    // Directories holding a file with the router's own evidence (an
    // import under one of the rule's `detect` prefixes, or the router's
    // config file), with every ancestor: a routing directory counts only
    // inside a project that uses the router, not in any `pages/` of a
    // repository that uses it somewhere.
    let mut evidenced: HashSet<String> = HashSet::new();
    for f in facts {
        if !router.languages.contains(&f.language.as_str()) {
            continue;
        }
        let path = normalize_path(&f.path_below_root());
        let name = path.rsplit('/').next().unwrap_or("");
        let config = router
            .config_files
            .iter()
            .any(|c| name.strip_prefix(*c).is_some_and(|r| r.starts_with('.')));
        let imports = f.imports.iter().any(|i| {
            rule.detect.iter().any(|d| {
                i.path == d.trim_end_matches('/') || i.path.starts_with(d.as_str())
            })
        });
        if !(config || imports) {
            continue;
        }
        let mut dir = path.as_str();
        while let Some((parent, _)) = dir.rsplit_once('/') {
            evidenced.insert(parent.to_string());
            dir = parent;
        }
        evidenced.insert(String::new());
    }
    for f in facts.iter().filter(|f| f.language == rule.language) {
        // Below the root, as the evidence above: an `app/` or `pages/`
        // directory the tree sits in is not a routing directory.
        let path = normalize_path(&f.path_below_root());
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segs.contains(&"node_modules") {
            continue;
        }
        let Some((file, parents)) = segs.split_last() else {
            continue;
        };
        // A flat route's dotted name is its path (`users.$id.tsx`), an
        // Astro endpoint's its file name (`robots.txt.ts`).
        let stem = if router.full_stem {
            file.rsplit_once('.').map_or(*file, |(s, _)| s)
        } else {
            file.split('.').next().unwrap_or(file)
        };
        // The exports this file holds for the router, and its route.
        let mut found: Option<(&[&str], String)> = None;
        for (dir, stems) in router.dirs {
            // The routing directory is the outer one (`src/app/app/…` has
            // a route segment named `app`): the one directly under `src`,
            // else the leftmost.
            let positions: Vec<usize> =
                (0..parents.len()).filter(|&i| parents[i] == *dir).collect();
            let Some(&at) = positions
                .iter()
                .find(|&&i| i > 0 && parents[i - 1] == "src")
                .or_else(|| positions.first())
            else {
                continue;
            };
            let Some((_, exports)) = stems.iter().find(|(s, _)| *s == "*" || *s == stem)
            else {
                continue;
            };
            let mut route: Vec<&str> = parents[at + 1..]
                .iter()
                .copied()
                .filter(|s| {
                    !(s.starts_with('@') || (s.starts_with('(') && s.ends_with(')')))
                })
                .collect();
            if stems.iter().any(|(s, _)| *s == "*") && stem != "index" {
                route.push(stem);
            }
            // The project root: the routing directory's parent, above `src`.
            let mut root_end = at;
            if root_end > 0 && parents[root_end - 1] == "src" {
                root_end -= 1;
            }
            let root = parents[..root_end].join("/");
            let root = if path.starts_with('/') && !root.is_empty() {
                format!("/{root}")
            } else {
                root
            };
            if !evidenced.contains(&root) {
                continue;
            }
            let route = if router.flat_routes {
                flat_route(&route)
            } else {
                route.join("/")
            };
            found = Some((exports, format!("/{route}")));
            break;
        }
        if found.is_none()
            && let Some((_, exports)) = router.root_files.iter().find(|(s, _)| *s == stem)
        {
            // Beside a routing directory only: `src/middleware.ts` next to
            // `src/app/`, not any file of that name.
            let parent = parents.join("/");
            let beside = router.dirs.iter().any(|(dir, _)| {
                let prefix = if parent.is_empty() {
                    format!("/{dir}/")
                } else {
                    format!("/{parent}/{dir}/")
                };
                dirs_of_files.iter().any(|p| {
                    let p = if p.starts_with('/') {
                        p.clone()
                    } else {
                        format!("/{p}")
                    };
                    p.contains(&prefix)
                        || (router.flat_routes
                            && p.contains(&format!("{}.", prefix.trim_end_matches('/'))))
                })
            });
            if beside {
                found = Some((exports, String::from("/")));
            }
        }
        let Some((exports, route)) = found else {
            continue;
        };
        // The methods of an object the framework posts to by name
        // (SvelteKit's `actions`): `default` at the route itself.
        for (_, var) in router.action_objects.iter().filter(|(st, _)| *st == stem) {
            let key = format!("={var}");
            for v in &f.view_refs {
                if v.kind != cgg_lang::OBJECT_MEMBER_KIND
                    || object_levels(&v.detail).first().map(|(k, _)| *k)
                        != Some(key.as_str())
                {
                    continue;
                }
                if let Some(id) = member_at.get(&(f.file, v.site_byte))
                    && let Some(c) = graph.callables.get(id)
                {
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::ModulePath,
                        route: if v.name == "default" {
                            format!("POST {route}")
                        } else {
                            format!("POST {route}?/{}", v.name)
                        },
                        target: *id,
                        target_name: c.qualified_name.clone(),
                        evidence: format!("{path} exports `{var}`"),
                        file: c.file,
                        site_line: c.start_line,
                        node: rule.node,
                    });
                }
            }
        }
        // An action that is a function of the module by name
        // (`{ out: logout }`).
        for (_, var) in router.action_objects.iter().filter(|(st, _)| *st == stem) {
            for m in f
                .js_objects
                .iter()
                .filter(|o| o.path == *var)
                .flat_map(|o| &o.members)
            {
                let cgg_core::JsMemberValue::Name(local) = &m.value else {
                    continue;
                };
                for id in by_file.get(&(f.file, local.as_str())).into_iter().flatten() {
                    let Some(c) = graph.callables.get(id) else {
                        continue;
                    };
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::ModulePath,
                        route: if m.name == "default" {
                            format!("POST {route}")
                        } else {
                            format!("POST {route}?/{}", m.name)
                        },
                        target: *id,
                        target_name: c.qualified_name.clone(),
                        evidence: format!("{path} exports `{var}`"),
                        file: c.file,
                        site_line: c.start_line,
                        node: rule.node,
                    });
                }
            }
        }
        let default_local = default_export_name(f);
        for export in exports.iter() {
            let name = if *export == "default" {
                match default_local {
                    Some(n) => n,
                    None => continue,
                }
            } else {
                export
            };
            let Some(ids) = by_file.get(&(f.file, name)) else {
                continue;
            };
            for id in ids {
                let Some(c) = graph.callables.get(id) else {
                    continue;
                };
                out.push(FrameworkEntry {
                    framework: rule.id.clone(),
                    kind: rule.kind,
                    shape: EntryShape::ModulePath,
                    // A SvelteKit parameter matcher is no route either.
                    route: if *export == "match"
                        || NEXT_LIKE_METHOD.contains(export)
                        || route == "/"
                            && *export != "default"
                            && !matches!(stem, "middleware" | "proxy")
                    {
                        format!("{export} {route}")
                    } else {
                        route.clone()
                    },
                    target: *id,
                    target_name: c.qualified_name.clone(),
                    evidence: format!("{path} exports `{export}`"),
                    file: c.file,
                    site_line: c.start_line,
                    node: rule.node,
                });
            }
        }
    }
}

/// The objects around an object-literal method
/// (`cgg_lang::OBJECT_MEMBER_KIND`), innermost first: the key each is the
/// value of, and its own keys.
fn object_levels(detail: &str) -> Vec<(&str, Vec<&str>)> {
    detail
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(key, keys)| (key, keys.split(',').collect()))
        .collect()
}

/// Object-literal methods a framework calls by their place in an options
/// object ([`rules::OBJECT_MEMBERS`]): the members of a Vue component's
/// `methods`, an Electron menu item's `click`.
fn match_object_members(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    let tables: Vec<&rules::ObjectMembers> = rules::OBJECT_MEMBERS
        .iter()
        // A file router reads its own (`FileRouter::action_objects`).
        .filter(|m| m.id == rule.id && !m.sections.iter().any(|s| s.starts_with('=')))
        .collect();
    if tables.is_empty() {
        return;
    }
    let mut wanted: BTreeMap<(FileId, u32), (String, bool)> = BTreeMap::new();
    for f in facts.iter().filter(|f| f.language == rule.language) {
        let carries = evidence.file_carries(&rule.id, &rule.language, f.file);
        for v in &f.view_refs {
            if v.kind != cgg_lang::OBJECT_MEMBER_KIND {
                continue;
            }
            let levels = object_levels(&v.detail);
            let hit = tables.iter().find_map(|m| {
                if m.in_config.is_some_and(|name| !is_config_file(f, name)) {
                    return None;
                }
                if !m.members.is_empty() && !m.members.contains(&v.name.as_str()) {
                    return None;
                }
                // The options object, and the key in it that led here.
                let (options, key) = if m.sections.is_empty() {
                    (levels.first()?, v.name.as_str())
                } else {
                    let at = levels
                        .iter()
                        .take(2)
                        .position(|(k, _)| m.sections.contains(k))?;
                    (levels.get(at + 1)?, levels[at].0)
                };
                let placed = options.1.iter().any(|k| *k != key && m.beside.contains(k));
                (placed || m.in_config.is_some() || (m.evidence_suffices && carries))
                    .then_some((key, m.in_config.is_some()))
            });
            if let Some((key, config)) = hit {
                let evidence = if key == v.name {
                    format!("`{key}` of an options object")
                } else {
                    format!("`{}` under `{key}` of an options object", v.name)
                };
                wanted.insert((f.file, v.site_byte), (evidence, config));
            }
        }
    }
    if wanted.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.synthetic || node.language != rule.language {
            continue;
        }
        let Some((evidence, config)) = wanted.get(&(node.file, node.start_byte)) else {
            continue;
        };
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: if *config {
                TrustKind::Lifecycle
            } else {
                rule.kind
            },
            shape: EntryShape::BaseType,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: evidence.clone(),
            file: node.file,
            site_line: node.start_line,
            node: rule.node && !config,
        });
    }
}

/// Whether `f` is the configuration file `name` (`remix.config` for
/// `remix.config.js`).
fn is_config_file(f: &FileFacts, name: &str) -> bool {
    f.path.file_stem().and_then(|s| s.to_str()) == Some(name)
}

/// Whether the `resource(…)` call handing over `r` serves `action`, by the
/// `only`, `except` and `apiOnly` chained on it.
fn serves_action(f: &FileFacts, r: &cgg_core::RefRecord, action: &str) -> bool {
    f.view_refs
        .iter()
        .filter(|v| {
            v.kind == cgg_lang::RESOURCE_ACTIONS_KIND && v.site_byte <= r.site_byte
        })
        .filter(|v| {
            let end = v.detail.lines().next().and_then(|l| l.parse().ok());
            end.is_some_and(|end: u32| r.site_byte < end)
        })
        .all(|v| match v.name.as_str() {
            "only" => v.detail.lines().skip(1).any(|a| a == action),
            "except" => v.detail.lines().skip(1).all(|a| a != action),
            _ => !rules::RESOURCE_FORM_ACTIONS.contains(&action),
        })
}

/// The local name of a JS/TS module's default export, from its export
/// records.
fn default_export_name(f: &FileFacts) -> Option<&str> {
    f.imports
        .iter()
        .filter(|i| i.kind == "local-export")
        .flat_map(|i| i.alias.split(','))
        .find_map(|s| {
            let (local, exported) = s.split_once(" as ")?;
            (exported.trim() == "default").then(|| local.trim())
        })
}

/// Routes a rule's route-less registrations by the file they sit in
/// ([`rules::registrar_file_route_dirs`]): Nitro's
/// `server/api/users/[id].get.ts` exporting `defineEventHandler(…)`
/// serves `GET /api/users/[id]`. The first routing directory in the path
/// counts (`api/routes/x.ts` is `/api/routes/x`); a file under none keeps
/// no route.
fn route_registrations_by_file(
    graph: &Graph,
    rule: &FrameworkRule,
    entries: &mut [FrameworkEntry],
) {
    let dirs = rules::registrar_file_route_dirs(&rule.id, &rule.language);
    if dirs.is_empty() {
        return;
    }
    for e in entries.iter_mut() {
        if e.framework != rule.id
            || !e.route.is_empty()
            || !matches!(e.shape, EntryShape::Registrar | EntryShape::Closure)
        {
            continue;
        }
        let Some(f) = graph.files.get(&e.file) else {
            continue;
        };
        let path = normalize_path(&f.path_below_root());
        if let Some(route) = file_registration_route(&path, dirs) {
            e.route = route;
        }
    }
}

/// The route [`route_registrations_by_file`] reads from `path`.
fn file_registration_route(path: &str, dirs: &[(&str, &str)]) -> Option<String> {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (file, parents) = segs.split_last()?;
    let (at, prefix) = parents
        .iter()
        .enumerate()
        .find_map(|(i, s)| dirs.iter().find(|(d, _)| d == s).map(|(_, p)| (i, *p)))?;
    let mut parts: Vec<&str> = file.split('.').collect();
    parts.pop(); // the extension
    let method = parts
        .last()
        .map(|m| m.to_ascii_uppercase())
        .filter(|m| NEXT_LIKE_METHOD.contains(&m.as_str()));
    if method.is_some() {
        parts.pop();
    }
    let stem = parts.join(".");
    let mut route: Vec<&str> = parents[at + 1..].to_vec();
    if !stem.is_empty() && stem != "index" {
        route.push(&stem);
    }
    let route = format!("{prefix}/{}", route.join("/"));
    let route = if route.len() > 1 {
        route.trim_end_matches('/').to_string()
    } else {
        route
    };
    Some(match method {
        Some(m) => format!("{m} {route}"),
        None => route,
    })
}

/// A flat-route module path's URL path (Remix): each dotted part a
/// segment, `_index`/`route` (a folder route's module) none, a part
/// starting with `_` (a layout without a path) none, a trailing `_` (no
/// layout nesting) dropped, `[x]` the literal `x`.
fn flat_route(parts: &[&str]) -> String {
    let last = parts.len().saturating_sub(1);
    let mut out: Vec<String> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        for piece in part.split('.') {
            if piece.is_empty()
                || piece.starts_with('_')
                || (i == last && matches!(piece, "route" | "index"))
            {
                continue;
            }
            let piece = piece.trim_end_matches('_');
            out.push(piece.replace(['[', ']'], ""));
        }
    }
    out.join("/")
}

/// HTTP-method exports, whose route reads `GET /users`.
const NEXT_LIKE_METHOD: &[&str] =
    &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

fn match_markup_bindings(
    graph: &Graph,
    facts: &[FileFacts],
    names: &NameIndex,
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    let kinds = rules::markup_kinds_for(&rule.id, &rule.language);
    if kinds.is_empty() {
        return;
    }
    let entry = |id: CallableId,
                 node: &cgg_core::graph::CallableNode,
                 b: &cgg_core::MarkupBinding| {
        FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::Registrar,
            route: b.event.clone(),
            target: id,
            target_name: node.qualified_name.clone(),
            evidence: format!(
                "{}=\"{}\" in {} markup line {}",
                b.event, b.handler, b.kind, b.line
            ),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        }
    };
    let mut wanted: HashMap<(FileId, &str), Vec<&cgg_core::MarkupBinding>> =
        HashMap::new();
    for f in facts.iter().filter(|f| f.language == rule.language) {
        for b in &f.markup_bindings {
            if !kinds.contains(&b.kind.as_str()) {
                continue;
            }
            // `Store.save`: a member of the class a field is declared as,
            // looked up like any handler named by its class.
            if let Some((class, member)) = b.handler.split_once('.') {
                if let Some(id) = names.by_owner_method(Some(class), member, f.file)
                    && let Some(node) = graph.callables.get(&id)
                {
                    out.push(entry(id, node, b));
                }
            } else {
                wanted
                    .entry((f.file, b.handler.as_str()))
                    .or_default()
                    .push(b);
            }
        }
    }
    if wanted.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        let Some(list) = wanted.get(&(node.file, node.simple_name.as_str())) else {
            continue;
        };
        for b in list {
            out.push(entry(*id, node, b));
        }
    }
}

/// **Shape D** — a base class or interface declares the contract.
///
/// Per §8 most of these only mark a root: a single node fanning out to
/// every model in the repository is visually useless, and the entry has
/// no identity of its own to name. The exceptions are the ones that do —
/// one Akka actor's `createReceive`, one Quartz `IJob` — and those carry
/// `node: true` in the rule.
/// Whether a declared parameter list takes a router or route group
/// (`func(r chi.Router)`, `(g *gin.RouterGroup)`, `(g *echo.Group)`):
/// the parameter's type, read after its name, ends in one of
/// [`rules::ROUTER_PARAMETER_TYPES`].
fn takes_a_router(signature: &str) -> bool {
    let Some(open) = signature.find('(') else {
        return false;
    };
    let params = &signature[open + 1..];
    let params = &params[..params.find(')').unwrap_or(params.len())];
    params.split(',').any(|p| {
        let ty = p.split_whitespace().last().unwrap_or("");
        let ty = ty.rsplit(['.', '*', ':']).next().unwrap_or(ty);
        rules::ROUTER_PARAMETER_TYPES.contains(&ty)
    })
}

/// The named type a function's signature declares it returns, as its
/// last segment (`func NewProcessor() *ProcessTask` → `ProcessTask`, `fn
/// make() -> Arc<Handler>` is no plain type and gives none).
fn declared_result_type(signature: &str) -> Option<&str> {
    let close = signature.rfind(')')?;
    let ret = signature[close + 1..].trim();
    let ret = ret.trim_start_matches("->").trim_start_matches(':').trim();
    let ret = ret
        .split(['{', ' ', ','])
        .next()?
        .trim_start_matches(['*', '&']);
    let ty = ret.rsplit(['.', ':']).next()?;
    (ty.starts_with(|c: char| c.is_ascii_uppercase())
        && ty.chars().all(|c| c.is_alphanumeric() || c == '_'))
    .then_some(ty)
}

/// A closure the plugin minted for a registration, by its name
/// (`handler_at_<line>`).
fn is_minted_name(name: &str) -> bool {
    name.starts_with("handler_at_")
        || name.starts_with("closure_at_")
        || name.starts_with("async_at_")
}

/// Whether registrar reference `r` names a closure the plugin minted for
/// it: a `handler_at_<line>`-style name, or a handler written in place
/// and minted under another name (an options-object handler named by its
/// key path, `cgg_lang` `registrar::options_key_path`), whose synthetic
/// definition starts at the reference's own site. Never inferred from the
/// name's shape: `mw.Auth` handed to a route group is a real handler.
fn is_minted_ref(f: &FileFacts, r: &RefRecord) -> bool {
    is_minted_name(&r.name)
        || f.definitions.iter().any(|d| {
            d.start_byte == r.site_byte
                && d.variant == DefVariant::NamedClosure
                && d.attributes.iter().any(|a| a == "synthetic")
        })
}

/// Registrar-shaped references for one language, bucketed by verb.
///
/// A reference is a candidate only if it is a value/string ref with a
/// non-empty context; those three tests and the language filter are the
/// same for every rule, so they run once here rather than once per rule.
struct RegistrarIndex<'a> {
    by_verb: HashMap<String, Vec<(&'a FileFacts, &'a cgg_core::RefRecord)>>,
    /// Handler values a typed parameter or local of the registering
    /// function holds, keyed `(file, site byte)`, with the type: such a
    /// value names that type's handler method, never a same-named
    /// function. (An untyped one is dropped from the index.)
    held_by_locals: HashMap<(FileId, u32), String>,
    /// The registrar calls registrar wrappers make on behalf of their
    /// callers ([`WrapperOrigins`]).
    origins: WrapperOrigins<'a>,
    /// The router variables of JS/TS files.
    routers: JsRouters,
    /// The packages the receivers of Go registrar calls are of.
    go_receivers: GoReceivers,
}

/// The import path of the type each Go registrar call's receiver has
/// (`FileFacts::dep_receivers`), by file and verb: `(site, receiver as
/// written, path)` in source order, the untyped ones with no path.
#[derive(Default)]
struct GoReceivers(HashMap<FileId, HashMap<String, Vec<GoReceiverSite>>>);

type GoReceiverSite = (u32, String, Option<String>);

impl GoReceivers {
    fn build(facts: &[FileFacts], language: &str) -> Self {
        if language != "go" {
            return Self::default();
        }
        let read = |f: &FileFacts| {
            // Only files whose calls are of two packages can mix them up.
            let mut paths = f.dep_receivers.values();
            let first = paths.next()?;
            paths.find(|p| *p != first)?;
            let mut sites: HashMap<String, Vec<GoReceiverSite>> = f
                .references
                .iter()
                .filter(|r| r.receiver_hint == VALUE_REF_HINT && r.context.contains('.'))
                .map(|r| (last_segment(&r.context).to_string(), Vec::new()))
                .collect();
            if sites.is_empty() {
                return None;
            }
            let written: HashMap<(u32, &str), &str> = f
                .written_receivers
                .iter()
                .map(|(at, name, w)| ((*at, name.as_str()), w.as_str()))
                .collect();
            for (i, r) in f.references.iter().enumerate() {
                if r.value_ref || !r.context.is_empty() {
                    continue;
                }
                if let Some(of) = sites.get_mut(&r.name) {
                    let hint = written
                        .get(&(r.site_byte, r.name.as_str()))
                        .copied()
                        .unwrap_or(&r.receiver_hint);
                    let path = f.dep_receivers.get(&i).cloned();
                    of.push((r.site_byte, hint.to_string(), path));
                }
            }
            for of in sites.values_mut() {
                of.sort_by_key(|(at, ..)| *at);
            }
            Some((f.file, sites))
        };
        Self(facts.par_iter().filter_map(read).collect())
    }

    /// The package of the receiver that the registrar call of `r` is
    /// written on.
    fn path_of(&self, f: &FileFacts, r: &cgg_core::RefRecord) -> Option<&str> {
        let of = self.0.get(&f.file)?.get(last_segment(&r.context))?;
        let receiver = r.context.rsplit_once('.')?.0;
        let upto = of.partition_point(|(at, ..)| *at <= r.site_byte);
        let (_, _, path) = of[..upto].iter().rev().find(|(_, w, _)| w == receiver)?;
        path.as_deref()
    }
}

/// The router variables of each JS/TS file (`cgg_lang::js_routers`), with
/// the bindings that tell two of one name apart.
#[derive(Default)]
struct JsRouters(HashMap<FileId, (Vec<JsRouter>, crate::scope::FileLocals)>);

struct JsRouter {
    name: String,
    at: u32,
    id: String,
    param: bool,
}

impl JsRouters {
    /// The files of `language`; a wrapper's registrar may be in a file of
    /// the other JS language.
    fn build(facts: &[FileFacts], language: &str) -> Self {
        if twin_language(language).is_none() {
            return Self::default();
        }
        let read = |f: &FileFacts| {
            let routers: Vec<JsRouter> = f
                .view_refs
                .iter()
                .filter(|v| v.kind == cgg_lang::js_routers::JS_ROUTER_KIND)
                .map(|v| {
                    let mut lines = v.detail.lines();
                    JsRouter {
                        name: v.name.clone(),
                        at: v.site_byte,
                        id: lines.next().unwrap_or("").to_string(),
                        param: lines.next().is_some(),
                    }
                })
                .collect();
            (!routers.is_empty())
                .then(|| (f.file, (routers, crate::scope::FileLocals::build(f))))
        };
        Self(facts.par_iter().filter_map(read).collect())
    }

    /// The rule whose router the registrar call of `r` is written through.
    fn of(&self, f: &FileFacts, r: &cgg_core::RefRecord) -> Option<&str> {
        let (routers, locals) = self.0.get(&f.file)?;
        let head = receiver_head(&r.context);
        if head.is_empty() {
            return None;
        }
        let scope = locals.binding_decl_at(head, r.site_byte);
        let mut ids = routers
            .iter()
            .filter(|v| v.name == head)
            .filter(|v| match &scope {
                // Declared there, a parameter of it, or assigned to it.
                Some(b) => {
                    v.at == b.decl
                        || locals.binding_at(head, v.at) == Some((b.start, b.end))
                }
                None => !v.param && !locals.binds(head, v.at),
            })
            .map(|v| v.id.as_str());
        let first = ids.next()?;
        ids.all(|id| id == first).then_some(first)
    }
}

/// Whether the local holding handler value `r` was set from a call of
/// the function a same-named nested definition sits in (`func =
/// make_func(…)` beside `def make_func(): def func(): …`): the local is
/// then that definition, as `intra_file` reads such a local (WS33).
fn initializer_returns_nested(
    f: &FileFacts,
    locals: &crate::scope::FileLocals,
    r: &cgg_core::RefRecord,
) -> bool {
    let Some(b) = locals.binding_decl_at(&r.name, r.site_byte) else {
        return false;
    };
    if b.param {
        return false;
    }
    let defs = &f.definitions;
    defs.iter().any(|d| {
        if d.simple_name != r.name {
            return false;
        }
        // The innermost definition holding `d`.
        let parent = defs
            .iter()
            .filter(|p| {
                p.start_byte <= d.start_byte
                    && d.end_byte <= p.end_byte
                    && (p.start_byte, p.end_byte) != (d.start_byte, d.end_byte)
            })
            .min_by_key(|p| p.end_byte - p.start_byte);
        parent.is_some_and(|p| {
            f.references.iter().any(|c| {
                !c.value_ref
                    && !c.paren_less
                    && !c.property_read
                    && c.name == p.simple_name
                    && b.decl <= c.site_byte
                    && c.site_byte < b.start.max(b.decl + 1)
            })
        })
    })
}

/// The class a non-parameter local holding `r` was initialized from
/// through a class-view adapter (`myview = MyView.as_view("v")`:
/// `rules::CLASS_VIEW_ADAPTERS`).
fn adapted_class_of(
    f: &FileFacts,
    locals: &crate::scope::FileLocals,
    r: &cgg_core::RefRecord,
) -> Option<String> {
    let b = locals.binding_decl_at(&r.name, r.site_byte)?;
    if b.param {
        return None;
    }
    f.references
        .iter()
        .filter(|c| {
            !c.value_ref
                && rules::CLASS_VIEW_ADAPTERS.contains(&c.name.as_str())
                && b.decl <= c.site_byte
                && c.site_byte < b.start.max(b.decl + 1)
        })
        .find_map(|c| {
            let class = c.receiver_hint.rsplit('.').next()?;
            class
                .starts_with(|ch: char| ch.is_ascii_uppercase())
                .then(|| class.to_string())
        })
}

/// The type a local or parameter `name` of `f` in scope at `at` was
/// declared or built with (`x := &pkg.T{}` is `pkg.T`), when the file
/// records one.
fn local_type_at(f: &FileFacts, name: &str, at: u32) -> Option<String> {
    // A span-scoped binding (a Go `x := &T{}`, a typed closure
    // parameter) wins: the innermost one holding the site.
    if let Some(t) = f
        .scoped_types
        .iter()
        .filter(|t| t.name == name && t.start_byte <= at && at < t.end_byte)
        .min_by_key(|t| t.end_byte - t.start_byte)
        .map(|t| {
            t.type_name
                .trim_start_matches(['*', '&'])
                .trim()
                .to_string()
        })
        .filter(|t| !t.is_empty())
    {
        return Some(t);
    }
    f.local_types
        .iter()
        .filter(|t| t.var_name == name && t.scope_byte <= at)
        .max_by_key(|t| t.scope_byte)
        .map(|t| {
            t.type_name
                .trim_start_matches(['*', '&'])
                .trim()
                .to_string()
        })
        .filter(|t| !t.is_empty())
}

/// The calls that register through a wrapper
/// ([`cgg_lang::WRAPPER_SITE_KIND`]), each with the registrar call the
/// wrapper makes. Which library's registrar that is — its receiver, the
/// imports around it — is a question about the wrapper's file.
#[derive(Default)]
struct WrapperOrigins<'a>(HashMap<FileId, Vec<WrapperOrigin<'a>>>);

struct WrapperOrigin<'a> {
    start: u32,
    end: u32,
    facts: &'a FileFacts,
    /// The registrar call, as a reference of `facts`.
    call: cgg_core::RefRecord,
}

impl<'a> WrapperOrigins<'a> {
    fn build(facts: &'a [FileFacts], language: &str) -> Self {
        let sites = |f: &'a FileFacts| {
            f.view_refs
                .iter()
                .filter(|v| v.kind == cgg_lang::WRAPPER_SITE_KIND)
        };
        let mut out = Self::default();
        let mut by_path: HashMap<String, &'a FileFacts> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == language) {
            let mut mine = Vec::new();
            for v in sites(f) {
                if by_path.is_empty() {
                    by_path = facts
                        .iter()
                        .map(|f| (f.path.display().to_string(), f))
                        .collect();
                }
                let mut parts = v.detail.splitn(3, ':');
                let (Some(Ok(end)), Some(Ok(byte)), Some(of)) = (
                    parts.next().map(str::parse),
                    parts.next().map(str::parse),
                    parts.next().and_then(|p| by_path.get(p)),
                ) else {
                    continue;
                };
                mine.push(WrapperOrigin {
                    start: v.site_byte,
                    end,
                    facts: of,
                    call: cgg_core::RefRecord {
                        context: v.name.clone(),
                        receiver_hint: VALUE_REF_HINT.to_string(),
                        site_byte: byte,
                        ..Default::default()
                    },
                });
            }
            if !mine.is_empty() {
                mine.sort_by_key(|o| (o.start, std::cmp::Reverse(o.end)));
                out.0.insert(f.file, mine);
            }
        }
        out
    }

    /// The registrar call behind reference `r` of `f`, when `r` is an
    /// argument of a wrapper's call.
    fn of(
        &self,
        f: &FileFacts,
        r: &cgg_core::RefRecord,
    ) -> Option<(&'a FileFacts, &cgg_core::RefRecord)> {
        let calls = self.0.get(&f.file)?;
        let last = calls.partition_point(|o| o.start <= r.site_byte);
        // Calls nest (`group("/a", () => { add("/b", h) })`), so the
        // innermost one holding the site is near; a call no wrapper holds
        // is not looked for through the whole file.
        calls[..last]
            .iter()
            .rev()
            .take(MAX_WRAPPER_CALL_SCAN)
            .find(|o| r.site_byte < o.end && o.call.context == r.context)
            .map(|o| (o.facts, &o.call))
    }
}

/// What the receiver of a route verb is called when it is a router.
const ROUTER_WORDS: &[&str] = &["app", "rout", "server", "srv", "mux", "group"];

/// Whether the receiver `context` calls `verb` through is named like a
/// router.
fn router_named(context: &str, verb: &str) -> bool {
    let receiver = context
        .strip_suffix(verb)
        .unwrap_or("")
        .to_ascii_lowercase();
    ROUTER_WORDS.iter().any(|w| receiver.contains(w))
}

/// Whether a wrapper in `f` that forwards to `registrar` can register
/// anything: an HTTP verb (`this.http.put`, a map's `this.delete`) only
/// through a receiver named like a router, or in a file importing a
/// framework with that verb.
pub fn forwards_to_a_router(f: &FileFacts, registrar: &str) -> bool {
    let verb = registrar.rsplit(['.', ':']).next().unwrap_or(registrar);
    let lower = verb.to_ascii_lowercase();
    if verb.len() == registrar.len()
        || !rules::HTTP_ROUTE_VERBS.contains(&lower.as_str())
        || router_named(registrar, verb)
    {
        return true;
    }
    imports_a_framework_with(f, verb)
}

/// Whether `f` imports a framework that registers through `verb`.
pub fn imports_a_framework_with(f: &FileFacts, verb: &str) -> bool {
    rules::SPECS.iter().any(|spec| {
        (spec.language == f.language
            || twin_language(&f.language).is_some_and(|t| t == spec.language))
            && spec.kind != TrustKind::Test
            && spec.registrars.iter().any(|v| {
                let v = cgg_core::frameworks::split_registrar_slot(v).0;
                v.rsplit(['.', ':'])
                    .next()
                    .is_some_and(|v| v.eq_ignore_ascii_case(verb))
            })
            && f.imports.iter().any(|i| {
                spec.detect
                    .iter()
                    .any(|d| import_covers(&f.language, &i.path, d))
            })
    })
}

/// How many wrapper calls before a site [`WrapperOrigins::of`] tries.
const MAX_WRAPPER_CALL_SCAN: usize = 64;

impl<'a> RegistrarIndex<'a> {
    fn build(facts: &'a [FileFacts], language: &str) -> Self {
        let mut by_verb: HashMap<String, Vec<(&'a FileFacts, &'a cgg_core::RefRecord)>> =
            HashMap::new();
        let mut held_by_locals: HashMap<(FileId, u32), String> = HashMap::new();
        let origins = WrapperOrigins::build(facts, language);
        // Built on first need: only a registrar call through `self`/`this`
        // (or, where a bare call reaches the class's members, a bare one)
        // asks whether the class declares the verb itself.
        let mut own: Option<OwnMembers> = None;
        for f in facts {
            if f.language != language {
                continue;
            }
            // A handler value a parameter or local of the registering
            // function holds (`function mount(router, handler) {
            // router.get('/x', handler) }`, Clojure `(fn [node] …)`) is
            // whatever the caller passed, never a same-named function.
            let mut locals: Option<crate::scope::FileLocals> = None;
            let local_defs = crate::value_refs::LOCAL_DEF_LANGS.contains(&language);
            let value_refs = VALUE_REF_REGISTRAR_LANGS.contains(&language);
            // A handler factory (`makeHandler(db)` handed to a
            // registrar) is matched like a handler value; whether it
            // binds is `match_registrars`' to say.
            let factories = f.handler_factories.iter().map(|h| &h.record);
            for r in f.references.iter().chain(factories) {
                if r.receiver_hint != VALUE_REF_HINT
                    && r.receiver_hint != STRING_REF_HINT
                    && !(value_refs && r.value_ref)
                {
                    continue;
                }
                if r.context.is_empty() {
                    continue;
                }
                if r.receiver_hint == VALUE_REF_HINT
                    && !f.locals.is_empty()
                    && !is_minted_ref(f, r)
                    && {
                        let l = locals
                            .get_or_insert_with(|| crate::scope::FileLocals::build(f));
                        l.binds(&r.name, r.site_byte)
                            && crate::value_refs::binding_is_a_value(
                                l,
                                &f.definitions,
                                r,
                                local_defs,
                            )
                            && !initializer_returns_nested(f, l, r)
                    }
                {
                    // Only the type the local was declared or built with
                    // can name its handler (`listener := &ipn.Listener{…}`
                    // handed to `mux.Handle` is `Listener.ServeHTTP`).
                    let l =
                        locals.get_or_insert_with(|| crate::scope::FileLocals::build(f));
                    match local_type_at(f, &r.name, r.site_byte)
                        .or_else(|| adapted_class_of(f, l, r))
                    {
                        Some(ty) => {
                            held_by_locals.insert((f.file, r.site_byte), ty);
                        }
                        None => continue,
                    }
                }
                let verb = r
                    .context
                    .rsplit(['.', ':', '-', '>'])
                    .next()
                    .unwrap_or(&r.context);
                // `self.add_route("/p", self.h)` in a class that declares
                // `add_route` itself (or inherits it from an in-tree base)
                // calls the class's own method, not a framework's.
                let at = origins
                    .of(f, r)
                    .map_or((f, r.site_byte), |(of, or)| (of, or.site_byte));
                if own_receiver_call(language, &r.context, verb)
                    && own
                        .get_or_insert_with(|| OwnMembers::build(facts, language))
                        .declares_at(at.0, at.1, verb)
                {
                    continue;
                }
                by_verb
                    .entry(verb.to_ascii_lowercase())
                    .or_default()
                    .push((f, r));
                // A rule may name the receiver path (`Route::get`,
                // `ipcMain.handle`). Key every receiver-qualified suffix,
                // so `electron.ipcMain.handle` answers to `ipcMain.handle`
                // exactly as `ipcMain.handle` does.
                let full = r.context.to_ascii_lowercase();
                let verb_len = verb.len();
                for (i, _) in full.match_indices(['.', ':']) {
                    let suffix = &full[i + 1..];
                    // The first `:` of a `::` is not a boundary.
                    if suffix.len() > verb_len && !suffix.starts_with(':') {
                        by_verb.entry(suffix.to_string()).or_default().push((f, r));
                    }
                }
                if full.len() > verb_len {
                    by_verb.entry(full).or_default().push((f, r));
                }
            }
        }
        Self {
            by_verb,
            held_by_locals,
            origins,
            routers: JsRouters::build(facts, language),
            go_receivers: GoReceivers::build(facts, language),
        }
    }

    /// The type of the parameter or local holding handler value `r` of
    /// `f`, when one does.
    fn held_by_local(&self, f: &FileFacts, r: &cgg_core::RefRecord) -> Option<&str> {
        self.held_by_locals
            .get(&(f.file, r.site_byte))
            .map(String::as_str)
    }

    /// Every (file, reference) this rule's registrars could match, each
    /// at most once.
    fn candidates(
        &self,
        rule: &FrameworkRule,
    ) -> Vec<(&'a FileFacts, &'a cgg_core::RefRecord)> {
        // Dedup by record IDENTITY, not by site. One site can carry
        // several distinct references: `SiteView.as_view()` emits both
        // the callee (`as_view`) and its qualifier (`SiteView`) at the
        // same byte, and the qualifier is the one that binds. Keying on
        // (file, site_byte) dropped it and silently un-did Django's
        // class-based-view support.
        let mut seen: HashSet<*const cgg_core::RefRecord> = HashSet::new();
        let mut out = Vec::new();
        for reg in &rule.registrars {
            // `Agent:tools` takes only what is passed under `tools`.
            let (reg, slot) = cgg_core::frameworks::split_registrar_slot(reg);
            let Some(hits) = self.by_verb.get(&reg.to_ascii_lowercase()) else {
                continue;
            };
            for (f, r) in hits {
                if slot.is_some_and(|s| r.slot != s) {
                    continue;
                }
                if seen.insert(*r as *const _) {
                    out.push((*f, *r));
                }
            }
        }
        out
    }
}

/// Receivers that name the calling object (or its base) itself:
/// `self.add_route(…)`, `this.get(…)`, `$this->get(…)`, `super.on(…)`.
const OWN_RECEIVERS: &[&str] = &[
    "self", "this", "cls", "$this", "$self", "Self", "static", "super", "parent",
];

/// Languages whose bare call reaches the calling class's own members
/// first (an implicit `this`): a bare `get("/x", h)` in a class declaring
/// `get` is that class's call. Not Kotlin, Groovy or Ruby, where a block
/// can rebind the receiver of its bare calls (a lambda with receiver,
/// a closure delegate, `instance_eval`): Ktor's `route("x") { handle {…} }`
/// in a class declaring `handle` still calls `Route.handle`.
const BARE_CALL_REACHES_MEMBERS: &[&str] =
    &["java", "csharp", "scala", "swift", "dart", "cpp"];

/// Whether a registrar call written as `context` is made on the calling
/// object itself: through `self`/`this`/… or, in a language whose bare
/// calls reach the class's members, bare.
fn own_receiver_call(language: &str, context: &str, verb: &str) -> bool {
    let receiver = context
        .strip_suffix(verb)
        .unwrap_or("")
        .trim_end_matches(['.', ':', '-', '>'])
        .trim();
    if receiver.is_empty() {
        return context == verb && BARE_CALL_REACHES_MEMBERS.contains(&language);
    }
    OWN_RECEIVERS.contains(&receiver)
}

/// Every in-tree type's members and declared bases, for one language:
/// whether the class a registrar call is written in declares the verb.
struct OwnMembers {
    /// Full owner path -> lowercased simple names of its members.
    members: HashMap<String, HashSet<String>>,
    /// Full owner path -> declared bases as written.
    bases: HashMap<String, Vec<String>>,
    /// Owner's last segment -> every full owner path of that name.
    by_last: HashMap<String, Vec<String>>,
}

impl OwnMembers {
    fn build(facts: &[FileFacts], language: &str) -> Self {
        let mut members: HashMap<String, HashSet<String>> = HashMap::new();
        let mut bases: HashMap<String, Vec<String>> = HashMap::new();
        let mut add_bases = |owner: &str, declared: &[String]| {
            let list = bases.entry(owner.to_string()).or_default();
            for b in declared {
                if !list.contains(b) {
                    list.push(b.clone());
                }
            }
        };
        for f in facts.iter().filter(|f| f.language == language) {
            for d in &f.definitions {
                let Some((owner, name)) =
                    crate::names::split_last_segment(&d.qualified_name)
                else {
                    continue;
                };
                // A wrapper that forwards to the framework's verb of its
                // own name (`def add_api_route(self, p, f, **kw):
                // self.app.add_api_route(p, f, **kw)`) registers for real:
                // calls through it stay the framework's.
                let forwards = f.references.iter().any(|r| {
                    r.site_byte >= d.start_byte
                        && r.site_byte < d.end_byte
                        && r.name.eq_ignore_ascii_case(name)
                        && !r.receiver_hint.is_empty()
                        && !OWN_RECEIVERS.contains(&r.receiver_hint.as_str())
                });
                if forwards {
                    continue;
                }
                members
                    .entry(owner.to_string())
                    .or_default()
                    .insert(name.to_ascii_lowercase());
                if !d.base_types.is_empty() {
                    add_bases(owner, &d.base_types);
                }
            }
            for c in &f.classes {
                add_bases(&c.class_qn, &c.base_types);
            }
        }
        let mut by_last: HashMap<String, Vec<String>> = HashMap::new();
        for owner in members.keys().chain(bases.keys()) {
            let last = own_last_segment(owner).to_string();
            let list = by_last.entry(last).or_default();
            if !list.contains(owner) {
                list.push(owner.clone());
            }
        }
        for list in by_last.values_mut() {
            list.sort();
        }
        Self {
            members,
            bases,
            by_last,
        }
    }

    /// Whether a class enclosing byte `at` of `f` declares or inherits,
    /// from an in-tree base, a member named `verb`.
    fn declares_at(&self, f: &FileFacts, at: u32, verb: &str) -> bool {
        let verb = verb.to_ascii_lowercase();
        f.definitions
            .iter()
            .filter(|d| d.start_byte <= at && at < d.end_byte)
            .filter_map(|d| crate::names::split_last_segment(&d.qualified_name))
            .any(|(owner, _)| {
                let mut seen = HashSet::new();
                self.declares(owner, &verb, 0, &mut seen)
            })
    }

    fn declares(
        &self,
        owner: &str,
        verb: &str,
        depth: u8,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(owner.to_string()) {
            return false;
        }
        if self.members.get(owner).is_some_and(|m| m.contains(verb)) {
            return true;
        }
        if depth >= 8 {
            return false;
        }
        let Some(declared) = self.bases.get(owner) else {
            return false;
        };
        declared.iter().any(|b| {
            let last = own_last_segment(b);
            self.by_last.get(last).is_some_and(|cands| {
                cands
                    .iter()
                    .any(|c| self.declares(c, verb, depth + 1, seen))
            })
        })
    }
}

/// A type name's last segment, generic arguments and constructor
/// arguments dropped: `pkg.Base[T]` -> `Base`, `ns::Base<T>` -> `Base`.
fn own_last_segment(name: &str) -> &str {
    let n = name.trim().trim_start_matches('\\');
    let n = n.split(['<', '[', '(']).next().unwrap_or(n).trim();
    n.rsplit(['.', ':', '\\']).next().unwrap_or(n)
}

/// An in-tree type's (full owner path, declared bases, declaring file).
type OwnerBases = (String, Vec<String>, FileId);

/// Declared base types for one language, indexed once.
struct BaseTypeIndex {
    /// (file, start_byte) -> base types, from the facts side.
    bases: HashMap<(FileId, u32), Vec<String>>,
    /// Owner type's last segment -> every in-tree type of that name, as
    /// (full owner path, declared bases, declaring file), in input order.
    /// Keyed by the last segment because a declaration writes
    /// `generic.ObjectListView` for the class defined as `ObjectListView`;
    /// the full path is kept so a qualified base (`ActiveRecord::Base`)
    /// does not walk into an unrelated in-tree type of the same last name
    /// (`CLI::Base < Thor`), and the file so a base matched up the chain
    /// is judged where it is declared (per-file framework evidence).
    by_owner: HashMap<String, Vec<OwnerBases>>,
    /// C#: (file, start_byte) of each `override` member no type of the
    /// tree declares ([`outside_overrides`]).
    outside_overrides: HashSet<(FileId, u32)>,
    /// Objective-C classes whose every ancestor the tree declares, down to
    /// a root class ([`objc_closed_classes`]): none derives from a
    /// library's type.
    closed: HashSet<String>,
    /// PHP: the last segments of the classes the tree declares
    /// ([`rules::base_patterns_need_outside_type`]).
    php_classes: HashSet<String>,
}

impl BaseTypeIndex {
    /// Whether `rule` takes `base` though only one of its patterns names it.
    /// A pattern names a library's class, never one the tree declares.
    fn pattern_admits(&self, rule: &FrameworkRule, base: &str) -> bool {
        if !rules::base_patterns_need_outside_type(&rule.id, &rule.language) {
            return true;
        }
        let last = last_segment(base);
        !self.php_classes.contains(last)
            || rule.base_types.iter().any(|b| {
                !b.contains('*')
                    && (b.eq_ignore_ascii_case(last)
                        || b.eq_ignore_ascii_case(base.trim_start_matches('\\')))
            })
    }
}

/// The C# `override` members whose declaration no in-tree ancestor of
/// their class holds: a base outside the tree declares them, and calls
/// them.
fn outside_overrides(facts: &[FileFacts], language: &str) -> HashSet<(FileId, u32)> {
    let marked = |d: &cgg_core::DefRecord| d.attributes.iter().any(|a| a == "override");
    let own = || facts.iter().filter(|f| f.language == language);
    if language != "csharp" || !own().any(|f| f.definitions.iter().any(marked)) {
        return HashSet::new();
    }
    let types = crate::cs_types::CsTypes::build(facts);
    let declared: HashSet<(String, &str)> = own()
        .flat_map(|f| f.definitions.iter().map(move |d| (f, d)))
        .filter_map(|(f, d)| {
            let owner = types.owner_path(f.file, &d.qualified_name)?;
            Some((owner, d.simple_name.as_str()))
        })
        .collect();
    own()
        .flat_map(|f| f.definitions.iter().map(move |d| (f, d)))
        .filter(|(_, d)| marked(d))
        .filter(|(f, d)| {
            types
                .owner_path(f.file, &d.qualified_name)
                .is_some_and(|owner| {
                    // A base that may be one of the tree's may declare it.
                    !types.bases_open(&owner)
                        && !types
                            .ancestors(&owner)
                            .iter()
                            .any(|a| declared.contains(&(a.to_string(), &d.simple_name)))
                })
        })
        .map(|(f, d)| (f.file, d.start_byte))
        .collect()
}

/// The Objective-C classes whose superclass and adopted protocols are all
/// declared in the tree, transitively, down to `NSObject`/`NSProxy`. A
/// class with no superclass written anywhere is not among them: its
/// `@interface` was not seen.
fn objc_closed_classes(facts: &[FileFacts]) -> HashSet<String> {
    use cgg_core::stdlib::OBJC_ROOT_CLASSES;
    let mut bases: HashMap<String, Vec<String>> = HashMap::new();
    for f in facts {
        for (name, list) in crate::dispatch::objc_class_records(f) {
            bases.entry(name).or_default().extend(list);
        }
    }
    let rooted: HashSet<&str> = facts
        .iter()
        .flat_map(crate::dispatch::objc_superclasses)
        .map(|(class, _)| class)
        .collect();
    // A category alone (`@interface UIView (Extra)`) declares no class.
    let protocols: HashSet<&str> = facts
        .iter()
        .flat_map(|f| &f.view_refs)
        .filter(|v| v.kind == cgg_lang::plugins::objc::OBJC_PROTOCOL_KIND)
        .map(|v| v.name.as_str())
        .collect();
    let closed = |class: &str| {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack = vec![class];
        while let Some(c) = stack.pop() {
            if OBJC_ROOT_CLASSES.contains(&c) || !seen.insert(c) {
                continue;
            }
            if !rooted.contains(c) && !protocols.contains(c) {
                return false;
            }
            match bases.get(c) {
                Some(list) => stack.extend(list.iter().map(String::as_str)),
                None => return false,
            }
        }
        true
    };
    rooted
        .iter()
        .filter(|c| closed(c))
        .map(|c| c.to_string())
        .collect()
}

impl BaseTypeIndex {
    fn build(facts: &[FileFacts], language: &str) -> Self {
        let mut bases: HashMap<(FileId, u32), Vec<String>> = HashMap::new();
        let mut by_owner: HashMap<String, Vec<OwnerBases>> = HashMap::new();
        let aliases = kotlin_type_aliases(facts, language);
        let php: HashMap<FileId, PhpNames> = if language == "php" {
            facts
                .iter()
                .filter(|f| f.language == language)
                .map(|f| (f.file, PhpNames::of(f)))
                .collect()
        } else {
            HashMap::new()
        };
        let cpp_types = cpp_declared_types(facts, language);
        let expand_in = |f: &FileFacts, declared: &[String]| -> Vec<String> {
            let mut out = match php.get(&f.file) {
                Some(names) => names.expand(declared),
                None => declared.to_vec(),
            };
            if language == "cpp" && !f.cpp_using.is_empty() {
                cpp_using_bases(f, declared, &cpp_types, &mut out);
            }
            if !aliases.is_empty() {
                for d in declared {
                    let bare = d.split(['<', '(']).next().unwrap_or(d).trim();
                    if let Some(target) = aliases.get(last_segment(bare))
                        && !out.contains(target)
                    {
                        out.push(target.clone());
                    }
                }
            }
            out
        };
        let parts = split_type_parts(facts, language);
        let with_parts = |f: &FileFacts, full: &str, own: Vec<String>| -> Vec<String> {
            let Some(all) = parts.get(&part_key(f, full)) else {
                return own;
            };
            let mut out = own;
            for b in all {
                if !out.contains(b) {
                    out.push(b.clone());
                }
            }
            out
        };
        // Where every class is recorded with the bases its header writes
        // (`dispatch::CLASS_RECORDS_ARE_EXACT`), the record is the type's
        // reading: a member of an anonymous class or an object expression
        // written inside it (`object : PagingSource<…>() { … }`) carries
        // that expression's bases, which are not its owner's.
        let exact = crate::dispatch::CLASS_RECORDS_ARE_EXACT.contains(&language);
        if exact {
            add_class_records(facts, language, &expand_in, &with_parts, &mut by_owner);
        }
        for f in facts {
            // The C++ members of an `.mm` file are C++ nodes.
            let members = language == "cpp" && f.language == "objc";
            if f.language != language && !members {
                continue;
            }
            for d in &f.definitions {
                if d.cpp_member != members {
                    continue;
                }
                let full = crate::names::split_last_segment(&d.qualified_name)
                    .map(|(o, _)| o)
                    .unwrap_or_default();
                // A member of one part of a type split across
                // declarations (a Swift `extension`, a C# `partial` part)
                // implements the bases every part names.
                let declared = with_parts(f, full, expand_in(f, &d.base_types));
                if declared.is_empty() {
                    continue;
                }
                bases.insert((f.file, d.start_byte), declared.clone());
                if d.base_types.is_empty() {
                    continue;
                }
                if let Some(owner) = crate::names::owner_from_qn(&d.qualified_name) {
                    let full = if full.is_empty() { owner } else { full };
                    let list = by_owner.entry(owner.to_string()).or_default();
                    if !list.iter().any(|(o, _, at)| {
                        o == full || (exact && *at == f.file && last_segment(o) == owner)
                    }) {
                        list.push((full.to_string(), declared, f.file));
                    }
                }
            }
        }
        // Perl names a package's bases in import-like statements (`use
        // parent`, `use base`, `extends`, `@ISA`), recorded as `perl-isa`
        // imports (path = base, alias = package): every sub of the
        // package carries them.
        if language == "perl" {
            for f in facts {
                if f.language != language {
                    continue;
                }
                let mut isa: BTreeMap<&str, Vec<String>> = BTreeMap::new();
                for imp in f.imports.iter().filter(|i| i.kind == "perl-isa") {
                    let list = isa.entry(imp.alias.trim()).or_default();
                    let base = imp.path.trim().to_string();
                    if !base.is_empty() && !list.contains(&base) {
                        list.push(base);
                    }
                }
                if isa.is_empty() {
                    continue;
                }
                for d in &f.definitions {
                    let Some((pkg, _)) =
                        crate::names::split_last_segment(&d.qualified_name)
                    else {
                        continue;
                    };
                    let Some(declared) = isa.get(pkg) else {
                        continue;
                    };
                    let entry = bases.entry((f.file, d.start_byte)).or_default();
                    for b in declared {
                        if !entry.contains(b) {
                            entry.push(b.clone());
                        }
                    }
                }
                for (pkg, declared) in &isa {
                    let owner = pkg.rsplit("::").next().unwrap_or(pkg);
                    let list = by_owner.entry(owner.to_string()).or_default();
                    if !list.iter().any(|(o, _, _)| o == pkg) {
                        list.push((pkg.to_string(), declared.clone(), f.file));
                    }
                }
            }
        }
        // Class records, after every method: a class with no method
        // (`class ApplicationTool < RubyLLM::Tool; end`, `class
        // Middle(Base): pass`, `class EmptyBase: XCTestCase {}`) carries
        // its bases only here, and the chain through it ended at it. A
        // class some method already speaks for keeps that reading.
        if !exact {
            add_class_records(facts, language, &expand_in, &with_parts, &mut by_owner);
        }
        if language == "javascript" || language == "typescript" {
            add_js_import_aliases(facts, language, &mut by_owner);
        }
        let closed = if language == "objc" {
            objc_closed_classes(facts)
        } else {
            HashSet::new()
        };
        Self {
            bases,
            by_owner,
            outside_overrides: outside_overrides(facts, language),
            closed,
            php_classes: facts
                .iter()
                .filter(|f| language == "php" && f.language == language)
                .flat_map(|f| &f.classes)
                .map(|c| last_segment(&c.class_qn).to_string())
                .collect(),
        }
    }
}

/// The names of the C++ classes the tree declares, when some file opens a
/// namespace (`using namespace testing;`): see [`cpp_using_bases`].
fn cpp_declared_types<'a>(facts: &'a [FileFacts], language: &str) -> HashSet<&'a str> {
    let own = || facts.iter().filter(|f| f.language == language);
    if language != "cpp" || !own().any(|f| f.cpp_using.iter().any(|u| u.directive)) {
        return HashSet::new();
    }
    own()
        .flat_map(|f| &f.classes)
        .map(|c| last_segment(&c.class_qn))
        .collect()
}

/// Adds to `out` the qualified spelling of each base a C++ file writes bare
/// through a `using`: under `using ::testing::Test;` the base `Test` is
/// `testing::Test`. Under `using namespace testing;` it is too, unless the
/// tree declares a class of that name.
fn cpp_using_bases(
    f: &FileFacts,
    declared: &[String],
    tree_types: &HashSet<&str>,
    out: &mut Vec<String>,
) {
    for d in declared {
        let bare = d.split('<').next().unwrap_or(d).trim();
        if bare.contains("::") {
            continue;
        }
        for u in f.cpp_using.iter().filter(|u| u.block.is_none()) {
            let path = u.path.trim_start_matches("::");
            let full = if u.directive && !tree_types.contains(bare) {
                format!("{path}::{bare}")
            } else if !u.directive && path.contains("::") && last_segment(path) == bare {
                path.to_string()
            } else {
                continue;
            };
            if !out.contains(&full) {
                out.push(full);
            }
        }
    }
}

/// Languages whose types may be declared in several parts, each naming
/// some of the bases: Swift `extension X: P`, C# `partial class`,
/// Objective-C class extensions and categories, Ruby's reopened classes.
/// Every part's members implement the union of the bases.
const SPLIT_DECLARATION_LANGS: &[&str] = &["swift", "csharp", "objc", "ruby"];

/// Languages whose plugins record a [`cgg_lang::plugins::CLASS_BASES_KIND`]
/// view ref per class declaration instead of a `ClassDecl`.
const CLASS_BASES_VIEW_REF_LANGS: &[&str] =
    &["swift", "dart", "javascript", "typescript", "groovy"];

/// The class declarations of `language`, from `ClassDecl` records or
/// [`CLASS_BASES_VIEW_REF_LANGS`] view refs, as (full type path, bases as
/// written, file).
fn class_records<'a>(
    facts: &'a [FileFacts],
    language: &'a str,
) -> impl Iterator<Item = (&'a FileFacts, String, Vec<String>)> + 'a {
    let view_refs = CLASS_BASES_VIEW_REF_LANGS.contains(&language);
    // Objective-C: superclasses and adopted protocols, most of them written
    // in headers the C or C++ plugin extracts.
    let objc = facts
        .iter()
        .filter(move |_| language == "objc")
        .flat_map(|f| {
            crate::dispatch::objc_class_records(f)
                .into_iter()
                .map(move |(class, bases)| (f, class, bases))
        });
    facts
        .iter()
        .filter(move |f| f.language == language)
        .flat_map(move |f| {
            let decls = f
                .classes
                .iter()
                .map(move |c| (f, c.class_qn.clone(), c.base_types.clone()));
            let refs = f
                .view_refs
                .iter()
                .filter(move |v| {
                    view_refs && v.kind == cgg_lang::plugins::CLASS_BASES_KIND
                })
                .map(move |v| {
                    let bases = v
                        .detail
                        .lines()
                        .map(str::trim)
                        .filter(|b| !b.is_empty())
                        .map(str::to_string)
                        .collect();
                    (f, v.name.clone(), bases)
                });
            decls.chain(refs)
        })
        .chain(objc)
}

/// [`SPLIT_DECLARATION_LANGS`]: every base each part of a type names,
/// by [`part_key`], in input order. Empty elsewhere.
fn split_type_parts(facts: &[FileFacts], language: &str) -> HashMap<String, Vec<String>> {
    let mut parts: HashMap<String, Vec<String>> = HashMap::new();
    if !SPLIT_DECLARATION_LANGS.contains(&language) {
        return parts;
    }
    let mut add = |key: &str, declared: &[String]| {
        if declared.is_empty() {
            return;
        }
        let slot = parts.entry(key.to_string()).or_default();
        for b in declared {
            if !slot.contains(b) {
                slot.push(b.clone());
            }
        }
    };
    for (f, full, declared) in class_records(facts, language) {
        if !full.is_empty() {
            add(&part_key(f, &full), &declared);
        }
    }
    for f in facts.iter().filter(|f| f.language == language) {
        for d in &f.definitions {
            if let Some((full, _)) = crate::names::split_last_segment(&d.qualified_name) {
                if !full.is_empty() {
                    add(&part_key(f, full), &d.base_types);
                }
            }
        }
    }
    parts
}

/// The key the parts of one split type share: its full path, and in C#
/// the namespaces its file declares, since a file-scoped `namespace X;`
/// is not part of its members' qualified names and two unrelated
/// `BasketService` classes of two projects would otherwise be one type.
/// The parts of a `partial` class are declared in one namespace.
fn part_key(f: &FileFacts, full: &str) -> String {
    if f.language == "csharp" {
        format!("{}|{full}", f.packages.join(","))
    } else {
        full.to_string()
    }
}

/// Kotlin's `typealias A = B<…>`, as alias -> aliased type (type
/// arguments dropped), followed through alias chains. Empty for every
/// other language.
fn kotlin_type_aliases(facts: &[FileFacts], language: &str) -> HashMap<String, String> {
    let mut raw: HashMap<String, String> = HashMap::new();
    if language != "kotlin" {
        return raw;
    }
    for f in facts.iter().filter(|f| f.language == language) {
        for a in &f.type_aliases {
            let t = a.replacement.split(['<', '?']).next().unwrap_or("").trim();
            if !t.is_empty() && t != a.name {
                raw.entry(a.name.clone()).or_insert_with(|| t.to_string());
            }
        }
    }
    let mut out = HashMap::new();
    for name in raw.keys() {
        let mut cur = &raw[name];
        for _ in 0..8 {
            match raw.get(last_segment(cur)) {
                Some(next) if next != name => cur = next,
                _ => break,
            }
        }
        out.insert(name.clone(), cur.clone());
    }
    out
}

/// A type's bases with those its other parts name ([`split_type_parts`]).
type WithParts<'a> = dyn Fn(&FileFacts, &str, Vec<String>) -> Vec<String> + 'a;

/// Adds every class record of `language` to `by_owner` (see
/// [`class_records`]), keyed by its last segment; a type already there
/// keeps its reading.
fn add_class_records(
    facts: &[FileFacts],
    language: &str,
    expand_in: &dyn Fn(&FileFacts, &[String]) -> Vec<String>,
    with_parts: &WithParts<'_>,
    by_owner: &mut HashMap<String, Vec<OwnerBases>>,
) {
    for (f, full, written) in class_records(facts, language) {
        let declared = with_parts(f, &full, expand_in(f, &written));
        if declared.is_empty() {
            continue;
        }
        let owner = last_segment(&full);
        if owner.is_empty() {
            continue;
        }
        let list = by_owner.entry(owner.to_string()).or_default();
        if list
            .iter()
            .any(|(o, _, at)| o == &full || (*at == f.file && last_segment(o) == owner))
        {
            continue;
        }
        list.push((full.clone(), declared, f.file));
    }
}

/// A PHP file's `use` aliases and namespace, to read a base type the
/// way PHP does: `extends BaseTool` under `use NeuronAI\Tools\Tool as
/// BaseTool` is `NeuronAI\Tools\Tool`, and an unqualified `extends Tool`
/// in `namespace App` is `App\Tool`. Written names are kept beside the
/// expanded ones, so a rule naming either form matches.
struct PhpNames {
    /// lowercased alias (or last segment) -> fully qualified path.
    uses: HashMap<String, String>,
    namespace: Option<String>,
}

impl PhpNames {
    fn of(f: &FileFacts) -> Self {
        let mut uses = HashMap::new();
        let mut namespace = None;
        for imp in &f.imports {
            let path = imp.path.trim().trim_start_matches('\\');
            if path.is_empty() {
                continue;
            }
            match imp.kind.as_str() {
                "package" => {
                    namespace.get_or_insert_with(|| path.to_string());
                }
                "use" => {
                    let alias = match imp.alias.trim() {
                        "" => path.rsplit('\\').next().unwrap_or(path),
                        a => a,
                    };
                    uses.insert(alias.to_ascii_lowercase(), path.to_string());
                }
                _ => {}
            }
        }
        Self { uses, namespace }
    }

    fn expand(&self, declared: &[String]) -> Vec<String> {
        let mut out = declared.to_vec();
        for d in declared {
            let full = if let Some(abs) = d.strip_prefix('\\') {
                abs.to_string()
            } else {
                let (head, rest) = match d.split_once('\\') {
                    Some((h, r)) => (h, Some(r)),
                    None => (d.as_str(), None),
                };
                match (self.uses.get(&head.to_ascii_lowercase()), rest) {
                    (Some(path), Some(rest)) => format!("{path}\\{rest}"),
                    (Some(path), None) => path.clone(),
                    (None, _) => match &self.namespace {
                        Some(ns) => format!("{ns}\\{d}"),
                        None => continue,
                    },
                }
            };
            if !out.contains(&full) {
                out.push(full);
            }
        }
        out
    }
}

/// Whether a callable is a public instance member as declared: its
/// normalized visibility where the plugin records one, else (PHP, Ruby,
/// Scala, F#, Dart, Groovy, whose plugins record none or only the
/// restricted cases) the default of the language and the modifiers
/// written in front of the name. Magic `__x` methods and static members
/// are not, since a host that calls every public member (a Livewire
/// action, a controller endpoint) calls neither.
fn declared_public_instance_member(node: &cgg_core::graph::CallableNode) -> bool {
    if node.simple_name.starts_with("__") {
        return false;
    }
    match node.vis {
        cgg_core::Vis::Public => {}
        // An explicit interface implementation (`Task
        // IRemindable.ReceiveReminder(…)`) carries no modifier and reads
        // as private, but the host calls it through the interface.
        cgg_core::Vis::Private if is_explicit_interface_member(node) => {}
        cgg_core::Vis::Unknown
            if PUBLIC_BY_DEFAULT_LANGS.contains(&node.language.as_str()) => {}
        _ => return false,
    }
    // Dart's `_x` is library-private.
    if node.language == "dart" && node.simple_name.starts_with('_') {
        return false;
    }
    let head = declaration_head(node);
    // Ruby's `def self.x` is a class method.
    if node.language == "ruby" && head.contains("self.") {
        return false;
    }
    !head.split_whitespace().any(|w| {
        // Scala qualifies a modifier (`private[pkg]`, `protected[this]`);
        // an F# `let` inside a type is the type's own binding.
        let w = w.split('[').next().unwrap_or(w);
        matches!(w, "private" | "protected" | "static" | "internal")
            || (node.language == "fsharp" && w == "let")
    })
}

/// The names a Ruby class makes public without defining them there
/// (`public :edit` in a subclass, a reopened class or a concern).
fn ruby_published(facts: &[FileFacts]) -> HashSet<&str> {
    facts
        .iter()
        .filter(|f| f.language == "ruby")
        .flat_map(|f| &f.view_refs)
        .filter(|v| v.kind == cgg_lang::RUBY_PUBLISHED_KIND)
        .map(|v| v.name.as_str())
        .collect()
}

/// Whether a host calling a Ruby object's public methods calls `node`: an
/// instance method declared public, or that some class makes public.
fn sent_publicly(
    node: &cgg_core::graph::CallableNode,
    published: &HashSet<&str>,
) -> bool {
    declared_public_instance_member(node)
        || matches!(node.vis, cgg_core::Vis::Private | cgg_core::Vis::Protected)
            && published.contains(node.simple_name.as_str())
}

/// Languages whose plugin leaves `vis` unknown for a member written
/// without a modifier, which there is public: PHP's and Groovy's default,
/// Ruby's (the plugin records `private`/`protected` only), Scala's and
/// F#'s members, and Dart's (privacy is the `_` prefix).
const PUBLIC_BY_DEFAULT_LANGS: &[&str] =
    &["php", "ruby", "scala", "fsharp", "dart", "groovy"];

/// The declaration in front of a callable's name, as its signature
/// writes it (`public static`, `member private this.`, `def self.`).
/// PHP's ends at `function`.
fn declaration_head(node: &cgg_core::graph::CallableNode) -> &str {
    let sig = node.signature_hint.as_str();
    if node.language == "php" {
        return sig.split("function").next().unwrap_or_default();
    }
    match sig.find(node.simple_name.as_str()) {
        Some(i) => &sig[..i],
        None => sig,
    }
}

/// A C# explicit interface implementation: the plugin marks it
/// `override`, and it carries no access modifier.
fn is_explicit_interface_member(node: &cgg_core::graph::CallableNode) -> bool {
    node.language == "csharp" && node.attributes.iter().any(|a| a == "override")
}

/// Languages where a private member cannot implement or override a
/// member its class inherits, so it is never one a base type's host
/// calls. Not C++ (a private virtual override is the NVI idiom), Swift,
/// Go or Rust (visibility does not bar a witness there), nor Ruby and
/// Python, whose hosts may `send` to a private method.
const PRIVATE_NEVER_IMPLEMENTS_LANGS: &[&str] = &[
    "java",
    "kotlin",
    "csharp",
    "scala",
    "fsharp",
    "dart",
    "php",
    "typescript",
];

/// Whether a callable is declared private where that bars it from
/// implementing an inherited contract ([`PRIVATE_NEVER_IMPLEMENTS_LANGS`]).
fn declared_private_helper(node: &cgg_core::graph::CallableNode) -> bool {
    if !PRIVATE_NEVER_IMPLEMENTS_LANGS.contains(&node.language.as_str()) {
        return false;
    }
    match node.vis {
        cgg_core::Vis::Private => !is_explicit_interface_member(node),
        cgg_core::Vis::Unknown => {
            if node.language == "dart" {
                return node.simple_name.starts_with('_');
            }
            declaration_head(node).split_whitespace().any(|w| {
                let w = w.split('[').next().unwrap_or(w);
                w == "private" || (node.language == "fsharp" && w == "let")
            })
        }
        _ => false,
    }
}

/// Erlang modules whose functions an OTP behaviour calls back: those
/// declaring `-behaviour(…)`, and those starting a process of one with
/// themselves as the callback module (`gen_server:start_link(…)`, written
/// in the module itself; [`rules::OTP_BEHAVIOUR_STARTERS`]).
pub(crate) fn otp_callback_modules(facts: &[FileFacts]) -> HashSet<FileId> {
    facts
        .iter()
        .filter(|f| f.language == "erlang")
        .filter(|f| {
            f.imports.iter().any(|i| i.kind == "behaviour")
                || f.references.iter().any(|r| {
                    !r.value_ref
                        && rules::OTP_BEHAVIOUR_STARTERS.iter().any(|(m, fns)| {
                            // The plugin names a remote call `m:f`.
                            r.receiver_hint == *m
                                && r.name
                                    .rsplit(':')
                                    .next()
                                    .is_some_and(|f| fns.contains(&f))
                        })
                })
        })
        .map(|f| f.file)
        .collect()
}

/// A JS/TS class extends the name its file imports, which need not be the
/// name the base class was declared under: `import BaseCommand from
/// './base'` (whose default export is `class BaseDataCommand`) or `import
/// { BaseDataCommand as BC }`. Key the imported class's bases under the
/// local name too, so the base chain walks through the rename. A local
/// name some class of the language already declares keeps its own bases.
fn add_js_import_aliases(
    facts: &[FileFacts],
    language: &str,
    by_owner: &mut HashMap<String, Vec<OwnerBases>>,
) {
    let files: Vec<&FileFacts> =
        facts.iter().filter(|f| f.language == language).collect();
    let by_path: HashMap<std::path::PathBuf, &FileFacts> = files
        .iter()
        .map(|f| (normalize_js_path(&f.path), *f))
        .collect();
    // The class a file exports as `default` (`export default class X`).
    let default_export = |f: &FileFacts| -> Option<String> {
        f.imports
            .iter()
            .filter(|i| i.kind == "local-export")
            .find_map(|i| {
                let (local, exported) = i.alias.split_once(" as ")?;
                (exported.trim() == "default").then(|| local.trim().to_string())
            })
    };
    let mut aliases: Vec<(String, String)> = Vec::new();
    for f in &files {
        for imp in f.imports.iter().filter(|i| i.kind == "from-import") {
            for item in imp.alias.split(',') {
                let Some((orig, local)) = item.trim().split_once(" as ") else {
                    continue;
                };
                let (orig, local) = (orig.trim(), local.trim());
                if orig == local || local.is_empty() {
                    continue;
                }
                let orig = if orig == "default" {
                    let Some(target) = js_module_candidates(&f.path, &imp.path)
                        .and_then(|c| c.iter().find_map(|p| by_path.get(p)))
                    else {
                        continue;
                    };
                    let Some(name) = default_export(target) else {
                        continue;
                    };
                    name
                } else {
                    orig.to_string()
                };
                if orig != local {
                    aliases.push((local.to_string(), orig));
                }
            }
        }
    }
    // Sorted so the first alias of a contested local name is the same
    // whatever order the files came in.
    aliases.sort();
    for (local, orig) in aliases {
        if by_owner.contains_key(&local) {
            continue;
        }
        if let Some(parents) = by_owner.get(&orig).cloned() {
            by_owner.insert(local, parents);
        }
    }
}

fn normalize_js_path(p: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            // A leading `..` (a root given as `../x`) must stay: popping
            // nothing dropped it, so the path matched no file.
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

/// The paths a relative JS/TS specifier may name, most literal first: as
/// written, with the `.js` a TypeScript ESM import writes for its `.ts`
/// source swapped back, with a source extension added, or an `index`.
fn js_module_candidates(
    from: &std::path::Path,
    spec: &str,
) -> Option<Vec<std::path::PathBuf>> {
    let spec = spec.trim();
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return None;
    }
    let base = normalize_js_path(&from.parent()?.join(spec));
    let mut candidates = vec![base.clone()];
    const SOURCE_EXTS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
    match base.extension().and_then(|e| e.to_str()) {
        Some("js" | "jsx" | "mjs" | "cjs") => {
            for ext in SOURCE_EXTS {
                candidates.push(base.with_extension(ext));
            }
        }
        _ => {
            let s = base.to_string_lossy().to_string();
            for ext in SOURCE_EXTS {
                candidates.push(std::path::PathBuf::from(format!("{s}.{ext}")));
            }
            for ext in SOURCE_EXTS {
                candidates.push(base.join(format!("index.{ext}")));
            }
        }
    }
    Some(candidates)
}

/// Whether `base`, named as a supertype in the file `at`, is `rule`'s own:
/// written qualified, or in a file carrying the rule's evidence.
fn accepts_base(
    rule: &FrameworkRule,
    evidence: &Detection,
    imports: &InTreeImports,
    base: &str,
    at: FileId,
) -> bool {
    !file_scoped(rule)
        || implicitly_imported(&rule.language, base)
        || rule
            .detect
            .iter()
            .any(|p| import_covers(&rule.language, base, p))
        || qualified_base_named(base, &rule.base_types)
        || evidence.carries_for(rule, at, marker_head(base), imports)
}

/// Whether a C# base is a type the tree declares, not the framework's of
/// that name ([`dotnet::CsScope::is_the_trees`]).
fn is_the_trees(
    scope: Option<&dotnet::CsScope<'_>>,
    rule: &FrameworkRule,
    at: FileId,
    base: &str,
) -> bool {
    rule.language == "csharp" && scope.is_some_and(|s| s.is_the_trees(rule, at, base))
}

fn match_base_types(
    graph: &Graph,
    facts: &[FileFacts],
    idx: &BaseTypeIndex,
    rule: &FrameworkRule,
    accept: &dyn Fn(&str, FileId) -> bool,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.base_types.is_empty() || idx.bases.is_empty() {
        return;
    }
    let bases = &idx.bases;
    let by_owner = &idx.by_owner;
    let public_members = rules::public_members_are_entries(&rule.id, &rule.language);
    let sends_publicly = rules::host_sends_publicly(&rule.id, &rule.language);
    let published = if sends_publicly {
        ruby_published(facts)
    } else {
        HashSet::new()
    };
    let (skip_attrs, skip_names) =
        rules::public_member_exclusions(&rule.id, &rule.language);
    // Containers whose members such a host skips (Thor's `no_commands do
    // … end`), by file.
    let mut skipped_spans: HashMap<FileId, Vec<(u32, u32)>> = HashMap::new();
    if public_members && !skip_attrs.is_empty() {
        for f in facts.iter().filter(|f| f.language == rule.language) {
            for c in &f.attributed_containers {
                if c.attributes.iter().any(|a| {
                    skip_attrs.contains(&attribute_key(a))
                        || skip_attrs.contains(&attribute_verb(a))
                }) {
                    skipped_spans
                        .entry(f.file)
                        .or_default()
                        .push((c.start_byte, c.end_byte));
                }
            }
        }
    }
    // Every member of a class carries the class's bases and owner, so
    // the walk's inputs (bases, owner path, file) repeat once per member.
    // In a tree with many same-named types (hundreds of nested `Builder`
    // classes) one walk is wide, and repeating it per member was most of
    // the run. The walk depends on nothing else, so cache it per class.
    let mut walks: HashMap<(&[String], &str, FileId), Option<String>> = HashMap::new();
    // The walks of many classes meet the same few bases.
    let mut matched: HashMap<String, bool> = HashMap::new();
    let mut named = |t: &str| match matched.get(t) {
        Some(&hit) => hit,
        None => {
            let hit = base_type_matches(&rule.base_types, t);
            matched.insert(t.to_string(), hit);
            hit
        }
    };

    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        let Some(types) = bases.get(&(node.file, node.start_byte)) else {
            continue;
        };
        if !file_in_rule_paths(graph, rule, node.file) {
            continue;
        }
        // A framework contract is usually inherited, not declared
        // directly: NetBox writes `class CircuitListView(generic.
        // ObjectListView)`, and only three levels up does anything name
        // Django's `View`. Matching the immediate bases alone sees none
        // of a real application's class-based views.
        let context = crate::names::split_last_segment(&node.qualified_name)
            .map(|(o, _)| o)
            .unwrap_or("");
        let lexical = rules::LEXICAL_CONSTANT_LANGS.contains(&rule.language.as_str());
        let walk = walks
            .entry((types.as_slice(), context, node.file))
            .or_insert_with(|| {
                find_named_in_base_chain(
                    types, context, node.file, by_owner, &mut named, lexical, accept,
                )
            });
        let Some(hit) = walk.clone() else {
            continue;
        };
        // QtTest's base is plain `QObject`: a test class is one only
        // where the harness runs it, a test file or one including QTest.
        if rules::base_types_need_harness_file(&rule.id, &rule.language)
            && graph
                .files
                .get(&node.file)
                .is_none_or(|f| f.test_role.is_none())
            && !evidence.file_carries(&rule.id, &rule.language, node.file)
        {
            continue;
        }
        // `<init>` names the matched class's constructor.
        let constructor = node.kind == CallableKind::Constructor
            && rule.methods.iter().any(|m| m == rules::CONSTRUCTOR_METHOD);
        // A host that calls every public member (a Livewire action, a
        // Nextcloud controller endpoint) takes the public ones on top of
        // the named hooks; with no names listed, the public ones only.
        // The host constructs the class it calls every public member of
        // (dependency injection, a container): its public constructor is
        // live, a root mark rather than an entry of its own.
        let host_constructs = public_members
            && node.kind == CallableKind::Constructor
            && declared_public_instance_member(node);
        // A C# property is no action, RPC or grain method: such a host
        // skips its accessors. They run as the class's own code reads the
        // property, through no recorded call.
        let host_accessor = public_members
            && node.language == "csharp"
            && node.kind == CallableKind::Property;
        // An override of a member only the framework's side declares is a
        // hook it calls, whichever ones the rule names. An interface
        // (`I` and a capital) has no member to override.
        let interface = {
            let mut c = own_last_segment(&hit).chars();
            c.next() == Some('I') && c.next().is_some_and(char::is_uppercase)
        };
        let hook = rule.kind != TrustKind::Test
            && !interface
            && idx
                .outside_overrides
                .contains(&(node.file, node.start_byte));
        let named = if public_members {
            // A constructor is the host's to call, never a dispatched
            // member (an action, an endpoint): only `<init>` in `methods`
            // enters it; a public one is a root mark below.
            let dispatched = node.kind != CallableKind::Constructor
                && !host_accessor
                && !skip_names.contains(&node.simple_name.as_str())
                && !node.attributes.iter().any(|a| {
                    skip_attrs.contains(&crate::deadcode::roots::attribute_verb(a))
                })
                && !skipped_spans.get(&node.file).is_some_and(|spans| {
                    spans
                        .iter()
                        .any(|(s, e)| *s <= node.start_byte && node.end_byte <= *e)
                })
                && declared_public_instance_member(node);
            (!rule.methods.is_empty() && callable_matches_methods(rule, node))
                || dispatched
                || constructor
                || host_constructs
        } else {
            rule.methods.is_empty() || callable_matches_methods(rule, node) || constructor
        };
        // A private member implements no contract the host calls through
        // (a private `validate` helper of an `ItemProcessor`), and a
        // parameterless-only pattern does not take a method declaring
        // parameters.
        let named = named
            && (constructor
                || rules::private_members_are_host_called(&rule.id, &rule.language)
                || !declared_private_helper(node))
            && (!sends_publicly || sent_publicly(node, &published))
            && !matched_only_with_arguments(rule, node);
        // In the languages of `TEST_CLASS_MEMBERS_ARE_ROOTS`, a test
        // class's other members (helpers, fixtures by another name) are
        // test code its cases reach through `self`/`$this` across the
        // class hierarchy, which those resolvers bind weakly: a test root
        // mark, not an entry of the harness node.
        let marked_only = !named && (host_accessor || hook);
        if !named
            && !marked_only
            && (rule.kind != TrustKind::Test
                || !rules::TEST_CLASS_MEMBERS_ARE_ROOTS.contains(&rule.language.as_str()))
        {
            continue;
        }
        let constructed_only = host_constructs && !constructor;
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::BaseType,
            route: if rule.kind == TrustKind::Tool {
                tool_owner_route(&node.qualified_name)
            } else {
                String::new()
            },
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: if constructed_only {
                format!("constructs a `{hit}`")
            } else if named {
                format!("declares `{hit}`")
            } else if host_accessor {
                format!("accessor of a `{hit}`")
            } else if marked_only {
                format!("overrides a member of a `{hit}`")
            } else {
                format!("member of a `{hit}` test class")
            },
            file: node.file,
            site_line: node.start_line,
            node: rule.node && named && !constructed_only,
        });
    }
}

/// Walk a type's inheritance chain looking for one the rule names.
///
/// Bounded by a visited set and a depth cap: a base list read from
/// syntax can be cyclic (two files each naming the other's type) and a
/// deep hierarchy is not more evidence than a shallow one.
///
/// `context` is the full owner path of the type declaring `direct`; a
/// bare base name several in-tree types share is read as the one in the
/// nearest enclosing namespace where constants resolve lexically.
///
/// `accept(base, file)` is asked of every match, with the file whose
/// declaration names that base (`file` for `direct`): a base is the
/// framework's only where that file carries its evidence, and a refused
/// match lets the walk go on to a deeper one.
fn find_in_base_chain(
    direct: &[String],
    context: &str,
    file: FileId,
    by_owner: &HashMap<String, Vec<OwnerBases>>,
    wanted: &[String],
    lexical: bool,
    accept: &dyn Fn(&str, FileId) -> bool,
) -> Option<String> {
    let mut named = |t: &str| base_type_matches(wanted, t);
    find_named_in_base_chain(direct, context, file, by_owner, &mut named, lexical, accept)
}

/// [`find_in_base_chain`], with what tells whether a base has one of the
/// names wanted.
fn find_named_in_base_chain(
    direct: &[String],
    context: &str,
    file: FileId,
    by_owner: &HashMap<String, Vec<OwnerBases>>,
    named: &mut dyn FnMut(&str) -> bool,
    lexical: bool,
    accept: &dyn Fn(&str, FileId) -> bool,
) -> Option<String> {
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    // Where constants do not resolve lexically, a base's in-tree
    // candidates depend on its name alone, never on the type that wrote
    // it. A name many types share as their base (1,406 Django
    // `class Migration(migrations.Migration)` in one tree, each read as a
    // candidate for the others) would otherwise expand once per writer,
    // squaring the walk. Expand each name once, and skip a name already
    // known not to match: what is left of it is its expansion. A name
    // that matches is still asked of `accept` for every declaring file.
    // Keyed by what the expansion reads, not the spelling: Smithy's
    // hundreds of `AbstractTraitBuilder<FooTrait, Builder>` bases differ
    // only in their generic arguments and expand to the same types.
    let mut expanded: HashSet<(bool, String, Option<String>)> = HashSet::new();
    let mut unmatched: HashSet<String> = HashSet::new();
    let mut frontier: Vec<(String, String, FileId)> = direct
        .iter()
        .map(|t| (t.clone(), context.to_string(), file))
        .collect();
    for _ in 0..8 {
        if frontier.is_empty() {
            break;
        }
        let mut next: Vec<(String, String, FileId)> = Vec::new();
        for (t, ctx, declared_in) in frontier {
            if !lexical && unmatched.contains(&t) {
                continue;
            }
            if !seen.insert((t.clone(), ctx.clone())) {
                continue;
            }
            if named(&t) {
                if accept(&t, declared_in) {
                    return Some(t);
                }
            } else if !lexical {
                unmatched.insert(t.clone());
            }
            if !lexical && !expanded.insert(expansion_key(&t)) {
                continue;
            }
            for (owner, parents, at) in in_tree_bases(&t, &ctx, by_owner, lexical) {
                next.extend(parents.iter().map(|p| (p.clone(), owner.to_string(), at)));
            }
        }
        frontier = next;
    }
    None
}

/// What [`in_tree_bases`] reads of a base written `t` where constants do
/// not resolve lexically: its last segment, and whether, and under which
/// parent, a `::`/`\\` path qualifies it. Two spellings with one key
/// expand to the same types.
fn expansion_key(t: &str) -> (bool, String, Option<String>) {
    let segs = type_segments(t);
    let qualified = t.contains("::") || t.contains('\\');
    let last = segs.last().map(|s| s.to_string()).unwrap_or_default();
    let parent = qualified
        .then(|| segs.len().checked_sub(2).map(|i| segs[i].to_string()))
        .flatten();
    (qualified, last, parent)
}

/// Path segments of a type or owner name, generic arguments dropped:
/// `Mastodon::CLI::Base` -> `[Mastodon, CLI, Base]`, `\Livewire\Component`
/// -> `[Livewire, Component]`.
fn type_segments(t: &str) -> Vec<&str> {
    let bare = t.split(['<', '[']).next().unwrap_or(t).trim();
    bare.split(['.', ':', '\\'])
        .filter(|s| !s.is_empty())
        .collect()
}

/// The in-tree types a base written `t` (inside type `ctx`) may name,
/// looked up by its last segment.
///
/// A base written with a namespace path (`ActiveRecord::Base`) refuses a
/// candidate whose own enclosing namespace contradicts the qualifier
/// (`Mastodon::CLI::Base`): the qualifier names where the type lives. A
/// candidate with no namespace of its own (a PHP or Ruby class declared
/// at top level) is not contradicted. Where constants resolve lexically
/// (`lexical`), a bare base reads as the type in the nearest enclosing
/// namespace of `ctx`; elsewhere as every in-tree type of the name.
fn in_tree_bases<'a>(
    t: &str,
    ctx: &str,
    by_owner: &'a HashMap<String, Vec<OwnerBases>>,
    lexical: bool,
) -> Vec<(&'a str, &'a [String], FileId)> {
    let segs = type_segments(t);
    let Some(key) = segs.last() else {
        return Vec::new();
    };
    let Some(cands) = by_owner.get(*key) else {
        return Vec::new();
    };
    // Only a `::`/`\\` path names a declared namespace (Ruby, PHP, C++,
    // Rust). A dotted qualifier is a module or import alias (`generic.
    // ObjectEditView` through a package re-export), which says nothing
    // about the file the class is declared in.
    let written_parent = (t.contains("::") || t.contains('\\'))
        .then(|| segs.len().checked_sub(2).map(|i| segs[i]))
        .flatten();
    let namespace_of = |owner: &'a str| -> Option<Vec<&'a str>> {
        // Owners read from a trait-impl wrapper or a generic carry no
        // namespace this comparison can trust.
        if owner.contains(['<', ' ']) {
            return None;
        }
        let s = type_segments(owner);
        (s.len() >= 2).then(|| s[..s.len() - 1].to_vec())
    };
    let mut kept: Vec<(&'a str, &'a [String], FileId)> = cands
        .iter()
        .filter(
            |(owner, _, _)| match (written_parent, namespace_of(owner)) {
                (Some(wp), Some(ns)) => ns.last() == Some(&wp),
                _ => true,
            },
        )
        .map(|(o, b, f)| (o.as_str(), b.as_slice(), *f))
        .collect();
    let ctx_segs = type_segments(ctx);
    // Where a bare constant resolves lexically (Ruby: the enclosing
    // modules, then the top level), a type in an unrelated namespace is
    // out of reach: `Base` inside `Chewy::Strategy` is not
    // `Mastodon::CLI::Base`.
    if lexical && written_parent.is_none() {
        kept.retain(|(o, _, _)| {
            namespace_of(o).is_none_or(|ns| {
                ns.len() < ctx_segs.len() && ns.iter().zip(&ctx_segs).all(|(a, b)| a == b)
            })
        });
    }
    // Lexically, the innermost enclosing namespace wins. Elsewhere a bare
    // name several in-tree types share walks each: which one it means
    // can turn on an import or a `use … as` alias this index does not
    // read (Symfony's `Tests\HttpClientTestCase extends
    // BaseHttpClientTestCase`), and walking only one lost the chain.
    if lexical && written_parent.is_none() && kept.len() > 1 {
        let shared = |owner: &'a str| -> usize {
            namespace_of(owner).map_or(0, |ns| {
                ns.iter().zip(&ctx_segs).take_while(|(a, b)| a == b).count()
            })
        };
        let best = kept.iter().map(|(o, _, _)| shared(o)).max().unwrap_or(0);
        if best > 0 {
            kept.retain(|(o, _, _)| shared(o) == best);
        }
    }
    kept
}

/// A declared base against a rule's `base_types`: exact names compare
/// case-insensitively, and naming-convention patterns (`*Servicer`,
/// `Unimplemented*`) match as they do for `methods` — the generated
/// gRPC base of every service is named after the service, so no exact
/// list can name them.
fn base_type_matches(wanted: &[String], declared: &str) -> bool {
    // PHP writes a fully qualified base with a leading `\`.
    let d = declared.trim().trim_start_matches('\\');
    if matches_ci_or_pattern(wanted, d) {
        return true;
    }
    if wanted.iter().any(|w| nested_base_matches(w, d)) {
        return true;
    }
    // `nn.Module` should match a rule written as `Module`, and
    // `Sidekiq::Job` a rule written as `Sidekiq::Job` — compare the last
    // segment too, and strip generic arguments (`IConsumer<OrderPlaced>`).
    // A pattern (`I*` for godot-rust's engine classes, `*::Service` for a
    // protoc-generated gRPC base) is compared against the whole written
    // name and its last segment, so `*::Service` needs the qualifier and
    // never takes a bare `Service`.
    let bare = d.split(['<', '[']).next().unwrap_or(d).trim();
    if matches_ci_or_pattern(wanted, bare) {
        return true;
    }
    // The last segment also takes naming patterns: a generated gRPC base
    // is named per service (`QueryGrpc.QueryImplBase`), so a rule can only
    // write it as `*ImplBase`.
    let last = bare.rsplit(['.', ':', '\\']).next().unwrap_or(bare);
    matches_ci_or_pattern(wanted, last)
}

/// A `$.$Suffix` base pattern: the last two segments of `declared`
/// (generic arguments stripped) are an outer type and a type nested in it
/// whose name is the outer one's plus `Suffix`. protoc's C# output nests a
/// service's base class in a class of the service's name, so every gRPC
/// service implementation derives from `Greeter.GreeterBase`; neither name
/// is fixed, but the relation between them is, and `*Base` alone would
/// take every base class named so.
fn nested_base_matches(pattern: &str, declared: &str) -> bool {
    let Some(suffix) = pattern.strip_prefix("$.$") else {
        return false;
    };
    let bare = declared.split(['<', '[']).next().unwrap_or(declared).trim();
    let mut segs = bare.rsplit(['.', ':']).filter(|s| !s.is_empty());
    let (Some(inner), Some(outer)) = (segs.next(), segs.next()) else {
        return false;
    };
    inner.strip_suffix(suffix) == Some(outer)
}

/// Languages whose [`cgg_core::RefRecord::value_ref`] sites carry the
/// registrar context of the call they are an argument of (Rust: a system
/// in a tuple, `add_systems(Update, (a, b))`, or a combinator's receiver,
/// `a.run_if(c)`), so a registrar rule reads them like a bare argument.
const VALUE_REF_REGISTRAR_LANGS: &[&str] = &["rust"];

/// Languages whose callable's qualified name is its attribute path
/// (Nix: `nodes = { machine = …; }` is `nodes.machine`), so a rule's
/// method pattern may name the path (`nodes.*`) as well as the binding.
const ATTR_PATH_QN_LANGS: &[&str] = &["nix"];

/// A method-name rule with no base type — the structural-typing escape
/// hatch.
///
/// Go interfaces are satisfied implicitly: nothing in the source says
/// `Handler implements http.Handler`, so there is no declaration to
/// match and the method name is the only signal available. This is
/// weaker evidence than every other shape, which is why it fires only
/// when the framework's import is present *and* the rule declares no
/// base types at all.
fn match_methods(
    graph: &Graph,
    idx: &BaseTypeIndex,
    rule: &FrameworkRule,
    evidence: &Detection,
    otp_modules: &HashSet<FileId>,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.methods.is_empty()
        || !rule.base_types.is_empty()
        || rules::methods_only_through_registrars(&rule.id, &rule.language)
    {
        return;
    }
    let need_default_export: Option<Vec<String>> =
        rules::methods_need_default_export(&rule.id, &rule.language)
            .map(|b| b.iter().map(|s| s.to_string()).collect());
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        // A test harness collects by name only where it looks: `go test`
        // reads `_test.go` files, EUnit the modules that include it. A
        // name alone, in a file that neither is a test file nor imports
        // the harness, is a coincidence (`TestServer` in a helper
        // package), so the name pattern applies only in those files.
        let in_test_file = graph
            .files
            .get(&node.file)
            .is_some_and(|f| f.test_role.is_some());
        let harness_file =
            in_test_file || evidence.file_carries(&rule.id, &rule.language, node.file);
        if rule.kind == TrustKind::Test && !harness_file {
            continue;
        }
        // A common hook name (`mounted`) is the framework's only in a file
        // carrying its evidence.
        if rules::methods_need_file_evidence(&rule.id, &rule.language)
            && !evidence.file_carries(&rule.id, &rule.language, node.file)
        {
            continue;
        }
        // A callback name an OTP behaviour defines is the behaviour's only
        // in a module declaring it (`-behaviour(gen_server)`).
        if rules::methods_need_behaviour_module(&rule.id, &rule.language)
            && !otp_modules.contains(&node.file)
        {
            continue;
        }
        // `go test` reads `_test.go` files only, whatever else imports
        // `testing`.
        if let Some(suffix) = rules::test_file_suffix(&rule.id, &rule.language)
            && !graph.files.get(&node.file).is_some_and(|f| {
                f.path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(suffix))
            })
        {
            continue;
        }
        if !file_in_rule_paths(graph, rule, node.file) {
            continue;
        }
        let path_match = || {
            ATTR_PATH_QN_LANGS.contains(&node.language.as_str())
                && method_name_matches(rule, &node.qualified_name)
        };
        if !(callable_matches_methods(rule, node) || path_match()) {
            continue;
        }
        if node.language == "go"
            && !cgg_core::stdlib::go_result_matches(
                &node.simple_name,
                &node.signature_hint,
            )
        {
            continue;
        }
        if matched_only_with_arguments(rule, node)
            || rules::methods_take_an_argument(&rule.id, &rule.language)
                .contains(&node.simple_name.as_str())
                && !declares_parameters(node)
        {
            continue;
        }
        // The host runs the methods of its own base's subclasses: a class
        // whose ancestry the tree shows whole, with no library type in
        // it, is not one.
        if rules::methods_need_library_base(&rule.id, &rule.language)
            && crate::names::owner_from_qn(&node.qualified_name)
                .is_some_and(|o| idx.closed.contains(o))
        {
            continue;
        }
        // A module-worker runtime calls the default-exported object's
        // members (or a Durable Object's), never a same-named method of
        // any other object or class (`User.tail`, `api.fetch`); a Lambda
        // handler is a named export, never a module's default
        // (`export default handler`, a Next.js API route).
        let default_export = node
            .attributes
            .iter()
            .any(|a| a == cgg_core::DEFAULT_EXPORT_ATTR);
        if let Some(owner_bases) = &need_default_export
            && !default_export
            && !idx
                .bases
                .get(&(node.file, node.start_byte))
                .is_some_and(|b| b.iter().any(|t| base_type_matches(owner_bases, t)))
        {
            continue;
        }
        if default_export
            && rules::methods_refuse_default_export(&rule.id, &rule.language)
        {
            continue;
        }
        // Arduino's core calls the sketch's free `setup()`/`loop()`, never
        // a class's `GPS::setup()`.
        if rules::methods_are_free_functions(&rule.id, &rule.language)
            && (node.kind != CallableKind::Function || node.qualified_name.contains("::"))
        {
            continue;
        }
        let route = match rules::path_route_dir(&rule.id, &rule.language) {
            Some(dir) => {
                let Some(route) = graph.files.get(&node.file).and_then(|f| {
                    file_route(std::path::Path::new(&*f.path_below_root()), dir)
                }) else {
                    continue;
                };
                route
            }
            None => String::new(),
        };
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::BaseType,
            route: if rule.kind == TrustKind::Tool && route.is_empty() {
                tool_owner_route(&node.qualified_name)
            } else {
                route
            },
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!(
                "`{}` satisfies an implicitly-implemented {} interface",
                node.simple_name, rule.id
            ),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// The route a file serves under a file-routed framework's `dir`: its
/// path below the last `dir` segment, extension dropped, an `index` file
/// standing for its directory. `None` for a file outside `dir`.
fn file_route(path: &std::path::Path, dir: &str) -> Option<String> {
    let segs: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let at = segs.iter().rposition(|s| s == dir)?;
    let mut rest: Vec<String> = segs[at + 1..].to_vec();
    let last = rest.pop()?;
    let stem = last.rsplit_once('.').map_or(last.as_str(), |(s, _)| s);
    if stem != "index" {
        rest.push(stem.to_string());
    }
    Some(format!("/{}", rest.join("/")))
}

/// One argument list of an attribute, read for the members it names.
#[derive(Debug, Default, PartialEq)]
struct NamedMembers {
    /// `typeof(T)` / `T.class`, last segment: the owner of the members.
    owner_type: Option<String>,
    /// `(qualifier, member)` per string literal or `nameof(…)`.
    members: Vec<(Option<String>, String)>,
}

/// Split `s` at top-level commas, ignoring commas inside brackets and
/// string literals.
fn split_top_level_args(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut quote): (i32, usize, Option<char>) = (0, 0, None);
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = s[start..].trim();
    if !last.is_empty() {
        out.push(last);
    }
    out
}

/// The type named by a `typeof(T)` or `T.class` argument, last segment.
fn type_literal(arg: &str) -> Option<String> {
    let a = arg.trim();
    let inner = if let Some(rest) = a.strip_prefix("typeof(") {
        rest.strip_suffix(')')?
    } else {
        a.strip_suffix(".class")
            .or_else(|| a.strip_suffix("::class"))?
    };
    let bare = inner.split('<').next().unwrap_or(inner).trim();
    let last = bare.rsplit(['.', ':']).next().unwrap_or(bare).trim();
    (!last.is_empty()).then(|| last.to_string())
}

/// Members named by one positional argument: a string literal, a
/// `nameof(…)`, or an array initializer of either.
fn members_in(arg: &str, out: &mut Vec<(Option<String>, String)>) {
    let a = arg.trim();
    if let Some(inner) = a.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        for el in split_top_level_args(inner) {
            members_in(el, out);
        }
        return;
    }
    if let Some(inner) = a.strip_prefix("nameof(").and_then(|r| r.strip_suffix(')')) {
        let mut parts = inner.trim().rsplitn(2, '.');
        let member = parts.next().unwrap_or("").trim();
        let qual = parts
            .next()
            .map(|q| q.rsplit('.').next().unwrap_or(q).trim().to_string());
        if is_identifierish(member) {
            out.push((qual, member.to_string()));
        }
        return;
    }
    if (a.starts_with('"') && a.ends_with('"') && a.len() >= 2)
        || (a.starts_with('\'') && a.ends_with('\'') && a.len() >= 2)
    {
        let body = &a[1..a.len() - 1];
        // `com.x.Shared#factory(java.lang.String)` -> (Shared, factory).
        let body = body.split('(').next().unwrap_or(body).trim();
        let (qual, member) = match body.rsplit_once('#') {
            Some((q, m)) => (
                Some(q.rsplit(['.', '$']).next().unwrap_or(q).to_string()),
                m,
            ),
            None => (None, body),
        };
        if is_identifierish(member) {
            out.push((qual, member.to_string()));
        }
    }
}

/// Read an attribute's arguments for the members and type they name.
///
/// Named arguments contribute only a type (`MemberType = typeof(T)`),
/// except Java's implicit `value` element, which is the positional one,
/// and the source's own `named` elements (`fallbackMethod = "m"`), whose
/// string names a member — owned by the type the paired class element
/// names, if the attribute writes one. Of the positional arguments, type
/// literals give the owner and the FIRST other one names the members —
/// later positionals are parameters handed to the source
/// (`[MemberData(nameof(D), 3)]`), never names — unless the source has
/// named elements, which then are its only member names.
fn named_members(attr: &str, named: &[rules::NamedElement]) -> NamedMembers {
    let mut out = NamedMembers::default();
    let Some(open) = attr.find('(') else {
        return out;
    };
    let Some(close) = attr.rfind(')') else {
        return out;
    };
    if close <= open {
        return out;
    }
    let args: Vec<(Option<&str>, &str)> = split_top_level_args(&attr[open + 1..close])
        .into_iter()
        .map(|arg| match arg.split_once('=') {
            Some((n, v))
                if is_identifierish(n.trim())
                    && !v.starts_with('=')
                    && !n.contains(['"', '\'', '(']) =>
            {
                (Some(n.trim()), v.trim())
            }
            _ => (None, arg),
        })
        .collect();
    let class_of = |element: &str| -> Option<String> {
        if element.is_empty() {
            return None;
        }
        args.iter()
            .find(|(n, _)| *n == Some(element))
            .and_then(|(_, v)| type_literal(v.trim_matches(['{', '}', '[', ']', ' '])))
    };
    let mut member_arg_seen = false;
    for (name, value) in &args {
        if let Some(el) = name.and_then(|n| named.iter().find(|e| e.element == n)) {
            let mut found = Vec::new();
            members_in(value, &mut found);
            let owner = class_of(el.class_element);
            out.members.extend(
                found
                    .into_iter()
                    .map(|(qual, member)| (qual.or_else(|| owner.clone()), member)),
            );
            continue;
        }
        if let Some(t) = type_literal(value) {
            let paired = name.is_some_and(|n| named.iter().any(|e| e.class_element == n));
            if !paired {
                out.owner_type.get_or_insert(t);
            }
            continue;
        }
        let positional = name.is_none_or(|n| n == "value");
        if positional && !member_arg_seen && named.is_empty() {
            member_arg_seen = true;
            members_in(value, &mut out.members);
        }
    }
    out
}

/// **Shape E, attribute form** — a test-data attribute names the member
/// the runner calls.
///
/// `@MethodSource("words")` sits on a test, but what it makes live is
/// `words`, which no call reaches. Each named member is looked up on the
/// owner the attribute names, or on the annotated method's own class;
/// a definition in the annotated method's file wins, and otherwise only
/// a unique one is taken. Marks a root only — never an edge.
fn match_member_sources(
    graph: &Graph,
    facts: &[FileFacts],
    index: &NameIndex,
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    let sources = rules::member_sources_for(&rule.id, &rule.language);
    if sources.is_empty() {
        return;
    }
    // A class annotation (`@XmlType(factoryMethod = "newX")`, recorded
    // as an attributed container owned by the class) names a member the
    // same way, the class itself standing for the annotated method's.
    for f in facts.iter().filter(|f| f.language == rule.language) {
        for c in f
            .attributed_containers
            .iter()
            .filter(|c| !c.owner.is_empty())
        {
            for attr in &c.attributes {
                let (key, verb) = (attribute_key(attr), attribute_verb(attr));
                let Some(src) = sources.iter().find(|s| {
                    s.attribute.eq_ignore_ascii_case(key)
                        || s.attribute.eq_ignore_ascii_case(verb)
                }) else {
                    continue;
                };
                let mut named = named_members(attr, src.named);
                if named.members.is_empty() && named.owner_type.is_some() {
                    named
                        .members
                        .extend(src.type_members.iter().map(|m| (None, m.to_string())));
                }
                for (qual, member) in &named.members {
                    let owner = qual
                        .clone()
                        .or_else(|| named.owner_type.clone())
                        .unwrap_or_else(|| c.owner.clone());
                    for target in index.owner_members(graph, &owner, member, f.file) {
                        let Some(t) = graph.callables.get(&target) else {
                            continue;
                        };
                        out.push(FrameworkEntry {
                            framework: rule.id.clone(),
                            kind: rule.kind,
                            shape: EntryShape::StringTarget,
                            route: String::new(),
                            target,
                            target_name: t.qualified_name.clone(),
                            evidence: format!(
                                "named by `{}` on `{}`",
                                attr.trim(),
                                c.owner
                            ),
                            file: f.file,
                            site_line: t.start_line,
                            node: rule.node,
                        });
                    }
                }
            }
        }
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        for attr in &node.attributes {
            let key = attribute_key(attr);
            let verb = attribute_verb(attr);
            let own_owner = crate::names::owner_from_qn(&node.qualified_name);
            let mut wanted: Vec<(Option<String>, String)> = Vec::new();
            // One attribute may name members in two ways (`DynamicData`'s
            // rows by position, its display name by element).
            for src in sources.iter().filter(|s| {
                s.attribute.eq_ignore_ascii_case(key)
                    || s.attribute.eq_ignore_ascii_case(verb)
            }) {
                let named = named_members(attr, src.named);
                for (qual, member) in &named.members {
                    let owner = qual
                        .clone()
                        .or_else(|| {
                            named
                                .owner_type
                                .clone()
                                .filter(|_| !src.named_on_own_class())
                        })
                        .or_else(|| own_owner.map(str::to_string));
                    wanted.push((owner, member.clone()));
                }
                if named.members.is_empty() {
                    if let Some(t) = &named.owner_type {
                        for m in src.type_members {
                            wanted.push((Some(t.clone()), (*m).to_string()));
                        }
                    } else if src.default_self {
                        wanted.push((
                            own_owner.map(str::to_string),
                            node.simple_name.clone(),
                        ));
                    }
                }
            }
            for (owner, member) in wanted {
                let Some(owner) = owner else { continue };
                for target in index.owner_members(graph, &owner, &member, node.file) {
                    if target == *id {
                        continue;
                    }
                    let Some(t) = graph.callables.get(&target) else {
                        continue;
                    };
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::StringTarget,
                        route: String::new(),
                        target,
                        target_name: t.qualified_name.clone(),
                        evidence: format!(
                            "named by `{}` on `{}`",
                            attr.trim(),
                            node.qualified_name
                        ),
                        file: node.file,
                        site_line: node.start_line,
                        node: rule.node,
                    });
                }
            }
        }
    }
}

/// The parameter type names of a signature, last segment, generics and
/// array brackets stripped: `void f(final java.io.ObjectInputStream in)`
/// -> `["ObjectInputStream"]`. `None` when no parameter list is found.
fn param_types(signature: &str, name: &str) -> Option<Vec<String>> {
    let start = signature.find(&format!("{name}("))? + name.len() + 1;
    let mut depth = 1i32;
    let mut end = None;
    for (i, c) in signature[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = &signature[start..end?];
    let mut out = Vec::new();
    for p in split_top_level_args(inner) {
        let words: Vec<&str> = p
            .split_whitespace()
            .filter(|w| !w.starts_with('@') && *w != "final")
            .collect();
        // Type then name; a lone word is a type with the name elided.
        let ty = match words.as_slice() {
            [] => continue,
            [t] => *t,
            [.., t, _name] => *t,
        };
        let bare = ty.split(['<', '[']).next().unwrap_or(ty);
        let bare = bare.trim_end_matches("...");
        out.push(bare.rsplit('.').next().unwrap_or(bare).to_string());
    }
    Some(out)
}

/// The parameter TYPES of `name`'s signature, last segment, generics
/// stripped, for both parameter syntaxes the .NET languages write:
/// type-first in a parenthesised list (`string F(string i, ILambdaContext
/// c)`, C#) and name-first, curried or tupled, before the `=` (`let f (r:
/// Req) (_c: ILambdaContext) =`, F#). A parameter with no written type is
/// recorded as an empty string. `None` when `name` is not in the
/// signature.
fn declared_param_types(signature: &str, name: &str) -> Option<Vec<String>> {
    let at = signature.match_indices(name).map(|(i, _)| i).find(|&i| {
        let before = signature[..i].chars().next_back();
        let after = signature[i + name.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })?;
    let mut rest = signature[at + name.len()..].trim_start();
    // Generic parameters of the method itself: `F<T>(…)`.
    if rest.starts_with('<') {
        let mut depth = 0i32;
        let end = rest.char_indices().find(|&(_, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        rest = rest[end.0 + 1..].trim_start();
    }
    let bare_type = |t: &str| -> String {
        let t = t.trim();
        let t = t.split(['<', '[']).next().unwrap_or(t).trim();
        t.rsplit('.').next().unwrap_or(t).to_string()
    };
    // The parenthesised groups at depth 0 up to `=` (or the end).
    let mut groups: Vec<&str> = Vec::new();
    let mut depth = 0i32;
    let mut open = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => {
                if depth == 0 {
                    open = i + 1;
                }
                depth += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    groups.push(&rest[open..i]);
                }
            }
            '=' | '{' if depth == 0 => break,
            _ => {}
        }
    }
    let mut out = Vec::new();
    for g in groups {
        for p in split_params(g) {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            // Name-first (`x: T`), else type-first (`T x`, a lone word
            // being a type with the name elided). Attributes go first.
            let p = p
                .split_whitespace()
                .filter(|w| !w.starts_with('[') && !w.starts_with('@'))
                .collect::<Vec<_>>()
                .join(" ");
            if let Some((_, ty)) = p.split_once(':') {
                out.push(bare_type(ty));
                continue;
            }
            let words: Vec<&str> = p
                .split_whitespace()
                .filter(|w| {
                    !matches!(*w, "this" | "ref" | "in" | "out" | "params" | "scoped")
                })
                .collect();
            match words.as_slice() {
                [] => {}
                [t] => out.push(bare_type(t)),
                [ty @ .., _name] => out.push(bare_type(&ty.join(" "))),
            }
        }
    }
    Some(out)
}

/// Split a parameter list at top-level commas: brackets and generic
/// arguments (`Dictionary<string, int>`) nest, an F# arrow's `>` does not.
fn split_params(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut prev) = (0i32, 0usize, ' ');
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            '>' if prev == '-' => {}
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        prev = c;
    }
    out.push(&s[start..]);
    out
}

/// **Shape D, parameter-type form** — a runtime-invoked callable known by
/// the type of its last parameter (`rules::parameter_types_for`), not by
/// its name: an AWS Lambda .NET handler named only in deployment config.
fn match_parameter_types(
    graph: &Graph,
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    let shapes = rules::parameter_types_for(&rule.id, &rule.language);
    if shapes.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        let Some(params) = declared_param_types(&node.signature_hint, &node.simple_name)
        else {
            continue;
        };
        let Some(last) = params.last() else {
            continue;
        };
        let Some(shape) = shapes
            .iter()
            .find(|s| s.type_name == last && params.len() <= s.max_params)
        else {
            continue;
        };
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::BaseType,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!("takes the runtime's `{}` last", shape.type_name),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// Whether a Dart parameter list is only optional parameters (`({bool x =
/// false})`, `([int? n])`), so the method can be called with none.
fn all_optional(signature: &str, name: &str) -> bool {
    signature
        .split_once(&format!("{name}("))
        .is_some_and(|(_, rest)| {
            let list = rest.trim_start();
            list.starts_with('[')
                || list.strip_prefix('{').is_some_and(|l| {
                    !l.split('}').next().unwrap_or(l).contains("required ")
                })
        })
}

/// **Shape D, signature form** — a runtime hook found by exact name and
/// parameter list (Java serialization's `readObject(ObjectInputStream)`).
/// A same-named method with any other parameter list is not one.
fn match_signature_methods(
    graph: &Graph,
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    let hooks = rules::signature_methods_for(&rule.id, &rule.language);
    if hooks.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        let Some(hook) = hooks.iter().find(|h| h.name == node.simple_name) else {
            continue;
        };
        // The runtime calls it on an instance: never a free function, a
        // static, or an extension's member (which has no owner here).
        if crate::names::split_last_segment(&node.qualified_name).is_none()
            || node
                .signature_hint
                .split('(')
                .next()
                .is_some_and(|head| head.split_whitespace().any(|w| w == "static"))
        {
            continue;
        }
        let Some(mut params) = param_types(&node.signature_hint, hook.name) else {
            continue;
        };
        if hook.params.is_empty()
            && rule.language == "dart"
            && all_optional(&node.signature_hint, hook.name)
        {
            params.clear();
        }
        if params.len() != hook.params.len()
            || params.iter().zip(hook.params).any(|(a, b)| a != b)
        {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::BaseType,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!(
                "`{}({})` is a runtime hook",
                hook.name,
                hook.params.join(", ")
            ),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// Prefer a value-ref handler on the same type as the registrar call.
///
/// `self.bind(on_x=self.handler)` is looked up by bare name first, and
/// that lookup gives up (or picks the first same-file hit) when several
/// widgets define `on_mouse_pos`. The bind site sits inside `__init__`
/// (or another method of the widget), so the enclosing callable's owner
/// is the class that meant this handler.
fn handler_on_enclosing_owner(
    graph: &Graph,
    index: &NameIndex,
    file: FileId,
    byte: u32,
    name: &str,
) -> Option<CallableId> {
    let owner = enclosing_owner_name(graph, file, byte)?;
    index.by_owner_method(Some(owner), name, file)
}

fn enclosing_owner_name(graph: &Graph, file: FileId, byte: u32) -> Option<&str> {
    let mut best: Option<(&cgg_core::graph::CallableNode, u32)> = None;
    for c in graph.callables.values() {
        if c.file != file || c.synthetic || c.qualified_name.starts_with('<') {
            continue;
        }
        if c.start_byte > byte || c.end_byte < byte {
            continue;
        }
        let span = c.end_byte.saturating_sub(c.start_byte);
        match best {
            Some((_, sp)) if sp <= span => {}
            _ => best = Some((c, span)),
        }
    }
    crate::names::owner_from_qn(&best?.0.qualified_name)
}

/// Whether the registrar call holding `r` is made on a receiver whose
/// type comes from one of `modules`: the nearest call of `verb` at or
/// before `r` in its file, its receiver as type propagation left it
/// (`http.Server`, or `Server` named by an import), whose head an import
/// of one of `modules` binds.
fn foreign_receiver(
    f: &FileFacts,
    r: &cgg_core::RefRecord,
    verb: &str,
    modules: &[&str],
) -> bool {
    if modules.is_empty() {
        return false;
    }
    let Some(call) = f
        .references
        .iter()
        .filter(|c| c.name == verb && c.context.is_empty() && c.site_byte <= r.site_byte)
        .max_by_key(|c| c.site_byte)
    else {
        return false;
    };
    let head = call.receiver_hint.split('.').next().unwrap_or("").trim();
    if head.is_empty() {
        return false;
    }
    binds_from(f, head, modules)
}

/// Whether an import from one of `modules` binds the name `head` in `f`.
fn binds_from(f: &FileFacts, head: &str, modules: &[&str]) -> bool {
    f.imports.iter().any(|i| {
        modules.contains(&i.path.as_str())
            && i.alias.split(',').any(|n| {
                let n = n.trim();
                n.rsplit(" as ").next().unwrap_or(n).trim() == head
            })
    })
}

/// The import bindings of every file that writes a registrar call
/// through a receiver an import may bind, judged against the tree
/// ([`crate::heads::FileHeads`]: an import of a module the tree does not
/// declare is external). Built once per run, read by every rule.
struct ImportHeads {
    by_file: HashMap<FileId, crate::heads::FileHeads>,
    /// PHP and Rust: the names each file's `use` declarations bind, as
    /// `(module, external)` (`use GuzzleHttp\Client` binds `Client`, `use
    /// reqwest::blocking as http` binds `http`). [`crate::heads::FileHeads`]
    /// reads neither language's imports.
    uses: HashMap<FileId, HashMap<String, (String, bool)>>,
}

impl ImportHeads {
    /// The languages [`crate::heads::FileHeads`] reads import bindings of.
    const LANGS: &'static [&'static str] = &[
        "python",
        "javascript",
        "typescript",
        "go",
        "java",
        "kotlin",
        "scala",
        "csharp",
    ];

    fn build(facts: &[FileFacts], vocab: &crate::heads::WorkspaceVocab) -> Self {
        let by_file = facts
            .par_iter()
            .filter(|f| Self::LANGS.contains(&f.language.as_str()) && Self::needs(f))
            .map(|f| (f.file, crate::heads::FileHeads::build(f, vocab)))
            .collect();
        // Namespaces the tree's PHP files declare: a `use` under one of
        // them names the tree's own class.
        let php_namespaces: Vec<&str> = facts
            .iter()
            .filter(|f| f.language == "php")
            .flat_map(|f| f.imports.iter())
            .filter(|i| i.kind == "package")
            .map(|i| i.path.trim().trim_start_matches('\\'))
            .filter(|p| !p.is_empty())
            .collect();
        let uses = facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "php" | "rust") && Self::needs(f))
            .map(|f| {
                let mut bound: HashMap<String, (String, bool)> = HashMap::new();
                for i in f.imports.iter().filter(|i| i.kind == "use") {
                    let path = i.path.trim().trim_start_matches('\\');
                    let (sep, external) = if f.language == "php" {
                        let under = |ns: &str| {
                            path == ns
                                || path
                                    .strip_prefix(ns)
                                    .is_some_and(|r| r.starts_with('\\'))
                        };
                        ('\\', !php_namespaces.iter().any(|ns| under(ns)))
                    } else {
                        if path.starts_with("crate::")
                            || path.starts_with("self::")
                            || path.starts_with("super::")
                            || path.contains(['{', '*'])
                        {
                            continue;
                        }
                        (':', !vocab.declares_import("rust", path))
                    };
                    let local = match i.alias.trim() {
                        "" => path.rsplit(sep).next().unwrap_or(path),
                        a => a,
                    };
                    if local.is_empty() || local == "_" {
                        continue;
                    }
                    bound
                        .entry(local.to_string())
                        .and_modify(|b| b.1 &= external)
                        .or_insert_with(|| (path.to_string(), external));
                }
                (f.file, bound)
            })
            .filter(|(_, b)| !b.is_empty())
            .collect();
        Self { by_file, uses }
    }

    /// Whether some registrar reference of `f` is written through a
    /// receiver whose head some import of the file spells — the only
    /// files whose bindings [`Self::foreign`] can need.
    fn needs(f: &FileFacts) -> bool {
        f.references.iter().any(|r| {
            if r.context.is_empty()
                || !(r.receiver_hint == VALUE_REF_HINT
                    || r.receiver_hint == STRING_REF_HINT
                    || r.value_ref)
            {
                return false;
            }
            let head = receiver_head(&r.context);
            !head.is_empty()
                && f.imports
                    .iter()
                    .any(|i| i.alias.contains(head) || i.path.contains(head))
        })
    }

    /// Whether registrar reference `r` of `f` is written through a
    /// receiver whose head is bound to an import `rule`'s `detect`
    /// prefixes cover (`http` of `http.Handle` for `net/http`).
    fn through_own_import(
        &self,
        rule: &FrameworkRule,
        f: &FileFacts,
        r: &cgg_core::RefRecord,
    ) -> bool {
        let Some(heads) = self.by_file.get(&f.file) else {
            return false;
        };
        let head = receiver_head(&r.context);
        if head.is_empty() || heads.locals.binds(head, r.site_byte) {
            return false;
        }
        heads
            .binding(head)
            .is_some_and(|(module, _, _)| module_relates_to_detect(module, rule))
    }

    /// Whether registrar reference `r` of `f` is written through a
    /// receiver whose head is bound to an import of an external module
    /// that none of `rule`'s `detect` prefixes covers: `atexit.register`
    /// for Django, `http.HandleFunc` for chi, `router.get` through an
    /// imported HTTP client's `router`. A rule naming the receiver in its
    /// registrars (`atexit.register`) keeps it, as does a receiver a
    /// parameter or local of the same name shadows, an in-tree module
    /// (which may re-export the framework's objects) and a rule with no
    /// import evidence to compare against.
    fn foreign(
        &self,
        rule: &FrameworkRule,
        f: &FileFacts,
        r: &cgg_core::RefRecord,
    ) -> bool {
        // A test harness's verbs (`describe.serial`, `it.each`) are
        // arbitrated per file by `HarnessChoice`, whatever module the
        // harness global was imported from.
        if rule.detect.is_empty()
            || rule.kind == TrustKind::Test
            || names_receiver(rule, &r.context)
        {
            return false;
        }
        let reach = rules::foreign_receivers(&rule.id, &rule.language);
        if reach == rules::ForeignReceivers::Any {
            return false;
        }
        if let Some(uses) = self.uses.get(&f.file) {
            // A PHP `$x` or Rust local is a value, never a `use` binding;
            // a class or module name a `use` brings in from a library none
            // of the rule's prefixes covers is that library's
            // (`Client::get` through `use GuzzleHttp\Client`).
            let head = receiver_head(&r.context);
            return !head.is_empty()
                && !head.starts_with('$')
                && uses.get(head).is_some_and(|(module, external)| {
                    // A Rust path re-exporting the framework under another
                    // crate (`shuttle_axum::axum::routing::get`) is the
                    // framework's: any `::` tail of it may relate.
                    let relates = module_relates_to_detect(module, rule)
                        || (f.language == "rust"
                            && module.match_indices("::").any(|(i, _)| {
                                module_relates_to_detect(&module[i + 2..], rule)
                            }));
                    *external && !relates
                });
        }
        let Some(heads) = self.by_file.get(&f.file) else {
            return false;
        };
        let head = receiver_head(&r.context);
        if head.is_empty() || heads.locals.binds(head, r.site_byte) {
            return false;
        }
        let Some((module, external, module_binding)) = heads.binding(head) else {
            return false;
        };
        if !external || module_relates_to_detect(module, rule) {
            return false;
        }
        // An object of the other library: a name imported from it, or
        // what one of its calls returned (`lib.make().connect(h)`).
        let object = !module_binding || receiver_is_a_call_result(&r.context);
        !(reach == rules::ForeignReceivers::Objects && object)
    }
}

/// The receiver of a registrar call is what some call returned
/// (`chokidar.watch(dir).on`): a parenthesis before the verb's own
/// segment.
/// What a registrar call is written through, its separators trimmed:
/// `""` for `signal` and `::signal`, `std` for `std::signal`, `bus` for
/// `bus.signal` and `b` for `b->signal`.
fn call_qualifier<'a>(context: &'a str, verb: &str) -> &'a str {
    let head = context.strip_suffix(verb).unwrap_or(context);
    head.trim_end_matches(['.', ':', '>', '-'])
        .trim_start_matches(':')
}

/// Whether a route-less ambiguous verb is written through a receiver
/// [`rules::routeless_receiver_tokens`] admits for `rule`.
fn routeless_receiver_admits(rule: &FrameworkRule, context: &str, verb: &str) -> bool {
    let tokens = rules::routeless_receiver_tokens(&rule.id, &rule.language);
    if tokens.is_empty() {
        return true;
    }
    receiver_holds_token(tokens, context, verb)
}

/// Whether a route-less `use(mw)` is written through a receiver
/// [`rules::routeless_use_receiver_tokens`] admits for `rule` (the caller
/// still asks for the file's evidence).
fn routeless_use_admits(rule: &FrameworkRule, context: &str, verb: &str) -> bool {
    let tokens = rules::routeless_use_receiver_tokens(&rule.id, &rule.language);
    if tokens.is_empty() || !verb.eq_ignore_ascii_case("use") {
        return false;
    }
    let qualifier = call_qualifier(context, verb);
    let name = qualifier.rsplit('.').next().unwrap_or(qualifier);
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return false;
    }
    // The token as a word of the name: `app`, `membersApp`, `app_v1`,
    // `admin_router`, `apiRouter`; never `wrapper` or `mapper`.
    tokens.iter().any(|t| {
        let lower = name.to_ascii_lowercase();
        if lower == *t {
            return true;
        }
        let cap: String = t[..1].to_ascii_uppercase() + &t[1..];
        name.ends_with(&cap)
            || lower.ends_with(&format!("_{t}"))
            || (lower.starts_with(t)
                && name[t.len()..].chars().next().is_some_and(|c| {
                    c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()
                }))
    })
}

/// Whether the plain name a call is written through (never what a call
/// returned) holds one of `tokens`, ignoring case.
fn receiver_holds_token(tokens: &[&str], context: &str, verb: &str) -> bool {
    let qualifier = call_qualifier(context, verb);
    let last = qualifier.rsplit('.').next().unwrap_or(qualifier);
    if last.contains(['(', ')', '<', '>']) {
        return false;
    }
    let last = last.to_ascii_lowercase();
    tokens.iter().any(|t| last.contains(t))
}

fn receiver_is_a_call_result(context: &str) -> bool {
    let receiver = context.rsplit_once('.').map_or("", |(r, _)| r);
    receiver.contains('(')
}

/// The head of a JS/TS registrar call's receiver: `process` of
/// `process.on`, `$` of `$(document).on`, `window` of
/// `window.addEventListener`; empty for a bare call.
fn js_receiver_head(context: &str) -> &str {
    let end = context
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(context.len(), |(i, _)| i);
    if end == context.len() {
        return "";
    }
    &context[..end]
}

/// The leading identifier of a registrar call written through a receiver
/// (`atexit` of `atexit.register`, `admin` of `admin.site.register`);
/// empty for a receiver-less call and for `self`/`this`-like heads, which
/// no import binds.
fn receiver_head(context: &str) -> &str {
    let end = context
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(context.len(), |(i, _)| i);
    if end == context.len() {
        return "";
    }
    let head = &context[..end];
    if matches!(head, "self" | "this" | "cls" | "super" | "Self") {
        return "";
    }
    head
}

/// Whether `rule`'s `registrar_args` admit a registration carrying
/// `route` (its first string argument): always when the rule sets none;
/// otherwise only a route one of them names, exactly (ignoring ASCII case)
/// or as a `prefix*` / `*suffix` / `prefix*suffix` pattern
/// ([`name_pattern_matches`]). A call with no string argument never
/// matches a rule that sets them.
fn registrar_args_admit(rule: &FrameworkRule, route: &str) -> bool {
    rule.registrar_args.is_empty()
        || (!route.is_empty()
            && rule
                .registrar_args
                .iter()
                .any(|p| name_pattern_matches(p.trim(), route)))
}

/// The generic registrar guards of a user-authored rule
/// ([`FrameworkRule::user_authored`]) — the ones built-in rules opt into
/// by id because their verbs collide with other libraries'. A user rule
/// cannot say whether its verb (`on`, `subscribe`) collides, so it gets
/// every guard that holds whatever the library:
///
/// * a `network`/`queue` rule of JavaScript or TypeScript takes no event
///   only Node's core servers, streams and child processes emit
///   ([`rules::NODE_CORE_EMITTER_EVENTS`]: `child.stdout.on("data")`,
///   `res.on("end")`), unless its `registrar_args` name the event;
/// * nor a registration through a receiver typed from Node's core server
///   modules ([`rules::NODE_CORE_SERVER_MODULES`]: `server: http.Server`),
///   unless a `detect` prefix relates to that module;
/// * in a test file, a registration counts only where the file carries
///   the rule's own evidence: a test that builds a real consumer imports
///   the library, while a test's `socket.on("connect_error")` or
///   `page.on("pageerror")` belongs to the client it drives.
///
/// Guards every rule already gets are not repeated here: a receiver bound
/// to an outside import no `detect` prefix relates to
/// ([`ImportHeads::foreign`]), `process`/DOM/jQuery receivers
/// ([`rules::HOST_EVENT_RECEIVERS`]) and URL and POSIX-signal routes
/// ([`rules::route_is_not_served`]). Framework-specific guards
/// (`rules::router_receiver_tokens`, `rules::yields_in_files_importing`, …)
/// stay with the rules they were written for.
fn user_rule_refuses(
    graph: &Graph,
    rule: &FrameworkRule,
    f: &FileFacts,
    r: &cgg_core::RefRecord,
    verb: &str,
    receiverless: bool,
    evidence: &Detection,
) -> bool {
    if !rule.user_authored || rule.kind == TrustKind::Test {
        return false;
    }
    let js = matches!(rule.language.as_str(), "javascript" | "typescript");
    let served = matches!(rule.kind, TrustKind::Network | TrustKind::Queue);
    if js && served && !receiverless {
        if rule.registrar_args.is_empty()
            && rules::NODE_CORE_EMITTER_EVENTS.contains(&r.route.as_str())
        {
            return true;
        }
        let core: Vec<&str> = rules::NODE_CORE_SERVER_MODULES
            .iter()
            .copied()
            .filter(|m| !module_relates_to_detect(m, rule))
            .collect();
        if foreign_receiver(f, r, verb, &core) {
            return true;
        }
    }
    !rule.detect.is_empty()
        && graph
            .files
            .get(&f.file)
            .is_some_and(|fr| fr.test_role.is_some())
        && !evidence.file_carries(&rule.id, &rule.language, f.file)
}

/// Whether an imported module is, or is under, one of `rule`'s `detect`
/// prefixes — or holds one (`from concurrent import futures` binds a
/// name out of `concurrent`, the parent of a `concurrent.futures`
/// prefix). A `*` prefix is a name pattern matched against each segment.
fn module_relates_to_detect(module: &str, rule: &FrameworkRule) -> bool {
    let module = module.trim().trim_matches(|c| c == '"' || c == '\'');
    rule.detect.iter().any(|p| {
        if p.contains('*') {
            import_segments(module).any(|seg| name_pattern_matches(p, seg))
        } else {
            import_covers(&rule.language, module, p)
                || import_covers(&rule.language, p, module)
        }
    })
}

/// A method by its simple name.
type NamedMember<'g> = (&'g str, CallableId);

/// The public methods, by name, of the one type `ty` a registration in `f`
/// can mean: declared under `qualifier` when the type is written with one,
/// and of several copies (a hub per sample application) the one whose
/// directory shares most with `f`'s. Two equally near name neither.
fn public_members_of<'g>(
    graph: &'g Graph,
    by_owner: &HashMap<&str, Vec<CallableId>>,
    f: &FileFacts,
    qualifier: Option<&str>,
    ty: &str,
) -> Vec<NamedMember<'g>> {
    let last = last_segment(ty);
    let qualifier = qualifier.or_else(|| {
        let head = ty.strip_suffix(last)?.trim_end_matches(['.', ':']);
        (!head.is_empty()).then(|| last_segment(head))
    });
    // One copy: the type's full name and the directory declaring it.
    let mut copies: BTreeMap<(&str, Option<&Path>), Vec<NamedMember>> = BTreeMap::new();
    for id in by_owner.get(last).into_iter().flatten() {
        let Some(n) = graph.callables.get(id) else {
            continue;
        };
        let owner = n
            .qualified_name
            .strip_suffix(n.simple_name.as_str())
            .unwrap_or("")
            .trim_end_matches(['.', ':']);
        if qualifier.is_some_and(|q| {
            let head = owner.strip_suffix(last).unwrap_or("");
            last_segment(head.trim_end_matches(['.', ':'])) != q
        }) || n.synthetic
            || n.kind == CallableKind::Constructor
            || !declared_public_instance_member(n)
        {
            continue;
        }
        let dir = graph.files.get(&n.file).and_then(|r| r.path.parent());
        copies
            .entry((owner, dir))
            .or_default()
            .push((n.simple_name.as_str(), *id));
    }
    let near = |dir: Option<&Path>| -> usize {
        dir.map_or(0, |d| {
            d.components()
                .zip(f.path.components())
                .take_while(|(a, b)| a == b)
                .count()
        })
    };
    let best = copies.keys().map(|(_, d)| near(*d)).max();
    let mut nearest = copies
        .into_iter()
        .filter(|((_, d), _)| Some(near(*d)) == best);
    match (nearest.next(), nearest.next()) {
        (Some((_, members)), None) => members,
        _ => Vec::new(),
    }
}

/// **Shapes B, C and E** — the handler sits in argument position.
///
/// All three arrive as `RefRecord`s carrying a `context` (the registrar
/// call) and a `route` (its first string literal). What differs is only
/// how the target is named: by identifier (B), by the synthesized name
/// of an inline closure (C), or by a string that has to be decoded (E).
// One over clippy's argument threshold: the harness choice joined the
// shared read-only indexes this matcher already took.
#[allow(clippy::too_many_arguments)]
fn match_registrars(
    graph: &Graph,
    facts: &[FileFacts],
    regs: &RegistrarIndex<'_>,
    index: &NameIndex,
    rule: &FrameworkRule,
    called_in_file: &HashSet<CallableId>,
    harness: &HarnessChoice,
    evidence: &Detection,
    imports: &InTreeImports,
    factories: &crate::factories::FactoryTargets,
    import_heads: &ImportHeads,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.registrars.is_empty() {
        return;
    }
    let is_harness = rule.kind == TrustKind::Test;
    // Each file's parameters and locals, built when a handler named bare
    // must be told from a value binding of that name.
    let mut file_locals: HashMap<FileId, crate::scope::FileLocals> = HashMap::new();
    let mut members_by_owner: Option<HashMap<&str, Vec<CallableId>>> = None;

    // Walk only the references whose verb some registrar of THIS rule
    // names, instead of every reference in the tree once per rule.
    // Measured on netbox: the old form was 5.3s of a 6.2s framework
    // phase, because seven active rules each re-scanned ~1,300 files
    // worth of references to reject almost all of them.
    for (f, r) in regs.candidates(rule) {
        // A test file's `it(…)` belongs to one harness, not to every
        // harness that shares the verb.
        if is_harness && !harness.allows(rule, f) {
            continue;
        }
        // Registered through an in-tree wrapper: whose registrar it is, is
        // judged at the wrapper's own call (`gf`, `gr`), in its file.
        let origin = regs.origins.of(f, r);
        let (gf, gr) = origin.unwrap_or((f, r));
        // The evidence of a wrapper's file is a JS/TS twin's too.
        let carries = evidence.file_carries(&rule.id, &rule.language, gf.file)
            || (origin.is_some()
                && evidence.file_carries(&rule.id, &gf.language, gf.file));
        // A rule that registers only in fixed files (Rails'
        // `config/routes.rb`) takes nothing anywhere else.
        let reg_paths = rules::registrar_paths_for(&rule.id, &rule.language);
        if !reg_paths.is_empty()
            && !graph.files.get(&gf.file).is_some_and(|fr| {
                let path = normalize_path(&fr.path_below_root());
                reg_paths.iter().any(|g| path_matches(&path, g))
            })
        {
            continue;
        }
        // Go's routers share their verbs: a registration is the one's
        // whose type the receiver has.
        let go_path = regs.go_receivers.path_of(gf, gr);
        let on_own_type =
            go_path.is_some_and(|p| rule.detect.iter().any(|d| import_matches(p, d)));
        // A file another framework owns (Koa's `router.post`) is not this
        // rule's unless it imports this rule's framework too.
        let yields = rules::yields_in_files_importing(&rule.id, &rule.language);
        if !yields.is_empty()
            && !on_own_type
            && gf.imports.iter().any(|i| {
                yields
                    .iter()
                    .any(|p| cgg_lang::channels::import_has_prefix(&i.path, p))
            })
            && !(if rules::yields_unless_through_own_import(&rule.id, &rule.language) {
                import_heads.through_own_import(rule, gf, gr)
            } else {
                carries
            })
        {
            continue;
        }
        // Of the JS/TS routers sharing their verbs, the one whose module
        // built the receiver.
        let router = regs.routers.of(gf, gr);
        if router.is_some_and(|r| {
            r != rule.id
                && rules::JS_ROUTER_MODULES
                    .iter()
                    .any(|(_, id)| *id == rule.id)
        }) {
            continue;
        }
        if go_path.is_some_and(|path| {
            rules::go_receiver_is_anothers(&rule.id, last_segment(&gr.context), path)
        }) {
            continue;
        }
        let not_from = rules::bare_registrar_is_not_from(&rule.id, &rule.language);
        if !not_from.is_empty() && binds_from(gf, &gr.context, not_from) {
            continue;
        }
        let own_router = router.is_some_and(|r| r == rule.id);
        let needs_router = rules::verbs_need_own_router(&rule.id, &rule.language);
        if needs_router && !own_router && !names_receiver(rule, &r.context) {
            continue;
        }
        // A package-function registrar (`lambda.Start`) is the rule's only
        // through the rule's own import.
        if rules::registrars_through_own_import_only(&rule.id, &rule.language)
            && !import_heads.through_own_import(rule, gf, gr)
        {
            continue;
        }
        {
            let is_value = r.receiver_hint == VALUE_REF_HINT || r.value_ref;
            let is_string = r.receiver_hint == STRING_REF_HINT;
            if rules::handlers_are_blocks(&rule.id, &rule.language)
                && !is_minted_ref(f, r)
            {
                continue;
            }
            let verb = r
                .context
                .rsplit(['.', ':', '-', '>'])
                .next()
                .unwrap_or(&r.context);
            // A hyphenated verb the rule names whole (re-frame's
            // `reg-event-db`) is that verb, not its last word.
            let tail = r
                .context
                .rsplit(['.', ':', '>'])
                .next()
                .unwrap_or(&r.context);
            let verb = if tail.contains('-') && contains_ci(&rule.registrars, tail) {
                tail
            } else {
                verb
            };
            // A verb whose strings name no route (`make_server("localhost",
            // 8000, app)`) registers its handler route-less.
            let routeless;
            let r = if !r.route.is_empty()
                && rules::registrar_strings_are_not_routes(&rule.id, &rule.language)
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(verb))
            {
                routeless = cgg_core::RefRecord {
                    route: String::new(),
                    ..r.clone()
                };
                &routeless
            } else {
                r
            };
            // A `/path` is not such a string but the route of the
            // registration chained on the call (`r.With(mw).Get("/x", h)`).
            if !r.route.is_empty()
                && !r.route.starts_with('/')
                && eq_any_ci(
                    rules::registrars_refuse_routes(&rule.id, &rule.language),
                    verb,
                )
            {
                continue;
            }
            // An ambiguous verb needs corroboration — see AMBIGUOUS_VERBS.
            let receiverless = r.context.eq_ignore_ascii_case(verb);
            // A rule's `registrar_args` admits only registrations whose
            // route string it names (`on("message")`, never `on("error")`
            // or `on(EVENT)`).
            if !registrar_args_admit(rule, &r.route) {
                continue;
            }
            // Another rule's registrar sharing a harness's verb
            // (`router.beforeEach`) is no test's.
            if is_harness
                && !receiverless
                && twin_language(&rule.language).is_some()
                && !cgg_lang::written_as_harness_call(&rule.language, &r.context)
            {
                continue;
            }
            // An emitter's event the rule's framework does not have.
            let events = rules::own_events(&rule.id, &rule.language);
            if !events.is_empty()
                && matches!(verb, "on" | "once")
                && !events.contains(&r.route.as_str())
            {
                continue;
            }
            // The generic guards a user rule gets (built-in rules opt into
            // each by id): see `user_rule_refuses`.
            if user_rule_refuses(graph, rule, gf, gr, verb, receiverless, evidence) {
                continue;
            }
            // A macro read only where the library is included.
            if rules::evidence_from_includes(&rule.id, &rule.language) && !carries {
                continue;
            }
            // Verbs that are a library's only bare or through its
            // namespace (`signal`, `std::atexit`): `bus.signal(3, f)` is a
            // method of the program's.
            if let Some(quals) = rules::registrar_qualifiers(&rule.id, &rule.language)
                && !quals.contains(&call_qualifier(&r.context, verb))
            {
                continue;
            }
            // A bare registrar is a name the file imports: `tool({…})` is
            // the framework's only in a file carrying its evidence. (A
            // harness's block verbs are globals; `HarnessChoice` has
            // already decided whose they are.)
            if receiverless
                && !is_harness
                && file_scoped(rule)
                && !carries
                && !evidence.carries_for(rule, gf.file, verb, imports)
            {
                continue;
            }
            // A verb every emitter has (`on`) is not the rule's when the
            // call's receiver is typed from Node's core servers
            // (`server: http.Server`), or registers an event only they
            // emit (`"upgrade"`).
            if !receiverless
                && (rules::foreign_routes(&rule.id, &rule.language)
                    .contains(&r.route.as_str())
                    || foreign_receiver(
                        gf,
                        gr,
                        verb,
                        rules::foreign_receiver_modules(&rule.id, &rule.language),
                    ))
            {
                continue;
            }
            // A registration written through another library's module or
            // class (`atexit.register(f)` in a file that imports Django,
            // `http.HandleFunc` in a file that imports chi) is that
            // library's, not this rule's — unless the rule names the
            // receiver itself (`atexit.register`).
            if !receiverless && import_heads.foreign(rule, gf, gr) {
                continue;
            }
            // A server or queue takes no route a client names with a
            // scheme (`$ua->get("https://…")`), and no POSIX signal
            // (`x.on("SIGTERM", h)`): those are requests and the
            // process's own lifecycle.
            if matches!(rule.kind, TrustKind::Network | TrustKind::Queue)
                && rules::route_is_not_served(&r.route)
            {
                continue;
            }
            // Nor a registration through Node's `process` or the DOM
            // (`process.on("exit", h)`, `$(document).on("click", h)`).
            if matches!(rule.kind, TrustKind::Network | TrustKind::Queue)
                && matches!(rule.language.as_str(), "javascript" | "typescript")
                && !receiverless
                && !names_receiver(rule, &r.context)
                && rules::HOST_EVENT_RECEIVERS.contains(&js_receiver_head(&r.context))
            {
                continue;
            }
            // A verb that registers an HTTP route only with a path (Hono's
            // `on`), and one corroborated only by the file's own imports
            // (Bull's `process`).
            if eq_any_ci(rules::verbs_need_path_route(&rule.id, &rule.language), verb)
                && !r.route.starts_with('/')
            {
                continue;
            }
            if eq_any_ci(
                rules::verbs_need_file_evidence(&rule.id, &rule.language),
                verb,
            ) && !carries
            {
                continue;
            }
            // A route group's own closure (`m.Group("/x", func() { … },
            // mw)`) runs once at setup to register the routes inside it;
            // only the group's other arguments serve requests.
            if is_value
                && !r.name.starts_with("async_at_")
                && is_minted_ref(f, r)
                && rules::builder_verbs(&rule.id, &rule.language)
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(verb))
            {
                continue;
            }
            // `app.Map("/x", Branch)` over an `IApplicationBuilder` builds a
            // branch of the pipeline: `Branch` serves nothing.
            if is_value
                && rule.language == "csharp"
                && verb == "Map"
                && index
                    .by_simple(&r.name, f.file)
                    .and_then(|id| graph.callables.get(&id))
                    .is_some_and(|n| n.signature_hint.contains("IApplicationBuilder"))
            {
                continue;
            }
            // So is any closure taking a router (`m.Group("/books",
            // func(r martini.Router) { … })`, `r.Route("/v1", func(r
            // chi.Router) { … })`): it adds routes, it serves none.
            if is_value
                && is_minted_ref(f, r)
                && index
                    .by_simple(&r.name, f.file)
                    .and_then(|id| graph.callables.get(&id))
                    .is_some_and(|n| takes_a_router(&n.signature_hint))
            {
                continue;
            }
            // A call written as the handler (`makeHandler(db)`): the
            // wrapper descent also records its callee as a handler value
            // when it wraps none. That reading names the factory by name
            // alone, whatever it returns. Once the call itself has bound
            // to one in-tree function (`crate::factories`), the factory
            // record below answers instead, entering the function only
            // when it returns one (`bindIgnErr(Form{})` returns the
            // library's handler and runs once at setup; `bp("/x")` builds
            // the path). An undecided call (a construction, a name the
            // resolver could not pin down) keeps the by-name reading.
            let is_factory = f
                .handler_factories
                .iter()
                .any(|h| std::ptr::eq(&h.record, r));
            if is_value
                && !is_factory
                && !r.value_ref
                && f.handler_factories.iter().any(|h| {
                    h.record.site_byte == r.site_byte
                        && h.record.name == r.name
                        && factories.contains_key(&(f.file, r.site_byte, r.name.clone()))
                })
            {
                continue;
            }
            // A DSL whose verbs are only ever called on an implicit
            // receiver (Ktor's `get("/x") { … }` inside `routing`): a call
            // through a receiver (`client.get`, `bus.on`) is something else.
            if !receiverless && rules::registrars_bare_only(&rule.id, &rule.language) {
                continue;
            }
            // Some rules share their receiver-qualified verbs with a
            // sibling library: those count only in a file importing the
            // rule's own (`rules::registrars_need_file_evidence`).
            if !receiverless
                && rules::registrars_need_file_evidence(&rule.id, &rule.language)
                && !carries
            {
                continue;
            }
            // A rule whose routes are only ever registered through its
            // router (`Route::get`, `$router->get`): the same verb through
            // anything else (`Storage::disk(…)->get("x")`, `Cache::get`,
            // `$this->get`) is not a route (`rules::registrar_receiver_heads`).
            let heads = rules::registrar_receiver_heads(&rule.id, &rule.language);
            if !receiverless && !heads.is_empty() && !names_receiver(rule, &r.context) {
                let head: String = r
                    .context
                    .trim_start_matches(['$', '\\'])
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect::<String>()
                    .to_ascii_lowercase();
                if !heads.iter().any(|t| head.contains(t)) {
                    continue;
                }
            }
            // A router that takes handlers positionally (Express, Koa) never
            // takes one under an option key: `client.post("/x", { url:
            // url.trim() })` is an HTTP client's request body.
            if !r.slot.is_empty()
                && r.slot != cgg_core::QUALIFIER_SLOT
                && rules::handlers_are_positional(&rule.id, &rule.language)
            {
                continue;
            }
            // `before_action :login, only: [:show]`: `show` is an action the
            // callback guards, not a callback.
            if !r.slot.is_empty()
                && rules::scope_slots(&rule.id, &rule.language).contains(&r.slot.as_str())
            {
                continue;
            }
            // Outside the framework's own files, a verb every HTTP client
            // shares counts only through a router-like receiver.
            let tokens = rules::router_receiver_tokens(&rule.id, &rule.language);
            if !receiverless && !tokens.is_empty() && !carries {
                let recv = r
                    .context
                    .rsplit_once('.')
                    .map(|(h, _)| h)
                    .unwrap_or("")
                    .rsplit(['.', ':'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !recv.is_empty() && !tokens.iter().any(|t| recv.contains(t)) {
                    continue;
                }
            }
            // A wrapper in a file with no sign of the framework forwards an
            // HTTP verb to a router only when it says so: `http.post(url,
            // data)` in a data module is a client's request, whatever the
            // module calling it imports.
            if origin.is_some()
                && !receiverless
                && !is_harness
                && !carries
                && !rule.detect.is_empty()
                && rules::HTTP_ROUTE_VERBS.contains(&verb.to_ascii_lowercase().as_str())
                && !router_named(&r.context, verb)
            {
                continue;
            }
            // In a test file a receiver-qualified route verb is usually a
            // test client's request (`server.get("/api/x", user)` through
            // supertest or a test-server helper), not a route: there it
            // counts only where the file carries the rule's own evidence
            // (a test building `express()` imports Express).
            // Bare DSL verbs too: a Rails request spec's `get "/x"` and a
            // Rack::Test `get "/"` are requests.
            if rules::test_files_need_evidence(&rule.id, &rule.language)
                && graph
                    .files
                    .get(&gf.file)
                    .is_some_and(|fr| fr.test_role.is_some())
                && !carries
            {
                continue;
            }
            // A rule naming the receiver (`server.resource`,
            // `ipcMain.handle`) has had it confirmed: that is the
            // corroboration, not the route.
            if AMBIGUOUS_VERBS.iter().any(|v| v.eq_ignore_ascii_case(verb))
                && r.route.is_empty()
                && !receiverless
                && !(needs_router && own_router)
                && !names_receiver(rule, &r.context)
                && !(rules::routeless_in_framework_files(&rule.id, &rule.language)
                    && carries
                    && routeless_receiver_admits(rule, &r.context, verb))
                && !(routeless_use_admits(rule, &r.context, verb)
                    && evidence.carries_through_imports(rule, gf.file, imports))
            {
                continue;
            }
            // …and for some rules only in a file importing the framework
            // (`rules::named_receivers_need_file_evidence`).
            if AMBIGUOUS_VERBS.iter().any(|v| v.eq_ignore_ascii_case(verb))
                && r.route.is_empty()
                && !receiverless
                && rules::named_receivers_need_file_evidence(&rule.id, &rule.language)
                && !evidence.carries_through_imports(rule, gf.file, imports)
            {
                continue;
            }

            // **Shape B′** — the handler is what an in-tree factory
            // returns (`crate::factories`).
            if is_factory {
                let key = (f.file, r.site_byte, r.name.clone());
                let Some(targets) = factories.get(&key) else {
                    continue;
                };
                for &target in targets {
                    let Some(node) = graph.callables.get(&target) else {
                        continue;
                    };
                    let route = if rule.kind == TrustKind::Tool {
                        tool_route(&r.name_arg, &r.route, node.simple_name.as_str())
                    } else if r.route.is_empty() {
                        String::new()
                    } else {
                        format!("{}(\"{}\")", verb.to_ascii_lowercase(), r.route)
                    };
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::HandlerFactory,
                        route,
                        target,
                        target_name: node.qualified_name.clone(),
                        evidence: format!(
                            "`{}(…)` handed to `{}(\"{}\")` returns the handler",
                            r.name, r.context, r.route
                        ),
                        file: f.file,
                        site_line: r.site_line,
                        node: rule.node,
                    });
                }
                continue;
            }

            // **Shape F** — the string names a whole module rather than
            // a callable. `new Worker('./jobs/resize.js')` is the only
            // reference to that file anywhere, so without this the
            // entire module reads as dead.
            let module_exports =
                rules::registrar_module_exports(&rule.id, &rule.language);
            let module_path = if module_exports.is_some() && !r.name.starts_with('.') {
                Cow::Owned(format!("./{}", r.name))
            } else {
                Cow::Borrowed(r.name.as_str())
            };
            if is_string
                && let Some(target_file) =
                    resolve_module_path(graph, f.file, &module_path)
            {
                // The exports the framework names, `default` by its local
                // name.
                let called: Option<Vec<&str>> = module_exports.map(|names| {
                    let default = facts
                        .iter()
                        .find(|t| t.file == target_file)
                        .and_then(default_export_name);
                    names
                        .iter()
                        .filter(|n| **n != "default")
                        .copied()
                        .chain(default)
                        .collect()
                });
                let mut any = false;
                for (id, node) in &graph.callables {
                    if node.file != target_file || node.synthetic {
                        continue;
                    }
                    let entered = match &called {
                        Some(names) => {
                            node.simple_name == node.qualified_name
                                && names.contains(&node.simple_name.as_str())
                        }
                        None => {
                            is_module_surface(node, facts, target_file, called_in_file)
                        }
                    };
                    if !entered {
                        continue;
                    }
                    any = true;
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::ModulePath,
                        route: if called.is_some() && !r.route.is_empty() {
                            format!("{}(\"{}\")", verb, r.route)
                        } else {
                            format!("{}(\"{}\")", verb, r.name)
                        },
                        target: *id,
                        target_name: node.qualified_name.clone(),
                        evidence: format!(
                            "module loaded by `{}(\"{}\")`",
                            r.context, r.name
                        ),
                        file: f.file,
                        site_line: r.site_line,
                        node: rule.node,
                    });
                }
                if any {
                    continue;
                }
            }

            // A verb that registers a class under a URL prefix (Django REST
            // framework's `router.register("users", UserViewSet)`) counts
            // only with that prefix, and only for a class (below): a
            // `register(f)` naming no prefix is some other registry's —
            // `admin.site.register(Model, ModelAdmin)`,
            // `checks.register(f)`, `atexit.register(f)`.
            let takes_type = rules::registrar_verbs_take_types(&rule.id, &rule.language)
                .iter()
                .any(|v| v.eq_ignore_ascii_case(verb));
            if takes_type && (r.route.is_empty() || !is_value) {
                continue;
            }

            // A reference that names a *type* rather than a callable:
            // `path("/x", SiteView.as_view())`, `router.register("s",
            // SiteViewSet)`. cgg has no node for a type, so the entry is
            // every method of that type the rule calls an entry point.
            // Gated on `rule.methods` — without it this would claim every
            // method of every class handed to a registrar.
            // Rails names no type in a route: `resources :photos` is
            // `PhotosController`, and any other symbol (`on: :collection`,
            // `as: :day`) names no class at all.
            let rails_symbols = rules::string_targets_qualified(&rule.id, &rule.language)
                && rule.language == "ruby";
            let held = regs.held_by_local(f, r).filter(|_| is_value);
            let type_owner = if let Some(ty) = held {
                Some(ty.to_string())
            } else if !rails_symbols {
                Some(r.name.clone())
            } else if r.slot.is_empty()
                && eq_any_ci(rules::container_verbs(&rule.id, &rule.language), verb)
            {
                Some(format!(
                    "{}Controller",
                    camelize(r.name.rsplit('/').next().unwrap_or(&r.name))
                ))
            } else {
                None
            };
            // …or whose every public member is called, or whose entry
            // methods only an object handed over has
            // (`rules::constructed_methods`).
            let members = is_value
                && eq_any_ci(
                    rules::registrars_enter_public_members(&rule.id, &rule.language),
                    verb,
                );
            let constructed = rules::constructed_methods(&rule.id, &rule.language, verb);
            // A resource registrar names its controller by value or by
            // string (`'PostsController'`, the path before it dropped).
            let actions = rules::registrar_action_methods(&rule.id, &rule.language, verb);
            let type_owner = if is_string && !actions.is_empty() {
                r.name
                    .rsplit('/')
                    .next()
                    .filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))
                    .map(str::to_string)
            } else {
                type_owner
            };
            if let Some(type_owner) = type_owner.filter(|_| {
                (is_value
                    && (members || !rule.methods.is_empty() || !constructed.is_empty()))
                    || !actions.is_empty()
            }) {
                let mut any = false;
                let public = if members
                    && (r.slot == cgg_core::QUALIFIER_SLOT || held.is_some())
                {
                    public_members_of(
                        graph,
                        members_by_owner
                            .get_or_insert_with(|| index.members_by_owner(graph)),
                        f,
                        r.receiver_module.as_deref(),
                        &type_owner,
                    )
                } else {
                    Vec::new()
                };
                // Of several projects' `Startup`, the one beside the call.
                let constructs =
                    rules::registrars_construct_types(&rule.id, &rule.language);
                let beside = |m: &str| -> Option<CallableId> {
                    if !constructs {
                        return None;
                    }
                    let dir = |f: FileId| graph.files.get(&f)?.path.parent();
                    let here = dir(f.file)?;
                    let mut ids = index
                        .by_owner_method
                        .get(&(type_owner.clone(), m.to_string()))?
                        .iter()
                        .filter(|id| {
                            graph
                                .callables
                                .get(*id)
                                .is_some_and(|n| dir(n.file) == Some(here))
                        });
                    let one = ids.next()?;
                    ids.next().is_none().then_some(*one)
                };
                let named = rule.methods.iter().map(String::as_str);
                let named = named
                    .chain(constructed.iter().copied())
                    .chain(actions.iter().copied().filter(|a| serves_action(f, r, a)))
                    .map(|m| (m, None));
                for (m, member) in
                    public.iter().map(|(m, id)| (*m, Some(*id))).chain(named)
                {
                    let Some(target) = member
                        .or_else(|| index.by_owner_method(Some(&type_owner), m, f.file))
                        .or_else(|| beside(m))
                        .or_else(|| {
                            // The package the object's type is written with.
                            let q = r.receiver_module.as_deref()?;
                            index.by_owner_path_method(
                                graph,
                                &format!("{q}.{type_owner}"),
                                m,
                            )
                        })
                        .or_else(|| {
                            // A held value's type as written may carry its
                            // package (`ipn.Listener`): the owner declared
                            // under that path, else the bare type when one.
                            held?;
                            index.by_owner_path_method(graph, &type_owner, m).or_else(
                                || {
                                    let bare = type_owner.rsplit(['.', ':']).next()?;
                                    (bare != type_owner && !bare.is_empty())
                                        .then(|| {
                                            index.by_owner_method(Some(bare), m, f.file)
                                        })
                                        .flatten()
                                },
                            )
                        })
                    else {
                        continue;
                    };
                    let Some(node) = graph.callables.get(&target) else {
                        continue;
                    };
                    any = true;
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::BaseType,
                        route: if rule.kind == TrustKind::Tool {
                            tool_route(&r.name_arg, &r.route, last_segment(&r.name))
                        } else if r.route.is_empty() {
                            String::new()
                        } else {
                            format!("{}(\"{}\")", verb.to_ascii_lowercase(), r.route)
                        },
                        target,
                        target_name: node.qualified_name.clone(),
                        evidence: format!(
                            "`{}` handed to `{}`; `{}` is an entry method of it",
                            r.name, r.context, m
                        ),
                        file: f.file,
                        site_line: r.site_line,
                        node: rule.node,
                    });
                }
                // The host builds the class it is handed.
                if any
                    && constructs
                    && let Some(node) = index
                        .by_owner_method(Some(&type_owner), &type_owner, f.file)
                        .or_else(|| beside(&type_owner))
                        .and_then(|t| graph.callables.get(&t))
                {
                    out.push(FrameworkEntry {
                        framework: rule.id.clone(),
                        kind: rule.kind,
                        shape: EntryShape::BaseType,
                        route: String::new(),
                        target: node.id,
                        target_name: node.qualified_name.clone(),
                        evidence: format!(
                            "`{}` handed to `{}`, which constructs it",
                            r.name, r.context
                        ),
                        file: f.file,
                        site_line: r.site_line,
                        node: false,
                    });
                }
                if any || takes_type {
                    continue;
                }
            }
            // A typed local's value names its type's handler method or
            // nothing.
            if held.is_some() {
                continue;
            }

            // A wrapped handler's qualifier is read as an owner above,
            // never as a callable of its name.
            if r.slot == cgg_core::QUALIFIER_SLOT {
                continue;
            }
            let (candidates, shape) = if is_value {
                // `self.bind(on_x=self.handler)`: prefer the handler on
                // the same class as the bind() call, but only when the
                // rule opts in — the lookup leaks into every language
                // otherwise (in Clojure the "enclosing owner" is the
                // namespace, so `(get m id)` inside a defn would bind
                // to the namespace's `id`).
                // A handler written through a module (`user.SignIn`) is
                // that module's, before any same-named local or by-name
                // reading (issue #16).
                // A method value through a typed local (`wrapper.CreateAddon`,
                // `wrapper := ServerInterfaceWrapper{…}`) is that type's
                // method, not every same-named method by name.
                // Copies of the type in several packages (`api` and
                // `api/v3` both generate `ServerInterfaceWrapper`) narrow
                // to the one beside the caller, or the package path the
                // type writes; a typed local that names none of them
                // binds nothing by name.
                let held_type = r
                    .receiver_module
                    .as_deref()
                    .and_then(|q| local_type_at(f, q, r.site_byte));
                let qualified = held_type
                    .as_deref()
                    .and_then(|ty| {
                        index
                            .by_owner_method(Some(ty), &r.name, f.file)
                            .or_else(|| index.by_owner_path_method(graph, ty, &r.name))
                            .or_else(|| index.by_owner_beside(graph, f, ty, &r.name))
                    })
                    .or_else(|| {
                        r.receiver_module
                            .as_deref()
                            .and_then(|q| index.by_qualifier(graph, f, q, &r.name))
                    });
                // Rails `action: :help` beside `controller: :pages` is
                // `PagesController#help`, and nothing else.
                let rails_action = (rails_symbols && r.slot == "action")
                    .then(|| rails_call_controller(f, r))
                    .flatten();
                let id = if let Some(ctrl) = &rails_action {
                    index.by_owner_method(Some(ctrl), &r.name, f.file)
                } else if qualified.is_some() {
                    qualified
                } else if rule.handler_on_enclosing_owner {
                    handler_on_enclosing_owner(graph, index, f.file, r.site_byte, &r.name)
                } else {
                    None
                }
                .or_else(|| {
                    // A typed local whose type declares the method but
                    // whose copy could not be told apart binds nothing by
                    // name; a type the index does not know with it (what a
                    // constructor returned, read as written) keeps the
                    // by-name reading.
                    let held_declares = held_type.as_deref().is_some_and(|ty| {
                        let last = ty.rsplit(['.', ':']).next().unwrap_or(ty);
                        index
                            .owners_by_method
                            .get(r.name.as_str())
                            .is_some_and(|os| os.iter().any(|o| o == last))
                    });
                    if rails_action.is_some() || held_declares {
                        return None;
                    }
                    // A parameter or local in scope is the value handed
                    // over (`handleSettings(store)` passing a variable
                    // `store`), never a function that shares its name.
                    let locals = file_locals
                        .entry(f.file)
                        .or_insert_with(|| crate::scope::FileLocals::build(f));
                    let shadowed = if r.receiver_hint == cgg_core::VALUE_REF_HINT {
                        let mut bare = r.clone();
                        bare.receiver_hint.clear();
                        crate::value_refs::value_shadowed(f, locals, &bare)
                    } else {
                        crate::value_refs::value_shadowed(f, locals, r)
                    };
                    // Except a local set from a call of the function a
                    // same-named nested definition sits in: that local is
                    // the definition (WS33).
                    if shadowed && !initializer_returns_nested(f, locals, r) {
                        None
                    } else {
                        index.by_simple_at(graph, &r.name, f.file, r.site_byte)
                    }
                });
                // A constructor written as the handler (`mux.Handle("x",
                // NewProcessor())`) hands over the value it returns: the
                // entry is that type's handler method (`ProcessTask`,
                // `ServeHTTP`), not the constructor run once at setup.
                let id = id.map(|t| {
                    let written_as_call = f.handler_factories.iter().any(|h| {
                        h.record.site_byte == r.site_byte && h.record.name == r.name
                    });
                    if !written_as_call || rule.methods.is_empty() {
                        return t;
                    }
                    graph
                        .callables
                        .get(&t)
                        .and_then(|n| declared_result_type(&n.signature_hint))
                        .and_then(|ty| {
                            rule.methods
                                .iter()
                                .find_map(|m| index.by_owner_method(Some(ty), m, f.file))
                        })
                        .unwrap_or(t)
                });
                // A handler written in place is shape C, not B: the
                // graph already reaches its body, and the node exists
                // only to name the route.
                let shape = if is_minted_ref(f, r) {
                    EntryShape::Closure
                } else {
                    EntryShape::Registrar
                };
                // Where handlers are only ever named by a qualified string
                // (`to: "c#a"`), a symbol or name argument (`resources
                // :reports`, `as: :x`) is a resource or route name, never a
                // handler; and a container verb's block (`namespace :api
                // do`) only groups routes.
                // A symbol naming a controller action (`member do post
                // :approve end`) still binds that action.
                let names_action =
                    id.and_then(|t| graph.callables.get(&t)).is_some_and(|n| {
                        n.qualified_name
                            .rsplit_once("::")
                            .is_some_and(|(owner, _)| owner.ends_with("Controller"))
                    });
                if rules::string_targets_qualified(&rule.id, &rule.language)
                    && rule.language == "ruby"
                    && ((shape == EntryShape::Registrar && !names_action)
                        || eq_any_ci(
                            rules::container_verbs(&rule.id, &rule.language),
                            verb,
                        ))
                {
                    continue;
                }
                (id, shape)
            } else {
                // Shape E is opt-in per rule: decoding a string into a
                // handler *name* is only correct where the framework
                // really routes that way. (Shape F above is a module
                // path, which is a different question and ungated.)
                if !rule.string_targets {
                    continue;
                }
                // A lone string is the call's route (`$this->get('name')`),
                // not its handler, where handlers are always qualified.
                let qualified = rules::string_targets_qualified(&rule.id, &rule.language);
                // Rails: `root "home#index"` names its target in its only
                // string, and `get 'recovery'` in a `resource` block an
                // action of that resource's controller.
                if qualified
                    && rule.language == "ruby"
                    && !r.name.contains(['#', '/', '.', ':'])
                {
                    if r.name.is_empty()
                        || !r
                            .name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_')
                        || !matches!(r.slot.as_str(), "" | "to" | "action")
                        || eq_any_ci(
                            rules::container_verbs(&rule.id, &rule.language),
                            verb,
                        )
                    {
                        continue;
                    }
                    let found = match (r.slot == "action")
                        .then(|| rails_call_controller(f, r))
                        .flatten()
                    {
                        Some(ctrl) => index.by_owner_method(Some(&ctrl), &r.name, f.file),
                        None => index.controller_action(&r.name),
                    };
                    match found {
                        Some(id) => (Some(id), EntryShape::StringTarget),
                        None => continue,
                    }
                } else {
                    if qualified
                        && r.name == r.route
                        && !(rule.language == "ruby" && r.name.contains('#'))
                    {
                        continue;
                    }
                    let decoded = decode_string_target(&r.name, &rule.language).filter(
                        |(owner, _)| {
                            if qualified {
                                return owner.as_deref().is_some_and(|o| {
                                    !r.name.contains('.')
                                        || (rules::string_targets_class_dot(
                                            &rule.id,
                                            &rule.language,
                                        ) && o.starts_with(|c: char| {
                                            c.is_ascii_uppercase()
                                        }))
                                });
                            }
                            // `module.function` only for rules naming handlers so.
                            owner.is_none()
                                || r.name.contains(['#', '@', ':'])
                                || rules::string_targets_dotted(&rule.id, &rule.language)
                        },
                    );
                    match decoded {
                        Some((owner, method)) => (
                            index.by_owner_method(owner.as_deref(), &method, f.file),
                            EntryShape::StringTarget,
                        ),
                        None => continue,
                    }
                }
            };
            // A registrar reference that names nothing cgg can see is
            // dropped rather than guessed at. §8: string routing may
            // lower confidence, it must never manufacture an edge.
            let Some(target) = candidates else { continue };
            let Some(node) = graph.callables.get(&target) else {
                continue;
            };

            let route = if rule.kind == TrustKind::Tool {
                let own = if shape == EntryShape::Closure {
                    ""
                } else {
                    node.simple_name.as_str()
                };
                tool_route(&r.name_arg, &r.route, own)
            } else if r.route.is_empty() {
                String::new()
            } else {
                format!("{}(\"{}\")", verb.to_ascii_lowercase(), r.route)
            };
            out.push(FrameworkEntry {
                framework: rule.id.clone(),
                kind: rule.kind,
                shape,
                route,
                target,
                target_name: node.qualified_name.clone(),
                evidence: if r.route.is_empty() {
                    format!("registered by `{}`", r.context)
                } else {
                    format!("registered by `{}(\"{}\")`", r.context, r.route)
                },
                file: f.file,
                site_line: r.site_line,
                node: rule.node,
            });
        }
    }
}

/// Which test harness owns each test file's block verbs.
///
/// `describe`/`it`/`test` are shared by every JavaScript harness, so a
/// rule-per-harness reading of them would enter each case once per
/// harness the tree detects. A file that imports harnesses belongs to
/// those; one that imports none to the language's globals harness
/// ([`rules::harness_globals_rank`]): the highest-ranked active one, then
/// the one detected in the most files, then the first in rule order.
struct HarnessChoice {
    /// file -> ids of the harness rules its own imports name.
    imported: HashMap<FileId, Vec<String>>,
    /// language -> id of its globals harness.
    globals: HashMap<String, String>,
    /// languages with any active harness rule.
    languages: HashSet<String>,
}

impl HarnessChoice {
    fn build(
        facts: &[FileFacts],
        active: &[&FrameworkRule],
        evidence: &Detection,
    ) -> Self {
        let harnesses: Vec<&FrameworkRule> = active
            .iter()
            .copied()
            .filter(|r| r.kind == TrustKind::Test && !r.registrars.is_empty())
            .collect();
        let mut out = Self {
            imported: HashMap::new(),
            globals: HashMap::new(),
            languages: harnesses.iter().map(|r| r.language.clone()).collect(),
        };
        if harnesses.is_empty() {
            return out;
        }
        for f in facts {
            if !out.languages.contains(&f.language) {
                continue;
            }
            let ids: Vec<String> = harnesses
                .iter()
                .filter(|r| r.language == f.language)
                .filter(|r| {
                    f.imports
                        .iter()
                        .any(|i| {
                            r.detect
                                .iter()
                                .any(|p| import_covers(&r.language, &i.path, p))
                        })
                        // A harness that is a global of its own namespace
                        // (`QUnit.test`, `Deno.test`) owns a file calling it.
                        || rules::detect_calls_for(&r.id, &r.language)
                            .iter()
                            .filter_map(|c| c.split_once('.'))
                            .any(|(recv, name)| {
                                f.references.iter().any(|x| {
                                    x.name == name && x.receiver_hint == recv
                                })
                            })
                })
                .map(|r| r.id.clone())
                .collect();
            if !ids.is_empty() {
                out.imported.insert(f.file, ids);
            }
        }
        let mut best: HashMap<String, (u8, u32, u32, usize)> = HashMap::new();
        for (order, r) in harnesses.iter().enumerate() {
            let rank = rules::harness_globals_rank(&r.id, &r.language);
            if rank == 0 {
                continue;
            }
            let hits = |l: &str| {
                let key = (r.id.clone(), l.to_string());
                evidence.hits.get(&key).copied().unwrap_or(0)
            };
            // The language's own files say most; the JS/TS twin's tell
            // apart what they leave level.
            let own = hits(&r.language);
            let twin = twin_language(&r.language).map_or(0, hits);
            let key = (rank, own, twin, usize::MAX - order);
            if best.get(&r.language).is_none_or(|b| key > *b) {
                best.insert(r.language.clone(), key);
                out.globals.insert(r.language.clone(), r.id.clone());
            }
        }
        out
    }

    /// Whether `rule`'s block verbs in `file` are its own.
    fn allows(&self, rule: &FrameworkRule, file: &FileFacts) -> bool {
        if let Some(ids) = self.imported.get(&file.file) {
            return ids.contains(&rule.id);
        }
        match self.globals.get(&rule.language) {
            Some(id) => *id == rule.id,
            // No globals harness for the language (a user rule, or one
            // reached only by import): nothing to arbitrate.
            None => true,
        }
    }
}

/// Resolve a module path written in a registration call to a file cgg
/// analyzed — `new Worker('./jobs/resize.js')` from `src/queue.js`
/// resolves to `src/jobs/resize.js`.
///
/// Only relative paths, and only to files already in the graph. A bare
/// package name (`'bullmq'`) is a dependency, not a worker module, and
/// resolving one would claim third-party code as an entry point.
fn resolve_module_path(graph: &Graph, from: FileId, raw: &str) -> Option<FileId> {
    let s = raw.trim();
    if !(s.starts_with("./") || s.starts_with("../")) {
        return None;
    }
    let base = graph.files.get(&from)?.path.parent()?.to_path_buf();
    let joined = base.join(s);

    // Normalize `.` / `..` textually: the file may not exist on disk in
    // a sandboxed or partial checkout, and the graph is the authority
    // for what was analyzed anyway.
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for c in joined.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop();
            }
            other => parts.push(other.as_os_str().to_os_string()),
        }
    }
    let mut norm = std::path::PathBuf::new();
    for p in parts {
        norm.push(p);
    }

    let has_ext = norm.extension().is_some();
    // The compiled name of a TypeScript module (`./w.js` of `w.ts`).
    let source = norm
        .extension()
        .and_then(|e| match e.to_str()? {
            "js" => Some("ts"),
            "mjs" => Some("mts"),
            "cjs" => Some("cts"),
            _ => None,
        })
        .map(|e| norm.with_extension(e));
    let mut compiled = None;
    for f in graph.files.values() {
        if f.path == norm {
            return Some(f.id);
        }
        if source.as_ref() == Some(&f.path) {
            compiled = Some(f.id);
        }
        if !has_ext {
            for ext in ["js", "mjs", "cjs", "ts", "tsx", "py", "rb"] {
                if f.path == norm.with_extension(ext) {
                    return Some(f.id);
                }
            }
        }
    }
    compiled
}

/// A visibility keyword that is itself the trust boundary.
///
/// Solidity needs no framework and no import: `public` and `external`
/// mean any address on the chain can call the function. That is the
/// whole attack surface of a contract, and no other matcher can state
/// it — the other four all key on something written *around* a
/// definition, while this is a keyword *on* it.
///
/// Reads `CallableNode::visibility`, the language-native string, rather
/// than the normalized `vis` enum: Solidity populates the former and
/// leaves the latter `Unknown`.
/// Case-insensitive membership over a static list. `contains_ci` takes
/// `&[String]` (rule fields are owned); the out-of-band lookups are
/// `&'static [&'static str]`.
fn eq_any_ci(set: &[&str], value: &str) -> bool {
    set.iter().any(|w| w.eq_ignore_ascii_case(value))
}

fn match_visibility(graph: &Graph, rule: &FrameworkRule, out: &mut Vec<FrameworkEntry>) {
    let wanted =
        cgg_core::frameworks::rules::visibility_entries_for(&rule.id, &rule.language);
    if wanted.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        if !eq_any_ci(wanted, &node.visibility) {
            continue;
        }
        // A test file's contracts (Foundry's `*.t.sol`, its mocks) are
        // never deployed: their functions are the harness's, not attack
        // surface.
        if graph
            .files
            .get(&node.file)
            .is_some_and(|f| f.test_role.is_some())
        {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            // The keyword is a marker on the definition, which is
            // shape A even though no framework is involved.
            shape: EntryShape::Attribute,
            route: node.simple_name.clone(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!("`{}` visibility", node.visibility),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// **Observer callbacks** — `on_<field>` methods matching a class-level
/// `field = Type(...)` declaration.
///
/// Driven by `FrameworkRule::observer_types`: when a rule lists type
/// names (e.g. Kivy's `StringProperty`), and the Python plugin recorded
/// a class-level assignment `text = StringProperty(...)` in
/// `FileFacts::class_fields`, the method `on_text` in that class is a
/// framework-invoked callback.  The Python plugin extracts the data
/// generically; interpretation belongs here.
fn match_observer_callbacks(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.observer_types.is_empty() {
        return;
    }
    let types: HashSet<&str> = rule.observer_types.iter().map(|s| s.as_str()).collect();

    // Build class_qn → {field_name} from the matching class_fields.
    let mut observers: HashMap<&str, HashSet<String>> = HashMap::new();
    for f in facts {
        if f.language != rule.language {
            continue;
        }
        for cf in &f.class_fields {
            if types.contains(cf.type_name.as_str()) {
                observers
                    .entry(cf.class_qn.as_str())
                    .or_default()
                    .insert(format!("on_{}", cf.field_name));
            }
        }
    }
    if observers.is_empty() {
        return;
    }

    for (id, node) in &graph.callables {
        if node.language != rule.language || node.synthetic {
            continue;
        }
        if !node.simple_name.starts_with("on_") {
            continue;
        }
        let owner = crate::names::owner_from_qn(&node.qualified_name).unwrap_or("");
        // Check every class in the observer map: the method's owner may
        // be the full qualified name or just the last segment.
        let matched = observers.iter().any(|(class_qn, methods)| {
            if !methods.contains(&node.simple_name) {
                return false;
            }
            let class_last = class_qn.rsplit('.').next().unwrap_or(class_qn);
            owner == *class_qn || owner == class_last
        });
        if !matched {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::Attribute,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!(
                "`{}` is an observer callback for a declared property",
                node.simple_name,
            ),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// **Shape F, self-identifying** — the file itself is what the framework
/// enters, and it says so.
///
/// The spawn-site form (`new Worker('./jobs/x.js')`) needs a literal
/// path. Ghost writes its workers the other way round: the job module
/// imports `node:worker_threads` and talks to `parentPort`, and the
/// spawner passes a variable. Nothing references the file, so every
/// callable in it reads as dead — the exact failure this shape exists to
/// prevent, just approached from the other end.
///
/// Requires *both* the framework import and a receive-side marker in the
/// same file. The import alone would also match the spawner, which is
/// not entered as a thread.
fn match_self_modules(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    called_in_file: &HashSet<CallableId>,
    out: &mut Vec<FrameworkEntry>,
) {
    let markers =
        cgg_core::frameworks::rules::self_module_markers_for(&rule.id, &rule.language);
    if markers.is_empty() {
        return;
    }

    for f in facts {
        if f.language != rule.language {
            continue;
        }
        let imported = f.imports.iter().any(|i| {
            rule.detect
                .iter()
                .any(|d| i.path == *d || i.path.starts_with(&format!("{d}/")))
        });
        if !imported {
            continue;
        }
        let Some(marker) = f.references.iter().find_map(|r| {
            markers
                .iter()
                .find(|m| r.receiver_hint == **m || r.name == **m)
                .copied()
        }) else {
            continue;
        };

        // The module's own file name is its identity — there is no route
        // string, and every worker module is a distinct entry point.
        let stem = f
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("worker")
            .to_string();

        for (id, node) in &graph.callables {
            if node.file != f.file || node.synthetic {
                continue;
            }
            if !is_module_surface(node, facts, f.file, called_in_file) {
                continue;
            }
            out.push(FrameworkEntry {
                framework: rule.id.clone(),
                kind: rule.kind,
                shape: EntryShape::ModulePath,
                route: format!("module(\"{stem}\")"),
                target: *id,
                target_name: node.qualified_name.clone(),
                evidence: format!(
                    "worker module: imports {} and uses `{marker}`",
                    rule.language
                ),
                file: f.file,
                site_line: 1,
                node: rule.node,
            });
        }
    }
}

/// Whether a callable is part of a module's externally-visible surface.
///
/// A worker module is *entered*, not called, so there is no single
/// target. Pointing at every callable in the file would be exactly the
/// fan-out §8 rejects — `resize` and its private `normalize` helper are
/// not both entry points, and saying so would misdescribe the module.
///
/// Declared exports when the file has them; otherwise the callables
/// nothing inside the file calls, which is the same question asked of
/// the graph instead of the syntax.
fn is_module_surface(
    node: &cgg_core::graph::CallableNode,
    facts: &[FileFacts],
    file: FileId,
    called_in_file: &HashSet<CallableId>,
) -> bool {
    if node.kind != CallableKind::Function {
        return false;
    }
    if let Some(f) = facts.iter().find(|f| f.file == file)
        && !f.exports.is_empty()
    {
        return f.exports.iter().any(|e| e.name == node.simple_name);
    }
    !called_in_file.contains(&node.id)
}

/// Callables that already have a caller inside their own file.
fn callees_within_their_file(graph: &Graph) -> HashSet<CallableId> {
    graph
        .edges
        .iter()
        .filter(|e| {
            let (Some(s), Some(d)) =
                (graph.callables.get(&e.src), graph.callables.get(&e.dst))
            else {
                return false;
            };
            s.file == d.file && s.id != d.id
        })
        .map(|e| e.dst)
        .collect()
}

/// Trailing segments that mean the string is a filename rather than a
/// `module.function` handler path.
const ASSET_EXTENSIONS: &[&str] = &[
    "html", "htm", "css", "js", "mjs", "cjs", "json", "yml", "yaml", "toml", "xml",
    "txt", "md", "csv", "svg", "png", "jpg", "jpeg", "gif", "ico", "pdf", "zip", "gz",
    "lock", "sql", "sh", "log",
];

/// Decode a string that names a callable — shape E.
///
/// This is the only genuinely framework-specific decoding in the module,
/// and it is deliberately narrow. A string that does not match one of
/// these forms yields `None` rather than a guess.
///
/// * Rails    — `"photos#index"` → (`PhotosController`, `index`)
/// * Laravel  — `"App\\Http\\C@method"` → (`C`, `method`)
/// * PHP/misc — `"C::method"` → (`C`, `method`)
/// * AWS      — `"app.lambda_handler"` → (`app`, `lambda_handler`)
/// * bare     — `"handler_name"` → (none, `handler_name`)
fn decode_string_target(s: &str, language: &str) -> Option<(Option<String>, String)> {
    let s = s.trim();
    if s.is_empty() || s.len() > 200 {
        return None;
    }
    if let Some((ctrl, action)) = s.split_once('#')
        && language == "ruby"
        && is_identifierish(action)
    {
        // Rails names controllers by convention: `photos#index` is
        // `PhotosController#index`. Match on the action plus a
        // controller whose name starts with the camelized segment,
        // which the index resolves loosely.
        let owner = camelize(ctrl.rsplit('/').next().unwrap_or(ctrl));
        return Some((Some(format!("{owner}Controller")), action.to_string()));
    }
    if let Some((class, method)) = s.split_once('@')
        && is_identifierish(method)
    {
        let owner = class.rsplit('\\').next().unwrap_or(class);
        return Some((Some(owner.to_string()), method.to_string()));
    }
    // A C++ function object's call operator (`K::operator()`, a SYCL
    // kernel functor handed to `single_task`) is a method too.
    // CodeIgniter passes route segments on: `'Users::show/$1'` is
    // `Users::show`.
    let s = match s.split_once("::") {
        Some((_, rest)) if language == "php" && rest.contains('/') => {
            &s[..s.len() - rest.len() + rest.find('/').unwrap_or(rest.len())]
        }
        _ => s,
    };
    if let Some((class, method)) = s.rsplit_once("::")
        && (is_identifierish(method) || method == "operator()")
    {
        let owner = class.rsplit('\\').next().unwrap_or(class);
        return Some((Some(owner.to_string()), method.to_string()));
    }
    // `module.function` — how every AWS runtime names a Lambda handler,
    // in a CDK stack (`handler="app.lambda_handler"`), a SAM template or
    // serverless.yml (`src/handlers/user.create`). The module segment is
    // the owner, which is exactly what `owner_from_qn` derives for a
    // free function in a dot-joined language.
    //
    // Deliberately narrow. The directory prefix is only stripped when
    // what remains still carries a dot, so `"application/json"` does not
    // become a claim on a callable named `json`. Both halves must be
    // identifiers, and an unresolvable target is dropped rather than
    // guessed at — a wrong entry node is worse than a missing one.
    let tail = s.rsplit('/').next().unwrap_or(s);
    if let Some((module, func)) = tail.rsplit_once('.')
        && is_identifierish(module)
        && is_identifierish(func)
        // `index.html` is indistinguishable from `module.function` by
        // shape alone. Resolution would drop it anyway — nothing in the
        // graph is called `html` on an owner called `index` — but a
        // filename is never a handler, and saying so here keeps the
        // failure impossible rather than merely unlikely.
        && !ASSET_EXTENSIONS
            .iter()
            .any(|e| func.eq_ignore_ascii_case(e))
    {
        return Some((Some(module.to_string()), func.to_string()));
    }
    if is_identifierish(s) {
        return Some((None, s.to_string()));
    }
    None
}

/// The controller a Rails route names beside its `action:` (`get "x",
/// controller: "admin/pages", action: "about"` is `Admin::PagesController`):
/// the `controller:` value captured from the same call, which `capture`
/// records next to the action with the same verb and route.
fn rails_call_controller(f: &FileFacts, r: &cgg_core::RefRecord) -> Option<String> {
    let at = f.references.iter().position(|x| std::ptr::eq(x, r))?;
    let same_call = |x: &&cgg_core::RefRecord| {
        x.context == r.context
            && x.route == r.route
            && x.site_line.abs_diff(r.site_line) <= 8
    };
    let before = f.references[..at].iter().rev().take_while(same_call);
    let after = f.references[at + 1..].iter().take_while(same_call);
    let ctrl = before.chain(after).find(|x| x.slot == "controller")?;
    let path: Vec<String> = ctrl
        .name
        .trim_start_matches(':')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(camelize)
        .collect();
    let last = path.last()?;
    if !is_identifierish(last) {
        return None;
    }
    Some(format!("{}Controller", path.join("::")))
}

fn is_identifierish(s: &str) -> bool {
    !s.is_empty()
        && s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `photos` → `Photos`, `blog_posts` → `BlogPosts`.
fn camelize(s: &str) -> String {
    s.split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// Name lookup over the graph, scoped to one language.
struct NameIndex {
    by_simple: HashMap<String, Vec<(FileId, CallableId)>>,
    by_owner_method: HashMap<(String, String), Vec<CallableId>>,
    /// Method name -> every owner `by_owner_method` holds it under, so
    /// the near-miss owner lookup reads one method's owners instead of
    /// scanning the whole map on every registration.
    owners_by_method: HashMap<String, Vec<String>>,
    /// `(file stem, simple name)`. A deployment string like
    /// `"orders.processOrder"` names a *module*, not a type, and in
    /// every AWS runtime the module is the file stem. Python happens to
    /// qualify its callables that way already, so `by_owner_method`
    /// finds them; JavaScript, TypeScript and Go do not qualify by file
    /// at all, and without this the same string resolves to nothing.
    by_stem_method: HashMap<(String, String), Vec<CallableId>>,
}

impl NameIndex {
    fn build(graph: &Graph, language: &str) -> Self {
        let mut by_simple: HashMap<String, Vec<(FileId, CallableId)>> = HashMap::new();
        let mut by_owner_method: HashMap<(String, String), Vec<CallableId>> =
            HashMap::new();
        let mut by_stem_method: HashMap<(String, String), Vec<CallableId>> =
            HashMap::new();
        for (id, n) in &graph.callables {
            // Sentinel nodes (`<external>`, `<stdlib>`,
            // `<framework-entry>`) are not handlers and must never be
            // resolved to. A *synthesized name* is a different thing
            // from a synthesized node, though: the `handler_at_12`
            // minted for an inline closure names real source, and it is
            // precisely what a shape-C registration points at.
            if n.language != language || n.qualified_name.starts_with('<') {
                continue;
            }
            // A Clojure `letfn` function is local to its form (WS37): a
            // name registered anywhere else is never it.
            if n.attributes
                .iter()
                .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
            {
                continue;
            }
            by_simple
                .entry(n.simple_name.clone())
                .or_default()
                .push((n.file, *id));
            if let Some(owner) = crate::names::owner_from_qn(&n.qualified_name) {
                by_owner_method
                    .entry((owner.to_string(), n.simple_name.clone()))
                    .or_default()
                    .push(*id);
            }
            if let Some(stem) = graph
                .files
                .get(&n.file)
                .and_then(|f| f.path.file_stem())
                .and_then(|s| s.to_str())
            {
                by_stem_method
                    .entry((stem.to_string(), n.simple_name.clone()))
                    .or_default()
                    .push(*id);
            }
        }
        let mut owners_by_method: HashMap<String, Vec<String>> = HashMap::new();
        for (o, m) in by_owner_method.keys() {
            owners_by_method
                .entry(m.clone())
                .or_default()
                .push(o.clone());
        }
        Self {
            by_simple,
            by_owner_method,
            owners_by_method,
            by_stem_method,
        }
    }

    /// Every method by its owner, in graph order.
    fn members_by_owner(&self, graph: &Graph) -> HashMap<&str, Vec<CallableId>> {
        let mut out: HashMap<&str, Vec<CallableId>> = HashMap::new();
        for ((owner, _), ids) in &self.by_owner_method {
            out.entry(owner.as_str()).or_default().extend(ids);
        }
        for ids in out.values_mut() {
            ids.sort_by_key(|id| graph.callables.get_index_of(id));
        }
        out
    }

    /// The one definition of `name` whose owner (the segment before its
    /// name in the qualified name: a Go package, a module, a class) is
    /// what `qualifier` names. An import aliasing the qualifier names its
    /// path's last segment instead (`userSetting` of
    /// `userSetting ".../routers/user/setting"` is `setting`). `None`
    /// when no definition, or several, match.
    fn by_qualifier(
        &self,
        graph: &Graph,
        f: &FileFacts,
        qualifier: &str,
        name: &str,
    ) -> Option<CallableId> {
        let seg = |s: &str| -> String {
            s.rsplit(['.', ':', '/', '\\'])
                .find(|p| !p.is_empty())
                .unwrap_or(s)
                .to_string()
        };
        let owner = f
            .imports
            .iter()
            .find(|i| i.alias == qualifier && !i.path.is_empty())
            .map(|i| seg(i.path.trim_matches('"')))
            .unwrap_or_else(|| seg(qualifier));
        let mut found = self.by_simple.get(name)?.iter().filter(|(_, id)| {
            graph.callables.get(id).is_some_and(|c| {
                c.qualified_name
                    .strip_suffix(name)
                    .map(|h| h.trim_end_matches(['.', ':', '/', '\\']))
                    .is_some_and(|h| !h.is_empty() && seg(h) == owner)
            })
        });
        let (_, one) = found.next()?;
        found.next().is_none().then_some(*one)
    }

    /// Resolve a bare name, preferring a definition in the registering
    /// file. Ambiguity across files is resolved by preferring the local
    /// one and otherwise giving up — an entry node pointing at the wrong
    /// handler is worse than none.
    /// [`Self::by_simple`] for a name written at `site` in `from`: of
    /// several same-named definitions of that file, the one lexically
    /// visible there (a function nested in the function holding the
    /// site, the innermost such scope first) before the first written.
    /// `add_api_route("/p", protected_route)` in one test names that
    /// test's nested `protected_route`, not another test's.
    fn by_simple_at(
        &self,
        graph: &Graph,
        name: &str,
        from: FileId,
        site: u32,
    ) -> Option<CallableId> {
        let local: Vec<CallableId> = self
            .by_simple
            .get(name)
            .map(|c| {
                c.iter()
                    .filter(|(f, _)| *f == from)
                    .map(|(_, id)| *id)
                    .collect()
            })
            .unwrap_or_default();
        // A handler written at the site itself (a closure minted where the
        // registration hands it over) is that definition, whatever else
        // the file names alike.
        if let Some(id) = local.iter().find(|id| {
            graph
                .callables
                .get(*id)
                .is_some_and(|c| c.start_byte == site)
        }) {
            return Some(*id);
        }
        if local.len() < 2 {
            return self.by_simple(name, from);
        }
        // The function enclosing each candidate: the innermost other
        // callable of the file whose span holds it.
        let in_file: Vec<(u32, u32)> = graph
            .callables
            .values()
            .filter(|c| c.file == from && !c.synthetic)
            .map(|c| (c.start_byte, c.end_byte))
            .collect();
        let parent = |id: &CallableId| -> Option<Option<(u32, u32)>> {
            let n = graph.callables.get(id)?;
            Some(
                in_file
                    .iter()
                    .copied()
                    .filter(|&(s, e)| {
                        s <= n.start_byte
                            && n.end_byte <= e
                            && (s, e) != (n.start_byte, n.end_byte)
                    })
                    .min_by_key(|(s, e)| e - s),
            )
        };
        let mut visible: Vec<(u32, CallableId)> = Vec::new();
        for id in &local {
            match parent(id) {
                Some(Some((s, e))) if s <= site && site < e => visible.push((e - s, *id)),
                Some(None) => visible.push((u32::MAX, *id)),
                _ => {}
            }
        }
        visible.sort();
        match visible.as_slice() {
            [(_, id)] => Some(*id),
            [(w, id), (w2, _), ..] if w < w2 => Some(*id),
            _ => self.by_simple(name, from),
        }
    }

    fn by_simple(&self, name: &str, from: FileId) -> Option<CallableId> {
        let cands = self.by_simple.get(name)?;
        if let Some((_, id)) = cands.iter().find(|(f, _)| *f == from) {
            return Some(*id);
        }
        match cands.as_slice() {
            [(_, id)] => Some(*id),
            _ => None,
        }
    }

    /// Every definition of `owner.member`: those in `from`'s file when
    /// there are any, otherwise the one definition if it is unique.
    /// Overloads in one file are all returned — a data source may be
    /// overloaded, and rooting is a claim about the name, not an edge.
    fn owner_members(
        &self,
        graph: &Graph,
        owner: &str,
        member: &str,
        from: FileId,
    ) -> Vec<CallableId> {
        let Some(ids) = self
            .by_owner_method
            .get(&(owner.to_string(), member.to_string()))
        else {
            return Vec::new();
        };
        let local: Vec<CallableId> = ids
            .iter()
            .copied()
            .filter(|i| graph.callables.get(i).is_some_and(|c| c.file == from))
            .collect();
        if !local.is_empty() {
            return local;
        }
        match ids.as_slice() {
            [one] => vec![*one],
            _ => Vec::new(),
        }
    }

    /// The one controller action of this name: Rails' `get 'recovery'`
    /// inside a `resource` block names an action of the controller the
    /// block routes to, which only a unique `…Controller` method settles.
    fn controller_action(&self, method: &str) -> Option<CallableId> {
        let ids: Vec<CallableId> = self
            .owners_by_method
            .get(method)
            .into_iter()
            .flatten()
            .filter(|o| o.ends_with("Controller"))
            .filter_map(|o| self.by_owner_method.get(&(o.clone(), method.to_string())))
            .flat_map(|ids| ids.iter().copied())
            .collect();
        match ids.as_slice() {
            [id] => Some(*id),
            _ => None,
        }
    }

    /// The one `method` of an owner declared as `path` or under it
    /// (`ipn.Listener` is the Go type `Listener` of package `ipn`).
    /// The `method` of the type named `ty` (last segment) declared in the
    /// caller's own directory, when exactly one is.
    fn by_owner_beside(
        &self,
        graph: &Graph,
        f: &FileFacts,
        ty: &str,
        method: &str,
    ) -> Option<CallableId> {
        let last = ty.rsplit(['.', ':']).next().unwrap_or(ty);
        let dir = f.path.parent()?;
        let matches: Vec<CallableId> = self
            .by_owner_method
            .get(&(last.to_string(), method.to_string()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                graph
                    .callables
                    .get(id)
                    .and_then(|c| graph.files.get(&c.file))
                    .is_some_and(|rec| rec.path.parent() == Some(dir))
            })
            .collect();
        match matches.as_slice() {
            [id] => Some(*id),
            _ => None,
        }
    }

    fn by_owner_path_method(
        &self,
        graph: &Graph,
        path: &str,
        method: &str,
    ) -> Option<CallableId> {
        let last = path.rsplit(['.', ':']).next().unwrap_or(path);
        let under = |qn: &str| -> bool {
            [".", "::"].iter().any(|sep| {
                qn.strip_suffix(&format!("{sep}{method}"))
                    .is_some_and(|owner| {
                        owner == path
                            || owner.ends_with(&format!(".{path}"))
                            || owner.ends_with(&format!("::{path}"))
                    })
            })
        };
        let matches: Vec<CallableId> = self
            .by_owner_method
            .get(&(last.to_string(), method.to_string()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                graph
                    .callables
                    .get(id)
                    .is_some_and(|n| under(&n.qualified_name))
            })
            .collect();
        match matches.as_slice() {
            [id] => Some(*id),
            _ => None,
        }
    }

    fn by_owner_method(
        &self,
        owner: Option<&str>,
        method: &str,
        from: FileId,
    ) -> Option<CallableId> {
        let Some(owner) = owner else {
            return self.by_simple(method, from);
        };
        if let Some(ids) = self
            .by_owner_method
            .get(&(owner.to_string(), method.to_string()))
            && let [id] = ids.as_slice()
        {
            return Some(*id);
        }
        // Rails' convention pluralizes and suffixes, so an exact owner
        // match often fails where a suffix match succeeds. Only accept
        // it when exactly one owner matches — a near-miss must not
        // become a confident claim.
        let matches: Vec<CallableId> = self
            .owners_by_method
            .get(method)
            .into_iter()
            .flatten()
            .filter(|o| owner_is_close(o, owner))
            .filter_map(|o| self.by_owner_method.get(&(o.clone(), method.to_string())))
            .flat_map(|ids| ids.iter().copied())
            .collect();
        if let [id] = matches.as_slice() {
            return Some(*id);
        }
        // Last: read the qualifier as a module rather than a type. A
        // Lambda handler string is `<file stem>.<function>`, and outside
        // Python nothing qualifies a callable by its file, so this is
        // the only lookup that can resolve one. Still requires a unique
        // hit — two files with the same stem and the same function name
        // resolve to neither.
        match self
            .by_stem_method
            .get(&(owner.to_string(), method.to_string()))
            .map(Vec::as_slice)
        {
            Some([id]) => Some(*id),
            _ => None,
        }
    }
}

/// Whether two owner names are the same type modulo namespace and the
/// `Controller` suffix Rails adds by convention.
fn owner_is_close(declared: &str, wanted: &str) -> bool {
    let d = declared.rsplit([':', '.', '\\']).next().unwrap_or(declared);
    if d.eq_ignore_ascii_case(wanted) {
        return true;
    }
    // `photos#index` asks for `PhotosController`; a project may declare
    // it as `PhotosController` (exact, handled above) or as `Photos`.
    let stripped = wanted.strip_suffix("Controller").unwrap_or(wanted);
    d.eq_ignore_ascii_case(stripped)
}

/// Collapse the matches on one handler to the best description of it.
/// The marker plugins put on a bodiless interface or abstract member.
const ABSTRACT_MARKER: &str = "abstract";

/// An entry on a bodiless declaration (an interface method carrying
/// `@GetMapping`, a Swift protocol requirement, a Solidity interface
/// function) names nothing that runs: the host calls the declaration's
/// in-tree implementations, found through the dispatch passes
/// (inheritance, Go method sets, Rust traits and Clojure protocols). The
/// entry moves to each of them, with its route, and the declaration is
/// returned as a dead-code root; with none in the tree it stays a root
/// mark (no node).
fn redirect_abstract_entries(
    graph: &Graph,
    facts: &[FileFacts],
    entries: &mut Vec<FrameworkEntry>,
) -> Vec<(String, CallableId)> {
    let is_abstract = |id: &CallableId| {
        graph.callables.get(id).is_some_and(|n| {
            !n.synthetic && n.attributes.iter().any(|a| a == ABSTRACT_MARKER)
        })
    };
    let langs: BTreeSet<&str> = entries
        .iter()
        .filter(|e| is_abstract(&e.target))
        .filter_map(|e| graph.callables.get(&e.target))
        .map(|n| n.language.as_str())
        .collect();
    if langs.is_empty() {
        return Vec::new();
    }
    let mut edges = Vec::new();
    // Not Objective-C: its protocol and override fan-out is opt-in
    // (`--dynamic-dispatch`, `--dead-code`) and must not move an entry in
    // the default graph.
    if langs
        .iter()
        .any(|l| *l != "objc" && crate::dispatch::INHERITANCE_LANGS.contains(l))
    {
        // Only the overrides of the entry targets' names are read below.
        let names: HashSet<(&str, &str)> = entries
            .iter()
            .filter(|e| is_abstract(&e.target))
            .filter_map(|e| graph.callables.get(&e.target))
            .filter(|n| n.language != "objc")
            .map(|n| (n.language.as_str(), n.simple_name.as_str()))
            .collect();
        edges.extend(crate::dispatch::inheritance_fanout_named(
            graph,
            facts,
            Some(&names),
        ));
    }
    if langs.contains("go") {
        edges.extend(crate::go_iface::go_interface_fanout(graph, facts));
    }
    if langs.iter().any(|l| matches!(*l, "rust" | "clojure")) {
        edges.extend(crate::dispatch::fanout(graph));
    }
    let mut overrides: HashMap<CallableId, Vec<CallableId>> = HashMap::new();
    for e in &edges {
        if is_abstract(&e.dst) || graph.callables.get(&e.dst).is_none_or(|n| n.synthetic)
        {
            continue;
        }
        let list = overrides.entry(e.src).or_default();
        if !list.contains(&e.dst) {
            list.push(e.dst);
        }
    }
    // The bases of the overriding members' classes, where a rule tells its
    // client proxies by them.
    let proxied = |e: &FrameworkEntry| {
        graph.callables.get(&e.target).map_or(&[][..], |n| {
            rules::client_proxy_bases(&e.framework, &n.language)
        })
    };
    let base_types: HashMap<(FileId, u32), &[String]> =
        if entries.iter().any(|e| !proxied(e).is_empty()) {
            facts
                .iter()
                .flat_map(|f| {
                    f.definitions
                        .iter()
                        .map(|d| ((f.file, d.start_byte), d.base_types.as_slice()))
                })
                .collect()
        } else {
            HashMap::new()
        };
    let mut out = Vec::with_capacity(entries.len());
    let mut roots: Vec<(String, CallableId)> = Vec::new();
    for e in entries.drain(..) {
        if !is_abstract(&e.target) {
            out.push(e);
            continue;
        }
        let test = if e.kind == TrustKind::Test {
            cgg_core::frameworks::TEST_ROOT_LABEL_PREFIX
        } else {
            ""
        };
        // No implementation in the tree (a proxy the framework generates,
        // a contract implemented elsewhere): the declaration stays a root
        // mark, with no entry node standing on a body that is not there.
        let proxy_bases = proxied(&e);
        let is_proxy = |id: &CallableId| {
            graph
                .callables
                .get(id)
                .and_then(|n| base_types.get(&(n.file, n.start_byte)))
                .is_some_and(|bases| {
                    bases.iter().any(|b| proxy_bases.contains(&dotnet::bare(b)))
                })
        };
        let list: Vec<CallableId> = overrides
            .get(&e.target)
            .into_iter()
            .flatten()
            .filter(|id| proxy_bases.is_empty() || !is_proxy(id))
            .copied()
            .collect();
        if list.is_empty() {
            out.push(FrameworkEntry { node: false, ..e });
            continue;
        }
        let label = format!("{test}{}:{}", e.framework, e.shape.slug());
        if !roots.iter().any(|(l, id)| *id == e.target && *l == label) {
            roots.push((label, e.target));
        }
        // Overrides are found by name, so an overload set sends each
        // declaration's entry to every overload: keep the overrides with
        // the declaration's parameter types, else its parameter count,
        // when any has them.
        let count = |id: &CallableId| {
            graph
                .callables
                .get(id)
                .and_then(|n| crate::type_hints::declared_param_count(&n.signature_hint))
        };
        let types = |id: &CallableId| {
            graph
                .callables
                .get(id)
                .and_then(|n| crate::type_hints::declared_param_types(&n.signature_hint))
        };
        let want = count(&e.target);
        let want_types = types(&e.target);
        let typed: Vec<&CallableId> = list
            .iter()
            .filter(|d| want_types.is_some() && types(d) == want_types)
            .collect();
        let same: Vec<&CallableId> = if typed.is_empty() {
            list.iter()
                .filter(|d| want.is_some() && count(d) == want)
                .collect()
        } else {
            typed
        };
        let list: Vec<&CallableId> = if same.is_empty() {
            list.iter().collect()
        } else {
            same
        };
        for dst in list {
            let Some(n) = graph.callables.get(dst) else {
                continue;
            };
            out.push(FrameworkEntry {
                target: *dst,
                target_name: n.qualified_name.clone(),
                evidence: format!("{} (on `{}`)", e.evidence, e.target_name),
                file: n.file,
                site_line: n.start_line,
                ..e.clone()
            });
        }
    }
    *entries = out;
    roots
}

fn dedup(entries: &mut Vec<FrameworkEntry>, graph: &Graph) {
    // Strongest shape per target FIRST. Doing it the other way round
    // lets a weaker match that merely ran earlier claim the
    // (target, framework, route) slot and evict the precise one — a
    // Rails `root to: 'photos#index'` losing to "declares
    // ApplicationController", which is the same entry described worse.
    // A harness entry never competes with a framework one: a route
    // registered on a test fixture is still how a request reaches it,
    // and "the test runner calls it" must not evict that.
    // Shapes of equal rank stand side by side.
    //
    // A route-less entry never evicts a routed one: `@login_required`
    // over a view says nothing of where it is served, and the `path()`
    // that does is the entry. The routed entry stands, and the route-less
    // one of the same framework merges into it.
    let mut best: HashMap<(CallableId, bool), u8> = HashMap::new();
    let mut best_routed: HashMap<(CallableId, bool), u8> = HashMap::new();
    for e in entries.iter() {
        let rank = shape_rank(e.shape);
        let key = (e.target, e.kind == TrustKind::Test);
        best.entry(key)
            .and_modify(|r| *r = (*r).min(rank))
            .or_insert(rank);
        if !e.route.is_empty() {
            best_routed
                .entry(key)
                .and_modify(|r| *r = (*r).min(rank))
                .or_insert(rank);
        }
    }
    entries.retain(|e| {
        let key = (e.target, e.kind == TrustKind::Test);
        let rank = shape_rank(e.shape);
        if e.route.is_empty() {
            best.get(&key) == Some(&rank)
        } else {
            best_routed.get(&key) == Some(&rank)
        }
    });
    let mut weakest_routed: HashMap<(CallableId, String), u8> = HashMap::new();
    for e in entries.iter().filter(|e| !e.route.is_empty()) {
        let rank = shape_rank(e.shape);
        weakest_routed
            .entry((e.target, e.framework.clone()))
            .and_modify(|r| *r = (*r).max(rank))
            .or_insert(rank);
    }
    // Merged: a route-less entry of a routed one's own framework that
    // outranks it (the decorator over a `path()` view), or that only says
    // the handler's class declares a base the rule names, is that entry
    // described without its route.
    entries.retain(|e| {
        !e.route.is_empty()
            || weakest_routed
                .get(&(e.target, e.framework.clone()))
                .is_none_or(|r| {
                    *r <= shape_rank(e.shape) && e.shape != EntryShape::BaseType
                })
    });

    // Then one entry per (target, framework, route). Two rules can
    // legitimately match the same handler — a project using both FastAPI
    // and Flask sees `@app.get` under both vocabularies — and two nodes
    // for one handler would double-count the attack surface.
    let mut seen: BTreeSet<(CallableId, String, String)> = BTreeSet::new();
    entries.retain(|e| seen.insert((e.target, e.framework.clone(), e.route.clone())));
    // Order by the target's position in the graph (discovery order),
    // not by id value: ids are content hashes now, so ordering by value
    // is arbitrary — and this order decides which entry wins when two
    // share a synthesized node name in `synthesize_entry_nodes`, which
    // is where the entry node's `language` comes from.
    entries.sort_by_cached_key(|e| {
        (
            graph.callables.get_index_of(&e.target),
            e.framework.clone(),
            e.route.clone(),
        )
    });
}

/// Drops the entries of a rule on a target the rule it yields to claims
/// too ([`rules::yields_targets_to`]). A root mark does not displace an
/// entry with a node.
fn yield_targets(entries: &mut Vec<FrameworkEntry>, graph: &Graph) {
    let winner = |e: &FrameworkEntry| {
        let language = &graph.callables.get(&e.target)?.language;
        rules::yields_targets_to(&e.framework, language)
    };
    let winners: HashSet<&'static str> = entries.iter().filter_map(winner).collect();
    if winners.is_empty() {
        return;
    }
    // (rule, target) -> whether that rule enters it through a node.
    let mut claimed: HashMap<(&str, CallableId), bool> = HashMap::new();
    for e in entries.iter() {
        if let Some(w) = winners.get(e.framework.as_str()) {
            *claimed.entry((w, e.target)).or_default() |= e.node;
        }
    }
    entries.retain(|e| {
        winner(e)
            .and_then(|w| claimed.get(&(w, e.target)))
            .is_none_or(|by_node| e.node && !by_node)
    });
}

/// One site, two rules: where rules of one kind enter the same target
/// from the same site (a `get "/x"` both Phoenix and Plug.Router read, a
/// `[Theory]` both xUnit and NUnit name, a class whose base two rules
/// list), the rules whose evidence the site's file carries win, and a
/// rule enabled only by another file of the tree stands down. A file's
/// own marker beats evidence it holds only through a module it `use`s
/// (a Plug.Router module in a file that also `use`s a Phoenix helper).
/// When every claimant, or none, carries it alike, all stay: nothing
/// tells them apart.
///
/// Only built-in or user rules take part; entries from deployment
/// templates, markup and the other non-rule sources keep their place.
fn most_specific_rule(
    entries: &mut Vec<FrameworkEntry>,
    graph: &Graph,
    all: &[FrameworkRule],
    evidence: &Detection,
) {
    let rules: HashSet<(&str, &str)> = all
        .iter()
        .map(|r| (r.id.as_str(), r.language.as_str()))
        .collect();
    let language = |e: &FrameworkEntry| {
        graph
            .callables
            .get(&e.target)
            .map(|c| c.language.as_str())
            .filter(|l| rules.contains(&(e.framework.as_str(), *l)))
    };
    let mut groups: HashMap<(CallableId, FileId, u32, &'static str), Vec<usize>> =
        HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if language(e).is_some() {
            groups
                .entry((e.target, e.file, e.site_line, e.kind.slug()))
                .or_default()
                .push(i);
        }
    }
    let mut stand_down: HashSet<usize> = HashSet::new();
    for idxs in groups.values() {
        let first = &entries[idxs[0]].framework;
        if idxs.iter().all(|i| entries[*i].framework == *first) {
            continue;
        }
        let tier = |i: &usize| {
            let e = &entries[*i];
            language(e).map_or(0, |l| evidence.evidence_tier(&e.framework, l, e.file))
        };
        let best = idxs.iter().map(tier).max().unwrap_or(0);
        if best > 0 {
            stand_down.extend(idxs.iter().filter(|i| tier(i) < best).copied());
        }
    }
    if stand_down.is_empty() {
        return;
    }
    let mut i = 0;
    entries.retain(|_| {
        let keep = !stand_down.contains(&i);
        i += 1;
        keep
    });
}

/// Lower is stronger evidence.
fn shape_rank(s: EntryShape) -> u8 {
    match s {
        EntryShape::Attribute => 0,
        // A factory call bound to its one in-tree definition names the
        // handler as surely as a handler value does.
        EntryShape::Registrar | EntryShape::HandlerFactory => 1,
        EntryShape::Closure => 3,
        EntryShape::StringTarget => 4,
        EntryShape::ModulePath => 5,
        EntryShape::BaseType => 6,
    }
}

#[cfg(test)]
mod tests {
    /// The optimization guard: for every (path, prefix) pair, looking
    /// the prefix up among `prefix_keys(path)` must give the same answer
    /// as calling `import_matches` directly.
    #[test]
    fn prefix_index_agrees_with_import_matches() {
        let paths = [
            "flask",
            "flask.views",
            "org.springframework.web.bind.annotation",
            "axum::routing::get",
            "github.com/go-chi/chi/v5",
            "node:worker_threads",
            "@nestjs/schedule",
            "https://deno.land/x/oak@v12.1.0/mod.ts",
            "jsr:@oak/oak@^17",
            "package:flutter/material.dart",
            "System.Web.Mvc",
            "a",
            "",
        ];
        let prefixes = [
            "flask",
            "flask.views",
            "org",
            "org.springframework",
            "axum",
            "github.com/go-chi/chi",
            "node",
            "node:worker_threads",
            "@nestjs",
            "https://deno.land/x/oak",
            "jsr:@oak/oak",
            "@oak/oak",
            "package:flutter",
            "System.Web",
            "a",
            "b",
            "",
            "org.springframework.web.bind.annotation",
        ];
        for p in paths {
            let keys: Vec<&str> = prefix_keys(p).collect();
            for pre in prefixes {
                let want = import_matches(p, pre);
                let got = keys.contains(&pre);
                assert_eq!(
                    want, got,
                    "path {p:?} prefix {pre:?}: import_matches={want} \
                     index={got} (keys {keys:?})"
                );
            }
        }
    }

    use super::*;
    use crate::deadcode::testutil::{graph_with, node};
    use cgg_core::frameworks::TrustKind;
    use cgg_core::{DefRecord, ImportRecord, RefRecord};
    use std::path::PathBuf;

    fn facts_with_import(lang: &str, path: &str, import: &str) -> FileFacts {
        let mut f = FileFacts::new(FileId::new(0), PathBuf::from(path), lang);
        f.imports.push(ImportRecord {
            scope: None,
            kind: "import".into(),
            path: import.into(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
        });
        f
    }

    #[test]
    fn a_file_routed_framework_routes_by_the_path_below_its_directory() {
        let r = |p: &str| file_route(std::path::Path::new(p), "routes");
        assert_eq!(r("app/routes/index.dart").as_deref(), Some("/"));
        assert_eq!(r("routes/users/[id].dart").as_deref(), Some("/users/[id]"));
        assert_eq!(r("routes/api/index.dart").as_deref(), Some("/api"));
        assert_eq!(
            r("routes/_middleware.dart").as_deref(),
            Some("/_middleware")
        );
        assert_eq!(r("lib/helpers.dart"), None);
    }

    #[test]
    fn imports_match_by_their_languages_own_rules() {
        assert!(!import_covers("typescript", "bun:test", "bun"));
        assert!(import_covers("typescript", "bun", "bun"));
        assert!(import_covers("typescript", "bun/ffi", "bun"));
        assert!(import_covers(
            "javascript",
            "jsr:@oak/oak@^17",
            "jsr:@oak/oak"
        ));
        assert!(import_covers("typescript", "npm:express@4", "express"));
        assert!(import_covers("typescript", "npm:/fastify@5", "fastify"));
        assert!(!import_covers("typescript", "npm:expresso", "express"));
        assert!(import_covers("rust", "axum::routing::get", "axum"));
        assert!(import_covers(
            "php",
            "illuminate\\Routing\\Router",
            "Illuminate"
        ));
        assert!(!import_covers("python", "Flask", "flask"));
    }

    #[test]
    fn import_prefix_matching_is_segment_aware() {
        assert!(import_matches("flask", "flask"));
        assert!(import_matches("flask.views", "flask"));
        assert!(import_matches("axum::routing::get", "axum"));
        assert!(import_matches(
            "github.com/gin-gonic/gin",
            "github.com/gin-gonic/gin"
        ));
        // The whole point of the gate: a lookalike must not activate a
        // rule that would then claim every `get` in the file.
        assert!(!import_matches("flasky", "flask"));
        // A version pin after the name is a boundary; a scope `@` is not.
        assert!(import_matches(
            "https://deno.land/x/oak@v12.1.0/mod.ts",
            "https://deno.land/x/oak"
        ));
        assert!(import_matches("jsr:@oak/oak@^17", "jsr:@oak/oak"));
        assert!(!import_matches(
            "https://deno.land/x/oakland@1/mod.ts",
            "https://deno.land/x/oak"
        ));
        assert!(!import_matches("@oak/oak", ""));
        assert!(!import_matches("nextcloud", "next"));
        assert!(!import_matches("expresso", "express"));
    }

    #[test]
    fn path_conventions_match_on_segment_boundaries() {
        assert!(path_matches("app/urls.py", "urls.py"));
        assert!(path_matches("config/routes.rb", "config/routes.rb"));
        assert!(path_matches("src/app/controllers/x.rb", "app/controllers/"));
        assert!(!path_matches("app/myurls.py", "urls.py"));
        assert!(!path_matches("app/controllersx/y.rb", "app/controllers/"));
        assert!(
            !path_matches("app/controllers", "app/controllers/"),
            "a directory marker needs something inside it"
        );
    }

    #[test]
    fn a_directory_marker_matches_before_a_later_same_named_segment() {
        // The last `lua` of the path is the file extension.
        assert!(path_matches("x/lua/oil/init.lua", "lua/"));
        assert!(path_matches("lua/oil/init.lua", "lua/"));
    }

    #[test]
    fn a_star_matches_within_one_segment() {
        assert!(path_matches("lua/oil/init.lua", "lua/*/init.lua"));
        assert!(path_matches("a/lua/oil/init.lua", "lua/*/init.lua"));
        assert!(!path_matches("lua/oil/sub/init.lua", "lua/*/init.lua"));
        assert!(path_matches(
            "apisix/plugins/limit-req.lua",
            "apisix/plugins/*.lua"
        ));
        assert!(!path_matches(
            "apisix/plugins/x/y.lua",
            "apisix/plugins/*.lua"
        ));
        assert!(path_matches("au/pkg/update.ps1", "update.ps1"));
        assert!(path_matches("a/b.install", "*.install"));
        assert!(!path_matches("a/b.installer", "*.install"));
    }

    // --- WS18: harness and framework entries ------------------------------

    #[test]
    fn naming_convention_patterns_respect_word_boundaries() {
        assert!(name_pattern_matches("Test*", "TestFoo"));
        assert!(name_pattern_matches("Test*", "Test_x"));
        assert!(!name_pattern_matches("Test*", "Testing"));
        assert!(!name_pattern_matches("Test*", "Test"));
        assert!(
            !name_pattern_matches("Test*", "testFoo"),
            "case is the convention"
        );
        assert!(name_pattern_matches("test*", "testThing"));
        assert!(!name_pattern_matches("test*", "tests"));
        assert!(name_pattern_matches("test_*", "test_a"));
        assert!(name_pattern_matches("*_test", "add_test"));
        assert!(!name_pattern_matches("*_test", "_test"));
        assert!(!name_pattern_matches("*_test", "latest"));
        // Infix: both ends, a non-empty middle, the prefix's boundary.
        assert!(name_pattern_matches("get*R", "getHomeR"));
        assert!(name_pattern_matches("handle*R", "handleStaticR"));
        assert!(!name_pattern_matches("get*R", "getR"));
        assert!(!name_pattern_matches("get*R", "getterR"));
        assert!(!name_pattern_matches("get*R", "getHome"));
        assert!(!name_pattern_matches("get*R", "sdistR"));
        assert!(
            name_pattern_matches("Fact", "fact"),
            "plain names stay case-insensitive"
        );
    }

    #[test]
    fn base_types_accept_naming_convention_patterns() {
        let servicer = vec!["*Servicer".to_string()];
        assert!(base_type_matches(&servicer, "GreeterServicer"));
        assert!(base_type_matches(
            &servicer,
            "helloworld_pb2_grpc.GreeterServicer"
        ));
        assert!(!base_type_matches(&servicer, "Servicer"));
        assert!(!base_type_matches(&servicer, "GreeterServicerBase"));
        let go = vec!["Unimplemented*".to_string()];
        assert!(base_type_matches(&go, "pb.UnimplementedGreeterServer"));
        // Exact names keep their case-insensitive compare.
        assert!(base_type_matches(&["Module".to_string()], "nn.module"));
    }

    #[test]
    fn mock_decorators_are_found_through_every_import_form() {
        let mut f = FileFacts::new(FileId::new(0), PathBuf::from("tests/t.py"), "python");
        let imp = |kind: &str, path: &str, alias: &str| ImportRecord {
            scope: None,
            kind: kind.into(),
            path: path.into(),
            alias: alias.into(),
            site_line: 1,
            site_byte: 0,
        };
        f.imports
            .push(imp("from-import", "unittest.mock", "patch as p, MagicMock"));
        f.imports.push(imp("from-import", "unittest", "mock"));
        f.imports.push(imp("import", "unittest.mock", "um"));
        f.imports.push(imp("import", "mock, os", ""));
        f.imports.push(imp("from-import", "fastapi", "FastAPI"));
        let m = python_mock_bindings(&[f]);
        let bound = &m[&FileId::new(0)];
        for key in ["p", "p.object", "mock.patch", "mock.patch.dict", "um.patch"] {
            assert!(is_mock_decorator(bound, key), "{key}");
        }
        for key in ["app.patch", "patch", "router.patch", "mockery.patch"] {
            assert!(!is_mock_decorator(bound, key), "{key}");
        }
        // No mocking import: nothing is a mock decorator.
        let plain = facts_with_import("python", "api.py", "fastapi");
        assert!(python_mock_bindings(&[plain]).is_empty());
    }

    #[test]
    fn infix_patterns_need_both_ends_and_a_middle() {
        assert!(name_pattern_matches("sqlite3_*_init", "sqlite3_vec_init"));
        assert!(!name_pattern_matches("sqlite3_*_init", "sqlite3__init"));
        assert!(!name_pattern_matches("sqlite3_*_init", "sqlite3_helper"));
        assert!(name_pattern_matches(
            "HAL_*Callback",
            "HAL_UART_RxCpltCallback"
        ));
        assert!(!name_pattern_matches("HAL_*Callback", "hal_x_callback"));
    }

    #[test]
    fn base_type_patterns_read_the_written_name_and_its_last_segment() {
        let w = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(base_type_matches(&w(&["I*"]), "godot::classes::INode2D"));
        assert!(!base_type_matches(&w(&["I*"]), "Iterator"));
        assert!(base_type_matches(
            &w(&["*::Service"]),
            "PredictionService::Service"
        ));
        assert!(!base_type_matches(&w(&["*::Service"]), "Service"));
        assert!(base_type_matches(&w(&["Plugin"]), "bevy::app::Plugin"));
    }

    fn rust_facts() -> FileFacts {
        FileFacts::new(FileId::new(0), PathBuf::from("src/lib.rs"), "rust")
    }

    #[test]
    fn path_qualified_rust_test_attributes_enter_through_one_harness_node() {
        let mut a = node(0, "c::t::a", "a", "rust");
        a.attributes = vec!["#[ntex::test]".into()];
        let mut b = node(1, "c::t::b", "b", "rust");
        b.attributes = vec!["#[crate::rt_test]".into()];
        let mut w = node(2, "c::t::w", "w", "rust");
        w.attributes = vec!["#[wasm_bindgen_test]".into()];
        // Near misses: a `test`-named helper with no attribute, and
        // `#[cfg(test)]`, which gates compilation and runs nothing.
        let helper = node(3, "c::t::helper_test_data", "helper_test_data", "rust");
        let mut gated = node(4, "c::t::gated", "gated", "rust");
        gated.attributes = vec!["#[cfg(test)]".into()];
        let g = graph_with(vec![a, b, w, helper, gated]);
        let out = detect(&g, &[rust_facts()], &[]);
        let ids: Vec<u32> = out
            .entries
            .iter()
            .filter(|e| e.framework == "cargo-test")
            .map(|e| e.target.as_u32())
            .collect();
        assert_eq!(ids, vec![0, 1, 2], "{:?}", out.entries);
        let names: BTreeSet<String> = out.entries.iter().map(|e| e.node_name()).collect();
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            vec!["<framework-entry>::test::cargo-test".to_string()]
        );
    }

    #[test]
    fn a_pymethods_block_exposes_its_members_and_a_plain_impl_does_not() {
        let mut f = rust_facts();
        f.attributed_containers.push(cgg_core::AttributedContainer {
            start_byte: 100,
            end_byte: 200,
            attributes: vec!["#[pymethods]".into()],
            owner: String::new(),
        });
        let mut inside = node(0, "c::It::__next__", "__next__", "rust");
        (inside.start_byte, inside.end_byte) = (120, 150);
        let mut outside = node(1, "c::It::helper", "helper", "rust");
        (outside.start_byte, outside.end_byte) = (300, 350);
        let out = detect(&graph_with(vec![inside, outside]), &[f], &[]);
        let ids: Vec<u32> = out.entries.iter().map(|e| e.target.as_u32()).collect();
        assert_eq!(ids, vec![0], "{:?}", out.entries);
        assert_eq!(out.entries[0].framework, "ffi-export");
    }

    #[test]
    fn a_harness_name_counts_only_in_a_test_file_or_one_importing_the_harness() {
        let t = node(0, "x.TestFoo", "TestFoo", "go");
        let mut other = node(1, "y.TestServer", "TestServer", "go");
        other.file = FileId::new(1);
        let mut helper = node(2, "z.TestHelper", "TestHelper", "go");
        helper.file = FileId::new(2);
        let mut bare = node(3, "x.Test", "Test", "go");
        bare.start_byte = 500;
        let mut g = graph_with(vec![t, other, helper, bare]);
        if let Some(f) = g.files.get_mut(&FileId::new(0)) {
            f.path = PathBuf::from("x_test.go");
        }
        for (id, path) in [(1, "y_test.go"), (2, "z.go")] {
            g.add_file(cgg_core::graph::FileRecord {
                id: FileId::new(id),
                path: PathBuf::from(path),
                language: "go".into(),
                ..Default::default()
            });
        }
        // File 0 imports `testing`; file 1 imports nothing, so a
        // `TestServer` there is a coincidence of naming; file 2 imports
        // `testing` but `go test` never reads a file not named `_test.go`.
        let f0 = facts_with_import("go", "x_test.go", "testing");
        let f1 = FileFacts::new(FileId::new(1), PathBuf::from("y_test.go"), "go");
        let mut f2 = facts_with_import("go", "z.go", "testing");
        f2.file = FileId::new(2);
        let out = detect(&g, &[f0, f1, f2], &[]);
        let ids: BTreeSet<u32> = out.entries.iter().map(|e| e.target.as_u32()).collect();
        assert_eq!(ids, BTreeSet::from([0, 3]), "{:?}", out.entries);
    }

    // WS20 gap 21: gtest's TEST bodies (parsed as functions named for
    // the macro) and fixture hooks, and libFuzzer's engine entry point.
    #[test]
    fn gtest_cases_fixture_hooks_and_libfuzzer_entries() {
        let mut f = facts_with_import("cpp", "foo_test.cc", "gtest/gtest.h");
        let mut nodes = Vec::new();
        for (i, (qn, name, bases)) in [
            ("TEST", "TEST", vec![]),
            ("Fix::SetUp", "SetUp", vec!["testing::Test".to_string()]),
            ("Fix::helper", "helper", vec!["testing::Test".to_string()]),
            // Near miss: `SetUp` on a class with no gtest base.
            ("Other::SetUp", "SetUp", vec!["Widget".to_string()]),
            // Near miss: a lowercase `test` (a SFINAE probe) is not `TEST`.
            ("is_map::test", "test", vec![]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut n = node(i as u32, qn, name, "cpp");
            n.start_byte = i as u32 * 10;
            f.definitions.push(DefRecord {
                simple_name: name.into(),
                qualified_name: qn.into(),
                start_byte: n.start_byte,
                base_types: bases,
                ..Default::default()
            });
            nodes.push(n);
        }
        let out = detect(&graph_with(nodes), &[f], &[]);
        let got: Vec<(u32, &str)> = out
            .entries
            .iter()
            .map(|e| (e.target.as_u32(), e.framework.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![(0, "gtest"), (1, "gtest-fixture")],
            "{:?}",
            out.entries
        );

        // libFuzzer: no include names the engine; the defined hook does.
        let mut f = FileFacts::new(FileId::new(0), PathBuf::from("fuzz.c"), "c");
        let mut nodes = Vec::new();
        for (i, name) in ["LLVMFuzzerTestOneInput", "parse"].iter().enumerate() {
            let mut n = node(i as u32, name, name, "c");
            n.start_byte = i as u32 * 10;
            f.definitions.push(DefRecord {
                simple_name: name.to_string(),
                qualified_name: name.to_string(),
                start_byte: n.start_byte,
                ..Default::default()
            });
            nodes.push(n);
        }
        let out = detect(&graph_with(nodes), &[f], &[]);
        let got: Vec<(u32, &str)> = out
            .entries
            .iter()
            .map(|e| (e.target.as_u32(), e.framework.as_str()))
            .collect();
        assert_eq!(got, vec![(0, "libfuzzer")], "{:?}", out.entries);
    }

    fn test_class(lang: &str, path: &str, import: &str) -> (Graph, Vec<FileFacts>) {
        let mut f = facts_with_import(lang, path, import);
        let mut nodes = Vec::new();
        for (i, name) in ["test_a", "helper"].iter().enumerate() {
            let mut n = node(i as u32, &format!("m.T.{name}"), name, lang);
            n.start_byte = i as u32 * 10;
            f.definitions.push(DefRecord {
                simple_name: name.to_string(),
                qualified_name: format!("m.T.{name}"),
                start_byte: n.start_byte,
                base_types: vec!["TestCase".into()],
                ..Default::default()
            });
            nodes.push(n);
        }
        (graph_with(nodes), vec![f])
    }

    // A test class's case enters through the harness node; its helper is
    // a test root mark in Python (resolved weakly through `self`), and
    // nothing at all in Java, where an unused helper stays reportable.
    #[test]
    fn test_class_helpers_are_test_roots_only_in_dynamic_languages() {
        let (g, f) = test_class("python", "m.py", "unittest");
        let out = detect(&g, &f, &[]);
        let got: Vec<(u32, bool)> = out
            .entries
            .iter()
            .map(|e| (e.target.as_u32(), e.node))
            .collect();
        assert_eq!(got, vec![(0, true), (1, false)], "{:?}", out.entries);

        let (g, f) = test_class("java", "T.java", "junit.framework.TestCase");
        let out = detect(&g, &f, &[]);
        let got: Vec<u32> = out.entries.iter().map(|e| e.target.as_u32()).collect();
        assert_eq!(got, vec![0], "{:?}", out.entries);
    }

    #[test]
    fn a_xaml_binding_enters_its_handler_keyed_by_the_event() {
        let mut f =
            FileFacts::new(FileId::new(0), PathBuf::from("Main.xaml.cs"), "csharp");
        f.markup_bindings.push(cgg_core::MarkupBinding {
            kind: "xaml".into(),
            event: "Click".into(),
            handler: "OnSave".into(),
            line: 3,
        });
        let h = node(0, "App.Main.OnSave", "OnSave", "csharp");
        let other = node(1, "App.Main.OnLoad", "OnLoad", "csharp");
        let out = detect(&graph_with(vec![h, other]), &[f], &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        assert_eq!(
            out.entries[0].node_name(),
            "<framework-entry>::ui::xaml::Click"
        );
    }

    #[test]
    fn undetected_frameworks_contribute_nothing() {
        // A Python file with a `route` decorator but no Flask import is
        // not a Flask app. Without this gate every decorator named
        // `route` in every codebase becomes attack surface.
        let mut n = node(0, "svc.list_users", "list_users", "python");
        n.attributes = vec!["@route('/users')".into()];
        let g = graph_with(vec![n]);
        let facts = vec![facts_with_import("python", "svc.py", "os")];
        let out = detect(&g, &facts, &[]);
        assert!(out.entries.is_empty(), "{:?}", out.entries);
    }

    #[test]
    fn a_flask_route_becomes_a_network_entry() {
        let mut n = node(0, "svc.list_users", "list_users", "python");
        n.attributes = vec!["@app.route(\"/users\")".into()];
        let g = graph_with(vec![n]);
        let facts = vec![facts_with_import("python", "svc.py", "flask")];
        let out = detect(&g, &facts, &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        let e = &out.entries[0];
        assert_eq!(e.framework, "flask");
        assert_eq!(e.kind, TrustKind::Network);
        assert_eq!(e.shape, EntryShape::Attribute);
        assert_eq!(
            e.node_name(),
            "<framework-entry>::network::flask::route(\"/users\")"
        );
        assert_eq!(out.coverage.network_entries(), 1);
    }

    // A tool entry is named by what the model calls it, never by the
    // first string argument: rmcp's `#[tool(description = "…")]` named
    // every legba tool after its description.
    #[test]
    fn a_tool_entry_is_named_by_the_tool_not_its_description() {
        let mut a = node(0, "Server::scan_ports", "scan_ports", "rust");
        a.attributes = vec!["#[tool(description = \"Scan the given ports\")]".into()];
        let mut b = node(1, "Server::fetch", "fetch", "rust");
        b.attributes =
            vec!["#[tool(name = \"http_get\", description = \"Fetch a URL\")]".into()];
        let mut c = node(2, "Server::ping", "ping", "rust");
        c.attributes = vec!["#[prompt(\"health check please\")]".into()];
        let g = graph_with(vec![a, b, c]);
        let facts = vec![facts_with_import("rust", "src/server.rs", "rmcp")];
        let out = detect(&g, &facts, &[]);
        let mut names: Vec<String> = out.entries.iter().map(|e| e.node_name()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "<framework-entry>::tool::rmcp::http_get",
                "<framework-entry>::tool::rmcp::ping",
                "<framework-entry>::tool::rmcp::scan_ports",
            ]
        );
        assert!(out.entries.iter().all(|e| e.kind == TrustKind::Tool));
    }

    #[test]
    fn tool_names_come_from_keys_then_name_shaped_positionals() {
        assert_eq!(
            attribute_keyed_name("@mcp.tool(name=\"search\", description=\"d\")"),
            Some("search".into())
        );
        assert_eq!(
            attribute_keyed_name("@Tool({ name: 'search', description: 'x y' })"),
            Some("search".into())
        );
        assert_eq!(
            attribute_keyed_name("[McpServerTool(Name = \"get_x\")]"),
            Some("get_x".into())
        );
        assert_eq!(attribute_keyed_name("@Tool(\"Returns x\")"), None);
        assert_eq!(
            attribute_positional_string("@Tool(value = \"Returns x\", name = \"n\")"),
            Some("Returns x".into())
        );
        assert_eq!(
            attribute_positional_string("@mcp.resource(\"config://app/{id}\")"),
            Some("config://app/{id}".into())
        );
        // A description or a model id never names the tool.
        assert_eq!(tool_route("", "Returns the weather", "weather"), "weather");
        assert_eq!(tool_route("", "openai:gpt-4o", "agent"), "agent");
        assert_eq!(tool_route("", "get_weather", "handler"), "get_weather");
        assert_eq!(tool_route("lookup", "get_weather", "h"), "lookup");
        assert_eq!(tool_route("", "config://app", "h"), "config://app");
        assert_eq!(
            tool_owner_route("tools.search.SearchTool._run"),
            "SearchTool"
        );
    }

    // A registrar's `name=` / options-object `name` (`RefRecord::name_arg`)
    // names a tool handed over by value; an inline closure without one
    // keeps its positional name, never its synthesized `handler_at_N`.
    #[test]
    fn a_tool_registrar_is_named_by_its_name_argument() {
        let h = node(0, "srv.lookup", "lookup", "python");
        let mut closure = node(1, "srv.handler_at_9", "handler_at_9", "python");
        closure.synthetic = false;
        let g = graph_with(vec![h, closure]);
        let mut f = facts_with_import("python", "srv.py", "mytools");
        f.references.push(RefRecord {
            name: "lookup".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 4,
            site_byte: 40,
            context: "server.add_tool".into(),
            route: "Look things up".into(),
            name_arg: "kb_lookup".into(),
            ..Default::default()
        });
        f.references.push(RefRecord {
            name: "handler_at_9".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 9,
            site_byte: 90,
            context: "server.add_tool".into(),
            route: "get_weather".into(),
            ..Default::default()
        });
        let rule = FrameworkRule {
            id: "mytools".into(),
            language: "python".into(),
            kind: TrustKind::Tool,
            detect: vec!["mytools".into()],
            registrars: vec!["add_tool".into()],
            node: true,
            ..Default::default()
        };
        let out = detect(&g, &[f], &[rule]);
        let mut names: Vec<String> = out.entries.iter().map(|e| e.node_name()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "<framework-entry>::tool::mytools::get_weather",
                "<framework-entry>::tool::mytools::kb_lookup",
            ]
        );
    }

    #[test]
    fn coverage_reports_a_detected_framework_it_cannot_enumerate() {
        // The single most important test in the set: a framework cgg
        // sees but cannot read must be NAMED, not silently counted as
        // zero. Otherwise "0 network entries" reads as "this app has no
        // attack surface".
        let g = graph_with(vec![node(0, "app.Handler", "Handler", "javascript")]);
        let facts = vec![facts_with_import("javascript", "page.js", "next")];
        let out = detect(&g, &facts, &[]);
        assert!(out.entries.is_empty());
        let seen: Vec<&str> = out
            .coverage
            .seen_no_rules
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert!(seen.contains(&"nextjs"), "{:?}", out.coverage.seen_no_rules);
        let text = out.coverage.render_text();
        assert!(text.contains("nextjs"), "{text}");
        assert!(text.contains("entries NOT enumerated"), "{text}");
    }

    #[test]
    fn a_recognised_framework_with_zero_entries_is_reported_as_a_gap() {
        // "flask (network, 0 entries)" reads as "this app has no
        // routes". It has to move to the gap list instead.
        let g = graph_with(vec![node(0, "svc.helper", "helper", "python")]);
        let facts = vec![facts_with_import("python", "svc.py", "flask")];
        let out = detect(&g, &facts, &[]);
        assert!(out.coverage.recognised.is_empty());
        assert_eq!(out.coverage.seen_no_rules.len(), 1);
        assert!(
            out.coverage.seen_no_rules[0]
                .reason
                .contains("no entry point matched")
        );
    }

    #[test]
    fn languages_with_no_rules_at_all_are_disclosed() {
        // Uses a language with no rule in the table. Fortran served here
        // until it gained one; if this fails because `verilog` gains a
        // rule, pick another language with none rather than weakening
        // the assertion — the disclosure is the thing being tested.
        let g = graph_with(vec![node(0, "top", "top", "verilog")]);
        let facts = vec![FileFacts::new(
            FileId::new(0),
            PathBuf::from("top.v"),
            "verilog",
        )];
        let out = detect(&g, &facts, &[]);
        assert_eq!(out.coverage.no_markers.len(), 1);
        assert_eq!(out.coverage.no_markers[0].language, "verilog");
        assert!(out.coverage.render_text().contains("verilog"));
    }

    #[test]
    fn base_type_lifecycle_entries_mark_a_root_without_minting_a_node() {
        // §8: a `torch:Module.forward` node per model is visually
        // useless, so the entry exists but mints nothing.
        let mut n = node(0, "model.Encoder.forward", "forward", "python");
        n.file = FileId::new(0);
        n.start_byte = 100;
        let g = graph_with(vec![n]);
        let mut f = facts_with_import("python", "model.py", "torch.nn");
        f.definitions.push(DefRecord {
            simple_name: "forward".into(),
            qualified_name: "model.Encoder.forward".into(),
            start_byte: 100,
            base_types: vec!["nn.Module".into()],
            ..Default::default()
        });
        let out = detect(&g, &f_vec(f), &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        assert!(
            !out.entries[0].node,
            "lifecycle entries must not mint nodes"
        );
        assert_eq!(out.coverage.root_marks_only, 1);
        assert_eq!(out.coverage.nodes_minted, 0);
    }

    fn f_vec(f: FileFacts) -> Vec<FileFacts> {
        vec![f]
    }

    #[test]
    fn a_registrar_binds_the_handler_named_in_argument_position() {
        let mut handler = node(0, "app.listUsers", "listUsers", "javascript");
        handler.file = FileId::new(0);
        let g = graph_with(vec![handler]);
        let mut f = facts_with_import("javascript", "app.js", "express");
        f.references.push(RefRecord {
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
            name: "listUsers".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 4,
            site_byte: 40,
            context: "app.get".into(),
            route: "/users".into(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
        let out = detect(&g, &f_vec(f), &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        assert_eq!(out.entries[0].shape, EntryShape::Registrar);
        assert_eq!(
            out.entries[0].node_name(),
            "<framework-entry>::network::express::get(\"/users\")"
        );
    }

    #[test]
    fn an_ambiguous_verb_on_a_receiver_needs_an_identity() {
        // `crate_ids.get(name)` inside a project that uses axum is a map
        // lookup, not a route. Detection gates the rule to axum users;
        // inside such a project only corroboration separates the two.
        let mut handler = node(0, "crate::name", "name", "rust");
        handler.file = FileId::new(0);
        let g = graph_with(vec![handler]);

        let mut bare = facts_with_import("rust", "s.rs", "axum");
        bare.references.push(RefRecord {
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
            name: "name".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 3,
            site_byte: 30,
            context: "crate_ids.get".into(),
            route: String::new(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
        assert!(detect(&g, &f_vec(bare), &[]).entries.is_empty());

        // axum's own `get(handler)` is a free function — receiver-less,
        // so it needs no route of its own.
        let mut free = facts_with_import("rust", "s.rs", "axum");
        free.references.push(RefRecord {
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
            name: "name".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 3,
            site_byte: 30,
            context: "get".into(),
            route: "/api/x".into(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
        assert_eq!(detect(&g, &f_vec(free), &[]).entries.len(), 1);
    }

    #[test]
    fn string_targets_are_opt_in_per_rule() {
        // `session.get("user_id")` must not become a route just because
        // some callable in the project is named `user_id`. Only
        // frameworks that really route by string decode one.
        let mut handler = node(0, "crate::user_id", "user_id", "rust");
        handler.file = FileId::new(0);
        let g = graph_with(vec![handler]);
        let mut f = facts_with_import("rust", "s.rs", "axum");
        f.references.push(RefRecord {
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
            name: "user_id".into(),
            receiver_hint: STRING_REF_HINT.to_string(),
            site_line: 3,
            site_byte: 30,
            context: "session.get".into(),
            route: "user_id".into(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
        assert!(detect(&g, &f_vec(f), &[]).entries.is_empty());
        // Rails, which does route by string, keeps the behaviour.
        assert!(
            rules::builtin()
                .iter()
                .any(|r| r.id == "rails" && r.string_targets)
        );
        assert!(
            rules::builtin()
                .iter()
                .any(|r| r.id == "axum" && !r.string_targets)
        );
    }

    #[test]
    fn a_marker_only_rule_is_not_detected_without_its_marker() {
        // CUDA has no import to gate on, so it used to count as
        // "detected" in every repository containing a C++ file and be
        // reported as a coverage gap in all of them.
        let g = graph_with(vec![node(0, "plain", "plain", "cpp")]);
        let facts = vec![FileFacts::new(
            FileId::new(0),
            PathBuf::from("a.cpp"),
            "cpp",
        )];
        let out = detect(&g, &facts, &[]);
        assert!(
            out.coverage.seen_no_rules.iter().all(|f| f.id != "cuda"),
            "{:?}",
            out.coverage
        );
    }

    #[test]
    fn a_registrar_naming_nothing_visible_is_dropped_not_guessed() {
        let g = graph_with(vec![node(0, "app.other", "other", "javascript")]);
        let mut f = facts_with_import("javascript", "app.js", "express");
        f.references.push(RefRecord {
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
            name: "listUsers".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 4,
            site_byte: 40,
            context: "app.get".into(),
            route: "/users".into(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
        let out = detect(&g, &f_vec(f), &[]);
        assert!(out.entries.is_empty());
    }

    #[test]
    fn value_ref_registrar_prefers_handler_on_enclosing_class() {
        // Two widgets both define `on_mouse_pos`. Bare-name lookup in
        // the same file would pick whichever was inserted first (B);
        // the bind site is inside A's `__init__`, so A must win.
        let mut a_init = node(0, "ui.A.__init__", "__init__", "python");
        a_init.start_byte = 0;
        a_init.end_byte = 50;
        let mut b_handler = node(1, "ui.B.on_mouse_pos", "on_mouse_pos", "python");
        b_handler.start_byte = 100;
        b_handler.end_byte = 130;
        let mut a_handler = node(2, "ui.A.on_mouse_pos", "on_mouse_pos", "python");
        a_handler.start_byte = 60;
        a_handler.end_byte = 90;
        let g = graph_with(vec![a_init, b_handler, a_handler]);

        let mut f = facts_with_import("python", "ui.py", "kivy");
        f.references.push(RefRecord {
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
            name: "on_mouse_pos".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 4,
            site_byte: 20,
            context: "self.bind".into(),
            route: String::new(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
        let out = detect(&g, &f_vec(f), &[]);
        let names: Vec<&str> =
            out.entries.iter().map(|e| e.target_name.as_str()).collect();
        assert!(
            names.contains(&"ui.A.on_mouse_pos"),
            "bind inside A should resolve to A.on_mouse_pos, got {names:?}"
        );
        assert!(
            !names.contains(&"ui.B.on_mouse_pos"),
            "must not steal B.on_mouse_pos: {names:?}"
        );
    }

    #[test]
    fn rails_string_routing_decodes_to_a_controller_action() {
        assert_eq!(
            decode_string_target("photos#index", "ruby"),
            Some((Some("PhotosController".into()), "index".into()))
        );
        assert_eq!(
            decode_string_target("admin/blog_posts#show", "ruby"),
            Some((Some("BlogPostsController".into()), "show".into()))
        );
    }

    #[test]
    fn laravel_string_and_array_targets_decode() {
        assert_eq!(
            decode_string_target("App\\Http\\Controllers\\UserController@index", "php"),
            Some((Some("UserController".into()), "index".into()))
        );
        assert_eq!(
            decode_string_target("UserController::store", "php"),
            Some((Some("UserController".into()), "store".into()))
        );
    }

    #[test]
    fn a_string_that_names_nothing_callable_decodes_to_nothing() {
        // §8: string routing may lower confidence; it must never
        // manufacture an edge.
        assert_eq!(decode_string_target("/users/:id", "ruby"), None);
        assert_eq!(decode_string_target("", "php"), None);
        assert_eq!(decode_string_target("a b c", "ruby"), None);
    }

    #[test]
    fn lambda_handler_paths_decode_to_module_and_function() {
        // How every AWS runtime names a handler: in a CDK stack, a SAM
        // template and serverless.yml alike.
        assert_eq!(
            decode_string_target("app.lambda_handler", "python"),
            Some((Some("app".into()), "lambda_handler".into()))
        );
        // serverless.yml writes the module as a path.
        assert_eq!(
            decode_string_target("src/handlers/user.create", "python"),
            Some((Some("user".into()), "create".into()))
        );
        assert_eq!(
            decode_string_target("orders.processOrder", "typescript"),
            Some((Some("orders".into()), "processOrder".into()))
        );
    }

    #[test]
    fn a_path_without_a_dotted_tail_is_not_a_handler() {
        // The directory prefix is only stripped when what remains still
        // carries a dot. Otherwise `"application/json"` — a content type
        // sitting in some registrar's argument list — would become a
        // claim on any callable named `json`.
        assert_eq!(decode_string_target("application/json", "typescript"), None);
        assert_eq!(decode_string_target("text/html", "python"), None);
        // A dotted string whose halves are not identifiers stays out.
        assert_eq!(decode_string_target("v1.2.3", "python"), None);
        assert_eq!(decode_string_target("index.html", "python"), None);
    }

    #[test]
    fn duplicate_matches_on_one_handler_collapse_to_the_strongest() {
        let mut a = FrameworkEntry {
            framework: "flask".into(),
            kind: TrustKind::Network,
            shape: EntryShape::BaseType,
            route: String::new(),
            target: CallableId::new(7),
            target_name: "x".into(),
            evidence: "loose".into(),
            file: FileId::new(0),
            site_line: 1,
            node: true,
        };
        let mut b = a.clone();
        b.shape = EntryShape::Attribute;
        b.route = "get(\"/x\")".into();
        b.evidence = "precise".into();
        let mut v = vec![a.clone(), b];
        dedup(&mut v, &Graph::new());
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].shape, EntryShape::Attribute);
        // And an unrelated target survives alongside it.
        a.target = CallableId::new(8);
        let mut v2 = vec![v[0].clone(), a];
        dedup(&mut v2, &Graph::new());
        assert_eq!(v2.len(), 2);
    }

    // A route registered on a test fixture keeps its route entry: the
    // harness entry describes a different origin and must not evict it.
    #[test]
    fn a_harness_entry_does_not_evict_a_route_on_the_same_target() {
        let route = FrameworkEntry {
            framework: "falcon".into(),
            kind: TrustKind::Network,
            shape: EntryShape::Registrar,
            route: "add_route(\"/x\")".into(),
            target: CallableId::new(7),
            target_name: "t.resource".into(),
            evidence: "registrar".into(),
            file: FileId::new(0),
            site_line: 1,
            node: true,
        };
        let mut harness = route.clone();
        harness.framework = "pytest".into();
        harness.kind = TrustKind::Test;
        harness.shape = EntryShape::Attribute;
        harness.route = String::new();
        let mut v = vec![route, harness];
        dedup(&mut v, &Graph::new());
        let got: Vec<&str> = v.iter().map(|e| e.framework.as_str()).collect();
        assert_eq!(got.len(), 2, "{got:?}");
    }

    // A route-less decorator over a routed view merges into the route of
    // its own framework, and evicts no other framework's route.
    #[test]
    fn a_route_less_attribute_does_not_evict_a_route() {
        let route = FrameworkEntry {
            framework: "django".into(),
            kind: TrustKind::Network,
            shape: EntryShape::Registrar,
            route: "path(\"x/\")".into(),
            target: CallableId::new(7),
            target_name: "views.v".into(),
            evidence: "registrar".into(),
            file: FileId::new(0),
            site_line: 1,
            node: true,
        };
        let mut deco = route.clone();
        deco.shape = EntryShape::Attribute;
        deco.route = String::new();
        let mut v = vec![route.clone(), deco.clone()];
        dedup(&mut v, &Graph::new());
        let got: Vec<&str> = v.iter().map(|e| e.route.as_str()).collect();
        assert_eq!(got, ["path(\"x/\")"]);
        let mut other = deco;
        other.framework = "celery".into();
        let mut v = vec![route.clone(), other];
        dedup(&mut v, &Graph::new());
        assert_eq!(v.len(), 2, "{v:?}");
        // A base-type entry beside a route of its framework at the same
        // rank (a router's viewset method) merges too.
        let mut routed = route;
        routed.shape = EntryShape::BaseType;
        let mut bare = routed.clone();
        bare.route = String::new();
        let mut v = vec![routed, bare];
        dedup(&mut v, &Graph::new());
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(!v[0].route.is_empty());
    }

    #[test]
    fn user_rules_cover_a_framework_cgg_does_not_know() {
        let mut n = node(0, "svc.handle", "handle", "python");
        n.attributes = vec!["@myfw.endpoint(\"/z\")".into()];
        let g = graph_with(vec![n]);
        let facts = vec![facts_with_import("python", "svc.py", "myfw")];
        let user = vec![FrameworkRule {
            id: "myfw".into(),
            language: "python".into(),
            kind: TrustKind::Network,
            detect: vec!["myfw".into()],
            attributes: vec!["endpoint".into()],
            node: true,
            ..Default::default()
        }];
        let out = detect(&g, &facts, &user);
        assert_eq!(out.entries.len(), 1);
        assert_eq!(
            out.entries[0].node_name(),
            "<framework-entry>::network::myfw::endpoint(\"/z\")"
        );
    }

    #[test]
    fn a_framework_contract_is_found_through_the_inheritance_chain() {
        // Real applications never inherit the framework base directly:
        // NetBox writes `class CircuitListView(generic.ObjectListView)`
        // and only three levels up does anything name Django's `View`.
        // Matching immediate bases alone missed half its views.
        let mut leaf = node(0, "app.CircuitListView.get", "get", "python");
        leaf.file = FileId::new(0);
        leaf.start_byte = 100;
        let g = graph_with(vec![leaf]);

        let mut f = facts_with_import("python", "views.py", "django");
        f.definitions.push(DefRecord {
            simple_name: "get".into(),
            qualified_name: "app.CircuitListView.get".into(),
            start_byte: 100,
            base_types: vec!["generic.ObjectListView".into()],
            ..Default::default()
        });
        // The intermediate link, declared elsewhere in the project.
        f.definitions.push(DefRecord {
            simple_name: "setup".into(),
            qualified_name: "generic.ObjectListView.setup".into(),
            start_byte: 200,
            base_types: vec!["View".into()],
            ..Default::default()
        });
        let out = detect(&g, &f_vec(f), &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        assert_eq!(out.entries[0].shape, EntryShape::BaseType);
    }

    // A service provider's `configure(ServiceRegistration)` carries no
    // annotation; the contract it implements is the evidence. The same
    // name on a class outside the contract stays reportable.
    #[test]
    fn a_service_provider_contract_roots_configure_only() {
        let mut hook = node(0, "g.ScopeServices.configure", "configure", "java");
        hook.start_byte = 100;
        let mut other = node(1, "g.Plain.configure", "configure", "java");
        other.start_byte = 300;
        let g = graph_with(vec![hook, other]);
        let mut f =
            facts_with_import("java", "S.java", "org.gradle.internal.service.Provides");
        f.definitions.push(DefRecord {
            simple_name: "configure".into(),
            qualified_name: "g.ScopeServices.configure".into(),
            start_byte: 100,
            base_types: vec!["ServiceRegistrationProvider".into()],
            ..Default::default()
        });
        let out = detect(&g, &[f], &[]);
        assert_eq!(rooted(&out), vec!["g.ScopeServices.configure".to_string()]);
    }

    #[test]
    fn a_cyclic_base_chain_terminates() {
        let mut map: HashMap<String, Vec<OwnerBases>> = HashMap::new();
        map.insert(
            "A".to_string(),
            vec![("A".to_string(), vec!["B".to_string()], FileId::new(0))],
        );
        map.insert(
            "B".to_string(),
            vec![("B".to_string(), vec!["A".to_string()], FileId::new(0))],
        );
        // Two classes naming each other: must return rather than spin.
        assert_eq!(
            find_in_base_chain(
                &["A".to_string()],
                "",
                FileId::new(0),
                &map,
                &["Nope".to_string()],
                false,
                &|_, _| true
            ),
            None
        );
    }

    #[test]
    fn a_qualified_base_does_not_walk_into_a_same_named_type_of_another_namespace() {
        let mut map: HashMap<String, Vec<OwnerBases>> = HashMap::new();
        map.insert(
            "Base".to_string(),
            vec![(
                "Mastodon::CLI::Base".to_string(),
                vec!["Thor".to_string()],
                FileId::new(0),
            )],
        );
        map.insert(
            "ApplicationRecord".to_string(),
            vec![(
                "ApplicationRecord".to_string(),
                vec!["ActiveRecord::Base".to_string()],
                FileId::new(0),
            )],
        );
        let thor = ["Thor".to_string()];
        // `Account < ApplicationRecord < ActiveRecord::Base` is no command.
        assert_eq!(
            find_in_base_chain(
                &["ApplicationRecord".to_string()],
                "Account",
                FileId::new(0),
                &map,
                &thor,
                false,
                &|_, _| true
            ),
            None
        );
        // A bare or matching qualifier still reaches it, and a dotted
        // qualifier is a module alias, never a contradiction.
        assert_eq!(
            find_in_base_chain(
                &["views.Base".to_string()],
                "x.Y",
                FileId::new(0),
                &map,
                &thor,
                false,
                &|_, _| true
            ),
            Some("Thor".to_string())
        );
        assert_eq!(
            find_in_base_chain(
                &["Base".to_string()],
                "Mastodon::CLI::Accounts",
                FileId::new(0),
                &map,
                &thor,
                true,
                &|_, _| true
            ),
            Some("Thor".to_string())
        );
        // Ruby reads a bare `Base` through the enclosing modules only:
        // inside `Chewy::Strategy` it is not `Mastodon::CLI::Base`.
        assert_eq!(
            find_in_base_chain(
                &["Base".to_string()],
                "Chewy::Strategy::Mastodon",
                FileId::new(0),
                &map,
                &thor,
                true,
                &|_, _| true
            ),
            None
        );
        assert_eq!(
            find_in_base_chain(
                &["CLI::Base".to_string()],
                "Mastodon::X",
                FileId::new(0),
                &map,
                &thor,
                false,
                &|_, _| true
            ),
            Some("Thor".to_string())
        );
    }

    #[test]
    fn a_bare_base_prefers_the_type_in_the_nearest_namespace() {
        let mut map: HashMap<String, Vec<OwnerBases>> = HashMap::new();
        map.insert(
            "Base".to_string(),
            vec![
                (
                    "Admin::Base".to_string(),
                    vec!["Thor".to_string()],
                    FileId::new(0),
                ),
                (
                    "Api::Base".to_string(),
                    vec!["Grape::API".to_string()],
                    FileId::new(0),
                ),
                ("Base".to_string(), vec!["Thor".to_string()], FileId::new(0)),
            ],
        );
        let thor = ["Thor".to_string()];
        // Lexically (Ruby), `Base` inside `Api` is `Api::Base`.
        assert_eq!(
            find_in_base_chain(
                &["Base".to_string()],
                "Api::Users",
                FileId::new(0),
                &map,
                &thor,
                true,
                &|_, _| true
            ),
            None
        );
        assert_eq!(
            find_in_base_chain(
                &["Base".to_string()],
                "Admin::Users",
                FileId::new(0),
                &map,
                &thor,
                true,
                &|_, _| true
            ),
            Some("Thor".to_string())
        );
    }

    #[test]
    fn a_bare_base_shared_by_several_types_walks_each_where_lookup_is_not_lexical() {
        // PHP: `Tests\HttpClientTestCase extends BaseHttpClientTestCase`
        // (a `use … as` alias) and `Contracts\HttpClientTestCase extends
        // TestCase`. Keeping only one copy lost every test of the other.
        let mut map: HashMap<String, Vec<OwnerBases>> = HashMap::new();
        map.insert(
            "HttpClientTestCase".to_string(),
            vec![
                (
                    "Contracts\\HttpClientTestCase".to_string(),
                    vec!["TestCase".to_string()],
                    FileId::new(0),
                ),
                (
                    "Tests\\HttpClientTestCase".to_string(),
                    vec!["BaseHttpClientTestCase".to_string()],
                    FileId::new(0),
                ),
            ],
        );
        assert_eq!(
            find_in_base_chain(
                &["HttpClientTestCase".to_string()],
                "Tests\\AmpHttpClientTest",
                FileId::new(0),
                &map,
                &["TestCase".to_string()],
                false,
                &|_, _| true
            ),
            Some("TestCase".to_string())
        );
    }

    #[test]
    fn a_worker_module_path_resolves_relative_to_the_registering_file() {
        let mut g = Graph::default();
        g.add_file(cgg_core::graph::FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("src/queue.js"),
            language: "javascript".into(),
            ..Default::default()
        });
        g.add_file(cgg_core::graph::FileRecord {
            id: FileId::new(1),
            path: PathBuf::from("src/jobs/resize.js"),
            language: "javascript".into(),
            ..Default::default()
        });
        assert_eq!(
            resolve_module_path(&g, FileId::new(0), "./jobs/resize.js"),
            Some(FileId::new(1))
        );
        // Extension-less specifiers resolve too.
        assert_eq!(
            resolve_module_path(&g, FileId::new(0), "./jobs/resize"),
            Some(FileId::new(1))
        );
        // `..` is normalized textually — the file need not exist on disk.
        assert_eq!(
            resolve_module_path(&g, FileId::new(1), "../queue.js"),
            Some(FileId::new(0))
        );
        // A bare package name is a dependency, not a worker module.
        // Resolving one would claim third-party code as an entry point.
        assert_eq!(resolve_module_path(&g, FileId::new(0), "bullmq"), None);
        assert_eq!(
            resolve_module_path(&g, FileId::new(0), "./missing.js"),
            None
        );
    }

    #[test]
    fn a_cuda_kernel_is_an_entry_point_without_any_import() {
        // §8: the grammar cannot parse `saxpy<<<a,b>>>(args)`, so the
        // launch produces no edge and the kernel reads as dead. The
        // qualifier is the evidence, so this rule needs no import gate.
        let mut n = node(0, "saxpy", "saxpy", "cpp");
        n.attributes = vec!["__global__".into()];
        let g = graph_with(vec![n]);
        let facts = vec![FileFacts::new(FileId::new(0), PathBuf::from("k.cu"), "cpp")];
        let out = detect(&g, &facts, &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        assert_eq!(out.entries[0].framework, "cuda");
        assert_eq!(out.entries[0].kind, TrustKind::Lifecycle);
    }

    #[test]
    fn go_servehttp_is_recognised_without_any_implements_declaration() {
        // Go interfaces are structural, so this is the only shape
        // available — and it is precisely the false positive the
        // design's measurement recorded.
        let g = graph_with(vec![node(0, "main.Handler.ServeHTTP", "ServeHTTP", "go")]);
        let facts = vec![facts_with_import("go", "main.go", "net/http")];
        let out = detect(&g, &facts, &[]);
        assert_eq!(out.entries.len(), 1, "{:?}", out.entries);
        assert_eq!(out.entries[0].framework, "net-http");
        assert_eq!(out.entries[0].kind, TrustKind::Network);
    }

    #[test]
    fn observer_callback_matches_a_declared_property_field() {
        // `text = StringProperty('')` at class level → `on_text` is a
        // framework-invoked observer. The Python plugin records the
        // field generically; the Kivy rule's `observer_types` is what
        // interprets it.
        let mut n = node(0, "label.L.on_text", "on_text", "python");
        n.file = FileId::new(0);
        n.start_byte = 100;
        let mut unrelated = node(1, "label.L.on_size", "on_size", "python");
        unrelated.file = FileId::new(0);
        unrelated.start_byte = 200;
        let g = graph_with(vec![n, unrelated]);

        let mut f = facts_with_import("python", "label.py", "kivy");
        f.class_fields.push(cgg_core::ClassFieldDecl {
            class_qn: "label.L".into(),
            field_name: "text".into(),
            type_name: "StringProperty".into(),
            line: 3,
        });

        let out = detect(&g, &f_vec(f), &[]);
        let names: Vec<&str> =
            out.entries.iter().map(|e| e.target_name.as_str()).collect();
        assert!(
            names.contains(&"label.L.on_text"),
            "on_text should match the StringProperty field: {names:?}"
        );
        assert!(
            !names.contains(&"label.L.on_size"),
            "on_size has no matching field declaration: {names:?}"
        );
    }

    #[test]
    fn observer_callback_does_not_fire_without_a_matching_field() {
        // An `on_*` method without a corresponding class-level property
        // declaration must not be claimed.
        let mut n = node(0, "label.L.on_phantom", "on_phantom", "python");
        n.file = FileId::new(0);
        let g = graph_with(vec![n]);

        let f = facts_with_import("python", "label.py", "kivy");
        let out = detect(&g, &f_vec(f), &[]);
        assert!(
            out.entries.is_empty(),
            "no field declaration, no observer entry: {:?}",
            out.entries
        );
    }

    fn rooted(out: &FrameworkOutcome) -> Vec<String> {
        let mut v: Vec<String> =
            out.entries.iter().map(|e| e.target_name.clone()).collect();
        v.sort();
        v
    }

    fn py_import(
        file: u32,
        path: &str,
        kind: &str,
        module: &str,
        names: &str,
    ) -> FileFacts {
        let mut f = FileFacts::new(FileId::new(file), PathBuf::from(path), "python");
        f.imports.push(ImportRecord {
            scope: None,
            kind: kind.into(),
            path: module.into(),
            alias: names.into(),
            site_line: 1,
            site_byte: 0,
        });
        f
    }

    #[test]
    fn registrar_args_admit_exact_names_and_patterns_and_need_a_string() {
        let mut rule = user_rule("q", "javascript", "acmebus");
        assert!(
            registrar_args_admit(&rule, ""),
            "no filter admits everything"
        );
        assert!(registrar_args_admit(&rule, "error"));
        rule.registrar_args =
            vec!["message".into(), "producer.*".into(), "*.timeout".into()];
        for admitted in [
            "message",
            "Message",
            "producer.disconnect",
            "request.timeout",
        ] {
            assert!(registrar_args_admit(&rule, admitted), "{admitted}");
        }
        for refused in ["error", "messages", "producer.", "consumer.crash", ""] {
            assert!(!registrar_args_admit(&rule, refused), "{refused}");
        }
    }

    #[test]
    fn the_builtin_table_is_never_user_authored() {
        assert!(rules::builtin().iter().all(|r| !r.user_authored));
    }

    fn user_rule(id: &str, lang: &str, detect: &str) -> FrameworkRule {
        FrameworkRule {
            id: id.into(),
            language: lang.into(),
            kind: TrustKind::Tool,
            detect: vec![detect.into()],
            node: true,
            ..Default::default()
        }
    }

    // Per-file evidence: a generic decorator key (`tool`) is one
    // framework's only in a file that carries that framework's import.
    // An `@mcp.tool` in a FastMCP server must not take an entry of an
    // agent framework another file of the tree imports.
    #[test]
    fn a_decorator_matches_only_the_framework_its_file_imports() {
        let mut mcp_tool = node(0, "server.search", "search", "python");
        mcp_tool.attributes = vec!["@mcp.tool()".into()];
        let mut agent_tool = node(1, "agent.lookup", "lookup", "python");
        agent_tool.attributes = vec!["@tool".into()];
        agent_tool.file = FileId::new(1);
        let g = graph_with(vec![mcp_tool, agent_tool]);
        let facts = vec![
            py_import(0, "server.py", "from-import", "fastmcp", "FastMCP"),
            py_import(1, "agent.py", "from-import", "agentlib", "tool"),
        ];
        let mut mcp = user_rule("mcp", "python", "fastmcp");
        mcp.attributes = vec!["tool".into()];
        let mut agent = user_rule("agentlib", "python", "agentlib");
        agent.attributes = vec!["tool".into()];
        let out = detect(&g, &facts, &[mcp, agent]);
        // Only the two rules under test: the built-in `mcp-python` rule
        // rightly enters the FastMCP tool too.
        let mut got: Vec<(String, String)> = out
            .entries
            .iter()
            .filter(|e| e.framework == "mcp" || e.framework == "agentlib")
            .map(|e| (e.framework.clone(), e.target_name.clone()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                ("agentlib".to_string(), "agent.lookup".to_string()),
                ("mcp".to_string(), "server.search".to_string()),
            ]
        );
    }

    // The commonest real shape: the decorator's receiver is imported from
    // the project's own module (`from . import bp`, `from .celeryconf
    // import app`), and that module is the one importing the framework.
    #[test]
    fn a_decorator_through_an_in_tree_import_keeps_its_framework() {
        let mut view = node(0, "blog.views.index", "index", "python");
        view.attributes = vec!["@bp.route(\"/\")".into()];
        let mut task = node(1, "shop.tasks.send", "send", "python");
        task.attributes = vec!["@app.task".into()];
        task.file = FileId::new(1);
        let mut stray = node(2, "misc.other.run", "run", "python");
        stray.attributes = vec!["@app.task".into()];
        stray.file = FileId::new(4);
        let mut sub = node(3, "shop.jobs.sync", "sync", "python");
        sub.attributes = vec!["@celeryconf.app.task".into()];
        sub.file = FileId::new(6);
        let g = graph_with(vec![view, task, stray, sub]);
        let facts = vec![
            py_import(0, "blog/views.py", "from-import", ".", "bp"),
            py_import(1, "shop/tasks.py", "from-import", "shop.celeryconf", "app"),
            py_import(2, "blog/__init__.py", "from-import", "flask", "Blueprint"),
            py_import(3, "shop/celeryconf.py", "from-import", "celery", "Celery"),
            // Imports `app` from a module that carries no celery import.
            py_import(4, "misc/other.py", "from-import", ".helpers", "app"),
            py_import(5, "misc/helpers.py", "import", "os", ""),
            // `from . import celeryconf`: a submodule, not a member.
            py_import(6, "shop/jobs.py", "from-import", ".", "celeryconf"),
        ];
        let mut flask = user_rule("myflask", "python", "flask");
        flask.attributes = vec!["route".into()];
        let mut celery = user_rule("mycelery", "python", "celery");
        celery.attributes = vec!["task".into()];
        let out = detect(&g, &facts, &[flask, celery]);
        let mut got: Vec<String> = out
            .entries
            .iter()
            .filter(|e| e.framework.starts_with("my"))
            .map(|e| e.target_name.clone())
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                "blog.views.index".to_string(),
                "shop.jobs.sync".to_string(),
                "shop.tasks.send".to_string()
            ]
        );
    }

    // A bare registrar is a name the file imports: `tool({…})` is a
    // framework's only where the file imports it (directly, or from a
    // project module re-exporting it).
    #[test]
    fn a_bare_registrar_counts_only_where_the_file_imports_the_framework() {
        let mut h1 = node(0, "a.search", "search", "typescript");
        h1.file = FileId::new(0);
        let mut h2 = node(1, "b.lookup", "lookup", "typescript");
        h2.file = FileId::new(1);
        let mut h3 = node(2, "c.fetch", "fetch", "typescript");
        h3.file = FileId::new(2);
        let g = graph_with(vec![h1, h2, h3]);
        let reg = |file: u32, name: &str| {
            let mut f = FileFacts::new(
                FileId::new(file),
                PathBuf::from(format!("src/{name}.ts")),
                "typescript",
            );
            f.references.push(RefRecord {
                name: name.into(),
                receiver_hint: VALUE_REF_HINT.to_string(),
                site_line: 3,
                site_byte: 30,
                context: "tool".into(),
                ..Default::default()
            });
            f
        };
        let mut a = reg(0, "search");
        a.references[0].name = "search".into();
        a.imports.push(ImportRecord {
            scope: None,
            kind: "from-import".into(),
            path: "ai".into(),
            alias: "tool".into(),
            site_line: 1,
            site_byte: 0,
        });
        let mut b = reg(1, "lookup");
        b.references[0].name = "lookup".into();
        b.imports.push(ImportRecord {
            scope: None,
            kind: "from-import".into(),
            path: "otherlib".into(),
            alias: "tool".into(),
            site_line: 1,
            site_byte: 0,
        });
        let mut c = reg(2, "fetch");
        c.references[0].name = "fetch".into();
        c.imports.push(ImportRecord {
            scope: None,
            kind: "from-import".into(),
            path: "@/lib/ai".into(),
            alias: "tool".into(),
            site_line: 1,
            site_byte: 0,
        });
        let mut lib =
            FileFacts::new(FileId::new(3), PathBuf::from("src/lib/ai.ts"), "typescript");
        lib.imports.push(ImportRecord {
            scope: None,
            kind: "re-export".into(),
            path: "ai".into(),
            alias: "tool".into(),
            site_line: 1,
            site_byte: 0,
        });
        let mut rule = user_rule("vercel", "typescript", "ai");
        rule.registrars = vec!["tool".into()];
        let mut out = detect(&g, &[a, b, c, lib], &[rule]);
        // The built-in `vercel-ai` row takes the same sites; judge the
        // user rule alone.
        out.entries.retain(|e| e.framework == "vercel");
        assert_eq!(
            rooted(&out),
            vec!["a.search".to_string(), "c.fetch".to_string()]
        );
    }

    // A base type is the framework's only where the file declaring that
    // base imports it (or writes it qualified): a project's own `trait
    // Tool` is not an agent framework's, and a match up the chain is
    // judged in the file of the class that names it.
    #[test]
    fn a_base_type_counts_only_where_its_declaring_file_imports_it() {
        let mk = |id: u32, qn: &str, file: u32| {
            let mut n = node(id, qn, qn.rsplit("::").next().unwrap(), "rust");
            n.file = FileId::new(file);
            n.start_byte = 100 + id;
            n
        };
        let g = graph_with(vec![
            mk(0, "own::Grep::call", 0),
            mk(1, "agent::Search::call", 1),
            mk(2, "agent::Deep::call", 2),
            mk(3, "agent::Qual::call", 3),
        ]);
        let def = |qn: &str, id: u32, base: &str| DefRecord {
            simple_name: "call".into(),
            qualified_name: qn.into(),
            start_byte: 100 + id,
            base_types: vec![base.into()],
            ..Default::default()
        };
        let mut own = FileFacts::new(FileId::new(0), PathBuf::from("src/own.rs"), "rust");
        own.definitions.push(def("own::Grep::call", 0, "Tool"));
        let mut agent = facts_with_import("rust", "src/agent.rs", "rig::tool::Tool");
        agent.file = FileId::new(1);
        agent
            .definitions
            .push(def("agent::Search::call", 1, "Tool"));
        // `Deep` extends `Search`, declared in a file that imports rig.
        let mut deep =
            FileFacts::new(FileId::new(2), PathBuf::from("src/deep.rs"), "rust");
        deep.definitions.push(def("agent::Deep::call", 2, "Search"));
        let mut qual =
            FileFacts::new(FileId::new(3), PathBuf::from("src/qual.rs"), "rust");
        qual.definitions
            .push(def("agent::Qual::call", 3, "rig::tool::Tool"));
        let mut rule = user_rule("rig", "rust", "rig");
        rule.base_types = vec!["Tool".into()];
        rule.methods = vec!["call".into()];
        let out = detect(&g, &[own, agent, deep, qual], &[rule]);
        assert_eq!(
            rooted(&out),
            vec![
                "agent::Deep::call".to_string(),
                "agent::Qual::call".to_string(),
                "agent::Search::call".to_string(),
            ]
        );
    }

    // Evidence a file carries without importing the framework by its own
    // name: a Rust crate re-exporting it (`shuttle_axum::axum`), and a JVM
    // class in the framework's own package, which sees its siblings bare.
    #[test]
    fn re_exporting_crates_and_own_packages_carry_evidence() {
        let mut h = node(0, "app::health", "health", "rust");
        h.file = FileId::new(0);
        let g = graph_with(vec![h]);
        let mut f =
            facts_with_import("rust", "src/main.rs", "shuttle_axum::axum::routing::get");
        f.references.push(RefRecord {
            name: "health".into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: 9,
            site_byte: 90,
            context: "get".into(),
            route: "/health".into(),
            ..Default::default()
        });
        let mut rule = user_rule("myaxum", "rust", "axum");
        rule.kind = TrustKind::Network;
        rule.registrars = vec!["get".into()];
        let out = detect(&g, &[f], &[rule]);
        assert!(
            out.entries.iter().any(|e| e.framework == "myaxum"),
            "{:?}",
            out.entries
        );

        let mut v = node(
            0,
            "org.acme.batch.core.RunIdIncrementer.getNext",
            "getNext",
            "java",
        );
        v.start_byte = 100;
        let g = graph_with(vec![v]);
        let mut f = FileFacts::new(
            FileId::new(0),
            PathBuf::from("RunIdIncrementer.java"),
            "java",
        );
        f.packages = vec!["org.acme.batch.core".into()];
        f.definitions.push(DefRecord {
            simple_name: "getNext".into(),
            qualified_name: "org.acme.batch.core.RunIdIncrementer.getNext".into(),
            start_byte: 100,
            base_types: vec!["JobParametersIncrementer".into()],
            ..Default::default()
        });
        let mut rule = user_rule("mybatch", "java", "org.acme.batch");
        rule.base_types = vec!["JobParametersIncrementer".into()];
        let out = detect(&g, &[f], &[rule]);
        assert_eq!(
            rooted(&out),
            vec!["org.acme.batch.core.RunIdIncrementer.getNext"]
        );

        // A C# file sees the types of its namespace and the namespaces
        // enclosing it, so a private `[ContractMethod]` member of a class
        // in `Acme.Contracts.Native` carries the rule's evidence; a file
        // in an unrelated namespace does not.
        for (ns, expect) in [("Acme.Contracts.Native", true), ("Other.Native", false)] {
            let mut m = node(
                0,
                "Acme.Contracts.Native.Ledger.GetBlock",
                "GetBlock",
                "csharp",
            );
            m.start_byte = 100;
            m.attributes = vec!["ContractMethod".into()];
            let g = graph_with(vec![m]);
            let mut f =
                FileFacts::new(FileId::new(0), PathBuf::from("Ledger.cs"), "csharp");
            f.packages = vec![ns.into()];
            f.definitions.push(DefRecord {
                simple_name: "GetBlock".into(),
                qualified_name: "Acme.Contracts.Native.Ledger.GetBlock".into(),
                start_byte: 100,
                attributes: vec!["ContractMethod".into()],
                ..Default::default()
            });
            let mut rule = user_rule("mycontracts", "csharp", "Acme.Contracts");
            rule.attributes = vec!["ContractMethod".into()];
            let out = detect(&g, &[f], &[rule]);
            assert_eq!(!rooted(&out).is_empty(), expect, "{ns}: {:?}", rooted(&out));
        }
    }

    // Detection asks the tree first: an import of the project's own
    // `agents` package is not the OpenAI Agents SDK, while a module that
    // merely shares a framework's name (`proj/celery.py`) leaves the real
    // `celery` import detected.
    #[test]
    fn an_in_tree_module_named_like_a_framework_does_not_detect_it() {
        let mut tool = node(0, "src.agents.documenter.run", "run", "python");
        tool.attributes = vec!["@function_tool".into()];
        let mut task = node(1, "proj.tasks.send", "send", "python");
        task.attributes = vec!["@shared_task".into()];
        task.file = FileId::new(3);
        let g = graph_with(vec![tool, task]);
        let facts = vec![
            py_import(
                0,
                "src/handlers/readme.py",
                "from-import",
                "agents.documenter",
                "Doc",
            ),
            py_import(1, "src/agents/__init__.py", "import", "os", ""),
            py_import(2, "src/agents/documenter.py", "import", "os", ""),
            py_import(3, "proj/tasks.py", "from-import", "celery", "shared_task"),
            py_import(4, "proj/__init__.py", "import", "os", ""),
            py_import(5, "proj/celery.py", "from-import", "celery", "Celery"),
            py_import(6, "src/__init__.py", "import", "os", ""),
        ];
        let mut sdk = user_rule("agents-sdk", "python", "agents");
        sdk.attributes = vec!["function_tool".into()];
        let mut celery = user_rule("mycelery", "python", "celery");
        celery.attributes = vec!["shared_task".into()];
        let out = detect(&g, &facts, &[sdk, celery]);
        let ids: Vec<&str> = out.entries.iter().map(|e| e.framework.as_str()).collect();
        assert!(!ids.contains(&"agents-sdk"), "{ids:?}");
        assert!(ids.contains(&"mycelery"), "{ids:?}");
        assert!(
            !out.coverage
                .seen_no_rules
                .iter()
                .any(|f| f.id == "agents-sdk"),
            "not detected at all: {:?}",
            out.coverage
        );
    }

    // A framework's own repository: its in-tree `flask` package defines
    // the rule's own vocabulary (`route`), so its tests' `from flask
    // import Flask` still detects flask.
    #[test]
    fn a_frameworks_own_repository_still_detects_it() {
        let mut g = Graph::new();
        for (id, path) in [(0u32, "src/flask/app.py"), (1, "tests/test_basic.py")] {
            g.add_file(cgg_core::graph::FileRecord {
                id: FileId::new(id),
                path: PathBuf::from(path),
                language: "python".into(),
                ..Default::default()
            });
        }
        let mut route = node(0, "flask.app.Flask.route", "route", "python");
        route.file = FileId::new(0);
        let mut view = node(1, "test_basic.index", "index", "python");
        view.file = FileId::new(1);
        view.attributes = vec!["@app.route(\"/\")".into()];
        g.add_callable(route);
        g.add_callable(view);
        let facts = vec![
            py_import(0, "src/flask/app.py", "import", "os", ""),
            py_import(1, "tests/test_basic.py", "from-import", "flask", "Flask"),
        ];
        let mut rule = user_rule("myflask", "python", "flask");
        rule.attributes = vec!["route".into()];
        let out = detect(&g, &facts, &[rule]);
        assert!(
            out.entries.iter().any(|e| e.framework == "myflask"),
            "{:?}",
            out.entries
        );
    }

    // An ambiguous verb needs a route or a bare call — unless the rule
    // names the receiver it was called on, which confirms it already:
    // `server.resource(handler)` for a rule registering `server.resource`.
    #[test]
    fn a_rule_naming_the_receiver_corroborates_an_ambiguous_verb() {
        let h = node(0, "srv.read_config", "read_config", "python");
        let g = graph_with(vec![h]);
        let mk = |context: &str| {
            let mut f = facts_with_import("python", "srv.py", "mytools");
            f.references.push(RefRecord {
                name: "read_config".into(),
                receiver_hint: VALUE_REF_HINT.to_string(),
                site_line: 4,
                site_byte: 40,
                context: context.into(),
                ..Default::default()
            });
            f
        };
        let mut qualified = user_rule("q", "python", "mytools");
        qualified.registrars = vec!["server.resource".into()];
        let mut bare = user_rule("b", "python", "mytools");
        bare.registrars = vec!["resource".into()];
        assert_eq!(
            detect(&g, &[mk("app.server.resource")], &[qualified.clone()])
                .entries
                .len(),
            1
        );
        assert!(
            detect(&g, &[mk("cache.resource")], &[qualified])
                .entries
                .is_empty()
        );
        assert!(
            detect(&g, &[mk("server.resource")], &[bare])
                .entries
                .is_empty()
        );
    }

    fn named_members_of(attr: &str) -> NamedMembers {
        named_members(attr, &[])
    }

    fn jvm_class(
        id: u32,
        file: u32,
        qn: &str,
        base: &str,
        path: &str,
        imports: &[&str],
    ) -> (cgg_core::graph::CallableNode, FileFacts) {
        let simple = qn.rsplit('.').next().unwrap();
        let mut n = node(id, qn, simple, "kotlin");
        n.file = FileId::new(file);
        n.start_byte = 100 + id;
        let mut f = FileFacts::new(FileId::new(file), PathBuf::from(path), "kotlin");
        for i in imports {
            f.imports.push(ImportRecord {
                scope: None,
                kind: "import".into(),
                path: (*i).into(),
                alias: String::new(),
                site_line: 1,
                site_byte: 0,
            });
        }
        f.definitions.push(DefRecord {
            simple_name: simple.into(),
            qualified_name: qn.into(),
            start_byte: 100 + id,
            base_types: vec![base.into()],
            ..Default::default()
        });
        (n, f)
    }

    // Fixup: a base type the language imports implicitly (`java.lang` /
    // Kotlin default imports) is present in every file, so a `Runnable`
    // in a file importing nothing from java.util.concurrent is still the
    // rule's.
    #[test]
    fn an_implicitly_imported_base_type_needs_no_import() {
        let (n0, f0) = jvm_class(0, 0, "a.Job.run", "Runnable", "Job.kt", &[]);
        let (n1, f1) = jvm_class(1, 1, "b.Pool.call", "Callable", "Pool.kt", &[]);
        let (_, f2) = jvm_class(
            9,
            2,
            "c.X.y",
            "Any",
            "C.kt",
            &["java.util.concurrent.Executors"],
        );
        let g = graph_with(vec![n0, n1]);
        let mut rule = user_rule("conc", "kotlin", "java.util.concurrent");
        rule.base_types = vec!["Runnable".into(), "Callable".into()];
        rule.methods = vec!["run".into(), "call".into()];
        let out = detect(&g, &[f0, f1, f2], &[rule]);
        // `Callable` is java.util.concurrent's: still needs the import.
        let got: Vec<String> = out
            .entries
            .iter()
            .filter(|e| e.framework == "conc")
            .map(|e| e.target_name.clone())
            .collect();
        assert_eq!(got, vec!["a.Job.run".to_string()]);
    }

    // Fixup: a gRPC service file imports only its generated stub
    // (`…GrpcKt`), which a `detect` name pattern accepts as evidence.
    #[test]
    fn a_generated_stub_import_is_framework_evidence() {
        let (n0, f0) = jvm_class(
            0,
            0,
            "svc.Greeter.sayHello",
            "GreeterGrpcKt.GreeterCoroutineImplBase",
            "Greeter.kt",
            &["com.acme.proto.GreeterGrpcKt"],
        );
        let g = graph_with(vec![n0]);
        let mut rule = user_rule("grpcish", "kotlin", "io.grpc");
        rule.detect.push("*GrpcKt".into());
        rule.base_types = vec!["*ImplBase".into()];
        let out = detect(&g, &[f0], &[rule]);
        assert!(
            out.entries.iter().any(|e| e.framework == "grpcish"),
            "{:?}",
            out.entries
        );
        assert!(
            import_segments("com.x.GreeterGrpcKt.Base").any(|s| s == "GreeterGrpcKt")
        );
        assert!(
            import_segments("proto/helloworld.grpc.pb.h")
                .any(|s| name_pattern_matches("*.grpc.pb.h", s))
        );
    }

    #[test]
    fn attribute_arguments_name_members_and_owner_types() {
        let m = named_members_of("@MethodSource({\"alpha\", \"demo.Shared#beta(int)\"})");
        assert_eq!(
            m.members,
            vec![
                (None, "alpha".to_string()),
                (Some("Shared".to_string()), "beta".to_string())
            ]
        );
        let m = named_members_of("TestCaseSource(typeof(Other), nameof(Other.Remote))");
        assert_eq!(m.owner_type.as_deref(), Some("Other"));
        assert_eq!(
            m.members,
            vec![(Some("Other".to_string()), "Remote".to_string())]
        );
        let m =
            named_members_of("MemberData(nameof(Ext.Data), MemberType = typeof(Ext))");
        assert_eq!(m.owner_type.as_deref(), Some("Ext"));
        assert_eq!(
            m.members,
            vec![(Some("Ext".to_string()), "Data".to_string())]
        );
        // Later positionals are parameters for the source, not names.
        let m = named_members_of("MemberData(nameof(Data), \"abc\", 3)");
        assert_eq!(m.members, vec![(None, "Data".to_string())]);
        // Java's implicit `value` element is the positional one.
        let m = named_members_of("@MethodSource(value = \"rows\")");
        assert_eq!(m.members, vec![(None, "rows".to_string())]);
        assert_eq!(named_members_of("@MethodSource"), NamedMembers::default());
        let m = named_members_of("@ArgumentsSource(Rows.class)");
        assert_eq!(m.owner_type.as_deref(), Some("Rows"));
        assert!(m.members.is_empty());
    }

    // B4: a data source is named by a string on the test, not called.
    #[test]
    fn method_source_roots_the_named_member_and_not_its_neighbours() {
        let mut t1 = node(0, "demo.T.named", "named", "java");
        t1.attributes = vec![
            "@ParameterizedTest".into(),
            "@MethodSource(\"words\")".into(),
        ];
        let mut t2 = node(1, "demo.T.same", "same", "java");
        t2.attributes = vec!["@MethodSource".into()];
        let g = graph_with(vec![
            t1,
            t2,
            node(2, "demo.T.words", "words", "java"),
            node(3, "demo.T.same", "same", "java"),
            node(4, "demo.T.unused", "unused", "java"),
            // Same member name on another class: not the source.
            node(5, "demo.U.words", "words", "java"),
        ]);
        let facts = vec![facts_with_import(
            "java",
            "T.java",
            "org.junit.jupiter.params.provider.MethodSource",
        )];
        let out = detect(&g, &facts, &[]);
        let ids: Vec<u32> = out
            .entries
            .iter()
            .filter(|e| e.framework == "junit-sources")
            .map(|e| e.target.as_u32())
            .collect();
        assert!(ids.contains(&2), "{:?}", out.entries);
        assert!(ids.contains(&3), "bare @MethodSource names its own name");
        assert!(
            !ids.contains(&1),
            "the annotated test is not its own source"
        );
        assert!(!ids.contains(&4) && !ids.contains(&5), "{:?}", out.entries);
        // WS18: a test data source is entered by the harness, so it hangs
        // off the harness's one node like the tests themselves.
        assert!(
            out.entries
                .iter()
                .filter(|e| e.framework == "junit-sources")
                .all(|e| e.node
                    && e.node_name() == "<framework-entry>::test::junit-sources"),
            "{:?}",
            out.entries
        );
    }

    #[test]
    fn member_sources_need_the_framework_detected() {
        let mut t = node(0, "demo.T.named", "named", "java");
        t.attributes = vec!["@MethodSource(\"words\")".into()];
        let g = graph_with(vec![t, node(1, "demo.T.words", "words", "java")]);
        let facts = vec![facts_with_import("java", "T.java", "java.util.List")];
        assert!(rooted(&detect(&g, &facts, &[])).is_empty());
    }

    #[test]
    fn a_named_fallback_element_names_the_member_and_its_class() {
        let sentinel = rules::member_sources_for("fault-tolerance", "java")
            .iter()
            .find(|s| s.attribute == "SentinelResource")
            .unwrap();
        let m = named_members(
            "@SentinelResource(value = \"res\", blockHandler = \"onBlock\", \
             blockHandlerClass = Handlers.class, fallback = \"onError\")",
            sentinel.named,
        );
        // `value` is the resource, never a member; the paired class names
        // only `blockHandler`'s owner.
        assert_eq!(
            m.members,
            vec![
                (Some("Handlers".to_string()), "onBlock".to_string()),
                (None, "onError".to_string()),
            ]
        );
        assert_eq!(m.owner_type, None);
        let fallback = rules::member_sources_for("fault-tolerance", "kotlin")
            .iter()
            .find(|s| s.attribute == "Fallback")
            .unwrap();
        let m = named_members("@Fallback(Recovery::class)", fallback.named);
        assert_eq!(m.owner_type.as_deref(), Some("Recovery"));
        assert!(m.members.is_empty());
    }

    // A fallback is called by the library by name: without the row it is
    // reported dead at `high`.
    #[test]
    fn a_resilience4j_fallback_method_is_rooted_and_its_neighbours_are_not() {
        let mut call = node(0, "demo.Svc.call", "call", "java");
        call.attributes = vec![
            "@CircuitBreaker(name = \"backend\", fallbackMethod = \"recover\")".into(),
        ];
        let g = graph_with(vec![
            call,
            node(1, "demo.Svc.recover", "recover", "java"),
            node(2, "demo.Svc.backend", "backend", "java"),
            node(3, "demo.Other.recover", "recover", "java"),
        ]);
        let facts = vec![facts_with_import(
            "java",
            "Svc.java",
            "io.github.resilience4j.circuitbreaker.annotation.CircuitBreaker",
        )];
        let out = detect(&g, &facts, &[]);
        let ids: Vec<u32> = out
            .entries
            .iter()
            .filter(|e| e.framework == "fault-tolerance")
            .map(|e| e.target.as_u32())
            .collect();
        assert_eq!(ids, vec![1], "{:?}", out.entries);
        assert!(out.entries.iter().all(|e| !e.node));
    }

    #[test]
    fn xunit_and_nunit_sources_follow_nameof_and_typeof() {
        let mut a = node(0, "Demo.X.Member", "Member", "csharp");
        a.attributes =
            vec!["MemberData(nameof(Ext.Rows), MemberType = typeof(Ext))".into()];
        let mut b = node(1, "Demo.X.Cls", "Cls", "csharp");
        b.attributes = vec!["ClassData(typeof(Gen))".into()];
        let g = graph_with(vec![
            a,
            b,
            node(2, "Demo.Ext.Rows", "Rows", "csharp"),
            node(3, "Demo.Gen.GetEnumerator", "GetEnumerator", "csharp"),
            node(4, "Demo.Gen.Other", "Other", "csharp"),
        ]);
        let facts = vec![facts_with_import("csharp", "X.cs", "Xunit")];
        assert_eq!(
            rooted(&detect(&g, &facts, &[])),
            vec![
                "Demo.Ext.Rows".to_string(),
                "Demo.Gen.GetEnumerator".to_string()
            ]
        );
    }

    #[test]
    fn serialization_hooks_match_by_name_and_parameter_list() {
        let mut r = node(0, "demo.Rec.readObject", "readObject", "java");
        r.signature_hint =
            "private void readObject(final java.io.ObjectInputStream in) throws IOException"
                .into();
        let mut w = node(1, "demo.Rec.writeReplace", "writeReplace", "java");
        w.signature_hint = "private Object writeReplace()".into();
        // Near misses: the name without the serialization signature.
        let mut n1 = node(2, "demo.Io.readObject", "readObject", "java");
        n1.signature_hint = "private Object readObject(String path)".into();
        let mut n2 = node(3, "demo.Io.readResolve", "readResolve", "java");
        n2.signature_hint = "Object readResolve(int depth)".into();
        let g = graph_with(vec![r, w, n1, n2]);
        let facts = vec![facts_with_import(
            "java",
            "Rec.java",
            "java.io.Serializable",
        )];
        assert_eq!(
            rooted(&detect(&g, &facts, &[])),
            vec![
                "demo.Rec.readObject".to_string(),
                "demo.Rec.writeReplace".to_string()
            ]
        );
    }

    #[test]
    fn lifecycle_annotations_root_only_the_annotated_method() {
        let mut a = node(0, "demo.S.init", "init", "java");
        a.attributes = vec!["@PostConstruct".into()];
        let mut b = node(1, "demo.S.make", "make", "java");
        b.attributes = vec!["@Provides".into()];
        let g = graph_with(vec![a, b, node(2, "demo.S.initLater", "initLater", "java")]);
        let facts = vec![
            facts_with_import("java", "S.java", "javax.annotation.PostConstruct"),
            facts_with_import("java", "M.java", "com.google.inject.Provides"),
        ];
        let out = detect(&g, &facts, &[]);
        assert_eq!(
            rooted(&out),
            vec!["demo.S.init".to_string(), "demo.S.make".to_string()]
        );
        assert!(
            out.entries.iter().all(|e| !e.node),
            "lifecycle mints no node"
        );
    }

    /// WS24: a Kotlin annotation belongs to the framework only in a file
    /// that imports it, or where it is written qualified. The near miss is
    /// a same-named annotation of the file's own package.
    #[test]
    fn jvm_annotations_match_only_where_the_file_imports_them() {
        let mut imported = node(0, "app.Jobs.tick", "tick", "kotlin");
        imported.attributes = vec!["@Scheduled(fixedRate = 1000)".into()];
        let mut own = node(1, "nearmiss.Local.tick", "tick", "kotlin");
        own.attributes = vec!["@Scheduled".into()];
        own.file = FileId::new(1);
        let mut qualified = node(2, "nearmiss.Local.fq", "fq", "kotlin");
        qualified.attributes =
            vec!["@org.springframework.scheduling.annotation.Scheduled".into()];
        qualified.file = FileId::new(1);
        let g = graph_with(vec![imported, own, qualified]);
        let facts = vec![
            facts_with_import(
                "kotlin",
                "Jobs.kt",
                "org.springframework.scheduling.annotation.Scheduled",
            ),
            FileFacts::new(FileId::new(1), PathBuf::from("NearMiss.kt"), "kotlin"),
        ];
        assert_eq!(
            rooted(&detect(&g, &facts, &[])),
            vec!["app.Jobs.tick".to_string(), "nearmiss.Local.fq".to_string()]
        );

        // A Gradle Kotlin script carries its host's default imports.
        let mut task = node(0, "Greet.run", "run", "kotlin");
        task.attributes = vec!["@Scheduled".into()];
        let mut g = graph_with(vec![task]);
        g.files
            .values_mut()
            .for_each(|f| f.path = PathBuf::from("build.gradle.kts"));
        let mut other = facts_with_import(
            "kotlin",
            "Jobs.kt",
            "org.springframework.scheduling.annotation.Scheduled",
        );
        other.file = FileId::new(1);
        let script =
            FileFacts::new(FileId::new(0), PathBuf::from("build.gradle.kts"), "kotlin");
        assert_eq!(
            rooted(&detect(&g, &[script, other], &[])),
            vec!["Greet.run".to_string()]
        );
    }

    /// WS24: Kotlin Android components are matched by their recorded
    /// supertype, as in Java; the method name alone is not enough.
    #[test]
    fn kotlin_android_lifecycle_matches_through_the_supertype() {
        let mut f = facts_with_import(
            "kotlin",
            "MainAct.kt",
            "androidx.appcompat.app.AppCompatActivity",
        );
        let mut nodes = Vec::new();
        for (i, (qn, name, base)) in [
            ("app.MainAct.onCreate", "onCreate", "AppCompatActivity"),
            ("app.MainAct.helper", "helper", "AppCompatActivity"),
            ("app.Plain.onCreate", "onCreate", "Widget"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut n = node(i as u32, qn, name, "kotlin");
            n.start_byte = i as u32 * 10;
            f.definitions.push(DefRecord {
                simple_name: name.into(),
                qualified_name: qn.into(),
                start_byte: n.start_byte,
                base_types: vec![base.to_string()],
                ..Default::default()
            });
            nodes.push(n);
        }
        let out = detect(&graph_with(nodes), &[f], &[]);
        let got: Vec<(u32, &str)> = out
            .entries
            .iter()
            .map(|e| (e.target.as_u32(), e.framework.as_str()))
            .collect();
        assert_eq!(got, vec![(0, "android-activity")], "{:?}", out.entries);
    }

    /// WS24: Kotlin's `@MethodSource` roots its provider, as Java's does.
    #[test]
    fn kotlin_method_source_roots_the_named_member() {
        let mut t = node(0, "app.KTest.p", "p", "kotlin");
        t.attributes = vec![
            "@ParameterizedTest".into(),
            "@MethodSource(\"provider\")".into(),
        ];
        let g = graph_with(vec![
            t,
            node(1, "app.KTest.provider", "provider", "kotlin"),
            node(2, "app.KTest.unusedSource", "unusedSource", "kotlin"),
        ]);
        let facts = vec![facts_with_import(
            "kotlin",
            "KTest.kt",
            "org.junit.jupiter.params.provider.MethodSource",
        )];
        let out = detect(&g, &facts, &[]);
        let sources: Vec<u32> = out
            .entries
            .iter()
            .filter(|e| e.framework == "junit-sources")
            .map(|e| e.target.as_u32())
            .collect();
        assert_eq!(sources, vec![1], "{:?}", out.entries);
    }

    /// A minted closure is told by its definition, never by a `.` in
    /// the reference's name: a real handler or middleware whose value
    /// reference keeps a qualifier (`mw.Auth`, `auth.check`) is entered as
    /// before, while a handler minted under an options-object key path
    /// (`group.handler`, `serve.fetch`) is still a closure.
    #[test]
    fn a_dotted_handler_name_is_not_a_minted_closure() {
        let minted_def = |name: &str, byte: u32| DefRecord {
            simple_name: name.into(),
            qualified_name: name.into(),
            variant: DefVariant::NamedClosure,
            start_byte: byte,
            attributes: vec!["synthetic".into()],
            ..Default::default()
        };
        let routed = |name: &str, context: &str, line: u32, route: &str| RefRecord {
            route: route.into(),
            ..block_ref(name, context, line)
        };

        // Go, macaron: `m.Group("/api", func() {…}, mw.Auth)`. The group's
        // own closure only registers routes; the middleware serves them.
        let g = graph_with(vec![
            node(0, "mw.Auth", "mw.Auth", "go"),
            node(1, "group.handler", "group.handler", "go"),
        ]);
        let mut f = facts_with_import("go", "main.go", "gopkg.in/macaron.v1");
        f.references.push(routed("mw.Auth", "m.Group", 3, "/api"));
        f.references
            .push(routed("group.handler", "m.Group", 4, "/api"));
        f.definitions.push(minted_def("group.handler", 40));
        let out = detect(&g, &[f], &[]);
        let got: Vec<(u32, EntryShape)> = out
            .entries
            .iter()
            .filter(|e| e.framework == "macaron")
            .map(|e| (e.target.as_u32(), e.shape))
            .collect();
        assert_eq!(got, vec![(0, EntryShape::Registrar)], "{:?}", out.entries);

        // JavaScript, express: `app.get("/a", auth.check)` is shape B; a
        // closure minted under a key path at its own site is shape C.
        let g = graph_with(vec![
            node(0, "auth.check", "auth.check", "javascript"),
            node(1, "route.handler", "route.handler", "javascript"),
        ]);
        let mut f = facts_with_import("javascript", "app.js", "express");
        f.references.push(routed("auth.check", "app.get", 3, "/a"));
        f.references
            .push(routed("route.handler", "app.get", 4, "/b"));
        f.definitions.push(minted_def("route.handler", 40));
        let out = detect(&g, &[f], &[]);
        let mut got: Vec<(u32, EntryShape)> = out
            .entries
            .iter()
            .filter(|e| e.framework == "express")
            .map(|e| (e.target.as_u32(), e.shape))
            .collect();
        got.sort_by_key(|(t, _)| *t);
        assert_eq!(
            got,
            vec![(0, EntryShape::Registrar), (1, EntryShape::Closure)],
            "{:?}",
            out.entries
        );
    }

    fn block_ref(name: &str, context: &str, line: u32) -> RefRecord {
        RefRecord {
            property_read: false,
            name: name.into(),
            receiver_hint: VALUE_REF_HINT.to_string(),
            site_line: line,
            site_byte: line * 10,
            context: context.into(),
            ..Default::default()
        }
    }

    /// WS24: a test file's block callbacks belong to the harness it
    /// imports, else to the tree's globals harness; never to every
    /// harness that shares the verb.
    #[test]
    fn a_test_file_block_belongs_to_one_harness() {
        // globals file: jest (a config file detects it)
        let mut a = node(0, "handler_at_3", "handler_at_3", "javascript");
        a.file = FileId::new(0);
        // a file importing playwright
        let mut b = node(1, "handler_at_5", "handler_at_5", "javascript");
        b.file = FileId::new(1);
        let g = graph_with(vec![a, b]);
        let mut f0 =
            FileFacts::new(FileId::new(0), PathBuf::from("a.test.js"), "javascript");
        f0.references.push(RefRecord {
            property_read: false,
            name: "it".into(),
            site_line: 3,
            site_byte: 30,
            ..Default::default()
        });
        f0.references.push(block_ref("handler_at_3", "it", 3));
        let mut f1 = facts_with_import("javascript", "b.spec.js", "@playwright/test");
        f1.file = FileId::new(1);
        f1.references
            .push(block_ref("handler_at_5", "test.describe", 5));
        let cfg = FileFacts::new(
            FileId::new(2),
            PathBuf::from("jest.config.js"),
            "javascript",
        );
        let out = detect(&g, &[f0.clone(), f1.clone(), cfg], &[]);
        let got: Vec<(u32, &str)> = out
            .entries
            .iter()
            .map(|e| (e.target.as_u32(), e.framework.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![(0, "jest"), (1, "playwright")],
            "{:?}",
            out.entries
        );
        assert!(out.entries.iter().all(|e| e.node), "{:?}", out.entries);

        // No harness import or config anywhere: the anonymous globals rule.
        let out = detect(&g, &[f0], &[]);
        let got: Vec<(u32, &str)> = out
            .entries
            .iter()
            .map(|e| (e.target.as_u32(), e.framework.as_str()))
            .collect();
        assert_eq!(got, vec![(0, "js-test-globals")], "{:?}", out.entries);
    }

    #[test]
    fn nested_base_pattern_takes_protoc_service_bases_only() {
        assert!(nested_base_matches("$.$Base", "Basket.BasketBase"));
        assert!(nested_base_matches("$.$Base", "eShop.Basket.BasketBase"));
        assert!(nested_base_matches("$.$Base", "Greeter.GreeterBase<T>"));
        // Near misses: another nesting, a bare `*Base`, a plain pattern.
        assert!(!nested_base_matches("$.$Base", "Store.RepoBase"));
        assert!(!nested_base_matches("$.$Base", "BasketBase"));
        assert!(!nested_base_matches("Base", "Basket.BasketBase"));
    }

    #[test]
    fn declared_param_types_reads_type_first_and_name_first_lists() {
        assert_eq!(
            declared_param_types(
                "public string FunctionHandler(string input, ILambdaContext context)",
                "FunctionHandler"
            ),
            Some(vec!["string".to_string(), "ILambdaContext".to_string()])
        );
        assert_eq!(
            declared_param_types(
                "public async Task<R> H<T>(Dictionary<string, int> m, Amazon.Lambda.Core.ILambdaContext c) => x",
                "H"
            ),
            Some(vec!["Dictionary".to_string(), "ILambdaContext".to_string()])
        );
        // F#: curried and tupled, with the body after `=` never read.
        assert_eq!(
            declared_param_types(
                "let PostFormat (request: APIGatewayProxyRequest) (_context: ILambdaContext) = f (x: Other)",
                "PostFormat"
            ),
            Some(vec![
                "APIGatewayProxyRequest".to_string(),
                "ILambdaContext".to_string()
            ])
        );
        assert_eq!(
            declared_param_types(
                "member this.Run(req: string, ctx: ILambdaContext)",
                "Run"
            ),
            Some(vec!["string".to_string(), "ILambdaContext".to_string()])
        );
        assert_eq!(declared_param_types("void Other()", "Missing"), None);
    }

    #[test]
    fn a_receiver_head_is_the_leading_identifier_of_a_qualified_call() {
        assert_eq!(receiver_head("atexit.register"), "atexit");
        assert_eq!(receiver_head("admin.site.register"), "admin");
        assert_eq!(receiver_head("register"), "");
        assert_eq!(receiver_head("self.app.router.add_get"), "");
        assert_eq!(receiver_head("this.server.get"), "");
    }

    #[test]
    fn an_imported_module_relates_to_a_rule_by_its_detect_prefixes() {
        let mut rule = user_rule("r", "python", "concurrent.futures");
        rule.detect.push("aiohttp.web".into());
        assert!(module_relates_to_detect("concurrent.futures.thread", &rule));
        // `from concurrent import futures` binds a name out of the parent.
        assert!(module_relates_to_detect("concurrent", &rule));
        assert!(module_relates_to_detect("aiohttp", &rule));
        assert!(!module_relates_to_detect("atexit", &rule));
        assert!(!module_relates_to_detect("aiohttp_cors", &rule));
        let mut stubs = user_rule("g", "python", "*_pb2_grpc");
        stubs.detect = vec!["*_pb2_grpc".into()];
        assert!(module_relates_to_detect("svc.greeter_pb2_grpc", &stubs));
        assert!(!module_relates_to_detect("svc.greeter_pb2", &stubs));
    }

    #[test]
    fn an_attribute_route_steps_over_a_leading_http_method() {
        assert_eq!(
            attribute_route_arg("@routes.route('POST', '/b')").as_deref(),
            Some("/b")
        );
        assert_eq!(
            attribute_route_arg("@routes.get(\"/a\")").as_deref(),
            Some("/a")
        );
        assert_eq!(
            attribute_route_arg("@x.route('GET')").as_deref(),
            Some("GET")
        );
        assert_eq!(
            attribute_route_arg("@tool('delete', 'Delete it')").as_deref(),
            Some("delete")
        );
        assert_eq!(
            attribute_route_arg("#[Route(methods: ['GET', 'POST'])]").as_deref(),
            Some("GET")
        );
        assert_eq!(
            attribute_route_arg("@on_request(cors=o(origins=\"*\", methods=[\"get\"]))")
                .as_deref(),
            Some("*")
        );
    }

    /// `atexit.register(f)` in a file importing Django is the standard
    /// library's: the receiver is bound to an import of a module none of
    /// the rule's prefixes covers. A rule naming the receiver keeps it, as
    /// does a receiver an in-tree import or a local binds.
    #[test]
    fn a_registrar_through_a_foreign_import_is_not_the_rules() {
        let h = node(0, "urls._cleanup", "_cleanup", "python");
        let g = graph_with(vec![h]);
        let mk = |module: &str| {
            let mut f = py_import(0, "urls.py", "import", "django", "");
            f.imports.push(ImportRecord {
                scope: None,
                kind: "import".into(),
                path: module.into(),
                alias: String::new(),
                site_line: 2,
                site_byte: 10,
            });
            f.references.push(RefRecord {
                name: "_cleanup".into(),
                receiver_hint: VALUE_REF_HINT.to_string(),
                site_line: 6,
                site_byte: 60,
                context: "atexit.register".into(),
                ..Default::default()
            });
            f
        };
        let mut bare = user_rule("web", "python", "django");
        bare.registrars = vec!["register".into()];
        let mut named = user_rule("exit", "python", "django");
        named.registrars = vec!["atexit.register".into()];
        let ours = |out: &FrameworkOutcome, id: &str| {
            out.entries.iter().filter(|e| e.framework == id).count()
        };
        let out = detect(&g, &[mk("atexit")], &[bare.clone(), named]);
        assert_eq!(ours(&out, "web"), 0);
        assert_eq!(ours(&out, "exit"), 1);
        // A module the tree declares may re-export the framework's object.
        let own = FileFacts::new(FileId::new(1), PathBuf::from("atexit.py"), "python");
        let out = detect(&g, &[mk("atexit"), own], &[bare.clone()]);
        assert_eq!(ours(&out, "web"), 1);
        // A parameter or local of the receiver's name is not the import.
        let mut shadowed = mk("atexit");
        shadowed.locals.push(cgg_core::LocalBinding {
            name: "atexit".into(),
            start_byte: 50,
            end_byte: 100,
            decl_byte: 50,
            param: true,
        });
        let out = detect(&g, &[shadowed], &[bare]);
        assert_eq!(ours(&out, "web"), 1);
    }
    /// A rule whose verb is a protocol other libraries' objects implement
    /// keeps them: an `EventEmitter` from any module, a third-party Django
    /// app's signal. Another library's module function stays refused for
    /// the signal rule, and a test harness's verbs are never refused.
    #[test]
    fn protocol_verbs_reach_other_libraries_objects() {
        let one = |lang: &str,
                   imports: &[(&str, &str, &str)],
                   context: &str,
                   rule: FrameworkRule| {
            let h = node(0, "m.h", "h", lang);
            let g = graph_with(vec![h]);
            let mut f = FileFacts::new(FileId::new(0), PathBuf::from("m.src"), lang);
            for (kind, path, alias) in imports {
                f.imports.push(ImportRecord {
                    scope: None,
                    kind: (*kind).into(),
                    path: (*path).into(),
                    alias: (*alias).into(),
                    site_line: 1,
                    site_byte: 0,
                });
            }
            f.references.push(RefRecord {
                name: "h".into(),
                receiver_hint: VALUE_REF_HINT.to_string(),
                site_line: 6,
                site_byte: 60,
                context: context.into(),
                // An event has a name; `signal.connect(h)` takes none.
                route: if lang == "python" { "" } else { "x" }.into(),
                ..Default::default()
            });
            let id = rule.id.clone();
            let out = detect(&g, &[f], &[rule]);
            out.entries.iter().filter(|e| e.framework == id).count()
        };
        let mut emitter = user_rule("node-event-emitter", "javascript", "events");
        emitter.kind = TrustKind::Lifecycle;
        emitter.registrars = vec!["on".into()];
        let js = [
            ("from-import", "events", "EventEmitter"),
            ("from-import", "worker_threads", "parentPort"),
            ("from-import", "process", "default as process"),
        ];
        assert_eq!(one("javascript", &js, "parentPort.on", emitter.clone()), 1);
        assert_eq!(one("javascript", &js, "process.on", emitter.clone()), 1);
        // The same verb under another rule id is that library's own.
        let mut queue = emitter.clone();
        queue.id = "q".into();
        assert_eq!(one("javascript", &js, "parentPort.on", queue), 0);

        let mut signals = user_rule("django-hooks", "python", "django");
        signals.kind = TrustKind::Lifecycle;
        signals.registrars = vec!["connect".into()];
        let py = [
            ("import", "django", ""),
            ("from-import", "allauth.account.signals", "user_signed_up"),
            ("import", "websockets", ""),
        ];
        assert_eq!(
            one("python", &py, "user_signed_up.connect", signals.clone()),
            1
        );
        assert_eq!(
            one("python", &py, "websockets.client.connect", signals.clone()),
            0
        );
        assert_eq!(one("python", &py, "websockets.make().connect", signals), 1);

        let mut harness = user_rule("jest", "javascript", "@jest/globals");
        harness.kind = TrustKind::Test;
        harness.registrars = vec!["describe".into()];
        let bun = [("from-import", "bun:test", "describe")];
        assert!(!foreign_refuses_test(&harness, &bun));
    }

    /// The refusal never applies to a test rule (checked without running
    /// detection, whose test arbitration needs a classified test file).
    fn foreign_refuses_test(
        rule: &FrameworkRule,
        imports: &[(&str, &str, &str)],
    ) -> bool {
        let mut f =
            FileFacts::new(FileId::new(0), PathBuf::from("a.test.js"), "javascript");
        for (kind, path, alias) in imports {
            f.imports.push(ImportRecord {
                scope: None,
                kind: (*kind).into(),
                path: (*path).into(),
                alias: (*alias).into(),
                site_line: 1,
                site_byte: 0,
            });
        }
        let r = RefRecord {
            name: "h".into(),
            context: "describe.serial".into(),
            site_byte: 60,
            ..Default::default()
        };
        f.references.push(r.clone());
        let g = graph_with(vec![node(0, "m.h", "h", "javascript")]);
        let facts = vec![f];
        let vocab = crate::heads::WorkspaceVocab::build(&g, &facts);
        let heads = ImportHeads::build(&facts, &vocab);
        heads.foreign(rule, &facts[0], &r)
    }
}
