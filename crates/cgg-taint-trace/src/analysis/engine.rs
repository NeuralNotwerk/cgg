//! Summary-based, multi-rule Python taint engine.
//!
//! Every analysed unit (a function or a module body) runs once with symbolic
//! `Param` labels on its parameters. The resulting summary records which
//! parameters reach the return value, mutate other parameters, or reach a
//! sink. Callers substitute their own argument values into a summary, so an
//! issue is reported at the call site that supplies the source and distinct
//! call sites stay distinct. All rules of a run share one parse, one call
//! graph and one set of summaries: real labels carry their rule id, and a
//! witness DAG materializes a trace only for reported findings.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Bound;
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result, bail};
use cgg_core::graph::{Confidence, Graph, Uncertainty};
use cgg_core::ids::{CallableId, FileId};
use regex::Regex;
use rustc_hash::FxHashMap;
use serde::Deserialize;
use tree_sitter::Node;

use super::{
    AnalysisLanguage, CallLiterals, Decorator, EdgeEntry, EdgeRole, Function,
    MAX_DYNAMIC_TARGETS, MAX_TRACE_STEPS, ParamKind, ParamSpec, ParsedFile, Port,
    SanitizerSelector, Selector, TaintFinding, TaintModel, TaintSanitizedFlow, TaintStep,
    TaintStepSite, access_key, access_root_and_suffix, call_targets, callee_node,
    callee_span, edge_matches, exact_node, first_named, flow::Kind as FlowKind,
    javascript, param_specs, receivers, reference_targets, response_targets,
    signature_specs, site_claimed, site_handed_off, site_silent,
};

const PYTHON_LANGUAGE: u8 = 1 << 0;
const JAVASCRIPT_LANGUAGE: u8 = 1 << 1;
const TYPESCRIPT_LANGUAGE: u8 = 1 << 2;
const ALL_LANGUAGES: u8 = PYTHON_LANGUAGE | JAVASCRIPT_LANGUAGE | TYPESCRIPT_LANGUAGE;

fn language_mask(languages: &[String]) -> Result<u8> {
    if languages.is_empty() {
        return Ok(ALL_LANGUAGES);
    }
    let mut mask = 0;
    for language in languages {
        let bit = AnalysisLanguage::from_id(language)
            .map(AnalysisLanguage::bit)
            .ok_or_else(|| anyhow::anyhow!("unsupported model language {language:?}"))?;
        if mask & bit != 0 {
            bail!("duplicate model language {language:?}");
        }
        mask |= bit;
    }
    Ok(mask)
}

const MAX_LABELS: usize = 96;
/// Path id of `Label::Param` meaning "anywhere in the parameter": what a
/// set too full for its parameter labels' exact paths keeps instead of
/// dropping them. It projects to every label of the argument, flattened,
/// and absorbs any suffix appended to it.
const ALL_PATH: u32 = u32::MAX;
/// The bit of a path id that says the label is not the value at the path but
/// something made of it, or found somewhere below it: it projects as the path
/// does, but without the `held` labels of the fields there.
const CUT: u32 = 1;
/// The id of what is made of the whole parameter.
const MADE_PATH: u32 = CUT;
const MAX_FIELDS: usize = 48;
const MAX_CALLABLES: usize = 8;
const MAX_TYPES: usize = 4;
const MAX_OPS: usize = 6;
const MAX_INLINE_DEPTH: usize = 3;
/// Extra ambiguous targets one unit pass may inline after every call site
/// gets one; later targets apply their summaries instead.
const MAX_UNIT_INLINES: usize = 0;
const MAX_HITS: usize = 1024;
const MAX_MUTATIONS: usize = 256;
const MAX_PATH_SEGMENTS: usize = 4;
const MAX_UNIT_PASSES: usize = 12;
const MAX_OVERRIDES: usize = 16;
/// Fields an argument a callee stores keeps apart; with more, the object
/// stored is tainted as a whole.
const MAX_STORED_FIELDS: usize = 16;
const MAX_INDEXED: usize = 16;
const RECEIVER: usize = usize::MAX;
/// Position of a `**mapping` argument, whose keys are not known statically.
const DSPLAT: usize = usize::MAX - 2;
const KEYWORD_BASE: usize = 1 << 20;

/// A point where a bounded abstraction gives up facts (`lossy`: flows may be
/// missed) or merges them under a coarser key (widening: findings may be
/// spurious). Every such event is counted so a report that looks clean can
/// say that it is not complete.
#[derive(Clone, Copy)]
pub(super) enum Cap {
    Labels,
    Types,
    Callables,
    Hits,
    Mutations,
    Ops,
    Overrides,
    InlineDepth,
    DynamicTargets,
    InlineBudget,
    LoopPasses,
    Fields,
    Indexed,
    PathDepth,
    LabelsWidened,
    HitsWidened,
    MutationsWidened,
    /// Runtime syntax outside the bounded JavaScript family frontend.
    UnsupportedConstruct,
    MissingGraphCallable,
}

/// How a path left a statement before its end.
#[derive(Clone)]
enum ExitKind {
    Return,
    /// The raised exception value, for `except ... as name`.
    Raise(Value),
    Break,
    Continue,
}

/// An abrupt exit waiting for the loop, `try` or `finally` that resumes it.
struct Exit {
    kind: ExitKind,
    env: Env,
}

/// Name and lossiness of each `Cap`, in declaration order.
pub(super) const CAPS: [(&str, bool); CAP_COUNT] = [
    ("labels", true),
    ("types", true),
    ("callables", true),
    ("hits", true),
    ("mutations", true),
    ("transform_ops", true),
    ("overrides", true),
    ("inline_depth", true),
    ("dynamic_targets", true),
    ("inline_budget", true),
    ("loop_passes", true),
    ("fields", false),
    ("indexed_positions", false),
    ("path_depth", false),
    ("labels_widened", false),
    ("hits_widened", false),
    ("mutations_widened", false),
    ("unsupported_construct", true),
    ("missing_graph_callable", true),
];

const CAP_COUNT: usize = 19;

/// How many distinct callables and sites a cap keeps as illustrative
/// examples. Counts stay authoritative; the examples are bounded.
const CAP_EXAMPLES: usize = 3;

/// One place a cap gave way: enough to point a reader at the code.
#[derive(Clone)]
pub(super) struct CapSite {
    pub(super) path: Rc<str>,
    pub(super) line: u32,
    pub(super) byte: u32,
}

/// What the engine knows about where it is: the frame it is in and the node
/// it is evaluating. Both are unset outside a frame.
#[derive(Default)]
struct CapScope {
    callable: Option<Rc<str>>,
    path: Option<Rc<str>>,
}

#[derive(Default)]
struct CapRecord {
    counts: [u64; CAP_COUNT],
    callables: [Vec<Rc<str>>; CAP_COUNT],
    sites: [Vec<CapSite>; CAP_COUNT],
}

/// Cap counts with their bounded examples, as taken from a run.
pub(super) struct CapEvents {
    counts: [u64; CAP_COUNT],
    callables: [Vec<Rc<str>>; CAP_COUNT],
    sites: [Vec<CapSite>; CAP_COUNT],
}

impl CapEvents {
    /// One row per cap, in declaration order: count, callables, sites.
    pub(super) fn into_parts(self) -> [(u64, Vec<Rc<str>>, Vec<CapSite>); CAP_COUNT] {
        let mut counts = self.counts.into_iter();
        let mut callables = self.callables.into_iter();
        let mut sites = self.sites.into_iter();
        std::array::from_fn(|_| {
            (
                counts.next().unwrap_or(0),
                callables.next().unwrap_or_default(),
                sites.next().unwrap_or_default(),
            )
        })
    }
}

thread_local! {
    // The engine is single-threaded; one run owns its thread from reset to take.
    // The record is boxed: thread-local storage in a dlopen'd module (the
    // Node and Python extensions) comes from glibc's small static TLS
    // surplus, and an inline `CapRecord` (hundreds of bytes) made Node fail
    // to load the module with "cannot allocate memory in static TLS block".
    static CAP_EVENTS: RefCell<Box<CapRecord>> = RefCell::new(Box::default());
    static CAP_SCOPE: RefCell<CapScope> = RefCell::new(CapScope::default());
    static CAP_SITE: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

/// Points the recorder at the node being evaluated, so a cap note lands on
/// the site that caused it.
pub(super) fn set_cap_site(line: u32, byte: u32) {
    CAP_SITE.with(|site| site.set((line, byte)));
}

pub(super) fn note(cap: Cap) {
    let (line, byte) = CAP_SITE.with(Cell::get);
    let (callable, path) = CAP_SCOPE.with(|scope| {
        let scope = scope.borrow();
        (scope.callable.clone(), scope.path.clone())
    });
    CAP_EVENTS.with(|events| {
        let mut events = events.borrow_mut();
        let index = cap as usize;
        events.counts[index] += 1;
        let Some(callable) = callable else {
            return;
        };
        if events.callables[index].len() < CAP_EXAMPLES
            && !events.callables[index].contains(&callable)
        {
            events.callables[index].push(callable);
        }
        let Some(path) = path else {
            return;
        };
        if events.sites[index].len() >= CAP_EXAMPLES || line == 0 {
            return;
        }
        let here = CapSite { path, line, byte };
        let duplicate = events.sites[index].iter().any(|site| {
            site.line == here.line && site.byte == here.byte && site.path == here.path
        });
        if !duplicate {
            events.sites[index].push(here);
        }
    });
}

/// Returns everything recorded since the previous call and resets it. The
/// scope is cleared too, so a run that ended mid-frame cannot leak into the
/// next one.
pub(super) fn take_cap_events() -> CapEvents {
    CAP_SITE.with(|site| site.set((0, 0)));
    CAP_SCOPE.with(|scope| *scope.borrow_mut() = CapScope::default());
    let record = *CAP_EVENTS.with(|events| events.replace(Box::default()));
    CapEvents {
        counts: record.counts,
        callables: record.callables,
        sites: record.sites,
    }
}

/// Points the recorder at `callable` in `path` until dropped, then restores
/// the enclosing frame's scope.
pub(super) struct CapGuard {
    scope: CapScope,
    site: (u32, u32),
}

impl CapGuard {
    fn enter(callable: Rc<str>, path: Rc<str>) -> Self {
        let scope = CAP_SCOPE.with(|scope| {
            std::mem::replace(
                &mut *scope.borrow_mut(),
                CapScope {
                    callable: Some(callable),
                    path: Some(path),
                },
            )
        });
        let site = CAP_SITE.with(|site| site.replace((0, 0)));
        Self { scope, site }
    }
}

impl Drop for CapGuard {
    fn drop(&mut self) {
        CAP_SCOPE.with(|scope| {
            *scope.borrow_mut() = CapScope {
                callable: self.scope.callable.clone(),
                path: self.scope.path.clone(),
            }
        });
        CAP_SITE.with(|site| site.set(self.site));
    }
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    rules: Vec<RuleSpec>,
    /// Transforms that exist in the analysed code even when no rule expects
    /// them: a label of a rule that does not expect a transform dies there.
    #[serde(default)]
    transforms: Vec<String>,
    /// Legacy taint-in-taint-out models without provenance or language scope.
    #[serde(default)]
    tito: Vec<TitoSpec>,
    /// Provenance-bearing TITO models and neutral overrides.
    #[serde(default)]
    models: Vec<ModelSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TitoSpec {
    selector: String,
    to: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ModelKind {
    Tito,
    Neutral,
}

impl ModelKind {
    fn id(self) -> &'static str {
        match self {
            Self::Tito => "tito",
            Self::Neutral => "neutral",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelSpec {
    kind: ModelKind,
    selector: String,
    #[serde(default)]
    to: Option<String>,
    provenance: String,
    #[serde(default)]
    languages: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleSpec {
    id: String,
    #[serde(default)]
    provenance: Option<String>,
    #[serde(default)]
    sources: Vec<SourceSpec>,
    #[serde(default)]
    sinks: Vec<String>,
    #[serde(default)]
    sanitizers: Vec<SanitizerSpec>,
    #[serde(default)]
    transforms: Vec<String>,
    #[serde(default)]
    partner: Option<PartnerSpec>,
}

/// A source: a selector string, or a receiver source defined in place.
#[derive(Deserialize)]
#[serde(untagged)]
enum SourceSpec {
    Plain(String),
    Receiver(ReceiverSourceSpec),
}

/// `{"receiver": NAME, "bases": [...], "methods": [...], "members": [...],
/// "calls": [...]}`: request data on the receiver of the methods `methods`
/// names (every method when empty) of classes whose base chain reaches one
/// of `bases`, shown as `receiver:NAME`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiverSourceSpec {
    receiver: String,
    bases: Vec<String>,
    #[serde(default)]
    methods: Vec<String>,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    calls: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SanitizerSpec {
    Plain(String),
    Scoped {
        selector: String,
        #[serde(default)]
        role: Role,
    },
}

/// Which side of a rule a sanitizer cuts. `source` sanitizers only apply to
/// labels that have not passed any transform yet; `sink` sanitizers only to
/// labels that completed every transform of their rule.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Role {
    #[default]
    All,
    Source,
    Sink,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartnerSpec {
    sources: Vec<String>,
    sinks: Vec<String>,
}

pub(super) struct SelectorUse {
    pub(super) selector: Selector,
    uses: Vec<(u16, bool)>,
}

struct SanitizerUse {
    selector: SanitizerSelector,
    uses: Vec<(u16, Role)>,
}

struct Rule {
    id: String,
    provenance: Option<String>,
    transforms: Vec<u16>,
    combined: bool,
}

struct TitoModel {
    selector: Selector,
    to: Port,
    languages: u8,
    provenance: Option<String>,
}

/// Every selector of every rule, deduplicated by its raw text so a selector
/// shared by many rules is matched once per call site.
pub(super) struct RuleSet {
    rules: Vec<Rule>,
    pub(super) sources: Vec<SelectorUse>,
    pub(super) sinks: Vec<SelectorUse>,
    sanitizers: Vec<SanitizerUse>,
    transforms: Vec<Regex>,
    /// Declared taint-in-taint-out models: taint at the selector's port
    /// reaches the `to` port (the return value or an updated argument).
    tito: Vec<TitoModel>,
    catalog: Vec<TaintModel>,
    /// Whether any selector carries an argument filter, so call sites read
    /// their literal arguments only when one can use them.
    arg_filters: bool,
    /// The sanitized-flow pass (`--report-sanitized`): a sanitizer marks
    /// the labels it stops instead of dropping them, and only marked
    /// labels that reach a sink are reported, as sanitized flows.
    pub(super) mark_sanitized: bool,
}

impl RuleSet {
    pub(super) fn load(
        sources: &[String],
        sinks: &[String],
        sanitizers: &[String],
        rules: Option<(&str, &str)>,
    ) -> Result<Self> {
        let mut specs = Vec::new();
        let mut extra_transforms = Vec::new();
        let mut tito_specs = Vec::new();
        let mut model_specs = Vec::new();
        // `crate::trace` already rejected half-specified single rules.
        if !sources.is_empty() {
            specs.push(RuleSpec {
                id: "default".into(),
                provenance: None,
                sources: sources.iter().cloned().map(SourceSpec::Plain).collect(),
                sinks: sinks.to_vec(),
                sanitizers: sanitizers
                    .iter()
                    .cloned()
                    .map(SanitizerSpec::Plain)
                    .collect(),
                transforms: Vec::new(),
                partner: None,
            });
        }
        if let Some((label, text)) = rules {
            let file: RuleFile = serde_json::from_str(text)
                .with_context(|| format!("parsing taint rules {label}"))?;
            specs.extend(file.rules);
            extra_transforms = file.transforms;
            tito_specs = file.tito;
            model_specs = file.models;
        }
        if specs.is_empty() {
            bail!("taint analysis was invoked without selectors");
        }
        if specs.len() > usize::from(u16::MAX) {
            bail!("at most {} taint rules are supported", u16::MAX);
        }

        let mut set = Self {
            rules: Vec::new(),
            sources: Vec::new(),
            sinks: Vec::new(),
            sanitizers: Vec::new(),
            transforms: Vec::new(),
            tito: Vec::new(),
            catalog: Vec::new(),
            arg_filters: false,
            mark_sanitized: false,
        };
        for spec in tito_specs {
            let Some(to) = super::parse_port(&spec.to) else {
                bail!("invalid taint-in-taint-out port {:?}", spec.to);
            };
            set.tito.push(TitoModel {
                selector: model_selector(&spec.selector)?,
                to,
                languages: ALL_LANGUAGES,
                provenance: None,
            });
        }
        let mut neutral = Vec::new();
        for spec in model_specs {
            if spec.provenance.trim().is_empty() {
                bail!("model {:?} needs non-empty provenance", spec.selector);
            }
            let languages = language_mask(&spec.languages)?;
            let parsed_to = match spec.to.as_deref() {
                Some(raw) => Some(
                    super::parse_port(raw)
                        .ok_or_else(|| anyhow::anyhow!("invalid model port {raw:?}"))?,
                ),
                None => None,
            };
            let selector = model_selector(&spec.selector)?;
            set.catalog.push(TaintModel {
                kind: spec.kind.id(),
                selector: spec.selector.clone(),
                to: spec.to.clone(),
                provenance: spec.provenance.clone(),
                languages: spec.languages.clone(),
            });
            match spec.kind {
                ModelKind::Tito => {
                    let Some(to) = parsed_to else {
                        bail!("TITO model {:?} needs a `to` port", spec.selector);
                    };
                    set.tito.push(TitoModel {
                        selector,
                        to,
                        languages,
                        provenance: Some(spec.provenance),
                    });
                }
                ModelKind::Neutral => {
                    neutral.push((selector.raw, parsed_to, languages));
                }
            }
        }
        for model in &mut set.tito {
            for (selector, to, languages) in &neutral {
                if model.selector.raw == *selector
                    && to.as_ref().is_none_or(|to| *to == model.to)
                {
                    model.languages &= !languages;
                }
            }
        }
        let mut source_index = HashMap::new();
        let mut sink_index = HashMap::new();
        let mut sanitizer_index: HashMap<String, usize> = HashMap::new();
        let mut transform_index: HashMap<String, u16> = HashMap::new();
        let mut ids = HashSet::new();
        for (index, spec) in specs.into_iter().enumerate() {
            let rule = index as u16;
            if !ids.insert(spec.id.clone()) {
                bail!("duplicate taint rule id {:?}", spec.id);
            }
            if spec
                .provenance
                .as_ref()
                .is_some_and(|value| value.trim().is_empty())
            {
                bail!("taint rule {:?} has empty provenance", spec.id);
            }
            if spec.sources.is_empty() || spec.sinks.is_empty() {
                bail!(
                    "taint rule {:?} needs at least one source and one sink",
                    spec.id
                );
            }
            for source in &spec.sources {
                match source {
                    SourceSpec::Plain(raw) => add_use(
                        &mut set.sources,
                        &mut source_index,
                        raw,
                        true,
                        (rule, false),
                    )?,
                    SourceSpec::Receiver(receiver) => add_receiver_use(
                        &mut set.sources,
                        &mut source_index,
                        receiver,
                        (rule, false),
                    )?,
                }
            }
            for raw in &spec.sinks {
                add_use(&mut set.sinks, &mut sink_index, raw, false, (rule, false))?;
            }
            if let Some(partner) = &spec.partner {
                if partner.sources.is_empty() || partner.sinks.is_empty() {
                    bail!(
                        "taint rule {:?} partner needs at least one source and one sink",
                        spec.id
                    );
                }
                for raw in &partner.sources {
                    add_use(
                        &mut set.sources,
                        &mut source_index,
                        raw,
                        true,
                        (rule, true),
                    )?;
                }
                for raw in &partner.sinks {
                    add_use(&mut set.sinks, &mut sink_index, raw, false, (rule, true))?;
                }
            }
            for sanitizer in &spec.sanitizers {
                let (raw, role) = match sanitizer {
                    SanitizerSpec::Plain(raw) => (raw, Role::All),
                    SanitizerSpec::Scoped { selector, role } => (selector, *role),
                };
                let slot = match sanitizer_index.get(raw) {
                    Some(slot) => *slot,
                    None => {
                        set.sanitizers.push(SanitizerUse {
                            selector: SanitizerSelector::parse(raw)?,
                            uses: Vec::new(),
                        });
                        sanitizer_index.insert(raw.clone(), set.sanitizers.len() - 1);
                        set.sanitizers.len() - 1
                    }
                };
                if !set.sanitizers[slot].uses.contains(&(rule, role)) {
                    set.sanitizers[slot].uses.push((rule, role));
                }
            }
            let mut transforms = Vec::new();
            for raw in &spec.transforms {
                let id = match transform_index.get(raw) {
                    Some(id) => *id,
                    None => {
                        let id = set.transforms.len() as u16;
                        set.transforms.push(Regex::new(raw).with_context(|| {
                            format!("invalid taint transform regex {raw:?}")
                        })?);
                        transform_index.insert(raw.clone(), id);
                        id
                    }
                };
                transforms.push(id);
            }
            if transforms.len() >= usize::from(u8::MAX) {
                bail!("taint rule {:?} has too many transforms", spec.id);
            }
            set.rules.push(Rule {
                id: spec.id,
                provenance: spec.provenance,
                transforms,
                combined: spec.partner.is_some(),
            });
        }
        for raw in extra_transforms {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                transform_index.entry(raw)
            {
                let regex = Regex::new(slot.key()).with_context(|| {
                    format!("invalid taint transform regex {:?}", slot.key())
                })?;
                set.transforms.push(regex);
                slot.insert((set.transforms.len() - 1) as u16);
            }
        }
        let limit = usize::from(u16::MAX);
        if set.sources.len() > limit
            || set.sinks.len() > limit
            || set.sanitizers.len() > limit
            || set.transforms.len() > limit
        {
            bail!("too many distinct taint selectors");
        }
        set.arg_filters = set
            .sources
            .iter()
            .chain(&set.sinks)
            .map(|use_| &use_.selector)
            .chain(set.tito.iter().map(|model| &model.selector))
            .any(|selector| selector.args.is_some())
            || set
                .sanitizers
                .iter()
                .any(|use_| use_.selector.args.is_some());
        Ok(set)
    }

    /// Whether some rule selects `sql` sinks, so the files' SQL calls are
    /// read.
    pub(super) fn has_sql_sinks(&self) -> bool {
        self.sinks.iter().any(|use_| use_.selector.sql.is_some())
    }

    pub(super) fn has_sanitizers(&self) -> bool {
        !self.sanitizers.is_empty()
    }

    pub(super) fn model_catalog(&self) -> Vec<TaintModel> {
        self.catalog.clone()
    }

    pub(super) fn is_sink_callable(&self, name: &str) -> bool {
        self.sinks
            .iter()
            .any(|sink| sink.selector.matches_callable(name))
    }
}

/// A receiver source a rules file defines, under `receiver:NAME`. A name
/// is one definition: a built-in name or a second, different definition is
/// an error rather than a silent choice.
fn add_receiver_use(
    table: &mut Vec<SelectorUse>,
    index: &mut HashMap<String, usize>,
    spec: &ReceiverSourceSpec,
    entry: (u16, bool),
) -> Result<()> {
    let name = spec.receiver.trim();
    let raw = format!("receiver:{name}");
    if name.is_empty() || super::receivers::builtin(name).is_some() {
        bail!(
            "receiver source {raw:?} needs a name of its own (the built-in ones are {})",
            super::receivers::builtin_names().join(", ")
        );
    }
    let clean = |items: &[String]| -> Vec<String> {
        items
            .iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let receiver = super::receivers::ReceiverSpec {
        bases: clean(&spec.bases),
        methods: clean(&spec.methods),
        members: clean(&spec.members),
        calls: clean(&spec.calls),
    };
    if receiver.bases.is_empty() {
        bail!("receiver source {raw:?} needs at least one base class");
    }
    if receiver.members.is_empty() && receiver.calls.is_empty() {
        bail!("receiver source {raw:?} needs at least one member or call");
    }
    let slot = match index.get(&raw) {
        Some(slot) => {
            if table[*slot].selector.receiver.as_deref() != Some(&receiver) {
                bail!("receiver source {raw:?} is defined twice, differently");
            }
            *slot
        }
        None => {
            table.push(SelectorUse {
                selector: Selector::receiver(&raw, receiver),
                uses: Vec::new(),
            });
            index.insert(raw, table.len() - 1);
            table.len() - 1
        }
    };
    if !table[slot].uses.contains(&entry) {
        table[slot].uses.push(entry);
    }
    Ok(())
}

/// A TITO or neutral model's selector: a call selector, never the `sql`
/// sink set.
fn model_selector(raw: &str) -> Result<Selector> {
    let selector = Selector::parse(raw, false)?;
    if selector.sql.is_some() {
        bail!(
            "invalid model selector {raw:?}: `sql` names the SQL sink set, not a call; \
             write a regex over call names"
        );
    }
    Ok(selector)
}

fn add_use(
    table: &mut Vec<SelectorUse>,
    index: &mut HashMap<String, usize>,
    raw: &str,
    source: bool,
    entry: (u16, bool),
) -> Result<()> {
    let slot = match index.get(raw) {
        Some(slot) => *slot,
        None => {
            table.push(SelectorUse {
                selector: Selector::parse(raw, source)?,
                uses: Vec::new(),
            });
            index.insert(raw.to_string(), table.len() - 1);
            table.len() - 1
        }
    };
    if !table[slot].uses.contains(&entry) {
        table[slot].uses.push(entry);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Labels, witnesses and abstract values
// ---------------------------------------------------------------------------

/// A real label is a source fact of one rule; a `Param` label stands for
/// "whatever the caller passes in parameter `index`, at `path`, after the
/// pending operations `ops`".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Label {
    Real {
        rule: u16,
        source: u16,
        state: u8,
        partner: bool,
        /// 1 + the index of the sanitizer that stopped the label; 0 when
        /// none did. Nonzero only in the `--report-sanitized` pass, where a
        /// sanitizer marks a label instead of dropping it.
        cut: u16,
        /// Whether the label came through state one function left for another
        /// or an object under construction. Such a label stays at its own
        /// access path: it is dropped where an object is taken as a whole
        /// ([`Value::all`]), so one tainted option does not taint what an
        /// application object holding it later gives.
        held: bool,
    },
    Param {
        index: u16,
        path: u32,
        ops: u32,
    },
}

impl Label {
    fn is_held(&self) -> bool {
        matches!(self, Self::Real { held: true, .. })
    }

    /// The label with its `held` mark set to `mark`; a parameter's label has
    /// none.
    fn marked(mut self, mark: bool) -> Self {
        if let Self::Real { held, .. } = &mut self {
            *held = mark;
        }
        self
    }

    /// Integer key with the same order as the derived enum/field order.
    #[inline]
    fn sort_key(self) -> u128 {
        match self {
            Self::Real {
                rule,
                source,
                state,
                partner,
                cut,
                held,
            } => {
                (u128::from(rule) << 48)
                    | (u128::from(source) << 32)
                    | (u128::from(cut) << 16)
                    | (u128::from(state) << 8)
                    | (u128::from(partner) << 1)
                    | u128::from(held)
            }
            Self::Param { index, path, ops } => {
                (1 << 127)
                    | (u128::from(index) << 64)
                    | (u128::from(path) << 32)
                    | u128::from(ops)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Op {
    Transform(u16),
    Sanitize(u16),
}

struct StepData {
    callable: Rc<str>,
    path: Rc<str>,
    line: u32,
    kind: StepKind,
    binding: Option<Binding>,
    operation: String,
    /// On a `sql` sink step: the SQL call reached.
    sql: Option<Rc<super::sql::SqlSite>>,
}

/// How a call hop's callee was found (`TaintStep::binding`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Binding {
    /// An edge of cgg's graph at the call, with its confidence and the
    /// cause cgg gives for it being below `high`.
    Graph(Confidence, Option<Uncertainty>),
    /// The tracer's by-name method fan-out: an unresolved method call bound
    /// to the in-tree methods of its name. Not in cgg's graph.
    Name,
    /// The tracer's registry inference: a local loaded from a mapping of
    /// callables. Not in cgg's graph.
    Registry,
    /// The tracer's own resolution of a value (a function passed, stored or
    /// imported, a class's constructor or method), with no edge at the call.
    Tracer,
}

impl Binding {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Graph(..) => "graph",
            Self::Name => "name",
            Self::Registry => "registry",
            Self::Tracer => "tracer",
        }
    }

    /// A `graph` hop's edge confidence, as `-t json` writes it.
    pub(super) fn confidence(self) -> Option<&'static str> {
        match self {
            Self::Graph(confidence, _) => Some(match confidence {
                Confidence::High => "high",
                Confidence::Medium => "medium",
                Confidence::Low => "low",
            }),
            _ => None,
        }
    }

    /// A `graph` hop's uncertainty cause, as `-t json` writes it.
    pub(super) fn uncertain(self) -> Option<&'static str> {
        match self {
            Self::Graph(_, cause) => cause.map(Uncertainty::as_str),
            _ => None,
        }
    }
}

/// What one trace step did, read off the engine's own operation rather
/// than its English text (`TaintStep::kind`, [`STEP_KINDS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepKind {
    /// A selected source produced the value (a call result, parameter,
    /// global, literal, receiver member or constructed object).
    Source,
    /// The value was passed to a callee's parameter.
    Argument,
    /// The callee returned or yielded the value.
    Return,
    /// The caller received the callee's return value.
    CallReturn,
    /// A request/response channel handed the handler's reply back.
    Response,
    /// A callee wrote the value into an argument or the receiver, or code
    /// with no call here did: another method of the class into a field, or
    /// the module or another function into a global.
    Mutation,
    /// A declared taint-in-taint-out model carried the value.
    Model,
    /// A template built elsewhere was interpolated.
    Template,
    /// An out-of-tree base class constructor stored the value.
    ConstructorStore,
    /// A sanitizer stopped the value (only in sanitized flows).
    Sanitizer,
    /// The value reached a selected sink.
    Sink,
}

/// The operation text of a sanitizer step.
fn sanitizer_operation(selector: &str) -> String {
    format!("sanitized by {selector}")
}

/// Every [`StepKind`] id, in declaration order.
pub(crate) const STEP_KINDS: [&str; 11] = [
    "source",
    "argument",
    "return",
    "call-return",
    "response",
    "mutation",
    "model",
    "template",
    "constructor-store",
    "sanitizer",
    "sink",
];

impl StepKind {
    pub(super) fn as_str(self) -> &'static str {
        STEP_KINDS[self as usize]
    }
}

enum WitnessNode {
    Step(Witness, Rc<StepData>),
    Concat(Witness, Witness),
}

type Witness = Option<Rc<WitnessNode>>;

fn witness_step(witness: &Witness, step: &Rc<StepData>) -> Witness {
    Some(Rc::new(WitnessNode::Step(witness.clone(), step.clone())))
}

fn witness_concat(prefix: &Witness, suffix: &Witness) -> Witness {
    match (prefix, suffix) {
        (None, other) | (other, None) => other.clone(),
        _ => Some(Rc::new(WitnessNode::Concat(prefix.clone(), suffix.clone()))),
    }
}

fn witness_root(witness: &Witness) -> Option<Site> {
    let site = |step: &StepData| (step.callable.clone(), step.path.clone(), step.line);
    let mut current = witness.clone();
    let mut fallback = None;
    let mut budget = 4096;
    while let Some(node) = current {
        budget -= 1;
        if budget == 0 {
            break;
        }
        match &*node {
            WitnessNode::Step(parent, step) => {
                if parent.is_none() {
                    return Some(site(step));
                }
                fallback = Some(site(step));
                current = parent.clone();
            }
            WitnessNode::Concat(prefix, suffix) => {
                current = if prefix.is_some() {
                    prefix.clone()
                } else {
                    suffix.clone()
                };
            }
        }
    }
    fallback
}

/// Whether the call `step` makes, if any, is one cgg is certain of.
fn is_certain_step(step: &StepData) -> bool {
    !matches!(
        step.binding,
        Some(Binding::Graph(_, Some(_)) | Binding::Name)
    )
}

/// Whether every call hop of `witness` is one [`materialize`] judges certain;
/// false when it is too large to walk.
fn is_certain(witness: &Witness) -> bool {
    let mut stack: Vec<&WitnessNode> = witness.as_deref().into_iter().collect();
    let mut budget = 4096usize;
    while let Some(node) = stack.pop() {
        budget -= 1;
        if budget == 0 {
            return false;
        }
        match node {
            WitnessNode::Step(parent, step) => {
                if !is_certain_step(step) {
                    return false;
                }
                stack.extend(parent.as_deref());
            }
            WitnessNode::Concat(prefix, suffix) => {
                stack.extend(prefix.as_deref());
                stack.extend(suffix.as_deref());
            }
        }
    }
    true
}

/// The trace a witness spells, and whether every call hop on it is
/// certain: a graph edge cgg marks with no uncertainty cause, or a
/// registry or tracer binding, never a by-name (`name`) hop
/// ([`crate::TaintFinding::certain_path`]). Judged over every step the
/// witness holds, before consecutive duplicates fold and before the
/// trace is cut to [`MAX_TRACE_STEPS`]; a witness too large to walk in
/// full is not judged certain.
fn materialize(
    witness: &Witness,
) -> (Vec<TaintStep>, bool, Option<Rc<super::sql::SqlSite>>) {
    enum Item<'w> {
        Visit(&'w WitnessNode),
        Emit(&'w StepData),
    }
    let mut steps: Vec<TaintStep> = Vec::new();
    let mut stack: Vec<Item<'_>> =
        witness.as_deref().map(Item::Visit).into_iter().collect();
    let mut budget = 16_384usize;
    let mut certain = true;
    let mut sql = None;
    while let Some(item) = stack.pop() {
        match item {
            Item::Emit(step) => {
                if step.sql.is_some() {
                    sql.clone_from(&step.sql);
                }
                certain &= match step.binding {
                    None | Some(Binding::Registry | Binding::Tracer) => true,
                    Some(Binding::Graph(_, cause)) => cause.is_none(),
                    Some(Binding::Name) => false,
                };
                let duplicate = steps.last().is_some_and(|last| {
                    last.line == step.line
                        && last.operation == step.operation
                        && last.callable == *step.callable
                });
                if !duplicate {
                    steps.push(TaintStep {
                        callable: step.callable.to_string(),
                        path: step.path.to_string(),
                        line: step.line,
                        operation: step.operation.clone(),
                        kind: step.kind.as_str(),
                        binding: step.binding.map(Binding::as_str),
                        confidence: step.binding.and_then(Binding::confidence),
                        uncertain: step.binding.and_then(Binding::uncertain),
                    });
                }
            }
            Item::Visit(node) => {
                if budget == 0 {
                    certain = false;
                    continue;
                }
                budget -= 1;
                match node {
                    WitnessNode::Step(parent, step) => {
                        stack.push(Item::Emit(step));
                        if let Some(parent) = parent.as_deref() {
                            stack.push(Item::Visit(parent));
                        }
                    }
                    WitnessNode::Concat(prefix, suffix) => {
                        if let Some(suffix) = suffix.as_deref() {
                            stack.push(Item::Visit(suffix));
                        }
                        if let Some(prefix) = prefix.as_deref() {
                            stack.push(Item::Visit(prefix));
                        }
                    }
                }
            }
        }
    }
    if steps.len() > MAX_TRACE_STEPS {
        let last = steps.pop();
        steps.truncate(MAX_TRACE_STEPS - 1);
        steps.extend(last);
    }
    (steps, certain, sql)
}

/// Sorted label set; each label keeps the first witness that produced it.
/// No label is covered by another the set holds (see `widenable`); the
/// second field avoids searching for `ALL_PATH` in sets that have none.
#[derive(Clone, Default)]
struct Taint(Vec<(Label, Witness)>, bool);

/// The `(index, ops)` group of a parameter label at an exact path below
/// the root, which that group's `ALL_PATH` label covers. A root label
/// stays itself: substituted whole, it carries the argument's structure,
/// types and callables, which the flattened `ALL_PATH` label does not.
fn widenable(label: &Label) -> Option<(u16, u32)> {
    match *label {
        Label::Param { index, path, ops } if path != 0 && path != ALL_PATH => {
            Some((index, ops))
        }
        _ => None,
    }
}

fn anywhere(index: u16, ops: u32) -> Label {
    Label::Param {
        index,
        path: ALL_PATH,
        ops,
    }
}

fn is_anywhere(label: &Label) -> bool {
    matches!(label, Label::Param { path: ALL_PATH, .. })
}

/// Whether the path `id` names no exact place in the parameter.
fn is_cut(id: u32) -> bool {
    id != ALL_PATH && id & CUT != 0
}

/// The path `id` as one that was cut.
fn cut(id: u32) -> u32 {
    id | CUT
}

/// Drops the labels an `ALL_PATH` label in `labels` covers.
fn drop_covered(labels: &mut Vec<(Label, Witness)>) {
    let groups: Vec<(u16, u32)> = labels
        .iter()
        .filter_map(|(label, _)| match *label {
            Label::Param {
                index,
                path: ALL_PATH,
                ops,
            } => Some((index, ops)),
            _ => None,
        })
        .collect();
    if !groups.is_empty() {
        labels.retain(|(label, _)| {
            widenable(label).is_none_or(|group| !groups.contains(&group))
        });
    }
}

impl Taint {
    fn holds_real(&self) -> bool {
        self.0
            .iter()
            .any(|(label, _)| matches!(label, Label::Real { .. }))
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Keeps only the labels `keep` accepts.
    fn retain(&mut self, keep: impl Fn(&Label) -> bool) {
        self.0.retain(|(label, _)| keep(label));
    }

    fn position(&self, label: &Label) -> Result<usize, usize> {
        let key = label.sort_key();
        self.0
            .binary_search_by_key(&key, |(existing, _)| existing.sort_key())
    }

    fn covers(&self, label: &Label) -> bool {
        if label.is_held() && self.position(&label.marked(false)).is_ok() {
            return true;
        }
        if let Label::Param { index, path, ops } = *label
            && is_cut(path)
            && self
                .position(&Label::Param {
                    index,
                    path: path & !CUT,
                    ops,
                })
                .is_ok()
        {
            return true;
        }
        self.1
            && widenable(label)
                .is_some_and(|(index, ops)| self.position(&anywhere(index, ops)).is_ok())
    }

    /// Adds `label` unless the set holds or covers it. A full set first
    /// widens the largest group of exact-path parameter labels to its
    /// `ALL_PATH` label, and refuses the label only when no group can
    /// shrink — so the set never loses a fact it held.
    fn insert(&mut self, label: Label, witness: Witness) -> bool {
        self.insert_with(label, || witness)
    }

    /// `insert` without building a witness for a label already present or
    /// covered by `ALL_PATH`.
    fn insert_with(&mut self, label: Label, witness: impl FnOnce() -> Witness) -> bool {
        if self.covers(&label) {
            return false;
        }
        let at = match self.0.last() {
            Some((existing, _)) if existing == &label => return false,
            Some((existing, _)) if existing < &label => self.0.len(),
            _ => match self.position(&label) {
                Ok(_) => return false,
                Err(at) => at,
            },
        };
        self.0.insert(at, (label, witness()));
        // The unmarked label, sorted just before, says everything the held
        // one does.
        if matches!(label, Label::Real { held: false, .. })
            && self
                .0
                .get(at + 1)
                .is_some_and(|(next, _)| *next == label.marked(true))
        {
            self.0.remove(at + 1);
        }
        if let Label::Param {
            index,
            path: ALL_PATH,
            ops,
        } = label
        {
            self.0.retain(|(existing, _)| {
                widenable(existing).is_none_or(|group| group != (index, ops))
            });
            self.1 = true;
        }
        if self.0.len() <= MAX_LABELS || self.widen() {
            return true;
        }
        self.0.remove(at);
        note(Cap::Labels);
        false
    }

    /// Collapses the group with the most exact-path parameter labels
    /// (the first such group on a tie) into its `ALL_PATH` label until the
    /// set fits. False when no group has two labels to merge.
    fn widen(&mut self) -> bool {
        let mut widened = false;
        while self.0.len() > MAX_LABELS {
            let mut groups = [((0u16, 0u32), 0usize); MAX_LABELS + 1];
            let mut groups_len = 0;
            for (label, _) in &self.0 {
                let Some(group) = widenable(label) else {
                    continue;
                };
                if let Some((_, count)) = groups[..groups_len]
                    .iter_mut()
                    .find(|(existing, _)| *existing == group)
                {
                    *count += 1;
                } else {
                    groups[groups_len] = (group, 1);
                    groups_len += 1;
                }
            }
            let best = groups[..groups_len]
                .iter()
                .filter(|(_, count)| *count >= 2)
                .min_by(|(left_group, left_count), (right_group, right_count)| {
                    right_count
                        .cmp(left_count)
                        .then_with(|| left_group.cmp(right_group))
                })
                .map(|(group, _)| *group);
            let Some((index, ops)) = best else {
                return widened;
            };
            let mut witness = None;
            self.0.retain(|(label, existing)| {
                if widenable(label) != Some((index, ops)) {
                    return true;
                }
                if witness.is_none() {
                    witness = Some(existing.clone());
                }
                false
            });
            let label = anywhere(index, ops);
            if let Err(at) = self.position(&label) {
                self.0.insert(at, (label, witness.flatten()));
            }
            self.1 = true;
            note(Cap::LabelsWidened);
            widened = true;
        }
        widened
    }

    /// Adds `other`'s labels, keeping this set's witness for a label both
    /// hold: one linear merge when they fit and nothing covers or widens,
    /// `insert` per label otherwise.
    fn union(&mut self, other: &Taint) -> bool {
        if other.0.is_empty() {
            return false;
        }
        if self.0.is_empty() {
            self.0.clone_from(&other.0);
            self.1 = other.1;
            return true;
        }
        // Labels of `other` neither held nor covered here.
        let mut fresh = 0usize;
        let mut slow = false;
        {
            let mut mine = self.0.iter().peekable();
            for (label, _) in &other.0 {
                while mine.next_if(|(existing, _)| existing < label).is_some() {}
                if mine.peek().is_some_and(|(existing, _)| existing == label) {
                    continue;
                }
                if self.covers(label) {
                    slow = true;
                    continue;
                }
                fresh += 1;
                slow |= is_anywhere(label)
                    || (matches!(label, Label::Real { .. })
                        && mine
                            .peek()
                            .is_some_and(|(next, _)| *next == label.marked(true)));
            }
        }
        if fresh == 0 {
            return false;
        }
        if slow || self.0.len() + fresh > MAX_LABELS {
            let mut changed = false;
            for (label, witness) in &other.0 {
                changed |= self.insert(*label, witness.clone());
            }
            return changed;
        }
        let mut merged = Vec::with_capacity(self.0.len() + fresh);
        let mut mine = std::mem::take(&mut self.0).into_iter().peekable();
        for (label, witness) in &other.0 {
            while let Some(existing) = mine.next_if(|(existing, _)| existing < label) {
                merged.push(existing);
            }
            if mine.peek().is_none_or(|(existing, _)| existing != label) {
                merged.push((*label, witness.clone()));
            }
        }
        merged.extend(mine);
        self.0 = merged;
        true
    }

    /// Turns the labels of places in the parameters into labels of what is
    /// made of them.
    fn made(&mut self) {
        let exact = |label: &Label| matches!(label, Label::Param { path, .. } if *path != cut(*path));
        if !self.0.iter().any(|(label, _)| exact(label)) {
            return;
        }
        for (label, _) in &mut self.0 {
            if let Label::Param { path, .. } = label {
                *path = cut(*path);
            }
        }
        self.0.sort_by_key(|(label, _)| label.sort_key());
        self.0.dedup_by(|later, first| later.0 == first.0);
        drop_covered(&mut self.0);
    }

    /// Marks every source's label `held`.
    fn hold(&mut self) {
        for (label, _) in &mut self.0 {
            *label = label.marked(true);
        }
        self.0.dedup_by(|later, first| later.0 == first.0);
    }

    fn same_labels(&self, other: &Taint) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|((left, _), (right, _))| left == right)
    }

    fn with_step(&self, step: &Rc<StepData>) -> Taint {
        Taint(
            self.0
                .iter()
                .map(|(label, witness)| (*label, witness_step(witness, step)))
                .collect(),
            self.1,
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Function(CallableId),
    Lambda {
        file: FileId,
        start: usize,
        end: usize,
    },
    /// A callable cgg has no body for, known only by its qualified name so
    /// selectors can still match it when it is called through a value.
    External(Rc<str>),
    /// The `resolve` a `new Promise(executor)` at this byte hands its
    /// executor: its argument is what the promise yields.
    Resolve {
        file: FileId,
        site: usize,
    },
}

/// Class evidence carried in `Value::types`: `Name` is an instance of exactly
/// that class (a constructor result), `Name+` an instance of it or of any
/// subclass (an annotation or a receiver), `class:Name` the class object.
fn class_name(kind: &str) -> &str {
    kind.strip_prefix("class:")
        .unwrap_or(kind)
        .trim_end_matches('+')
}

fn is_declared(kind: &str) -> bool {
    kind.ends_with('+')
}

fn is_class_object(kind: &str) -> bool {
    kind.starts_with("class:")
}

/// A callable value: a function reference, a bound method, a partial
/// application, a closure with the environment it captured, or a call an
/// `async def` has not run yet.
#[derive(Clone)]
struct Callee {
    target: Target,
    receiver: Option<Rc<ArgVal>>,
    bound: Rc<Vec<ArgVal>>,
    bound_keywords: Rc<Vec<(String, ArgVal)>>,
    /// A deferred call's `**mapping` argument.
    bound_dsplat: Option<Rc<ArgVal>>,
    /// A deferred call's first unknown-length `*args` position in `bound`.
    bound_splat: Option<usize>,
    /// Default argument values evaluated at the definition, by parameter.
    defaults: Rc<Vec<(usize, ArgVal)>>,
    captured: Option<Rc<Env>>,
    raw: bool,
    /// Set on the call an `async def` returned instead of running: the
    /// coroutine (or async generator) runs it when awaited (or iterated).
    deferred: Option<Deferred>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Deferred {
    Coroutine,
    AsyncGenerator,
}

impl Callee {
    fn function(id: CallableId) -> Self {
        Self::with_target(Target::Function(id))
    }

    fn with_target(target: Target) -> Self {
        Self {
            target,
            receiver: None,
            bound: Rc::new(Vec::new()),
            bound_keywords: Rc::new(Vec::new()),
            bound_dsplat: None,
            bound_splat: None,
            defaults: Rc::new(Vec::new()),
            captured: None,
            raw: false,
            deferred: None,
        }
    }
}

/// Hidden names for the objects a definition or a pending call holds on
/// to: a default argument's object, an argument of a coroutine not yet
/// awaited. They alias the object, so later mutations reach them and
/// rebinding the name that denoted it does not. Never an access path or an
/// alias key.
const CELL_PREFIX: &str = "\u{2}cell:";

/// An abstract Python value: taint of the value itself, taint of bounded
/// access-path fields, class evidence for dispatch, and callable values.
#[derive(Clone, Default)]
struct Value {
    taint: Taint,
    fields: Vec<(String, Taint)>,
    types: Vec<Rc<str>>,
    callables: Vec<Callee>,
}

impl Value {
    fn holds_param(&self) -> bool {
        let is_param = |taint: &Taint| {
            taint
                .0
                .iter()
                .any(|(label, _)| matches!(label, Label::Param { .. }))
        };
        is_param(&self.taint) || self.fields.iter().any(|(_, taint)| is_param(taint))
    }

    fn holds_real(&self) -> bool {
        self.taint.holds_real() || self.fields.iter().any(|(_, taint)| taint.holds_real())
    }

    fn from_taint(taint: Taint) -> Self {
        Self {
            taint,
            ..Self::default()
        }
    }

    fn is_clean(&self) -> bool {
        self.taint.is_empty() && self.fields.iter().all(|(_, taint)| taint.is_empty())
    }

    /// Every label the value carries, except what a coroutine only yields
    /// once awaited (the coroutine object itself holds no data) and the
    /// exceptions an exception chains (`str(error)` is its own message).
    ///
    /// A `held` label of a field is left out: what is made of the whole object
    /// is not known to hold that field ([`Value::whole`] keeps it).
    fn all(&self) -> Taint {
        self.gathered(false)
    }

    /// `all` with the `held` labels of the fields too: what a sink given the
    /// object is given.
    fn whole(&self) -> Taint {
        self.gathered(true)
    }

    fn gathered(&self, held: bool) -> Taint {
        let mut out = self.taint.clone();
        if !held {
            out.made();
        }
        for (field, taint) in &self.fields {
            if [AWAIT, ".__cause__", ".__context__"]
                .iter()
                .any(|detached| field.starts_with(detached))
            {
                continue;
            }
            // The elements of a list are what the list is made of.
            let element = field
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .is_some_and(|key| {
                    key == "*" || key.bytes().all(|byte| byte.is_ascii_digit())
                });
            if held || element || !taint.0.iter().any(|(label, _)| label.is_held()) {
                out.union(taint);
            } else {
                let mut taint = taint.clone();
                taint.retain(|label| !label.is_held());
                out.union(&taint);
            }
        }
        out
    }

    /// The value with every source's label marked `held`.
    fn held(mut self) -> Self {
        let fields = self.fields.iter_mut().map(|(_, taint)| taint);
        for taint in std::iter::once(&mut self.taint).chain(fields) {
            taint.hold();
        }
        self
    }

    /// `all` plus what awaiting the value would produce, for callees that
    /// may await an argument.
    fn all_with_pending(&self) -> Taint {
        let mut out = self.taint.clone();
        for (_, taint) in &self.fields {
            out.union(taint);
        }
        out
    }

    /// Drops `path` and every field below it.
    fn clear_field(&mut self, path: &str) {
        self.fields.retain(|(field, _)| {
            !(field == path
                || (field.starts_with(path) && is_boundary(field, path.len())))
        });
    }

    fn field_mut(&mut self, path: &str) -> &mut Taint {
        match self
            .fields
            .binary_search_by(|(field, _)| field.as_str().cmp(path))
        {
            Ok(index) => &mut self.fields[index].1,
            Err(mut index) => {
                if self.fields.len() >= MAX_FIELDS {
                    // A clean field makes room before the value widens.
                    let Some(clean) =
                        self.fields.iter().position(|(_, taint)| taint.is_empty())
                    else {
                        note(Cap::Fields);
                        return &mut self.taint;
                    };
                    self.fields.remove(clean);
                    index -= usize::from(clean < index);
                }
                self.fields
                    .insert(index, (path.to_string(), Taint::default()));
                &mut self.fields[index].1
            }
        }
    }

    fn add_type(&mut self, kind: Rc<str>) -> bool {
        add_type(&mut self.types, kind)
    }

    fn add_callable(&mut self, callee: Callee) -> bool {
        add_callable(&mut self.callables, callee)
    }

    fn join(&mut self, other: &Value) -> bool {
        let mut changed = self.taint.union(&other.taint);
        for (field, taint) in &other.fields {
            changed |= self.field_mut(field).union(taint);
        }
        for kind in &other.types {
            changed |= self.add_type(kind.clone());
        }
        for callee in &other.callables {
            changed |= self.add_callable(callee.clone());
        }
        changed
    }

    fn with_step(&self, step: &Rc<StepData>) -> Value {
        Value {
            taint: self.taint.with_step(step),
            fields: self
                .fields
                .iter()
                .map(|(field, taint)| (field.clone(), taint.with_step(step)))
                .collect(),
            types: self.types.clone(),
            callables: self.callables.clone(),
        }
    }
}

/// Field under which a coroutine object keeps the value `await` produces.
const AWAIT: &str = ".__await__";

/// The coroutine an `async def` call returns: awaiting it yields `value`.
fn awaitable(value: Value) -> Value {
    let mut out = Value::default();
    out.field_mut(AWAIT).union(&value.taint);
    for (field, taint) in &value.fields {
        out.field_mut(&format!("{AWAIT}{field}")).union(taint);
    }
    out
}

/// What `await value` produces: a coroutine's result, or the value itself
/// for an awaitable cgg did not build.
fn awaited(value: &Value) -> Value {
    if !value
        .fields
        .iter()
        .any(|(field, _)| field.starts_with(AWAIT))
    {
        return value.clone();
    }
    let mut out = Value::from_taint(value.taint.clone());
    for (field, taint) in &value.fields {
        match field.strip_prefix(AWAIT) {
            Some("") => {
                out.taint.union(taint);
            }
            Some(rest) => {
                out.field_mut(rest).union(taint);
            }
            None => {}
        }
    }
    out
}

/// Whether `value` may be a list or tuple: `*` repeats it.
fn is_sequence(value: &Value) -> bool {
    if value.types.iter().any(|kind| &**kind == "dict") {
        return false;
    }
    value
        .types
        .iter()
        .any(|kind| matches!(&**kind, "list" | "tuple"))
        || value.fields.iter().any(|(field, _)| field.starts_with('['))
}

/// `xs * times`: with a literal count over known positions the elements are
/// copied to their new indices; otherwise each may sit at any index.
fn repeated(value: &Value, times: Option<usize>) -> Value {
    let mut out = Value {
        taint: value.taint.clone(),
        fields: Vec::new(),
        types: value.types.clone(),
        callables: value.callables.clone(),
    };
    let index_of = |field: &str| -> Option<(usize, usize)> {
        let first = path_segments(field).first().copied()?;
        let index = first.strip_prefix('[')?.strip_suffix(']')?.parse().ok()?;
        Some((index, first.len()))
    };
    let indexed: Option<Vec<(usize, usize)>> = value
        .fields
        .iter()
        .filter(|(field, _)| field.starts_with('[') && !field.starts_with("[**keys]"))
        .map(|(field, _)| index_of(field))
        .collect();
    let length = indexed
        .as_ref()
        .and_then(|indexed| indexed.iter().map(|(index, _)| index + 1).max());
    let exact = match (times, length) {
        (Some(times), Some(length))
            if length
                .checked_mul(times)
                .is_some_and(|total| total <= MAX_INDEXED) =>
        {
            Some((length, times))
        }
        _ => None,
    };
    for (field, taint) in &value.fields {
        if !field.starts_with('[') || field.starts_with("[**keys]") {
            out.field_mut(field).union(taint);
            continue;
        }
        match (exact, index_of(field)) {
            (Some((length, times)), Some((index, first))) => {
                for copy in 0..times {
                    let moved = format!("[{}]{}", index + copy * length, &field[first..]);
                    out.field_mut(&moved).union(taint);
                }
            }
            _ => {
                let first = path_segments(field).first().copied().unwrap_or(field);
                out.field_mut(&format!("[*]{}", &field[first.len()..]))
                    .union(taint);
            }
        }
    }
    out
}

/// The field for a sequence element at a known position.
fn indexed_field(position: usize) -> String {
    if position < MAX_INDEXED {
        format!("[{position}]")
    } else {
        note(Cap::Indexed);
        "[*]".to_string()
    }
}

fn add_type(types: &mut Vec<Rc<str>>, kind: Rc<str>) -> bool {
    if types.contains(&kind) {
        return false;
    }
    if types.len() >= MAX_TYPES {
        note(Cap::Types);
        return false;
    }
    types.push(kind);
    true
}

fn add_callable(callables: &mut Vec<Callee>, callee: Callee) -> bool {
    if let Some(existing) = callables
        .iter_mut()
        .find(|existing| existing.target == callee.target)
    {
        // Two pending calls of the same function may hold different
        // arguments: awaiting the joined value may run either.
        return existing.deferred.is_some()
            && existing.deferred == callee.deferred
            && join_deferred(existing, &callee);
    }
    if callables.len() >= MAX_CALLABLES {
        note(Cap::Callables);
        return false;
    }
    callables.push(callee);
    true
}

/// Joins the arguments of another pending call of the same function into
/// `into`; an argument whose holding name differs keeps none.
fn join_deferred(into: &mut Callee, from: &Callee) -> bool {
    fn join_arg(into: &mut ArgVal, from: &ArgVal) -> bool {
        let mut changed = into.value.join(&from.value);
        changed |= hold_shallow(&mut into.value);
        if into.key.is_some() && into.key != from.key {
            into.key = None;
            changed = true;
        }
        changed
    }
    let mut changed = false;
    match (&mut into.receiver, &from.receiver) {
        (Some(mine), Some(theirs)) => changed |= join_arg(Rc::make_mut(mine), theirs),
        (None, Some(theirs)) => {
            into.receiver = Some(theirs.clone());
            changed = true;
        }
        _ => {}
    }
    let bound = Rc::make_mut(&mut into.bound);
    for (index, theirs) in from.bound.iter().enumerate() {
        match bound.get_mut(index) {
            Some(mine) => changed |= join_arg(mine, theirs),
            None => {
                bound.push(theirs.clone());
                changed = true;
            }
        }
    }
    let keywords = Rc::make_mut(&mut into.bound_keywords);
    for (name, theirs) in from.bound_keywords.iter() {
        match keywords.iter_mut().find(|(mine, _)| mine == name) {
            Some((_, mine)) => changed |= join_arg(mine, theirs),
            None => {
                keywords.push((name.clone(), theirs.clone()));
                changed = true;
            }
        }
    }
    match (&mut into.bound_dsplat, &from.bound_dsplat) {
        (Some(mine), Some(theirs)) => changed |= join_arg(Rc::make_mut(mine), theirs),
        (None, Some(theirs)) => {
            into.bound_dsplat = Some(theirs.clone());
            changed = true;
        }
        _ => {}
    }
    let splat = match (into.bound_splat, from.bound_splat) {
        (Some(mine), Some(theirs)) => Some(mine.min(theirs)),
        (mine, theirs) => mine.or(theirs),
    };
    changed |= splat != into.bound_splat;
    into.bound_splat = splat;
    changed
}

/// A coroutine held as an argument of another coroutine holds no coroutine
/// of its own: one nested deeper is folded into the taint of what it held,
/// and its body is not run (a lossy cap). Unbounded, a loop rebinding
/// `x = step(x)` for an `async def step` nested one more coroutine per pass,
/// and every join of two such values recursed once per level — scrapy
/// spent its whole run there.
fn hold_shallow(value: &mut Value) -> bool {
    let mut changed = false;
    for callee in value.callables.iter_mut().filter(|c| c.deferred.is_some()) {
        changed |= fold_held_coroutines(callee);
    }
    changed
}

/// Folds the coroutines `callee`'s held arguments hold into their taint.
fn fold_held_coroutines(callee: &mut Callee) -> bool {
    let holds = |arg: &ArgVal| arg.value.callables.iter().any(|c| c.deferred.is_some());
    let nested = callee.receiver.as_deref().is_some_and(holds)
        || callee.bound.iter().any(holds)
        || callee.bound_keywords.iter().any(|(_, arg)| holds(arg))
        || callee.bound_dsplat.as_deref().is_some_and(holds);
    if !nested {
        return false;
    }
    note(Cap::InlineDepth);
    let fold = |arg: &mut ArgVal| {
        let mut folded = Taint::default();
        arg.value.callables.retain(|inner| {
            if inner.deferred.is_none() {
                return true;
            }
            let held = inner
                .receiver
                .iter()
                .map(|arg| &**arg)
                .chain(inner.bound.iter())
                .chain(inner.bound_keywords.iter().map(|(_, arg)| arg))
                .chain(inner.bound_dsplat.iter().map(|arg| &**arg));
            for arg in held {
                folded.union(&arg.value.all());
            }
            false
        });
        arg.value.taint.union(&folded);
    };
    if let Some(receiver) = &mut callee.receiver {
        fold(Rc::make_mut(receiver));
    }
    for arg in Rc::make_mut(&mut callee.bound) {
        fold(arg);
    }
    for (_, arg) in Rc::make_mut(&mut callee.bound_keywords) {
        fold(arg);
    }
    if let Some(dsplat) = &mut callee.bound_dsplat {
        fold(Rc::make_mut(dsplat));
    }
    true
}

#[derive(Clone, Default)]
struct Slot {
    taint: Taint,
    types: Vec<Rc<str>>,
    callables: Vec<Callee>,
}

impl Slot {
    fn add_type(&mut self, kind: Rc<str>) -> bool {
        add_type(&mut self.types, kind)
    }

    fn add_callable(&mut self, callee: Callee) -> bool {
        add_callable(&mut self.callables, callee)
    }
}

type Env = BTreeMap<String, Slot>;

/// Env keys recording which other names' objects a name may denote: `b = a`
/// stores `a` as a type of `\u{1}alias:b`. With one target and no slots of
/// its own, `b` must be `a`, and every access goes to `a`'s slots. Where
/// paths that disagree join, `b` may be any of several targets, or also its
/// own object (slots under `b`): reads join them all, and writes update each
/// weakly. Keys sort before identifiers and never collide with an access
/// path.
const ALIAS_PREFIX: &str = "\u{1}alias:";

fn alias_key(name: &str) -> String {
    format!("{ALIAS_PREFIX}{name}")
}

fn alias_targets(env: &Env, name: &str) -> Vec<Rc<str>> {
    env.get(&alias_key(name))
        .map(|slot| slot.types.clone())
        .unwrap_or_default()
}

fn alias_names(env: &Env) -> Vec<String> {
    env.range::<str, _>((Bound::Included(ALIAS_PREFIX), Bound::Unbounded))
        .take_while(|(key, _)| key.starts_with(ALIAS_PREFIX))
        .map(|(key, _)| key[ALIAS_PREFIX.len()..].to_string())
        .collect()
}

/// Slots strictly below `key` (`key.…`, `key[…]`), found by two bounded
/// ranges so that sibling names sharing the prefix (`a1`, `a10`) are never
/// visited.
fn below<'e>(
    env: &'e Env,
    key: &str,
) -> impl Iterator<Item = (&'e String, &'e Slot)> + 'e {
    env.range::<String, _>(format!("{key}.")..format!("{key}/"))
        .chain(env.range::<String, _>(format!("{key}[")..format!("{key}\\")))
}

/// The slots of `root` itself and of every access path below it.
fn root_keys(env: &Env, root: &str) -> Vec<String> {
    env.get_key_value(root)
        .into_iter()
        .chain(below(env, root))
        .map(|(key, _)| key.clone())
        .collect()
}

/// The one object `name` must denote, when it is a must-alias.
fn must_target(env: &Env, name: &str) -> Option<Rc<str>> {
    let targets = alias_targets(env, name);
    (targets.len() == 1 && root_keys(env, name).is_empty()).then(|| targets[0].clone())
}

fn env_has_root(env: &Env, root: &str) -> bool {
    env.contains_key(root)
        || env.contains_key(&alias_key(root))
        || below(env, root).next().is_some()
}

/// Replaces what `env` holds at `key` (through a must-alias of its root)
/// with `value`.
fn put_value(env: &mut Env, key: &str, value: &Value) {
    let (root, suffix) = access_root_and_suffix(key);
    let key = match must_target(env, root) {
        Some(target) => format!("{target}{suffix}"),
        None => key.to_string(),
    };
    for stale in root_keys(env, &key) {
        env.remove(&stale);
    }
    env.insert(
        key.clone(),
        Slot {
            taint: value.taint.clone(),
            types: value.types.clone(),
            callables: value.callables.clone(),
        },
    );
    for (field, taint) in &value.fields {
        env.entry(bound_path(&format!("{key}{field}")))
            .or_default()
            .taint
            .union(taint);
    }
}

fn join_slot(into: &mut Slot, from: &Slot) {
    into.taint.union(&from.taint);
    for kind in &from.types {
        into.add_type(kind.clone());
    }
    for callee in &from.callables {
        into.add_callable(callee.clone());
    }
}

/// Stops `name` from denoting `target`'s object: `name` keeps a copy of
/// what that object holds now, joined into its own slots, and may still
/// denote whatever `target` itself may alias (`inherited`).
fn detach_alias(env: &mut Env, name: &str, target: &str, inherited: &[Rc<str>]) {
    let mut targets = alias_targets(env, name);
    targets.retain(|candidate| &**candidate != target);
    for candidate in inherited {
        if &**candidate != name && !targets.contains(candidate) {
            targets.push(candidate.clone());
        }
    }
    let copies: Vec<(String, Slot)> = root_keys(env, target)
        .into_iter()
        .map(|key| (format!("{name}{}", &key[target.len()..]), env[&key].clone()))
        .collect();
    for (key, slot) in copies {
        join_slot(env.entry(key).or_default(), &slot);
    }
    if targets.is_empty() {
        env.remove(&alias_key(name));
    } else if let Some(slot) = env.get_mut(&alias_key(name)) {
        slot.types = targets;
    }
}

/// `root` is about to name another object: it stops being an alias, and the
/// names that may denote it keep the object it named until now. That object
/// stays one object: the first such name takes it over, and the others
/// alias that name. Returns the name that took it over.
fn detach_root(env: &mut Env, root: &str) -> Option<String> {
    let inherited = alias_targets(env, root);
    let aliases: Vec<String> = env
        .range::<str, _>((Bound::Included(ALIAS_PREFIX), Bound::Unbounded))
        .take_while(|(key, _)| key.starts_with(ALIAS_PREFIX))
        .filter(|(_, slot)| slot.types.iter().any(|target| &**target == root))
        .map(|(key, _)| key[ALIAS_PREFIX.len()..].to_string())
        .collect();
    env.remove(&alias_key(root));
    let (heir, rest) = aliases.split_first()?;
    detach_alias(env, heir, root, &inherited);
    let heir_name: Rc<str> = Rc::from(heir.as_str());
    for name in rest {
        if let Some(slot) = env.get_mut(&alias_key(name)) {
            slot.types.retain(|target| &**target != root);
            if !slot.types.contains(&heir_name) {
                slot.types.push(heir_name.clone());
            }
        }
    }
    Some(heir.clone())
}

/// Names whose alias targets differ between two environments about to be
/// joined.
fn diverging_aliases(left: &Env, right: &Env) -> Vec<String> {
    let same = |name: &str| {
        let (mut a, mut b) = (alias_targets(left, name), alias_targets(right, name));
        a.sort();
        b.sort();
        a == b
    };
    let mut out: Vec<String> = alias_names(left)
        .into_iter()
        .chain(alias_names(right))
        .filter(|name| !same(name))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether two environments hold the same labels, types and callables.
fn same_env(left: &Env, right: &Env) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|((a, x), (b, y))| {
            a == b
                && x.taint.same_labels(&y.taint)
                && x.types == y.types
                && x.callables.len() == y.callables.len()
        })
}

/// A call's bound arguments while one summary is applied to them, with
/// each argument's projection along a parameter path once it is asked for.
struct Actuals<'b> {
    bound: &'b [Option<ArgVal>],
    projections: FxHashMap<(u16, u32, bool), Taint>,
}

#[derive(Clone, Default)]
struct ArgVal {
    value: Value,
    key: Option<String>,
    index: Option<String>,
}

#[derive(Clone, Default)]
struct CallArgs {
    receiver: Option<ArgVal>,
    positional: Vec<ArgVal>,
    keywords: Vec<(String, ArgVal)>,
    dsplat: Option<ArgVal>,
    /// Index of the positional argument standing for a `*iterable` of
    /// unknown length: it fills every later position too.
    splat: Option<usize>,
}

impl CallArgs {
    fn at(&self, position: usize) -> Option<&ArgVal> {
        if position == RECEIVER {
            self.receiver.as_ref()
        } else if position == DSPLAT {
            self.dsplat.as_ref()
        } else if position >= KEYWORD_BASE {
            self.keywords
                .get(position - KEYWORD_BASE)
                .map(|(_, arg)| arg)
        } else {
            self.positional.get(position)
        }
    }

    fn at_mut(&mut self, position: usize) -> Option<&mut ArgVal> {
        if position == RECEIVER {
            self.receiver.as_mut()
        } else if position == DSPLAT {
            self.dsplat.as_mut()
        } else if position >= KEYWORD_BASE {
            self.keywords
                .get_mut(position - KEYWORD_BASE)
                .map(|(_, arg)| arg)
        } else {
            self.positional.get_mut(position)
        }
    }

    fn dsplat_value(&self) -> Option<&Value> {
        self.dsplat.as_ref().map(|arg| &arg.value)
    }

    fn all_taint(&self) -> Taint {
        let mut out = Taint::default();
        if let Some(receiver) = &self.receiver {
            out.union(&receiver.value.all());
        }
        for arg in &self.positional {
            out.union(&arg.value.all());
        }
        for (_, arg) in &self.keywords {
            out.union(&arg.value.all());
        }
        if let Some(dsplat) = &self.dsplat {
            out.union(&dsplat.value.all());
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Mode {
    Full,
    Partial(u32),
    Triggered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct HitKey {
    param: u16,
    path: u32,
    ops: u32,
    rule: u16,
    sink: u16,
    partner: bool,
    mode: Mode,
}

#[derive(Clone)]
struct Hit {
    key: HitKey,
    witness: Witness,
}

/// What a callee does with its parameters, in terms of `Param` labels.
#[derive(Clone, Default)]
struct Summary {
    ret: Value,
    mutations: Vec<(u16, String, Taint)>,
    /// Parameters whose mutation suffixes collapsed to the root.
    widened_mutations: BTreeSet<u16>,
    hits: Vec<Hit>,
    /// It calls something a parameter holds, itself or in a function it
    /// calls: only a caller that knows the argument sees what runs.
    invokes: bool,
    /// Some `return` yields a tainted value itself, not only an object an
    /// unresolved call made of one (`Frame::made_by`).
    plain: bool,
}

impl Summary {
    /// Whether a source's label comes out of the function.
    fn holds_real(&self) -> bool {
        self.ret.holds_real()
            || self
                .mutations
                .iter()
                .any(|(_, _, taint)| taint.holds_real())
    }

    /// Adds `hit` unless a hit with the same key at the parameter's root
    /// covers it: the root projects to every label of the argument, as
    /// `ALL_PATH` does, so both are kept as the root. A full list first
    /// widens the largest group of hits differing only in their path to
    /// the root, and refuses the hit only when no group can shrink.
    fn add_hit(&mut self, mut hit: Hit) -> bool {
        if hit.key.path == ALL_PATH {
            hit.key.path = 0;
        }
        let key = hit.key;
        let root = HitKey { path: 0, ..key };
        if key.path != 0 && self.hit_position(&root).is_ok() {
            return false;
        }
        let Err(at) = self.hit_position(&key) else {
            return false;
        };
        self.hits.insert(at, hit);
        if key.path == 0 {
            self.hits.retain(|existing| {
                existing.key.path == 0
                    || HitKey {
                        path: 0,
                        ..existing.key
                    } != root
            });
        }
        if self.hits.len() <= MAX_HITS || self.widen_hits() {
            return true;
        }
        self.hits.remove(at);
        note(Cap::Hits);
        false
    }

    fn hit_position(&self, key: &HitKey) -> Result<usize, usize> {
        self.hits.binary_search_by(|existing| existing.key.cmp(key))
    }

    /// `Taint::widen` for hits: the largest group of hits differing only in
    /// their path collapses to its root hit until the list fits.
    fn widen_hits(&mut self) -> bool {
        let mut widened = false;
        while self.hits.len() > MAX_HITS {
            let mut counts: BTreeMap<HitKey, usize> = BTreeMap::new();
            for hit in &self.hits {
                if hit.key.path != 0 {
                    *counts.entry(HitKey { path: 0, ..hit.key }).or_default() += 1;
                }
            }
            let mut best: Option<(HitKey, usize)> = None;
            for (root, count) in counts {
                if count >= 2 && best.is_none_or(|(_, most)| count > most) {
                    best = Some((root, count));
                }
            }
            let Some((root, _)) = best else {
                return widened;
            };
            let mut witness = None;
            self.hits.retain(|hit| {
                if hit.key.path == 0 || (HitKey { path: 0, ..hit.key }) != root {
                    return true;
                }
                if witness.is_none() {
                    witness = Some(hit.witness.clone());
                }
                false
            });
            if let Err(at) = self.hit_position(&root) {
                self.hits.insert(
                    at,
                    Hit {
                        key: root,
                        witness: witness.flatten(),
                    },
                );
            }
            note(Cap::HitsWidened);
            widened = true;
        }
        widened
    }

    /// Adds a mutation at `suffix`. Once this parameter's suffixes have
    /// widened to the root, later suffixes merge there and cannot regrow
    /// the list.
    fn add_mutation(&mut self, param: u16, suffix: &str, taint: &Taint) -> bool {
        if taint.is_empty() {
            return false;
        }
        if self.widened_mutations.contains(&param) {
            let (_, _, root) = self
                .mutations
                .iter_mut()
                .find(|(index, path, _)| *index == param && path.is_empty())
                .expect("a widened mutation parameter has its root");
            return root.union(taint);
        }
        if let Some((_, _, existing)) = self
            .mutations
            .iter_mut()
            .find(|(index, path, _)| *index == param && path == suffix)
        {
            return existing.union(taint);
        }
        self.mutations
            .push((param, suffix.to_string(), taint.clone()));
        if self.mutations.len() <= MAX_MUTATIONS || self.widen_mutations() {
            return true;
        }
        self.mutations.pop();
        note(Cap::Mutations);
        false
    }

    /// Collapses the parameter with the most suffix mutations into one
    /// root mutation, joining their taint. False when no group can shrink.
    fn widen_mutations(&mut self) -> bool {
        let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
        for (param, _, _) in &self.mutations {
            *counts.entry(*param).or_default() += 1;
        }
        let mut best: Option<(u16, usize)> = None;
        for (param, count) in counts {
            if count >= 2 && best.is_none_or(|(_, most)| count > most) {
                best = Some((param, count));
            }
        }
        let Some((param, _)) = best else {
            return false;
        };
        self.widen_mutation_param(param)
    }

    fn widen_mutation_param(&mut self, param: u16) -> bool {
        if !self.widened_mutations.insert(param) {
            return false;
        }
        let mut joined = Taint::default();
        self.mutations.retain(|(index, _, taint)| {
            if *index != param {
                return true;
            }
            joined.union(taint);
            false
        });
        self.mutations.push((param, String::new(), joined));
        note(Cap::MutationsWidened);
        true
    }

    fn absorb(&mut self, other: &Summary) -> bool {
        let invokes = other.invokes && !self.invokes;
        self.invokes |= invokes;
        let plain = other.plain && !self.plain;
        self.plain |= plain;
        let mut changed = invokes | plain | self.ret.join(&other.ret);
        for param in &other.widened_mutations {
            changed |= self.widen_mutation_param(*param);
        }
        for (param, suffix, taint) in &other.mutations {
            changed |= self.add_mutation(*param, suffix, taint);
        }
        for hit in &other.hits {
            changed |= self.add_hit(hit.clone());
        }
        changed
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct PathKey {
    segments: [u32; MAX_PATH_SEGMENTS],
    len: u8,
}

#[derive(Clone, Copy, Default)]
struct SuffixPath {
    segments: [u32; MAX_PATH_SEGMENTS],
    len: u8,
    overflow: bool,
}

#[derive(Default)]
struct Interner {
    /// Each path has two ids, its own and the `CUT` one after it.
    paths: Vec<Rc<str>>,
    path_keys: FxHashMap<PathKey, u32>,
    path_parts: Vec<PathKey>,
    /// Whether extending this path has already reported path widening.
    path_widened: Vec<bool>,
    segments: Vec<Rc<str>>,
    segment_ids: FxHashMap<Rc<str>, u32>,
    ops: Vec<Rc<[Op]>>,
    op_ids: FxHashMap<Rc<[Op]>, u32>,
    /// Suffixes are parsed once into at most `MAX_PATH_SEGMENTS` interned
    /// segments. Path composition hashes one fixed-size segment key instead
    /// of retaining every `(base, suffix)` pair.
    suffix_ids: FxHashMap<Rc<str>, u32>,
    suffixes: Vec<SuffixPath>,
}

impl Interner {
    fn new() -> Self {
        let mut interner = Self::default();
        interner.intern_path(PathKey::default());
        interner.ops_id(&[]);
        interner
    }

    fn path_str(&self, id: u32) -> Rc<str> {
        self.paths[id as usize].clone()
    }

    fn segment_id(&mut self, segment: &str) -> u32 {
        if let Some(id) = self.segment_ids.get(segment) {
            return *id;
        }
        let id = self.segments.len() as u32;
        let shared: Rc<str> = Rc::from(segment);
        self.segments.push(shared.clone());
        self.segment_ids.insert(shared, id);
        id
    }

    fn suffix_id(&mut self, suffix: &str) -> u32 {
        if let Some(id) = self.suffix_ids.get(suffix) {
            return *id;
        }
        let segments = path_segments(suffix);
        let mut parsed = SuffixPath {
            len: segments.len().min(MAX_PATH_SEGMENTS) as u8,
            overflow: segments.len() > MAX_PATH_SEGMENTS,
            ..SuffixPath::default()
        };
        for (index, segment) in segments.into_iter().take(MAX_PATH_SEGMENTS).enumerate() {
            parsed.segments[index] = self.segment_id(segment);
        }
        let id = self.suffixes.len() as u32;
        self.suffixes.push(parsed);
        self.suffix_ids.insert(Rc::from(suffix), id);
        id
    }

    fn intern_path(&mut self, key: PathKey) -> u32 {
        if let Some(id) = self.path_keys.get(&key) {
            return *id;
        }
        let mut written = String::new();
        for segment in &key.segments[..usize::from(key.len)] {
            written.push_str(&self.segments[*segment as usize]);
        }
        let id = self.paths.len() as u32;
        let written: Rc<str> = Rc::from(written);
        self.path_keys.insert(key, id);
        self.paths.extend([written.clone(), written]);
        self.path_parts.extend([key, key]);
        self.path_widened.extend([false, false]);
        id
    }

    /// `base` with the non-empty suffix numbered as `suffix_id`, appended
    /// and bounded. `ALL_PATH` stays itself. A path that would grow past
    /// the bound widens to its first segment, which covers every path below
    /// it: `.a.b.c.d.e` becomes `.a`. Widening to `ALL_PATH` instead made
    /// one deep field taint the whole object (all of `self`), and on the
    /// corpus nearly every finding that added was spurious.
    fn join_suffix(&mut self, base: u32, suffix_id: u32) -> u32 {
        if base == ALL_PATH {
            return ALL_PATH;
        }
        // Below an object, what is made of it reads as the object does.
        let base = if base == MADE_PATH { 0 } else { base };
        let mut key = self.path_parts[base as usize];
        let available = MAX_PATH_SEGMENTS - usize::from(key.len);
        let suffix = self.suffixes[suffix_id as usize];
        let take = available.min(usize::from(suffix.len));
        for index in 0..take {
            key.segments[usize::from(key.len) + index] = suffix.segments[index];
        }
        key.len += take as u8;
        let widened = suffix.overflow || usize::from(suffix.len) > available;
        if widened {
            if !self.path_widened[base as usize] {
                self.path_widened[base as usize] = true;
                note(Cap::PathDepth);
            }
            let mut first = PathKey {
                len: 1,
                ..PathKey::default()
            };
            first.segments[0] = key.segments[0];
            return cut(self.intern_path(first));
        }
        self.intern_path(key) | (base & CUT)
    }

    fn ops_id(&mut self, ops: &[Op]) -> u32 {
        if let Some(id) = self.op_ids.get(ops) {
            return *id;
        }
        let id = self.ops.len() as u32;
        let shared: Rc<[Op]> = Rc::from(ops);
        self.ops.push(shared.clone());
        self.op_ids.insert(shared, id);
        id
    }

    fn ops(&self, id: u32) -> Rc<[Op]> {
        self.ops[id as usize].clone()
    }

    fn concat(&mut self, first: u32, second: u32) -> u32 {
        if second == 0 {
            return first;
        }
        if first == 0 {
            return second;
        }
        let mut ops = self.ops[first as usize].to_vec();
        ops.extend_from_slice(&self.ops[second as usize]);
        if ops.len() > MAX_OPS {
            note(Cap::Ops);
            ops.truncate(MAX_OPS);
        }
        self.ops_id(&ops)
    }

    fn push(&mut self, base: u32, op: Op) -> u32 {
        let mut ops = self.ops[base as usize].to_vec();
        if ops.len() >= MAX_OPS {
            note(Cap::Ops);
            return base;
        }
        ops.push(op);
        self.ops_id(&ops)
    }
}

/// Splits an access path into `.name` and `[index]` segments.
fn path_segments(path: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut in_index = false;
    for (offset, character) in path.char_indices() {
        match character {
            ']' if in_index => in_index = false,
            _ if in_index => {}
            '.' | '[' => {
                if offset > start {
                    segments.push(&path[start..offset]);
                }
                start = offset;
                in_index = character == '[';
            }
            _ => {}
        }
    }
    if start < path.len() {
        segments.push(&path[start..]);
    }
    segments
}

/// Bounds a key or suffix to `MAX_PATH_SEGMENTS` segments after its root.
fn bound_path(path: &str) -> String {
    let (root, suffix) = access_root_and_suffix(path);
    let mut completed = 0usize;
    let mut in_index = false;
    for (offset, character) in suffix.char_indices() {
        match character {
            ']' if in_index => in_index = false,
            _ if in_index => {}
            '.' | '[' => {
                if offset > 0 {
                    completed += 1;
                    if completed == MAX_PATH_SEGMENTS {
                        note(Cap::PathDepth);
                        return format!("{root}{}", &suffix[..offset]);
                    }
                }
                in_index = character == '[';
            }
            _ => {}
        }
    }
    path.to_string()
}

/// Strict ancestors of `key` at segment boundaries, longest first.
fn ancestors(key: &str) -> Vec<&str> {
    let (root, suffix) = access_root_and_suffix(key);
    let mut out = Vec::new();
    let mut end = root.len();
    let mut boundaries = vec![end];
    for segment in path_segments(suffix) {
        end += segment.len();
        boundaries.push(end);
    }
    boundaries.pop();
    for boundary in boundaries.into_iter().rev() {
        if boundary > 0 {
            out.push(&key[..boundary]);
        }
    }
    out
}

/// The labels of `value` an option field `field` (`.text`, `["text"]`)
/// may hold: the field and what is below it, the value's own labels and an
/// unknown key's; the whole value when `field` is `None`.
fn field_taint(value: &Value, field: Option<&str>) -> Taint {
    let Some(field) = field else {
        return value.whole();
    };
    let mut out = value.taint.clone();
    for (path, taint) in &value.fields {
        if path == "[*]"
            || path == field
            || (path.starts_with(field) && is_boundary(path, field.len()))
        {
            out.union(taint);
        }
    }
    out
}

/// Whether an index segment is a literal string key (`["name"]`).
fn is_named_key(segment: &str) -> bool {
    segment
        .strip_prefix('[')
        .is_some_and(|key| key.starts_with(['"', '\'']))
}

fn is_boundary(text: &str, at: usize) -> bool {
    matches!(text.as_bytes().get(at), Some(b'.') | Some(b'['))
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect()
}

fn line_of(node: Node<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

fn is_super_call(node: Node<'_>, source: &[u8]) -> bool {
    node.kind() == "call"
        && node
            .child_by_field_name("function")
            .and_then(|function| function.utf8_text(source).ok())
            == Some("super")
}

fn string_literal(node: Node<'_>, source: &[u8]) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let mut text = String::new();
    for child in children(node) {
        match child.kind() {
            "interpolation" => return None,
            "string_content" | "string_fragment" | "escape_sequence" => {
                text.push_str(child.utf8_text(source).ok()?);
            }
            _ => {}
        }
    }
    Some(text)
}

fn literal_index(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "string" => string_literal(node, source).map(|text| format!("[\"{text}\"]")),
        "integer" => node.utf8_text(source).ok().map(|text| format!("[{text}]")),
        _ => None,
    }
}

/// The parameters of a lambda or a JavaScript function.
fn closure_specs(
    node: Node<'_>,
    source: &[u8],
    language: AnalysisLanguage,
) -> Vec<ParamSpec> {
    if language.is_javascript_family() {
        return javascript::function_specs(node, source);
    }
    node.child_by_field_name("parameters")
        .map(|parameters| param_specs(parameters, source))
        .unwrap_or_default()
}

/// Array methods that run a callback on each element.
fn runs_on_elements(method: &str) -> bool {
    matches!(
        method,
        "forEach"
            | "map"
            | "flatMap"
            | "filter"
            | "some"
            | "every"
            | "find"
            | "findIndex"
            | "findLast"
            | "findLastIndex"
            | "reduce"
            | "reduceRight"
    )
}

/// Builtin container and string method names. A same-named method found only
/// by name is no evidence that an untyped receiver is an instance of its class.
fn is_container_method(name: &str) -> bool {
    matches!(
        name,
        "get"
            | "update"
            | "append"
            | "appendleft"
            | "extend"
            | "add"
            | "insert"
            | "pop"
            | "popleft"
            | "setdefault"
            | "keys"
            | "values"
            | "items"
            | "copy"
            | "remove"
            | "discard"
            | "clear"
            | "index"
            | "count"
            | "sort"
            | "format"
            | "join"
            | "split"
            | "strip"
            | "lower"
            | "upper"
            | "replace"
    )
}

fn dunder_for(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "+" => "__add__",
        "-" => "__sub__",
        "*" => "__mul__",
        "/" => "__truediv__",
        "//" => "__floordiv__",
        "%" => "__mod__",
        "**" => "__pow__",
        "@" => "__matmul__",
        "<<" => "__lshift__",
        ">>" => "__rshift__",
        "&" => "__and__",
        "|" => "__or__",
        "^" => "__xor__",
        _ => return None,
    })
}

fn mangle(key: &str, class: &str) -> String {
    let (root, suffix) = access_root_and_suffix(key);
    let class = class.trim_start_matches('_');
    let mut out = root.to_string();
    for segment in path_segments(suffix) {
        match segment.strip_prefix(".__") {
            Some(name) if !name.ends_with("__") && !class.is_empty() => {
                out.push_str(&format!("._{class}__{name}"));
            }
            _ => out.push_str(segment),
        }
    }
    out
}

fn is_static(function: &Function) -> bool {
    function
        .decorators
        .iter()
        .any(|decorator| decorator.text == "staticmethod")
}

fn is_classmethod(function: &Function) -> bool {
    function
        .decorators
        .iter()
        .any(|decorator| decorator.text == "classmethod")
}

fn is_property(function: &Function) -> bool {
    function
        .decorators
        .iter()
        .any(|decorator| decorator.text.ends_with("property"))
}

/// The `get` accessors of JavaScript classes, by property name. Classes
/// are not modelled there, so a read is answered by name.
fn javascript_getters<'a>(
    graph: &'a Graph,
    files: &'a HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
) -> HashMap<&'a str, Vec<CallableId>> {
    let mut getters: HashMap<&str, Vec<CallableId>> = HashMap::new();
    let mut written: HashSet<&[u8]> = HashSet::new();
    let mut methods: Vec<&Function> = functions
        .values()
        .filter(|function| is_method(function))
        .filter(|function| files[&function.file].language.is_javascript_family())
        .collect();
    methods.sort_by_key(|function| (function.file, function.start));
    for function in methods {
        let file = &files[&function.file];
        // `get` follows modifiers only, before the name.
        let text = &file.source[function.start..function.end];
        let head = text.split(|byte| *byte == b'(').next().unwrap_or(text);
        // Accessors written alike answer alike.
        if head
            .split(|byte| byte.is_ascii_whitespace())
            .rev()
            .skip(1)
            .any(|word| word == b"get")
            && written.insert(text)
        {
            getters
                .entry(graph.callables[&function.id].simple_name.as_str())
                .or_default()
                .push(function.id);
        }
    }
    getters
}

fn is_method(function: &Function) -> bool {
    function.class.is_some() && !is_static(function) && !function.specs.is_empty()
}

// ---------------------------------------------------------------------------
// Class and module indexes
// ---------------------------------------------------------------------------

/// Python bases whose constructors keep none of their arguments.
const STATELESS_BASES: [&str; 4] = ["object", "ABC", "Generic", "Protocol"];

#[derive(Default)]
struct ClassInfo {
    bases: Vec<String>,
    methods: HashMap<String, CallableId>,
    setters: HashMap<String, CallableId>,
    fields: Vec<String>,
    synthesized: bool,
    /// A `TypedDict`: its synthesized constructor fills keys, not attributes.
    typed_dict: bool,
}

/// Overrides of one method below one class, and whether `MAX_OVERRIDES`
/// cut them (counted again on every lookup, as the uncached walk did).
type OverrideTable = FxHashMap<Box<str>, FxHashMap<Box<str>, (Vec<CallableId>, bool)>>;

#[derive(Default)]
struct Classes {
    classes: HashMap<String, ClassInfo>,
    derived: HashMap<String, Vec<String>>,
    properties: HashMap<String, Vec<CallableId>>,
    /// `overrides` results by class then method, methods then setters.
    overrides: RefCell<[OverrideTable; 2]>,
}

impl Classes {
    fn build(
        graph: &Graph,
        files: &HashMap<FileId, ParsedFile>,
        functions: &HashMap<CallableId, Function>,
    ) -> Self {
        let mut classes = Self::default();
        let mut file_ids: Vec<_> = files.keys().copied().collect();
        file_ids.sort_unstable();
        for id in file_ids {
            let file = &files[&id];
            collect_classes(file.tree.root_node(), &file.source, &mut classes.classes);
        }
        let mut sorted: Vec<&Function> = functions.values().collect();
        sorted.sort_by_key(|function| (function.file, function.start));
        for function in sorted {
            let Some(class) = &function.class else {
                continue;
            };
            let Some(info) = classes.classes.get_mut(class) else {
                continue;
            };
            let name = graph.callables[&function.id].simple_name.clone();
            if function
                .decorators
                .iter()
                .any(|decorator| decorator.text.ends_with(".setter"))
            {
                info.setters.entry(name).or_insert(function.id);
            } else if !function
                .decorators
                .iter()
                .any(|decorator| decorator.text.ends_with(".deleter"))
            {
                if is_property(function) {
                    classes
                        .properties
                        .entry(name.clone())
                        .or_default()
                        .push(function.id);
                }
                let Some(info) = classes.classes.get_mut(class) else {
                    continue;
                };
                info.methods.entry(name).or_insert(function.id);
            }
        }
        let mut derived: HashMap<String, Vec<String>> = HashMap::new();
        for (name, info) in &classes.classes {
            for base in &info.bases {
                derived.entry(base.clone()).or_default().push(name.clone());
            }
        }
        for list in derived.values_mut() {
            list.sort();
            list.dedup();
        }
        classes.derived = derived;
        classes
    }

    fn contains(&self, name: &str) -> bool {
        self.classes.contains_key(class_name(name))
    }

    fn mro(&self, class: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let mut stack = vec![class_name(class)];
        while let Some(name) = stack.pop() {
            if out.contains(&name) || out.len() >= 32 {
                continue;
            }
            let Some((key, info)) = self.classes.get_key_value(name) else {
                continue;
            };
            out.push(key.as_str());
            for base in info.bases.iter().rev() {
                stack.push(base.as_str());
            }
        }
        out
    }

    /// Whether some class of `class`'s in-tree chain names a base outside the
    /// tree (other than the stateless roots, whose constructors keep no
    /// argument): an inherited member may then live out of the tree.
    fn leaves_tree(&self, class: &str) -> bool {
        self.mro(class).into_iter().any(|name| {
            self.classes[name].bases.iter().any(|base| {
                !self.classes.contains_key(base.as_str())
                    && !STATELESS_BASES.contains(&base.as_str())
            })
        })
    }

    /// Whether a value of `kind` may answer any attribute at run time: its
    /// chain, or for declared evidence a subclass, defines `__getattr__` or
    /// `__getattribute__`.
    fn dynamic_attributes(&self, kind: &str) -> bool {
        ["__getattr__", "__getattribute__"]
            .iter()
            .any(|hook| !self.dispatch(kind, hook, false).is_empty())
    }

    fn resolve(&self, class: &str, method: &str) -> Option<CallableId> {
        self.mro(class)
            .into_iter()
            .find_map(|name| self.classes[name].methods.get(method).copied())
    }

    fn resolve_setter(&self, class: &str, attribute: &str) -> Option<CallableId> {
        self.mro(class)
            .into_iter()
            .find_map(|name| self.classes[name].setters.get(attribute).copied())
    }

    /// Methods a call on a value of `kind` may reach: the MRO resolution,
    /// plus subclass overrides when the class evidence is only declared.
    fn dispatch(&self, kind: &str, method: &str, setter: bool) -> Vec<CallableId> {
        let resolved = if setter {
            self.resolve_setter(kind, method)
        } else {
            self.resolve(kind, method)
        };
        let mut out: Vec<CallableId> = resolved.into_iter().collect();
        if is_declared(kind) {
            for id in self.overrides(class_name(kind), method, setter) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }

    /// Methods and setters, by name, a method of `class` may reach through
    /// its own object: those of its bases, and those of its subclasses, one
    /// of which the object may be.
    fn own_methods<'c>(&'c self, class: &'c str) -> HashMap<&'c str, Vec<CallableId>> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut order = self.mro(class);
        let mut stack = vec![class];
        while let Some(name) = stack.pop() {
            for child in self.derived.get(name).into_iter().flatten() {
                if seen.insert(child.as_str()) {
                    order.extend(self.mro(child));
                    stack.push(child.as_str());
                }
            }
        }
        let mut done: HashSet<&str> = HashSet::new();
        let mut out: HashMap<&str, Vec<CallableId>> = HashMap::new();
        for name in order {
            if !done.insert(name) {
                continue;
            }
            let info = &self.classes[name];
            for (method, id) in info.methods.iter().chain(&info.setters) {
                out.entry(method.as_str()).or_default().push(*id);
            }
        }
        out
    }

    fn overrides(&self, class: &str, method: &str, setter: bool) -> Vec<CallableId> {
        if let Some((out, cut)) = self.overrides.borrow()[usize::from(setter)]
            .get(class)
            .and_then(|methods| methods.get(method))
        {
            if *cut {
                note(Cap::Overrides);
            }
            return out.clone();
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut queue: VecDeque<&str> = VecDeque::from([class]);
        while let Some(name) = queue.pop_front() {
            for child in self.derived.get(name).into_iter().flatten() {
                if !seen.insert(child.as_str()) {
                    continue;
                }
                let info = &self.classes[child.as_str()];
                let table = if setter { &info.setters } else { &info.methods };
                if let Some(id) = table.get(method)
                    && !out.contains(id)
                {
                    out.push(*id);
                }
                queue.push_back(child.as_str());
            }
        }
        let cut = out.len() > MAX_OVERRIDES;
        if cut {
            note(Cap::Overrides);
        }
        out.truncate(MAX_OVERRIDES);
        self.overrides.borrow_mut()[usize::from(setter)]
            .entry(class.into())
            .or_default()
            .insert(method.into(), (out.clone(), cut));
        out
    }
}

fn collect_classes(node: Node<'_>, source: &[u8], out: &mut HashMap<String, ClassInfo>) {
    if node.kind() == "class_definition"
        && let Some(name) = node
            .child_by_field_name("name")
            .and_then(|name| name.utf8_text(source).ok())
    {
        let mut info = ClassInfo::default();
        if let Some(superclasses) = node.child_by_field_name("superclasses") {
            for base in children(superclasses) {
                let text = match base.kind() {
                    "identifier" => base.utf8_text(source).ok(),
                    "attribute" => base
                        .child_by_field_name("attribute")
                        .and_then(|attribute| attribute.utf8_text(source).ok()),
                    "subscript" => base
                        .child_by_field_name("value")
                        .and_then(|value| value.utf8_text(source).ok())
                        .and_then(|value| value.rsplit('.').next()),
                    _ => None,
                };
                if let Some(text) = text {
                    info.bases.push(text.to_string());
                }
            }
        }
        let dataclass = node
            .parent()
            .filter(|parent| parent.kind() == "decorated_definition")
            .is_some_and(|parent| {
                children(parent).into_iter().any(|decorator| {
                    decorator.kind() == "decorator"
                        && decorator
                            .utf8_text(source)
                            .is_ok_and(|text| text.contains("dataclass"))
                })
            });
        if let Some(body) = node.child_by_field_name("body") {
            for statement in children(body) {
                if statement.kind() == "expression_statement"
                    && let Some(assignment) = first_named(statement)
                    && assignment.kind() == "assignment"
                    && assignment.child_by_field_name("type").is_some()
                    && let Some(left) = assignment.child_by_field_name("left")
                    && left.kind() == "identifier"
                    && let Ok(field) = left.utf8_text(source)
                {
                    info.fields.push(field.to_string());
                }
            }
        }
        info.typed_dict = info.bases.iter().any(|base| base == "TypedDict");
        info.synthesized = dataclass
            || info.typed_dict
            || info.bases.iter().any(|base| base == "NamedTuple");
        out.entry(name.to_string()).or_insert(info);
    }
    for child in children(node) {
        collect_classes(child, source, out);
    }
}

struct Module {
    name: Rc<str>,
    globals: BTreeSet<String>,
    functions: HashMap<String, CallableId>,
    imports: HashMap<String, String>,
    /// Names a plain Python `import` binds, with the module each denotes.
    modules: HashMap<String, String>,
}

/// The top-level names of a JavaScript or TypeScript file: its functions
/// (declared, or held by a declarator), and every other variable.
fn build_js_module(
    file_id: FileId,
    file: &ParsedFile,
    by_start: &HashMap<(FileId, usize), CallableId>,
) -> Module {
    fn names(pattern: Node<'_>, source: &[u8], out: &mut BTreeSet<String>) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                out.extend(pattern.utf8_text(source).ok().map(str::to_string));
            }
            "pair_pattern" => {
                if let Some(value) = pattern.child_by_field_name("value") {
                    names(value, source, out);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(left) = pattern.child_by_field_name("left") {
                    names(left, source, out);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                for part in children(pattern) {
                    names(part, source, out);
                }
            }
            _ => {}
        }
    }
    let source = &file.source;
    let mut globals = BTreeSet::new();
    let mut functions = HashMap::new();
    for statement in children(file.tree.root_node()) {
        let statement = statement
            .child_by_field_name("declaration")
            .filter(|_| statement.kind() == "export_statement")
            .unwrap_or(statement);
        match statement.kind() {
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name) = statement
                    .child_by_field_name("name")
                    .and_then(|name| name.utf8_text(source).ok())
                    && let Some(id) = by_start.get(&(file_id, statement.start_byte()))
                {
                    functions.insert(name.to_string(), *id);
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                for declarator in children(statement) {
                    let Some(name) = declarator.child_by_field_name("name") else {
                        continue;
                    };
                    let held = declarator
                        .child_by_field_name("value")
                        .filter(|value| {
                            matches!(
                                value.kind(),
                                "arrow_function"
                                    | "function_expression"
                                    | "function"
                                    | "generator_function"
                            )
                        })
                        .and_then(|value| by_start.get(&(file_id, value.start_byte())));
                    match (held, name.utf8_text(source)) {
                        (Some(id), Ok(name)) => {
                            functions.insert(name.to_string(), *id);
                        }
                        _ => names(name, source, &mut globals),
                    }
                }
            }
            _ => {}
        }
    }
    let name = Path::new(&file.path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("module");
    Module {
        name: Rc::from(name),
        globals,
        functions,
        imports: HashMap::new(),
        modules: HashMap::new(),
    }
}

fn build_module(
    graph: &Graph,
    file_id: FileId,
    file: &ParsedFile,
    by_start: &HashMap<(FileId, usize), CallableId>,
) -> Module {
    if file.language.is_javascript_family() {
        return build_js_module(file_id, file, by_start);
    }
    let source = &file.source;
    let mut globals = BTreeSet::new();
    let mut functions = HashMap::new();
    let mut imports = HashMap::new();
    let mut modules = HashMap::new();
    fn targets(node: Node<'_>, source: &[u8], out: &mut BTreeSet<String>) {
        match node.kind() {
            "identifier" => {
                if let Ok(name) = node.utf8_text(source) {
                    out.insert(name.to_string());
                }
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" | "tuple" | "list" => {
                for child in children(node) {
                    targets(child, source, out);
                }
            }
            _ => {}
        }
    }
    fn assignment(node: Node<'_>, source: &[u8], out: &mut BTreeSet<String>) {
        if let Some(left) = node.child_by_field_name("left") {
            targets(left, source, out);
        }
        if let Some(right) = node.child_by_field_name("right")
            && right.kind() == "assignment"
        {
            assignment(right, source, out);
        }
    }
    for child in children(file.tree.root_node()) {
        match child.kind() {
            "expression_statement" => {
                for inner in children(child) {
                    if matches!(inner.kind(), "assignment" | "augmented_assignment") {
                        assignment(inner, source, &mut globals);
                    }
                }
            }
            "function_definition" | "decorated_definition" => {
                let definition = if child.kind() == "decorated_definition" {
                    child.child_by_field_name("definition")
                } else {
                    Some(child)
                };
                if let Some(definition) = definition
                    && definition.kind() == "function_definition"
                    && let Some(name) = definition
                        .child_by_field_name("name")
                        .and_then(|name| name.utf8_text(source).ok())
                    && let Some(id) = by_start.get(&(file_id, definition.start_byte()))
                {
                    functions.insert(name.to_string(), *id);
                }
            }
            "import_statement" => {
                for name in children(child) {
                    let text = |node: Option<Node<'_>>| {
                        node.and_then(|node| node.utf8_text(source).ok())
                    };
                    let (dotted, bound) = if name.kind() == "aliased_import" {
                        (
                            text(name.child_by_field_name("name")),
                            text(name.child_by_field_name("alias")),
                        )
                    } else {
                        // `import a.b` binds `a`, through which `a.b.X` reads.
                        let root = text(Some(name)).and_then(|t| t.split('.').next());
                        (root, root)
                    };
                    if let (Some(dotted), Some(bound)) = (dotted, bound) {
                        modules.insert(bound.to_string(), dotted.to_string());
                    }
                }
            }
            "import_from_statement" => {
                let module = child
                    .child_by_field_name("module_name")
                    .and_then(|module| module.utf8_text(source).ok())
                    .unwrap_or("")
                    .trim_start_matches('.');
                let mut cursor = child.walk();
                for name in child.children_by_field_name("name", &mut cursor) {
                    let (imported, alias) = if name.kind() == "aliased_import" {
                        (
                            name.child_by_field_name("name")
                                .and_then(|n| n.utf8_text(source).ok()),
                            name.child_by_field_name("alias")
                                .and_then(|n| n.utf8_text(source).ok()),
                        )
                    } else {
                        let text = name.utf8_text(source).ok();
                        (text, text.and_then(|text| text.rsplit('.').next()))
                    };
                    if let (Some(imported), Some(alias)) = (imported, alias) {
                        let dotted = if module.is_empty() {
                            imported.to_string()
                        } else {
                            format!("{module}.{imported}")
                        };
                        imports.insert(alias.to_string(), dotted);
                    }
                }
            }
            _ => {}
        }
    }
    let name = functions
        .values()
        .filter_map(|id| graph.callables.get(id))
        .min_by_key(|callable| (callable.start_byte, callable.id))
        .and_then(|callable| {
            callable
                .qualified_name
                .strip_suffix(&format!(".{}", callable.simple_name))
                .map(str::to_string)
        })
        .unwrap_or_else(|| {
            Path::new(&file.path)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("module")
                .to_string()
        });
    Module {
        name: Rc::from(name),
        globals,
        functions,
        imports,
        modules,
    }
}

/// Whether a syntax kind is a JavaScript-family function.
fn is_js_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "generator_function_declaration"
            | "method_definition"
            | "function_expression"
            | "function"
            | "generator_function"
            | "arrow_function"
    )
}

/// Container methods that store an argument in their receiver
/// ([`Frame::container_call`]).
fn stores_argument(method: &str) -> bool {
    matches!(
        method,
        "append"
            | "add"
            | "appendleft"
            | "insert"
            | "push"
            | "put"
            | "extend"
            | "update"
            | "setdefault"
    )
}

/// Whether `node`, or the longest access path it starts (`node.a[k].b`), is
/// written: assigned, bound by a pattern, or the receiver of a container
/// method that stores its argument.
fn is_written(node: Node<'_>, language: AnalysisLanguage, source: &[u8]) -> bool {
    let mut top = node;
    while let Some(parent) = top.parent() {
        let holds = |field| parent.child_by_field_name(field) == Some(top);
        match language.lower(parent) {
            FlowKind::Field if holds("object") => {
                let method = parent
                    .child_by_field_name("attribute")
                    .or_else(|| parent.child_by_field_name("property"))
                    .and_then(|name| name.utf8_text(source).ok());
                if method.is_some_and(stores_argument)
                    && parent.parent().is_some_and(|call| {
                        language.lower(call) == FlowKind::Call
                            && callee_node(call) == Some(parent)
                    })
                {
                    return true;
                }
                top = parent;
            }
            FlowKind::Index if holds("value") || holds("object") => top = parent,
            FlowKind::Tuple | FlowKind::List | FlowKind::DictPattern => top = parent,
            FlowKind::Assign | FlowKind::Augment => return holds("left"),
            _ => return false,
        }
    }
    false
}

/// The name under which the fields of the class starting at byte `start`
/// are held in `Engine::globals`. Never an identifier.
fn class_state(start: usize) -> String {
    format!("\u{2}class@{start}")
}

/// Whether an unresolved call of `written` yields its argument in another
/// form, rather than an object made with it.
fn yields_its_argument(written: &str, javascript: bool) -> bool {
    if javascript {
        matches!(
            written,
            "String"
                | "Number"
                | "Buffer.from"
                | "JSON.parse"
                | "JSON.stringify"
                | "Object.assign"
                | "decodeURIComponent"
                | "encodeURIComponent"
                | "path.join"
                | "path.resolve"
                | "structuredClone"
        )
    } else {
        matches!(
            written,
            "str"
                | "bytes"
                | "int"
                | "float"
                | "list"
                | "tuple"
                | "set"
                | "dict"
                | "sorted"
                | "re.sub"
                | "json.loads"
                | "json.dumps"
                | "copy.copy"
                | "copy.deepcopy"
        ) || written.starts_with("os.path.")
    }
}

/// `value` with only the labels a source put there: a parameter's label
/// means nothing outside the unit it belongs to.
fn real_only(mut value: Value) -> Value {
    let real = |label: &Label| matches!(label, Label::Real { .. });
    value.taint.retain(real);
    for (_, taint) in &mut value.fields {
        taint.retain(real);
    }
    value.fields.retain(|(_, taint)| !taint.is_empty());
    value.types.clear();
    value.callables.clear();
    value
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Unit {
    Function(CallableId),
    Module(FileId),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Dep {
    Summary(CallableId),
    Global(FileId, String),
}

/// `(caller, callee-span start, target)` of an edge the tracer inferred.
pub(super) type InferredEdge = (CallableId, u32, CallableId);

fn empty_inferred<'a>() -> &'a HashSet<InferredEdge> {
    static EMPTY: std::sync::OnceLock<HashSet<InferredEdge>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(HashSet::new)
}

/// Rule, source, sink, then the sink's and the source's callable, path and
/// line. Callable names repeat across files (`handler_at_24`), so a place is
/// never a name and a line alone.
type FindingKey = (u16, u16, u16, Site, Option<Site>);
type Site = (Rc<str>, Rc<str>, u32);
type ReferenceCache = HashMap<(FileId, String), Rc<[CallableId]>>;

struct Engine<'a> {
    graph: &'a Graph,
    files: &'a HashMap<FileId, ParsedFile>,
    functions: &'a HashMap<CallableId, Function>,
    edges: &'a HashMap<CallableId, Vec<EdgeEntry>>,
    rules: &'a RuleSet,
    classes: Classes,
    /// The guessed method edges' targets of each function holding one,
    /// with the method name each answers: a call of such a function with
    /// an argument of a class that dispatches to one is inlined, so the
    /// guess sees the class the caller supplies.
    guess_sites: HashMap<CallableId, Vec<(Rc<str>, CallableId)>>,
    /// `(class, function)` pairs already decided by `answers_a_guess`.
    guess_classes: RefCell<HashMap<(Rc<str>, CallableId), bool>>,
    modules: HashMap<FileId, Module>,
    by_start: HashMap<(FileId, usize), CallableId>,
    call_sources: Vec<u16>,
    global_sources: Vec<u16>,
    literal_sources: Vec<u16>,
    call_sinks: Vec<u16>,
    global_sinks: Vec<u16>,
    literal_sinks: Vec<u16>,
    /// `sql` sink selectors: checked at the calls a file's `sql_sites`
    /// hold, never by name.
    sql_sinks: Vec<u16>,
    param_sources: HashMap<CallableId, Vec<(usize, u16)>>,
    /// Receiver sources of each handler method they apply to.
    receiver_seeds: HashMap<CallableId, ReceiverSeeds>,
    return_sinks: HashMap<CallableId, Vec<u16>>,
    references: super::ReferenceIndex<'a>,
    reference_cache: RefCell<ReferenceCache>,
    interner: RefCell<Interner>,
    /// Extra inlinings left to the unit pass after every call site gets
    /// one; this bounds fan-out without starving a later independent site.
    inlines_left: Cell<usize>,
    inline_sites: RefCell<HashSet<(FileId, u32)>>,
    summaries: RefCell<HashMap<CallableId, Rc<Summary>>>,
    globals: RefCell<HashMap<(FileId, String), Value>>,
    changed_globals: RefCell<Vec<(FileId, String)>>,
    /// The units of the slice, and those `depend` just added to it.
    active: RefCell<HashSet<Unit>>,
    needed: RefCell<Vec<Unit>>,
    /// Functions a source's label comes out of, and whether the unit being
    /// analysed has met one through a call.
    carriers: RefCell<HashSet<CallableId>>,
    carried: Cell<bool>,
    /// Whether the unit being analysed calls something a parameter holds,
    /// itself or in a function it calls.
    invokes: Cell<bool>,
    /// Whether it hands a source's label to such a call: only a caller that
    /// supplies the callable or the class sees where the label goes.
    exposed: Cell<bool>,
    /// Functions binding a module's names through `global`, by file.
    global_writers: RefCell<HashMap<FileId, Vec<Unit>>>,
    deps: RefCell<HashMap<Dep, BTreeSet<Unit>>>,
    groups: RefCell<HashMap<(Unit, u32, u32), u32>>,
    /// Edges the tracer added to cgg's graph (`augment_dynamic_edges`), by
    /// caller, callee-span start and target: a hop through one is bound by
    /// the tracer's inference, not by cgg (`TaintStep::binding`).
    inferred: &'a HashSet<InferredEdge>,
    findings: RefCell<Vec<TaintFinding>>,
    finding_keys: RefCell<HashSet<FindingKey>>,
    /// Flows a sanitizer stopped, from the sanitized-flow pass only.
    sanitized: RefCell<Vec<TaintSanitizedFlow>>,
    sanitized_keys: RefCell<HashSet<(u16, FindingKey)>>,
    temp: Cell<u32>,
    /// Whether an `async def` returns a coroutine (it has no `yield`).
    coroutines: RefCell<HashMap<CallableId, Option<Deferred>>>,
    /// Python files by the last segment of their dotted path, with that path.
    module_files: HashMap<String, Vec<(FileId, String)>>,
    /// Where the class of each method starts: a class is known by its place,
    /// because names repeat.
    class_starts: RefCell<HashMap<CallableId, usize>>,
    /// JavaScript `get` accessors by the property they answer.
    getters: HashMap<&'a str, Vec<CallableId>>,
    /// Units that are JavaScript function expressions, arrows included.
    js_closures: RefCell<HashSet<CallableId>>,
    /// Callables stored under a key of a module-level mapping, by the
    /// mapping's file and name, then the key as an access segment.
    registries: RefCell<HashMap<(FileId, String), BTreeMap<String, Value>>>,
    /// Units that put a source's label in state others read, and the
    /// functions each registered in a mapping.
    state_writers: RefCell<HashSet<Unit>>,
    registrars: RefCell<HashMap<Unit, Vec<CallableId>>>,
    /// What the `resolve` of each promise now being constructed was given.
    promises: RefCell<HashMap<(FileId, usize), Value>>,
}

/// What receiver sources put on one method's receiver: request data in
/// `self.<member>` on entry, and returned by `self.<call>(…)`, each with
/// its source selector.
#[derive(Default)]
struct ReceiverSeeds {
    members: Vec<(String, u16)>,
    calls: Vec<(String, u16)>,
}

/// What [`Engine::slice`] knows of every node: the units first, then the
/// class nodes. Each flag list is indexed by node.
struct Slice {
    /// Every unit, sorted.
    units: Vec<Unit>,
    /// The nodes that depend on each node.
    backward: Vec<Vec<usize>>,
    /// Holds a source itself.
    source: Vec<bool>,
    /// Depends on a source.
    above_source: Vec<bool>,
    /// A finding may depend on it.
    needed: Vec<bool>,
    /// Units naming each attribute (`x.name`, `getattr(x, "name")`).
    attribute_users: HashMap<String, Vec<usize>>,
    /// `(module, function)` pairs where the module's own code uses the
    /// function as a value, not only as a call's callee.
    held_by_module: HashSet<(usize, usize)>,
    /// The units that read a piece of state each unit writes.
    state_readers: HashMap<usize, Vec<usize>>,
}

impl Slice {
    /// The needed units that read state `unit` writes.
    fn readers(&self, unit: Unit) -> Vec<Unit> {
        let Some(start) = self.position(unit) else {
            return Vec::new();
        };
        let readers = self.state_readers.get(&start).into_iter().flatten();
        let mut out = self.kept(readers.copied(), start);
        out.dedup();
        out
    }

    fn position(&self, unit: Unit) -> Option<usize> {
        self.units.binary_search(&unit).ok()
    }

    fn is_needed(&self, unit: Unit) -> bool {
        self.position(unit)
            .is_some_and(|position| self.needed[position])
    }

    fn holds_source(&self, unit: Unit) -> bool {
        self.position(unit)
            .is_some_and(|position| self.source[position])
    }

    /// The needed units that can take a label `unit` releases: those that
    /// call it, name it or, for a method, name an attribute as it is named.
    fn callers(&self, unit: Unit, method: Option<&str>) -> Vec<Unit> {
        let Some(start) = self.position(unit) else {
            return Vec::new();
        };
        let mut seen = self.linked_callers(start, method);
        if let Some(method) = method {
            seen.extend(self.attribute_users.get(method).into_iter().flatten());
        }
        self.kept(seen, start)
    }

    /// The nodes a link leads from to `start`: its callers, those naming it
    /// and, through its class's node, those naming both the class and the
    /// method's attribute (or the class alone, for one Python calls itself).
    fn linked_callers(&self, start: usize, method: Option<&str>) -> HashSet<usize> {
        let named_by = match method {
            Some(name) if !is_implicit(name) => Some(
                self.attribute_users
                    .get(name)
                    .map_or(&[][..], Vec::as_slice),
            ),
            _ => None,
        };
        let mut seen = HashSet::from([start]);
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            let from_class = node >= self.units.len();
            for &above in &self.backward[node] {
                let class = above >= self.units.len();
                if from_class
                    && !class
                    && named_by.is_some_and(|users| users.binary_search(&above).is_err())
                {
                    continue;
                }
                // A class node or a module passes the callable on.
                let passes = class
                    || (matches!(self.units[above], Unit::Module(_))
                        && self.held_by_module.contains(&(above, node)));
                if seen.insert(above) && passes {
                    stack.push(above);
                }
            }
        }
        seen
    }

    /// The needed units up to `MAX_INLINE_DEPTH` calls above `unit`, one of
    /// which may supply the callable it hands a label to.
    fn suppliers<'n>(
        &self,
        unit: Unit,
        method: impl Fn(Unit) -> Option<&'n str>,
    ) -> Vec<Unit> {
        let Some(start) = self.position(unit) else {
            return Vec::new();
        };
        let mut seen: HashSet<usize> = HashSet::from([start]);
        let mut level = vec![start];
        for _ in 0..MAX_INLINE_DEPTH {
            level = level
                .into_iter()
                .filter(|node| *node < self.units.len())
                .flat_map(|node| self.linked_callers(node, method(self.units[node])))
                .filter(|caller| seen.insert(*caller))
                .collect();
        }
        self.kept(seen, start)
    }

    fn kept(&self, nodes: impl IntoIterator<Item = usize>, start: usize) -> Vec<Unit> {
        let mut out: Vec<Unit> = nodes
            .into_iter()
            .filter(|&node| {
                node != start
                    && node < self.units.len()
                    && self.needed[node]
                    && self.above_source[node]
            })
            .map(|node| self.units[node])
            .collect();
        out.sort_unstable();
        out
    }
}

/// A Python file's path as the dotted name it is imported by from the root.
fn python_module_path(path: &str) -> String {
    let path = path.strip_suffix(".py").unwrap_or(path);
    let path = path.strip_suffix("/__init__").unwrap_or(path);
    path.trim_start_matches("./").replace('/', ".")
}

fn python_module_files(
    files: &HashMap<FileId, ParsedFile>,
) -> HashMap<String, Vec<(FileId, String)>> {
    let mut out: HashMap<String, Vec<(FileId, String)>> = HashMap::new();
    for (id, file) in files {
        if file.language == AnalysisLanguage::Python {
            let dotted = python_module_path(&file.path);
            let last = dotted.rsplit('.').next().unwrap_or(&dotted).to_string();
            out.entry(last).or_default().push((*id, dotted));
        }
    }
    for named in out.values_mut() {
        named.sort_unstable();
    }
    out
}

/// A method Python calls with no attribute naming it (`C(…)`, `a + b`,
/// `with x`, `for y in x`).
fn is_implicit(method: &str) -> bool {
    method.starts_with("__") && method.ends_with("__")
}

pub(super) struct Outcome {
    pub(super) findings: Vec<TaintFinding>,
    /// Flows a sanitizer stopped; filled only when the rules are in the
    /// sanitized-flow pass (`RuleSet::mark_sanitized`).
    pub(super) sanitized: Vec<TaintSanitizedFlow>,
    pub(super) sliced_callables: usize,
    pub(super) iterations: usize,
    /// False when the pass budget ran out before every summary settled.
    pub(super) converged: bool,
}

/// The guessed edges' targets of each function holding one, with the
/// method name each answers.
fn guess_sites(
    graph: &Graph,
    edges: &HashMap<CallableId, Vec<EdgeEntry>>,
) -> HashMap<CallableId, Vec<(Rc<str>, CallableId)>> {
    let mut out: HashMap<CallableId, Vec<(Rc<str>, CallableId)>> = HashMap::new();
    for (caller, outgoing) in edges {
        for edge in outgoing.iter().filter(|edge| edge.guessed) {
            let Some(callable) = graph.callables.get(&edge.dst) else {
                continue;
            };
            let entry = out.entry(*caller).or_default();
            if !entry.iter().any(|(_, target)| *target == edge.dst) {
                entry.push((Rc::from(callable.simple_name.as_str()), edge.dst));
            }
        }
    }
    out
}

/// The order a report lists its findings in: by place, then rule, sink,
/// source and callable. A stable sort keeps ties in the order found.
pub(super) fn finding_order(a: &TaintFinding, b: &TaintFinding) -> std::cmp::Ordering {
    a.path
        .cmp(&b.path)
        .then_with(|| a.line.cmp(&b.line))
        .then_with(|| a.rule.cmp(&b.rule))
        .then_with(|| a.sink.cmp(&b.sink))
        .then_with(|| a.source.cmp(&b.source))
        .then_with(|| a.callable.cmp(&b.callable))
}

pub(super) fn run(
    graph: &Graph,
    files: &HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
    edges: &HashMap<CallableId, Vec<EdgeEntry>>,
    rules: &RuleSet,
    inferred: &HashSet<InferredEdge>,
    unit_pass_budget: Option<usize>,
) -> Outcome {
    let mut engine = Engine::new(graph, files, functions, edges, rules);
    engine.inferred = inferred;
    let slice = engine.slice();
    // A finding needs a source's label, so the units holding a source are
    // analysed first, with what they call. A unit such a label comes out of
    // (or may meet a callback in) brings in its callers, and so on up: the
    // rest of the slice, usually nearly all of it, can only hold parameters
    // no source ever fills.
    let seeds: Vec<Unit> = slice
        .units
        .iter()
        .enumerate()
        .filter(|(position, _)| slice.source[*position] && slice.needed[*position])
        .map(|(_, unit)| *unit)
        .collect();
    let mut queue: VecDeque<Unit> = engine.activate(&seeds, &slice).into();
    let mut queued: HashSet<Unit> = queue.iter().copied().collect();
    let mut sliced = queue.len();
    // Units a source's label was seen in, those one comes out of, and those
    // handing one to something a parameter holds. The last two bring in the
    // callers it can reach, once.
    let mut carrying: HashSet<Unit> = HashSet::new();
    let mut released: HashSet<Unit> = HashSet::new();
    let mut exposed: HashSet<Unit> = HashSet::new();
    // Units whose state brought in its readers.
    let mut published: HashSet<Unit> = HashSet::new();
    // A fixed budget replaces the per-unit one only in tests
    // (`TraceOptions::unit_pass_budget`), to make a run fall short of its
    // fixed point on a small fixture.
    let budget = |sliced: usize| {
        unit_pass_budget
            .unwrap_or_else(|| sliced.saturating_mul(MAX_UNIT_PASSES).saturating_add(16))
    };
    let mut iterations = 0;
    let mut converged = true;
    while let Some(unit) = queue.pop_front() {
        queued.remove(&unit);
        if iterations >= budget(sliced) {
            converged = false;
            break;
        }
        iterations += 1;
        let summary = engine.analyze_unit(unit);
        let mut found = std::mem::take(&mut *engine.needed.borrow_mut());
        // A source only the analysis recognizes (a call resolved by its
        // receiver's class) shows in `carried` too.
        let carries = slice.holds_source(unit) || engine.carried.get();
        if engine.exposed.get() && exposed.insert(unit) {
            found.extend(engine.activate(
                &slice.suppliers(unit, |unit| engine.method_name(unit)),
                &slice,
            ));
        }
        let mut dirty = Vec::new();
        if let Unit::Function(id) = unit {
            let mut summaries = engine.summaries.borrow_mut();
            let changed = match summaries.get_mut(&id) {
                Some(existing) => Rc::make_mut(existing).absorb(&summary),
                None => {
                    let changed = !summary.ret.is_clean()
                        || !summary.ret.callables.is_empty()
                        || !summary.ret.types.is_empty()
                        || !summary.mutations.is_empty()
                        || !summary.hits.is_empty();
                    summaries.insert(id, Rc::new(summary));
                    changed
                }
            };
            if changed {
                dirty.push(Dep::Summary(id));
            }
        }
        dirty.extend(
            engine
                .changed_globals
                .borrow_mut()
                .drain(..)
                .map(|(file, name)| Dep::Global(file, name)),
        );
        if carries {
            carrying.insert(unit);
        }
        // State a unit left is read by those naming it, not by its callers.
        let left = engine.state_writers.borrow().contains(&unit)
            || engine.registers_carrier(unit);
        if left && published.insert(unit) {
            found.extend(engine.activate(&slice.readers(unit), &slice));
        }
        // A caller returning the function itself releases the label its call
        // yields, so each release is passed on to callers already analysed.
        let mut check = vec![unit];
        while let Some(unit) = check.pop() {
            if released.contains(&unit)
                || !engine.releases(unit, carrying.contains(&unit))
            {
                continue;
            }
            released.insert(unit);
            if let Unit::Function(id) = unit {
                engine.carriers.borrow_mut().insert(id);
            }
            let callers = slice.callers(unit, engine.method_name(unit));
            found.extend(engine.activate(&callers, &slice));
            check.extend(callers);
        }
        for unit in found {
            sliced += 1;
            if queued.insert(unit) {
                queue.push_back(unit);
            }
        }
        let deps = engine.deps.borrow();
        for dep in dirty {
            for dependent in deps.get(&dep).into_iter().flatten() {
                if queued.insert(*dependent) {
                    queue.push_back(*dependent);
                }
            }
        }
    }
    let sliced_callables = engine
        .active
        .borrow()
        .iter()
        .filter(|unit| matches!(unit, Unit::Function(_)))
        .count();
    let mut findings = engine.findings.into_inner();
    findings.sort_by(finding_order);
    let mut sanitized = engine.sanitized.into_inner();
    sanitized.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.rule.cmp(&b.rule))
            .then_with(|| a.sink.cmp(&b.sink))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.sanitizer.cmp(&b.sanitizer))
            .then_with(|| a.callable.cmp(&b.callable))
    });
    Outcome {
        findings,
        sanitized,
        sliced_callables,
        iterations,
        converged,
    }
}

/// Whether a library's callers outside the tree can call `function`: a
/// top-level function or a method (not nested in another function),
/// public or of unknown visibility, outside test code, with no
/// `_`-private segment in its qualified name (`pkg._impl.load`,
/// `Loader._read`; dunders such as `__init__` are public). What a
/// `public:` source selector matches.
/// The methods each receiver source applies to: Python methods named by
/// its `methods` patterns whose class reaches one of its `bases`.
fn receiver_seeds(
    graph: &Graph,
    files: &HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
    rules: &RuleSet,
    selectors: &[u16],
) -> HashMap<CallableId, ReceiverSeeds> {
    let mut out: HashMap<CallableId, ReceiverSeeds> = HashMap::new();
    if selectors.is_empty() {
        return out;
    }
    let mut bases = receivers::ClassBases::default();
    let mut file_ids: Vec<&FileId> = files.keys().collect();
    file_ids.sort_unstable();
    for id in file_ids {
        let file = &files[id];
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        bases.add_file(*id, &file.path, file.tree.root_node(), &file.source);
    }
    // Whether a class, as a file names it, reaches a selector's bases: the
    // same for every method of the class.
    let mut reaches: HashMap<(FileId, &str, u16), bool> = HashMap::new();
    for function in functions.values() {
        let Some(class) = &function.class else {
            continue;
        };
        if files.get(&function.file).map(|file| file.language)
            != Some(AnalysisLanguage::Python)
            || !is_method(function)
        {
            continue;
        }
        let name = &graph.callables[&function.id].simple_name;
        for &index in selectors {
            let Some(spec) = &rules.sources[usize::from(index)].selector.receiver else {
                continue;
            };
            if !(spec.methods.is_empty()
                || spec
                    .methods
                    .iter()
                    .any(|pattern| receivers::name_matches(pattern, name)))
                || !*reaches
                    .entry((function.file, class.as_ref(), index))
                    .or_insert_with(|| bases.reaches(function.file, class, &spec.bases))
            {
                continue;
            }
            let seeds = out.entry(function.id).or_default();
            seeds
                .members
                .extend(spec.members.iter().map(|member| (member.clone(), index)));
            seeds
                .calls
                .extend(spec.calls.iter().map(|call| (call.clone(), index)));
        }
    }
    out
}

fn is_public_api(graph: &Graph, function: &Function) -> bool {
    let node = &graph.callables[&function.id];
    function.parent.is_none()
        && node.vis.escapes_unit()
        && node.test_role.is_none()
        && graph
            .files
            .get(&node.file)
            .is_none_or(|file| file.test_role.is_none())
        && !node.qualified_name.split('.').any(|segment| {
            segment.starts_with('_')
                && !(segment.starts_with("__") && segment.ends_with("__"))
        })
}

/// The links of `forward`, sorted and deduplicated there, the other way
/// round.
fn inverted(forward: &mut [Vec<usize>]) -> Vec<Vec<usize>> {
    let mut backward: Vec<Vec<usize>> = vec![Vec::new(); forward.len()];
    for (from, targets) in forward.iter_mut().enumerate() {
        targets.sort_unstable();
        targets.dedup();
        for &to in targets.iter() {
            backward[to].push(from);
        }
    }
    backward
}

/// Every node reachable from the `seeds` along `forward`.
fn reachable(forward: &[Vec<usize>], mut seeds: Vec<bool>) -> Vec<bool> {
    let mut stack: Vec<usize> = (0..seeds.len()).filter(|node| seeds[*node]).collect();
    while let Some(node) = stack.pop() {
        for &next in &forward[node] {
            if !seeds[next] {
                seeds[next] = true;
                stack.push(next);
            }
        }
    }
    seeds
}

impl<'a> Engine<'a> {
    /// Whether some `sql` sink selector takes the SQL call `site`.
    fn admits_sql(&self, site: &super::sql::SqlSite) -> bool {
        self.sql_sinks.iter().any(|s| {
            self.rules.sinks[usize::from(*s)]
                .selector
                .sql
                .as_ref()
                .is_some_and(|f| f.admits(&site.groups))
        })
    }

    /// Whether a value of `kind` dispatches one of the targets of the
    /// guessed edges `function` holds: only such a class, handed to the
    /// function, can make one of its guesses this call's.
    fn answers_a_guess(&self, kind: &Rc<str>, function: CallableId) -> bool {
        let Some(sites) = self.guess_sites.get(&function) else {
            return false;
        };
        let key = (kind.clone(), function);
        if let Some(known) = self.guess_classes.borrow().get(&key) {
            return *known;
        }
        let answers = self.classes.contains(kind)
            && sites.iter().any(|(method, target)| {
                self.classes.dispatch(kind, method, false).contains(target)
            });
        self.guess_classes.borrow_mut().insert(key, answers);
        answers
    }

    fn new(
        graph: &'a Graph,
        files: &'a HashMap<FileId, ParsedFile>,
        functions: &'a HashMap<CallableId, Function>,
        edges: &'a HashMap<CallableId, Vec<EdgeEntry>>,
        rules: &'a RuleSet,
    ) -> Self {
        let by_start = super::span_owners(graph, functions, |function| {
            (function.file, function.start)
        });
        let modules = files
            .iter()
            .map(|(id, file)| (*id, build_module(graph, *id, file, &by_start)))
            .collect();
        let mut call_sources = Vec::new();
        let mut global_sources = Vec::new();
        let mut literal_sources = Vec::new();
        let mut receiver_sources = Vec::new();
        for (index, source) in rules.sources.iter().enumerate() {
            let index = index as u16;
            if source.selector.receiver.is_some() {
                receiver_sources.push(index);
            } else if source.selector.global {
                global_sources.push(index);
            } else if source.selector.literal {
                literal_sources.push(index);
            } else {
                call_sources.push(index);
            }
        }
        let mut call_sinks = Vec::new();
        let mut global_sinks = Vec::new();
        let mut literal_sinks = Vec::new();
        let mut sql_sinks = Vec::new();
        for (index, sink) in rules.sinks.iter().enumerate() {
            let index = index as u16;
            if sink.selector.sql.is_some() {
                sql_sinks.push(index);
            } else if sink.selector.global {
                global_sinks.push(index);
            } else if sink.selector.literal {
                literal_sinks.push(index);
            } else {
                call_sinks.push(index);
            }
        }
        let mut param_sources: HashMap<CallableId, Vec<(usize, u16)>> = HashMap::new();
        let mut return_sinks: HashMap<CallableId, Vec<u16>> = HashMap::new();
        for function in functions.values() {
            let name = &graph.callables[&function.id].qualified_name;
            for &index in &call_sources {
                let selector = &rules.sources[usize::from(index)].selector;
                if !selector.matches_callable(name)
                    || (selector.public && !is_public_api(graph, function))
                {
                    continue;
                }
                let params: Vec<usize> = match &selector.port {
                    Port::Index(param) => vec![*param],
                    Port::Name(param) => function
                        .specs
                        .iter()
                        .position(|spec| spec.name == *param)
                        .into_iter()
                        .collect(),
                    // Every parameter but a method's receiver.
                    Port::Any => (0..function.specs.len())
                        .filter(|&param| {
                            !(param == 0
                                && function.class.is_some()
                                && matches!(
                                    function.specs[0].name.as_str(),
                                    "self" | "cls"
                                ))
                        })
                        .collect(),
                    Port::Return => Vec::new(),
                };
                for param in params
                    .into_iter()
                    .filter(|param| *param < function.specs.len())
                {
                    param_sources
                        .entry(function.id)
                        .or_default()
                        .push((param, index));
                }
            }
            for &index in &call_sinks {
                let selector = &rules.sinks[usize::from(index)].selector;
                if selector.port == Port::Return && selector.matches_definition(name) {
                    return_sinks.entry(function.id).or_default().push(index);
                }
            }
        }
        let receiver_seeds =
            receiver_seeds(graph, files, functions, rules, &receiver_sources);
        Self {
            inferred: empty_inferred(),
            graph,
            files,
            functions,
            edges,
            rules,
            receiver_seeds,
            guess_sites: guess_sites(graph, edges),
            guess_classes: RefCell::new(HashMap::new()),
            classes: Classes::build(graph, files, functions),
            modules,
            by_start,
            call_sources,
            global_sources,
            literal_sources,
            call_sinks,
            global_sinks,
            literal_sinks,
            sql_sinks,
            param_sources,
            return_sinks,
            references: super::ReferenceIndex::new(graph),
            reference_cache: RefCell::new(HashMap::new()),
            coroutines: RefCell::new(HashMap::new()),
            interner: RefCell::new(Interner::new()),
            inlines_left: Cell::new(MAX_UNIT_INLINES),
            inline_sites: RefCell::new(HashSet::new()),
            summaries: RefCell::new(HashMap::new()),
            globals: RefCell::new(HashMap::new()),
            changed_globals: RefCell::new(Vec::new()),
            active: RefCell::new(HashSet::new()),
            needed: RefCell::new(Vec::new()),
            carriers: RefCell::new(HashSet::new()),
            carried: Cell::new(false),
            invokes: Cell::new(false),
            exposed: Cell::new(false),
            global_writers: RefCell::new(HashMap::new()),
            deps: RefCell::new(HashMap::new()),
            groups: RefCell::new(HashMap::new()),
            findings: RefCell::new(Vec::new()),
            finding_keys: RefCell::new(HashSet::new()),
            sanitized: RefCell::new(Vec::new()),
            sanitized_keys: RefCell::new(HashSet::new()),
            temp: Cell::new(0),
            module_files: python_module_files(files),
            class_starts: RefCell::new(HashMap::new()),
            getters: javascript_getters(graph, files, functions),
            js_closures: RefCell::new(HashSet::new()),
            registries: RefCell::new(HashMap::new()),
            state_writers: RefCell::new(HashSet::new()),
            registrars: RefCell::new(HashMap::new()),
            promises: RefCell::new(HashMap::new()),
        }
    }

    /// The function a closure at `node` is written in: the nearest one
    /// around it the graph holds, `None` in the module's own code.
    fn owner_of(&self, file: FileId, node: Node<'_>) -> Option<CallableId> {
        let mut current = node.parent();
        while let Some(node) = current {
            if (matches!(node.kind(), "function_definition" | "lambda")
                || is_js_function(node.kind()))
                && let Some(id) = self.by_start.get(&(file, node.start_byte()))
            {
                return Some(*id);
            }
            current = node.parent();
        }
        None
    }

    /// The module-level name of another Python file that `key`, an access
    /// path rooted at a name `file` imports, denotes, and what is left of
    /// the path below it. `None` unless exactly one file of the tree can be
    /// the module.
    fn state_slot(&self, file: FileId, key: &str) -> Option<(FileId, String, String)> {
        let (root, suffix) = access_root_and_suffix(key);
        let module = self.modules.get(&file)?;
        let mut dotted = module
            .imports
            .get(root)
            .or_else(|| module.modules.get(root))?
            .clone();
        let mut rest = suffix;
        loop {
            if let Some((of, name)) = dotted.rsplit_once('.')
                && let Some(owner) = self.module_file(file, of)
                && self.modules[&owner].globals.contains(name)
            {
                return Some((owner, name.to_string(), rest.to_string()));
            }
            let next = path_segments(rest).first().copied()?;
            if !next.starts_with('.') || next == ".*" {
                return None;
            }
            dotted.push_str(next);
            rest = &rest[next.len()..];
        }
    }

    /// The one file `dotted` names as seen from `from`: a path ending in it,
    /// preferring one beside `from` (a relative import's dots are not kept).
    fn module_file(&self, from: FileId, dotted: &str) -> Option<FileId> {
        let last = dotted.rsplit('.').next()?;
        let named: Vec<&(FileId, String)> = self
            .module_files
            .get(last)?
            .iter()
            .filter(|(_, path)| {
                path.strip_suffix(dotted)
                    .is_some_and(|before| before.is_empty() || before.ends_with('.'))
            })
            .collect();
        if let [only] = named.as_slice() {
            return Some(only.0);
        }
        let here = python_module_path(&self.files[&from].path);
        let package = here.rsplit_once('.').map_or("", |(package, _)| package);
        let beside = if package.is_empty() {
            dotted.to_string()
        } else {
            format!("{package}.{dotted}")
        };
        named
            .iter()
            .find(|(_, path)| *path == beside)
            .map(|(id, _)| *id)
    }

    /// Holds a source's labels `value` carries under `name` of `file`'s
    /// state, for the units that read it.
    ///
    /// A label that came over a call cgg is not certain of is left out: state
    /// multiplies what one wrong edge brings by every reader.
    fn hold_state(&self, unit: Unit, file: FileId, name: &str, value: Value) {
        let mut value = real_only(value);
        value.taint.0.retain(|(_, witness)| is_certain(witness));
        for (_, taint) in &mut value.fields {
            taint.0.retain(|(_, witness)| is_certain(witness));
        }
        value.fields.retain(|(_, taint)| !taint.is_empty());
        if value.is_clean() {
            return;
        }
        self.state_writers.borrow_mut().insert(unit);
        let changed = self
            .globals
            .borrow_mut()
            .entry((file, name.to_string()))
            .or_default()
            .join(&value);
        if changed {
            self.changed_globals
                .borrow_mut()
                .push((file, name.to_string()));
        }
    }

    fn qualified(&self, id: CallableId) -> &'a str {
        self.graph
            .callables
            .get(&id)
            .map(|callable| callable.qualified_name.as_str())
            .unwrap_or("<unknown>")
    }

    /// Name a frame reports under: property setters share their getter's
    /// qualified name, so they carry an `@setter` suffix.
    fn frame_name(&self, id: CallableId) -> Rc<str> {
        let name = self.qualified(id);
        let setter = self.functions.get(&id).is_some_and(|function| {
            function
                .decorators
                .iter()
                .any(|decorator| decorator.text.ends_with(".setter"))
        });
        if setter {
            Rc::from(format!("{name}@setter"))
        } else {
            Rc::from(name)
        }
    }

    /// Records that `unit` reads `dep`, and has what produces it analysed
    /// too when the slice left it out.
    fn depend(&self, unit: Unit, dep: Dep) {
        let need = |producer: Unit| {
            if self.active.borrow_mut().insert(producer) {
                self.needed.borrow_mut().push(producer);
            }
        };
        match &dep {
            Dep::Summary(id) if self.functions.contains_key(id) => {
                need(Unit::Function(*id));
            }
            Dep::Summary(_) => {}
            Dep::Global(file, _) => {
                need(Unit::Module(*file));
                for writer in self.global_writers.borrow().get(file).into_iter().flatten()
                {
                    need(*writer);
                }
            }
        }
        self.deps.borrow_mut().entry(dep).or_default().insert(unit);
    }

    /// Records what a call of `id` can hand the unit being analysed: a
    /// source's label in what the callee returns or writes to its arguments,
    /// or held by a callable it returns.
    fn note_carrier(&self, id: CallableId, summary: &Summary) {
        if summary.holds_real()
            || (!summary.ret.callables.is_empty() && self.carriers.borrow().contains(&id))
        {
            self.carried.set(true);
        }
    }

    /// Whether calling what `value` holds can produce a source's label: a
    /// function or class object that carries one, itself or bound to it.
    fn refers_to_carrier(&self, value: &Value, depth: usize) -> bool {
        let carriers = self.carriers.borrow();
        value.types.iter().any(|kind| {
            is_class_object(kind)
                && self
                    .classes
                    .resolve(kind, "__init__")
                    .is_some_and(|init| carriers.contains(&init))
        }) || value.callables.iter().any(|callee| {
            matches!(callee.target, Target::Function(id) if carriers.contains(&id))
                || (depth > 0
                    && callee
                        .bound
                        .iter()
                        .chain(callee.receiver.as_deref())
                        .chain(callee.bound_keywords.iter().map(|(_, arg)| arg))
                        .any(|arg| self.refers_to_carrier(&arg.value, depth - 1)))
                || callee.captured.as_ref().is_some_and(|env| {
                    env.values().any(|slot| {
                        slot.callables.iter().any(|held| {
                            matches!(held.target, Target::Function(id) if carriers.contains(&id))
                        })
                    })
                })
        })
    }

    /// The name a method is called by, `None` for any other unit.
    fn method_name(&self, unit: Unit) -> Option<&'a str> {
        let Unit::Function(id) = unit else {
            return None;
        };
        self.functions[&id].class.as_ref()?;
        Some(self.graph.callables[&id].simple_name.as_str())
    }

    /// Whether calling `id` runs a decorator a label comes out of.
    fn decorator_carries(&self, id: CallableId) -> bool {
        let function = &self.functions[&id];
        function.decorators.iter().any(|decorator| {
            let head = decorator.text.split('(').next().unwrap_or("").trim();
            self.resolve_reference(function.file, head)
                .iter()
                .any(|target| self.carriers.borrow().contains(target))
        })
    }

    /// Whether `unit` stored in a mapping a function a source's label comes
    /// out of.
    fn registers_carrier(&self, unit: Unit) -> bool {
        self.registrars
            .borrow()
            .get(&unit)
            .is_some_and(|held| held.iter().any(|id| self.carriers.borrow().contains(id)))
    }

    /// Whether a label `unit` met can come out of it to its callers.
    fn releases(&self, unit: Unit, carries: bool) -> bool {
        match unit {
            // A nested function also writes its enclosing one's variables, and
            // a JavaScript closure is run by the code it is written into.
            Unit::Function(id)
                if carries
                    && (self.functions[&id].parent.is_some()
                        || self.js_closures.borrow().contains(&id)) =>
            {
                true
            }
            Unit::Function(id) if self.decorator_carries(id) => true,
            Unit::Function(id) => {
                self.summaries.borrow().get(&id).is_some_and(|summary| {
                    summary.holds_real()
                        || (carries && !summary.ret.callables.is_empty())
                        || self.refers_to_carrier(&summary.ret, MAX_INLINE_DEPTH)
                })
            }
            // A module hands its functions the callables its names hold.
            Unit::Module(file) => {
                self.globals.borrow().iter().any(|((owner, _), value)| {
                    *owner == file
                        && ((carries && !value.callables.is_empty())
                            || self.refers_to_carrier(value, MAX_INLINE_DEPTH))
                })
            }
        }
    }

    fn group(&self, unit: Unit, line: u32, group: u32) -> u32 {
        let mut groups = self.groups.borrow_mut();
        let next = groups.len() as u32 + 1;
        *groups.entry((unit, line, group)).or_insert(next)
    }

    fn complete(&self, label: Label) -> bool {
        match label {
            Label::Real { rule, state, .. } => {
                usize::from(state) == self.rules.rules[usize::from(rule)].transforms.len()
            }
            Label::Param { .. } => false,
        }
    }

    fn apply_op(&self, label: Label, op: Op) -> Option<Label> {
        let Label::Real {
            rule,
            source,
            state,
            partner,
            cut,
            held,
        } = label
        else {
            return Some(label);
        };
        let transforms = &self.rules.rules[usize::from(rule)].transforms;
        match op {
            Op::Transform(transform) => (transforms.get(usize::from(state))
                == Some(&transform))
            .then_some(Label::Real {
                rule,
                source,
                state: state + 1,
                partner,
                cut,
                held,
            }),
            Op::Sanitize(sanitizer) => {
                let stops = self.rules.sanitizers[usize::from(sanitizer)]
                    .uses
                    .iter()
                    .any(|(used_by, role)| {
                        *used_by == rule
                            && match role {
                                Role::All => true,
                                Role::Source => state == 0,
                                Role::Sink => usize::from(state) == transforms.len(),
                            }
                    });
                if !stops {
                    Some(label)
                } else if !self.rules.mark_sanitized {
                    None
                } else if let Label::Real { cut: 0, .. } = label {
                    // The sanitized-flow pass: the first sanitizer to stop
                    // the label is the one it names.
                    Some(Label::Real {
                        rule,
                        source,
                        state,
                        partner,
                        cut: sanitizer + 1,
                        held,
                    })
                } else {
                    Some(label)
                }
            }
        }
    }

    fn apply_ops(&self, label: Label, ops: u32) -> Option<Label> {
        if ops == 0 {
            return Some(label);
        }
        let sequence = self.interner.borrow().ops(ops);
        let mut label = label;
        for op in sequence.iter() {
            label = self.apply_op(label, *op)?;
        }
        Some(label)
    }

    #[allow(clippy::too_many_arguments)]
    fn report(
        &self,
        rule: u16,
        label: Label,
        sink: u16,
        callable: &Rc<str>,
        path: &Rc<str>,
        line: u32,
        witness: &Witness,
    ) {
        let Label::Real { source, cut, .. } = label else {
            return;
        };
        if self.rules.mark_sanitized {
            if cut != 0 {
                self.report_sanitized(
                    rule,
                    source,
                    cut - 1,
                    sink,
                    callable,
                    path,
                    line,
                    witness,
                );
            }
            return;
        }
        let key = (
            rule,
            source,
            sink,
            (callable.clone(), path.clone(), line),
            witness_root(witness),
        );
        if !self.finding_keys.borrow_mut().insert(key) {
            return;
        }
        let rule_spec = &self.rules.rules[usize::from(rule)];
        let (trace, certain_path, sql) = materialize(witness);
        self.findings.borrow_mut().push(TaintFinding {
            rule: rule_spec.id.clone(),
            provenance: rule_spec.provenance.clone(),
            source: self.rules.sources[usize::from(source)].selector.raw.clone(),
            sink: self.rules.sinks[usize::from(sink)].selector.raw.clone(),
            callable: callable.to_string(),
            path: path.to_string(),
            line,
            certain_path,
            sql: sql.map(|site| site.report()),
            trace,
        });
    }

    /// Records a flow the sanitizer `sanitizer` stopped before `sink`.
    #[allow(clippy::too_many_arguments)]
    fn report_sanitized(
        &self,
        rule: u16,
        source: u16,
        sanitizer: u16,
        sink: u16,
        callable: &Rc<str>,
        path: &Rc<str>,
        line: u32,
        witness: &Witness,
    ) {
        let key = (
            rule,
            source,
            sink,
            (callable.clone(), path.clone(), line),
            witness_root(witness),
        );
        if !self.sanitized_keys.borrow_mut().insert((sanitizer, key)) {
            return;
        }
        let rule_spec = &self.rules.rules[usize::from(rule)];
        let selector = &self.rules.sanitizers[usize::from(sanitizer)].selector.raw;
        let (trace, _, _) = materialize(witness);
        let operation = sanitizer_operation(selector);
        let sanitizer_site = trace
            .iter()
            .find(|step| {
                step.kind == StepKind::Sanitizer.as_str() && step.operation == operation
            })
            .map(|step| TaintStepSite {
                callable: step.callable.clone(),
                path: step.path.clone(),
                line: step.line,
            });
        self.sanitized.borrow_mut().push(TaintSanitizedFlow {
            rule: rule_spec.id.clone(),
            provenance: rule_spec.provenance.clone(),
            source: self.rules.sources[usize::from(source)].selector.raw.clone(),
            sink: self.rules.sinks[usize::from(sink)].selector.raw.clone(),
            sanitizer: selector.clone(),
            sanitizer_site,
            callable: callable.to_string(),
            path: path.to_string(),
            line,
            trace,
        });
    }

    /// Module-level functions, imported names and dotted references that a
    /// name in `file` can denote.
    fn resolve_reference(&self, file: FileId, reference: &str) -> Rc<[CallableId]> {
        let key = (file, reference.to_string());
        if let Some(cached) = self.reference_cache.borrow().get(&key) {
            return cached.clone();
        }
        let mut targets = Vec::new();
        if let Some(module) = self.modules.get(&file) {
            if let Some(id) = module.functions.get(reference) {
                targets.push(*id);
            } else if let Some(dotted) = module.imports.get(reference) {
                targets.extend(
                    reference_targets(&self.references, dotted)
                        .into_iter()
                        .filter(|id| self.functions.contains_key(id)),
                );
            } else if reference.contains('.') {
                let (head, rest) = reference.split_once('.').unwrap_or((reference, ""));
                let dotted = module
                    .imports
                    .get(head)
                    .map(|module| format!("{module}.{rest}"))
                    .unwrap_or_else(|| reference.to_string());
                targets.extend(
                    reference_targets(&self.references, &dotted)
                        .into_iter()
                        .filter(|id| self.functions.contains_key(id)),
                );
            }
        }
        if targets.len() > MAX_CALLABLES {
            note(Cap::Callables);
            targets.truncate(MAX_CALLABLES);
        }
        let shared: Rc<[CallableId]> = Rc::from(targets);
        self.reference_cache
            .borrow_mut()
            .insert(key, shared.clone());
        shared
    }

    /// Records the class and callable evidence of a module-global write. The
    /// taint a name is left with is recorded once its writer ends
    /// (`Frame::publish_state`), so a value sanitized in place is not.
    fn write_global(&self, file: FileId, key: &str, value: &Value) {
        let (root, suffix) = access_root_and_suffix(key);
        if !suffix.is_empty() || (value.types.is_empty() && value.callables.is_empty()) {
            return;
        }
        let mut globals = self.globals.borrow_mut();
        let slot = globals.entry((file, root.to_string())).or_default();
        let mut changed = false;
        for kind in &value.types {
            changed |= slot.add_type(kind.clone());
        }
        for callee in &value.callables {
            if callee.captured.is_none() {
                changed |= slot.add_callable(callee.clone());
            }
        }
        if changed {
            self.changed_globals
                .borrow_mut()
                .push((file, root.to_string()));
        }
    }

    /// Marks `units` and what they call along the graph's edges active, and
    /// returns those that were not, callees first.
    fn activate(&self, units: &[Unit], slice: &Slice) -> Vec<Unit> {
        let mut active = self.active.borrow_mut();
        let mut order = Vec::new();
        for unit in units {
            if !active.insert(*unit) {
                continue;
            }
            let Unit::Function(root) = unit else {
                order.push(*unit);
                continue;
            };
            let mut stack = vec![(*root, 0usize)];
            while let Some((id, next)) = stack.pop() {
                let outgoing = self.edges.get(&id).map(Vec::as_slice).unwrap_or(&[]);
                if let Some(callee) = outgoing.get(next).map(|edge| &edge.dst) {
                    stack.push((id, next + 1));
                    let callee_unit = Unit::Function(*callee);
                    if slice.is_needed(callee_unit) && active.insert(callee_unit) {
                        stack.push((*callee, 0));
                    }
                } else {
                    order.push(Unit::Function(id));
                }
            }
        }
        order
    }

    /// The units a finding can depend on, callees included.
    ///
    /// A source's label only moves up (a return, a mutated argument) into
    /// the units that call the one holding it, and a sink is reached from
    /// the units above it, so a finding is made in a unit that depends,
    /// however indirectly, on both a source and a sink. Those units are
    /// kept, with everything they depend on (their callees' summaries).
    /// A unit depends on the functions it calls, names or declares, the
    /// methods its classes may dispatch, and the module state it reads;
    /// never on its callers. A dependency only the analysis finds is added
    /// when it is met (`depend`).
    fn slice(&self) -> Slice {
        let mut units: Vec<Unit> = self
            .functions
            .keys()
            .map(|id| Unit::Function(*id))
            .collect();
        units.extend(self.files.keys().map(|id| Unit::Module(*id)));
        units.sort_unstable();
        let index: HashMap<Unit, usize> = units
            .iter()
            .enumerate()
            .map(|(position, unit)| (*unit, position))
            .collect();
        // Two nodes per class after the units: a value known to be of the
        // class itself (its own and inherited methods), then one only
        // declared as it (its subclasses' too).
        let mut class_names: Vec<&str> =
            self.classes.classes.keys().map(String::as_str).collect();
        class_names.sort_unstable();
        let class_nodes: HashMap<&str, usize> = class_names
            .iter()
            .enumerate()
            .map(|(position, name)| (*name, units.len() + 2 * position))
            .collect();
        let nodes = units.len() + 2 * class_names.len();
        let mut forward: Vec<Vec<usize>> = vec![Vec::new(); nodes];
        for (name, &exact) in &class_nodes {
            let info = &self.classes.classes[*name];
            forward[exact].extend(
                info.methods
                    .values()
                    .chain(info.setters.values())
                    .filter_map(|id| index.get(&Unit::Function(*id)))
                    .copied(),
            );
            forward[exact].extend(
                info.bases
                    .iter()
                    .filter_map(|base| class_nodes.get(base.as_str()))
                    .copied(),
            );
            forward[exact + 1].push(exact);
            forward[exact + 1].extend(
                self.classes
                    .derived
                    .get(*name)
                    .into_iter()
                    .flatten()
                    .map(|child| class_nodes[child.as_str()] + 1),
            );
        }
        let mut attribute_users: HashMap<String, Vec<usize>> = HashMap::new();
        // Units reading and writing each piece of state: a module's name, or
        // a field of a class's own object.
        let mut state_users: HashMap<(FileId, String), [Vec<usize>; 2]> = HashMap::new();
        let mut held_by_module = HashSet::new();
        let mut own_methods: HashMap<&str, HashMap<&str, Vec<CallableId>>> =
            HashMap::new();
        let mut source = vec![false; nodes];
        let mut sink = vec![false; nodes];

        for (caller, outgoing) in self.edges {
            let Some(&left) = index.get(&Unit::Function(*caller)) else {
                continue;
            };
            for callee in outgoing.iter().map(|edge| &edge.dst) {
                if let Some(&right) = index.get(&Unit::Function(*callee)) {
                    forward[left].push(right);
                }
            }
        }
        for function in self.functions.values() {
            let left = index[&Unit::Function(function.id)];
            if let Some(parent) = function.parent
                && let Some(&right) = index.get(&Unit::Function(parent))
            {
                forward[right].push(left);
            } else if self.files[&function.file].language.is_javascript_family()
                && let Some(&module) = index.get(&Unit::Module(function.file))
            {
                // A closure in the module's own code is written into a call.
                forward[module].push(left);
            }
            for decorator in &function.decorators {
                let head = decorator.text.split('(').next().unwrap_or("").trim();
                for target in self.resolve_reference(function.file, head).iter() {
                    if let Some(&right) = index.get(&Unit::Function(*target)) {
                        forward[left].push(right);
                    }
                }
            }
            let name = &self.graph.callables[&function.id].qualified_name;
            if self.receiver_seeds.contains_key(&function.id)
                || self
                    .rules
                    .sources
                    .iter()
                    .any(|use_| use_.selector.matches_callable(name))
            {
                source[left] = true;
            }
            if self
                .rules
                .sinks
                .iter()
                .any(|use_| use_.selector.matches_callable(name))
            {
                sink[left] = true;
            }
        }

        let mut rooted_classes: Vec<&str> = class_names
            .iter()
            .copied()
            .filter(|name| {
                let names = |selector: &Selector| selector.raw.contains(name);
                self.global_sources
                    .iter()
                    .any(|s| names(&self.rules.sources[usize::from(*s)].selector))
                    || self
                        .global_sinks
                        .iter()
                        .any(|s| names(&self.rules.sinks[usize::from(*s)].selector))
            })
            .collect();
        if !class_names.is_empty() {
            rooted_classes.push("Class");
        }

        for (position, unit) in units.iter().enumerate() {
            let (file_id, node, edges) = match unit {
                Unit::Function(id) => {
                    let function = &self.functions[id];
                    let Some(file) = self.files.get(&function.file) else {
                        continue;
                    };
                    let Some(node) = exact_node(&file.tree, function.start, function.end)
                    else {
                        continue;
                    };
                    (
                        function.file,
                        node,
                        self.edges.get(id).map(Vec::as_slice).unwrap_or(&[]),
                    )
                }
                Unit::Module(file_id) => {
                    (*file_id, self.files[file_id].tree.root_node(), &[][..])
                }
            };
            let file = &self.files[&file_id];
            let module = &self.modules[&file_id];
            let class = match unit {
                Unit::Function(id) => self.functions[id].class.as_deref(),
                Unit::Module(_) => None,
            };
            let is_module = matches!(unit, Unit::Module(_));
            let mut links = Vec::new();
            let mut class_links: Vec<usize> = Vec::new();
            // Names the unit reads as attributes, any of which may be its own
            // object's, and whether it may construct its own class (`cls()`).
            let mut attributes: HashSet<&str> = HashSet::new();
            let mut own_class = match unit {
                Unit::Function(id) => is_classmethod(&self.functions[id]),
                Unit::Module(_) => false,
            };
            if let Unit::Function(id) = unit
                && file.language.is_javascript_family()
                && file.language.lower(node) == FlowKind::Closure
            {
                self.js_closures.borrow_mut().insert(*id);
            }
            let mut writes_globals = false;
            let mut state: Vec<(FileId, String, bool)> = Vec::new();
            let mut registry_files: Vec<FileId> = Vec::new();
            // The receiver's name and the class whose fields it holds.
            let receiver = match unit {
                Unit::Function(id) if is_method(&self.functions[id]) => {
                    let mut around = node.parent();
                    while let Some(parent) = around
                        && !matches!(
                            parent.kind(),
                            "class_definition"
                                | "class_declaration"
                                | "class"
                                | "abstract_class_declaration"
                        )
                    {
                        around = parent.parent();
                    }
                    around.map(|class| {
                        self.class_starts
                            .borrow_mut()
                            .insert(*id, class.start_byte());
                        (
                            self.functions[id].specs[0].name.as_str(),
                            class_state(class.start_byte()),
                        )
                    })
                }
                _ => None,
            };
            let mut is_source = false;
            let mut is_sink = false;
            // A closure the graph holds no callable for is this unit's code.
            let is_unit = |nested: Node<'_>| {
                self.by_start.contains_key(&(file_id, nested.start_byte()))
            };
            let mut visit = |candidate: Node<'_>, up: Option<Node<'_>>| {
                match candidate.kind() {
                    "global_statement" => {
                        writes_globals = true;
                        for name in children(candidate) {
                            if let Ok(name) = name.utf8_text(&file.source) {
                                state.push((file_id, name.to_string(), true));
                            }
                        }
                    }
                    // A declared class: a subclass may be the value's.
                    "type" => class_links.extend(
                        candidate
                            .utf8_text(&file.source)
                            .unwrap_or("")
                            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                            .filter_map(|word| class_nodes.get(word))
                            .map(|exact| exact + 1),
                    ),
                    _ => {}
                }
                match file.language.lower(candidate) {
                    FlowKind::Call => {
                        let Some(callee) = callee_node(candidate) else {
                            return;
                        };
                        let written = callee
                            .utf8_text(&file.source)
                            .unwrap_or("")
                            .replace(char::is_whitespace, "");
                        if matches!(written.as_str(), "getattr" | "setattr")
                            && let Some(name) = super::call_arguments(candidate).get(1)
                            && name.kind() == "string"
                            && let Ok(name) = name.utf8_text(&file.source)
                        {
                            attributes.insert(name.trim_matches(['"', '\'']));
                        }
                        let mut names = vec![written.clone()];
                        let targets: Vec<CallableId> = if is_module {
                            let mut targets =
                                self.resolve_reference(file_id, &written).to_vec();
                            let leaf = written.rsplit('.').next().unwrap_or(&written);
                            if let Some(init) = self.classes.resolve(leaf, "__init__") {
                                targets.push(init);
                            }
                            targets
                        } else {
                            call_targets(candidate, edges, self.graph, &file.source)
                        };
                        for target in &targets {
                            names.push(self.qualified(*target).to_string());
                            links.push(Unit::Function(*target));
                        }
                        let names = || names.iter().map(String::as_str);
                        if self.call_sources.iter().any(|s| {
                            self.rules.sources[usize::from(*s)]
                                .selector
                                .matches(names())
                        }) {
                            is_source = true;
                        }
                        if self.call_sinks.iter().any(|s| {
                            self.rules.sinks[usize::from(*s)].selector.matches(names())
                        }) {
                            is_sink = true;
                        }
                        if let Some(site) = file
                            .sql_sites
                            .get(&(candidate.start_byte(), candidate.end_byte()))
                            && self.admits_sql(site)
                        {
                            is_sink = true;
                        }
                    }
                    FlowKind::Name | FlowKind::Field | FlowKind::Index => {
                        if file.language.lower(candidate) == FlowKind::Name
                            && let Ok(name) = candidate.utf8_text(&file.source)
                        {
                            if module.globals.contains(name) {
                                if !is_module {
                                    links.push(Unit::Module(file_id));
                                }
                                let written =
                                    is_written(candidate, file.language, &file.source);
                                state.push((file_id, name.to_string(), written));
                                if written
                                    && !is_module
                                    && file.language == AnalysisLanguage::Python
                                {
                                    registry_files.push(file_id);
                                }
                            } else if (module.imports.contains_key(name)
                                || module.modules.contains_key(name))
                                && let Some((owner, name, _)) = self
                                    .state_slot(file_id, &written_path(candidate, file))
                            {
                                let written =
                                    is_written(candidate, file.language, &file.source);
                                state.push((owner, name, written));
                                if written {
                                    registry_files.push(owner);
                                }
                            }
                            let called = up.is_some_and(|parent| {
                                file.language.lower(parent) == FlowKind::Call
                                    && callee_node(parent) == Some(candidate)
                            });
                            for target in self.resolve_reference(file_id, name).iter() {
                                links.push(Unit::Function(*target));
                                if is_module
                                    && !called
                                    && let Some(held) =
                                        index.get(&Unit::Function(*target))
                                {
                                    held_by_module.insert((position, *held));
                                }
                            }
                            // An imported source or sink passed as a value.
                            if let Some(dotted) = module.imports.get(name) {
                                let names = [dotted.as_str()];
                                if self.call_sources.iter().any(|s| {
                                    self.rules.sources[usize::from(*s)]
                                        .selector
                                        .matches(names)
                                }) {
                                    is_source = true;
                                }
                                if self.call_sinks.iter().any(|s| {
                                    self.rules.sinks[usize::from(*s)]
                                        .selector
                                        .matches(names)
                                }) {
                                    is_sink = true;
                                }
                            }
                            class_links.extend(class_nodes.get(name));
                            match name {
                                "cls" | "type" => own_class = true,
                                _ => {}
                            }
                        }
                        // A source or sink taken as a value (`run = os.system`).
                        if file.language.lower(candidate) == FlowKind::Field
                            && let Ok(text) = candidate.utf8_text(&file.source)
                        {
                            let text = text.replace(char::is_whitespace, "");
                            let (head, rest) = text.split_at(text.find('.').unwrap_or(0));
                            let imported = module
                                .imports
                                .get(head)
                                .map(|dotted| format!("{dotted}{rest}"));
                            let names = || {
                                std::iter::once(text.as_str()).chain(imported.as_deref())
                            };
                            is_source |= self.call_sources.iter().any(|s| {
                                self.rules.sources[usize::from(*s)]
                                    .selector
                                    .matches(names())
                            });
                            is_sink |= self.call_sinks.iter().any(|s| {
                                self.rules.sinks[usize::from(*s)]
                                    .selector
                                    .matches(names())
                            });
                        }
                        if file.language.lower(candidate) == FlowKind::Field
                            && let Some(attribute) = candidate
                                .child_by_field_name("attribute")
                                .or_else(|| candidate.child_by_field_name("property"))
                            && let Ok(name) = attribute.utf8_text(&file.source)
                        {
                            attributes.insert(name);
                            if let Some((receiver, class)) = &receiver
                                && candidate.child_by_field_name("object").is_some_and(
                                    |object| {
                                        object.utf8_text(&file.source) == Ok(receiver)
                                    },
                                )
                            {
                                state.push((
                                    file_id,
                                    format!("{class}.{name}"),
                                    is_written(candidate, file.language, &file.source),
                                ));
                            }
                            own_class |= name == "__class__";
                            class_links.extend(class_nodes.get(name));
                            let ids = self
                                .classes
                                .properties
                                .get(name)
                                .map(Vec::as_slice)
                                .unwrap_or_default();
                            if ids.len() <= MAX_OVERRIDES {
                                links.extend(ids.iter().map(|id| Unit::Function(*id)));
                            } else {
                                // Too many properties share the name to depend on
                                // them all: their changes may not re-run this unit.
                                note(Cap::Overrides);
                            }
                        }
                        if (self.global_sources.is_empty()
                            && self.global_sinks.is_empty())
                            || up.is_some_and(|parent| {
                                matches!(
                                    file.language.lower(parent),
                                    FlowKind::Field | FlowKind::Index
                                )
                            })
                        {
                            return;
                        }
                        let Some(raw) =
                            access_key(file.language, candidate, &file.source)
                        else {
                            return;
                        };
                        let key = match class {
                            Some(class) if raw.contains(".__") => mangle(&raw, class),
                            _ => raw.clone(),
                        };
                        let mut paths = vec![raw.clone()];
                        if key != raw {
                            paths.push(key.clone());
                        }
                        destructured_paths(candidate, &key, file, &mut paths);
                        // The engine also spells a path from the class of its
                        // root, which only it knows: any class a selector
                        // names, or the shape of one, may be it.
                        let (_, suffix) = access_root_and_suffix(&key);
                        if !suffix.is_empty() {
                            paths.extend(
                                rooted_classes
                                    .iter()
                                    .map(|class| format!("{class}{suffix}")),
                            );
                        }
                        let candidates: Vec<&str> = paths
                            .iter()
                            .flat_map(|path| {
                                let mut above = ancestors(path);
                                above.push(path);
                                above
                            })
                            .collect();
                        if self.global_sources.iter().any(|s| {
                            candidates.iter().any(|candidate| {
                                self.rules.sources[usize::from(*s)]
                                    .selector
                                    .pattern
                                    .is_match(candidate)
                            })
                        }) {
                            is_source = true;
                        }
                        if self.global_sinks.iter().any(|s| {
                            candidates.iter().any(|candidate| {
                                self.rules.sinks[usize::from(*s)]
                                    .selector
                                    .pattern
                                    .is_match(candidate)
                            })
                        }) {
                            is_sink = true;
                        }
                    }
                    FlowKind::String => {
                        if !self.literal_sinks.is_empty() {
                            is_sink = true;
                        }
                        if !self.literal_sources.is_empty()
                            && let Ok(text) = candidate.utf8_text(&file.source)
                            && self.literal_sources.iter().any(|s| {
                                self.rules.sources[usize::from(*s)]
                                    .selector
                                    .pattern
                                    .is_match(text)
                            })
                        {
                            is_source = true;
                        }
                    }
                    _ => {}
                }
            };
            scan_unit(node, is_module, file.language, &is_unit, &mut visit);
            source[position] |= is_source;
            sink[position] |= is_sink;
            if let Some(class) = class {
                {
                    // What the class's own object may dispatch by each name.
                    let methods = own_methods
                        .entry(class)
                        .or_insert_with(|| self.classes.own_methods(class));
                    for (name, ids) in methods {
                        let reached = attributes.contains(name)
                            || if matches!(
                                *name,
                                "__init__" | "__new__" | "__post_init__"
                            ) {
                                own_class
                            } else {
                                is_implicit(name)
                            };
                        if reached {
                            links.extend(ids.iter().map(|id| Unit::Function(*id)));
                        }
                    }
                }
            }
            if file.language == AnalysisLanguage::Python {
                for name in attributes {
                    match attribute_users.get_mut(name) {
                        Some(users) => users.push(position),
                        None => {
                            attribute_users.insert(name.to_string(), vec![position]);
                        }
                    }
                }
            }
            if writes_globals && let Some(&module) = index.get(&Unit::Module(file_id)) {
                // The module's names hold what this function binds to them.
                forward[module].push(position);
                self.global_writers
                    .borrow_mut()
                    .entry(file_id)
                    .or_default()
                    .push(*unit);
            }
            registry_files.sort_unstable();
            registry_files.dedup();
            for owner in registry_files {
                let mut writers = self.global_writers.borrow_mut();
                let writers = writers.entry(owner).or_default();
                if !writers.contains(unit) {
                    writers.push(*unit);
                }
            }
            if is_module && file.language.is_javascript_family() {
                // A JavaScript module declares its names.
                state.extend(
                    module
                        .globals
                        .iter()
                        .map(|name| (file_id, name.clone(), true)),
                );
            }
            state.sort_unstable();
            state.dedup();
            for (owner, name, written) in state {
                state_users.entry((owner, name)).or_default()[usize::from(written)]
                    .push(position);
            }
            forward[position].extend(class_links);
            forward[position]
                .extend(links.iter().filter_map(|link| index.get(link)).copied());
        }

        // What reads a piece of state depends on what writes it.
        let mut state_readers: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut linked = forward.clone();
        for [readers, writers] in state_users.values() {
            for writer in writers {
                state_readers
                    .entry(*writer)
                    .or_default()
                    .extend(readers.iter().copied());
            }
            for &reader in readers {
                linked[reader]
                    .extend(writers.iter().copied().filter(|writer| *writer != reader));
            }
        }

        let backward = inverted(&mut forward);
        // State links decide what is worth analysing, but who reads a unit's
        // state is not among its callers.
        let linked_back = inverted(&mut linked);
        let above_source = reachable(&linked_back, source.clone());
        let above_sink = reachable(&linked_back, sink);
        let needed = reachable(
            &linked,
            above_source
                .iter()
                .zip(&above_sink)
                .map(|(source, sink)| *source && *sink)
                .collect(),
        );
        Slice {
            units,
            backward,
            source,
            above_source,
            needed,
            attribute_users,
            held_by_module,
            state_readers,
        }
    }

    /// Allows every call expression one inlining, then takes from the
    /// current unit pass's shared extras. The key is the caller file plus
    /// the callee expression's byte offset, so two sibling calls on one
    /// line are distinct sites. This bounds ambiguous fan-out without
    /// letting an early site starve a later single-target callback.
    fn spend_inline(&self, file: FileId, site: u32) -> bool {
        if self.inline_sites.borrow_mut().insert((file, site)) {
            return true;
        }
        let left = self.inlines_left.get();
        self.inlines_left.set(left.saturating_sub(1));
        left > 0
    }

    fn analyze_unit(&self, unit: Unit) -> Summary {
        self.carried.set(false);
        self.invokes.set(false);
        self.exposed.set(false);
        self.inlines_left.set(MAX_UNIT_INLINES);
        self.inline_sites.borrow_mut().clear();
        match unit {
            Unit::Function(id) => {
                let Some(function) = self.functions.get(&id) else {
                    return Summary::default();
                };
                let Some(file) = self.files.get(&function.file) else {
                    return Summary::default();
                };
                let Some(node) = exact_node(&file.tree, function.start, function.end)
                else {
                    return Summary::default();
                };
                let name = self.frame_name(id);
                let mut frame = Frame::new(self, unit, function.file, name, Some(id), 0);
                frame.owner = true;
                frame.stack.push(id);
                frame.seed_params(function, node);
                frame.run_body(node);
                Summary {
                    ret: frame.returns,
                    mutations: frame.out.mutations,
                    widened_mutations: frame.out.widened_mutations,
                    hits: frame.out.hits,
                    invokes: self.invokes.get(),
                    plain: frame.plain,
                }
            }
            Unit::Module(file_id) => {
                let Some(module) = self.modules.get(&file_id) else {
                    return Summary::default();
                };
                let name: Rc<str> = Rc::from(format!("{}.$toplevel", module.name));
                let mut frame = Frame::new(self, unit, file_id, name, None, 0);
                let file = &self.files[&file_id];
                for child in children(file.tree.root_node()) {
                    if !matches!(
                        file.language.lower(child),
                        FlowKind::FunctionDefinition
                            | FlowKind::ClassDefinition
                            | FlowKind::DecoratedDefinition
                    ) {
                        frame.exec(child);
                    }
                }
                if self.carried.get() {
                    let javascript = file.language.is_javascript_family();
                    for name in &module.globals {
                        // The result of a call only (see `made_by`).
                        if javascript && frame.given.get(name).is_some_and(|built| *built)
                        {
                            continue;
                        }
                        if let Some(value) = frame.lookup(name) {
                            self.hold_state(unit, file_id, name, value);
                        }
                    }
                }
                Summary::default()
            }
        }
    }
}

/// The attribute path starting at the name `root` (`reg.TABLE` of
/// `reg.TABLE["k"]`), no further than its first index.
fn written_path(root: Node<'_>, file: &ParsedFile) -> String {
    let mut top = root;
    while let Some(parent) = top.parent()
        && file.language.lower(parent) == FlowKind::Field
        && parent.child_by_field_name("object") == Some(top)
    {
        top = parent;
    }
    access_key(file.language, top, &file.source).unwrap_or_default()
}

/// The paths a JavaScript or TypeScript object pattern reads off `value`,
/// the expression whose own path is `key`: `const { a: { b } } = x.y` reads
/// `x.y.a` and `x.y.a.b`.
fn destructured_paths(
    value: Node<'_>,
    key: &str,
    file: &ParsedFile,
    out: &mut Vec<String>,
) {
    fn fields(pattern: Node<'_>, key: &str, source: &[u8], out: &mut Vec<String>) {
        for part in children(pattern) {
            let named = |node: Node<'_>| node.utf8_text(source).unwrap_or("").to_string();
            match part.kind() {
                "shorthand_property_identifier_pattern" => {
                    out.push(format!("{key}.{}", named(part)));
                }
                "object_assignment_pattern" => {
                    if let Some(left) = part.child_by_field_name("left") {
                        out.push(format!("{key}.{}", named(left)));
                    }
                }
                "pair_pattern" => {
                    let Some(name) = part.child_by_field_name("key") else {
                        continue;
                    };
                    let field = match name.kind() {
                        "property_identifier" | "identifier" => {
                            Some(format!(".{}", named(name)))
                        }
                        _ => literal_index(name, source),
                    };
                    let Some(field) = field else {
                        continue;
                    };
                    let path = format!("{key}{field}");
                    let mut inner = part.child_by_field_name("value");
                    if let Some(default) =
                        inner.filter(|node| node.kind() == "assignment_pattern")
                    {
                        inner = default.child_by_field_name("left");
                    }
                    if let Some(inner) =
                        inner.filter(|node| node.kind() == "object_pattern")
                    {
                        fields(inner, &path, source, out);
                    }
                    out.push(path);
                }
                _ => {}
            }
        }
    }
    if !file.language.is_javascript_family() {
        return;
    }
    let mut node = value;
    while let Some(parent) = node.parent() {
        if file.language.lower(parent) == FlowKind::Transparent {
            node = parent;
            continue;
        }
        let pattern = parent
            .child_by_field_name("name")
            .or_else(|| parent.child_by_field_name("left"))
            .filter(|pattern| pattern.kind() == "object_pattern" && *pattern != node);
        if let Some(pattern) = pattern {
            fields(pattern, key, &file.source, out);
        }
        return;
    }
}

/// Visits nodes of one unit, skipping nested definitions (they are separate
/// units) but entering lambdas, which may have no callable of their own, and
/// JavaScript closures `is_unit` knows no unit for. `visit` is handed each
/// node's parent too, which `Node::parent` finds by a walk from the root.
fn scan_unit(
    node: Node<'_>,
    module: bool,
    language: AnalysisLanguage,
    is_unit: &dyn Fn(Node<'_>) -> bool,
    visit: &mut dyn FnMut(Node<'_>, Option<Node<'_>>),
) {
    fn walk(
        node: Node<'_>,
        visit: &mut dyn FnMut(Node<'_>, Option<Node<'_>>),
        parent: Option<Node<'_>>,
        root: bool,
        module: bool,
        language: AnalysisLanguage,
        is_unit: &dyn Fn(Node<'_>) -> bool,
    ) {
        let kind = language.lower(node);
        let nested_closure = language != AnalysisLanguage::Python
            && kind == FlowKind::Closure
            && is_unit(node);
        if !root
            && (matches!(
                kind,
                FlowKind::FunctionDefinition | FlowKind::ClassDefinition
            ) || nested_closure)
        {
            return;
        }
        if module && !root && kind == FlowKind::DecoratedDefinition {
            return;
        }
        visit(node, parent);
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit, Some(node), false, module, language, is_unit);
        }
    }
    walk(node, visit, node.parent(), true, module, language, is_unit);
}

// ---------------------------------------------------------------------------
// Frames: abstract interpretation of one function body
// ---------------------------------------------------------------------------

/// A literal tuple or list evaluated element by element for a destructuring
/// target of the same shape: the whole value, and each element's own
/// (empty for an element bound whole).
struct Destructured {
    value: Value,
    parts: Vec<Destructured>,
}

#[derive(Clone)]
enum Bind {
    Plain,
    Receiver,
    Constructor(Rc<str>),
}

struct Plan {
    callee: Callee,
    bind: Bind,
}

struct Entry {
    rule: u16,
    partner: bool,
    sink: u16,
    position: usize,
    taint: Taint,
    ops: u32,
    mode: Mode,
    witness: Witness,
}

struct Side {
    position: usize,
    sink: u16,
    real: Option<(Label, Witness)>,
    pseudo: Vec<(u16, u32, u32, Witness)>,
}

enum Part {
    Text(String),
    Value(Value),
}

/// The literal text of a format string's parts.
fn template_text(parts: &[Part]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            Part::Value(_) => None,
        })
        .collect()
}

struct Frame<'e, 'a> {
    e: &'e Engine<'a>,
    unit: Unit,
    file_id: FileId,
    file: &'a ParsedFile,
    name: Rc<str>,
    path: Rc<str>,
    function: Option<CallableId>,
    edges: &'a [EdgeEntry],
    class: Option<Rc<str>>,
    owner: bool,
    owner_params: Vec<String>,
    env: Env,
    out: Summary,
    returns: Value,
    depth: usize,
    stack: Vec<CallableId>,
    declared_globals: BTreeSet<String>,
    nonlocals: HashSet<String>,
    assigned: HashSet<String>,
    written: BTreeSet<String>,
    module_level: bool,
    loop_depth: usize,
    /// Enclosing `switch` statements, which a `break` leaves.
    switch_depth: usize,
    /// False once the current path has left by return, raise, break or
    /// continue: the statements that follow it do not run.
    live: bool,
    /// Depth of enclosing comprehensions, and the names `:=` bound inside
    /// them, which belong to the enclosing function scope.
    comprehension_depth: usize,
    walrus: Vec<String>,
    /// Abrupt exits still pending for an enclosing loop, `try` handler or
    /// `finally`, each with the environment it left with.
    exits: Vec<Exit>,
    /// Enclosing `try` statements whose handlers or `finally` are still to
    /// run (raises are recorded for them), and those with a `finally`
    /// (returns are recorded for it).
    try_depth: usize,
    finally_depth: usize,
    /// Exceptions being handled, innermost last: what a bare `raise`
    /// re-raises and what a new raise chains as `__context__`.
    active: Vec<Value>,
    /// For an inlined callee: the outermost call site, where a finding whose
    /// source entered from the caller is reported.
    site: Option<(Rc<str>, Rc<str>, u32)>,
    /// For an inlined callee: each parameter bound to a caller's local name,
    /// with that name.
    origins: Vec<(String, String)>,
    /// How each target of the call being applied was bound
    /// (`TaintStep::binding`); a target not listed was resolved by the
    /// tracer itself.
    bindings: Vec<(CallableId, Binding)>,
    /// Receiver fields `seed_fields` filled and this frame has not written.
    seeded: HashSet<String>,
    /// The paths this frame assigns by name, and whether every assignment
    /// so far gave one an object some unresolved call built (`made_by`).
    given: HashMap<String, bool>,
    /// The last unresolved call whose arguments were tainted.
    maker: Option<usize>,
    /// `Summary::plain`.
    plain: bool,
    /// Names this frame to the cap recorder while it lives.
    _caps: CapGuard,
}

impl<'e, 'a> Frame<'e, 'a> {
    fn new(
        e: &'e Engine<'a>,
        unit: Unit,
        file_id: FileId,
        name: Rc<str>,
        function: Option<CallableId>,
        depth: usize,
    ) -> Self {
        let file = &e.files[&file_id];
        let edges = function
            .and_then(|id| e.edges.get(&id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let class = function
            .and_then(|id| e.functions.get(&id))
            .and_then(|function| function.class.as_deref())
            .map(Rc::from);
        let path: Rc<str> = Rc::from(file.path.as_str());
        let caps = CapGuard::enter(name.clone(), path.clone());
        Self {
            e,
            unit,
            file_id,
            file,
            name,
            path,
            function,
            edges,
            class,
            owner: false,
            owner_params: Vec::new(),
            env: Env::new(),
            out: Summary::default(),
            returns: Value::default(),
            depth,
            stack: Vec::new(),
            declared_globals: BTreeSet::new(),
            nonlocals: HashSet::new(),
            assigned: HashSet::new(),
            written: BTreeSet::new(),
            module_level: function.is_none(),
            loop_depth: 0,
            switch_depth: 0,
            live: true,
            exits: Vec::new(),
            try_depth: 0,
            finally_depth: 0,
            active: Vec::new(),
            comprehension_depth: 0,
            walrus: Vec::new(),
            site: None,
            origins: Vec::new(),
            bindings: Vec::new(),
            seeded: HashSet::new(),
            given: HashMap::new(),
            maker: None,
            plain: false,
            _caps: caps,
        }
    }

    fn text(&self, node: Node<'a>) -> &'a str {
        let file: &'a ParsedFile = self.file;
        node.utf8_text(&file.source).unwrap_or("")
    }

    fn step(&self, line: u32, kind: StepKind, operation: String) -> Rc<StepData> {
        if matches!(kind, StepKind::Source) {
            self.e.carried.set(true);
        }
        Rc::new(StepData {
            callable: self.name.clone(),
            path: self.path.clone(),
            line,
            kind,
            binding: None,
            operation,
            sql: None,
        })
    }

    /// How each edge target of a call at `site` was bound: an edge the
    /// tracer inferred is `name` fan-out on a method call, `registry` on a
    /// bare one; any other is cgg's.
    fn call_bindings(
        &self,
        targets: &[CallableId],
        call: Node<'a>,
        site: u32,
        method: bool,
    ) -> Vec<(CallableId, Binding)> {
        let Some(caller) = self.function else {
            return Vec::new();
        };
        let callee_span = callee_span(call);
        let call_span = call.start_byte()..call.end_byte();
        targets
            .iter()
            .map(|&target| {
                let binding = if !self.e.inferred.contains(&(caller, site, target)) {
                    // The graph's edge to this target at this call: its
                    // grade travels with the step. The most certain one,
                    // should cgg have recorded two.
                    let grade = self
                        .edges
                        .iter()
                        .filter(|edge| {
                            edge.dst == target
                                && edge_matches(
                                    edge.role,
                                    edge.site,
                                    callee_span.clone(),
                                    call_span.clone(),
                                )
                        })
                        .map(|edge| (edge.confidence, edge.uncertain))
                        .min_by_key(|(confidence, _)| *confidence as u8);
                    match grade {
                        Some((confidence, cause)) => Binding::Graph(confidence, cause),
                        None => Binding::Tracer,
                    }
                } else if method {
                    Binding::Name
                } else {
                    Binding::Registry
                };
                (target, binding)
            })
            .collect()
    }

    /// A step into or out of `callee`, saying how the call reached it.
    fn call_step(
        &self,
        line: u32,
        kind: StepKind,
        callee: Option<CallableId>,
        operation: String,
    ) -> Rc<StepData> {
        let binding = callee
            .and_then(|id| {
                self.bindings
                    .iter()
                    .find(|(target, _)| *target == id)
                    .map(|(_, binding)| *binding)
            })
            .unwrap_or(Binding::Tracer);
        Rc::new(StepData {
            callable: self.name.clone(),
            path: self.path.clone(),
            line,
            kind,
            binding: Some(binding),
            operation,
            sql: None,
        })
    }

    fn current_function(&self) -> Option<&'a Function> {
        let functions: &'a HashMap<CallableId, Function> = self.e.functions;
        self.function.and_then(|id| functions.get(&id))
    }

    /// Declared class evidence from an annotation: subclasses are possible.
    fn annotation_types(&self, annotation: &str) -> Vec<Rc<str>> {
        let mut types: Vec<Rc<str>> = annotation
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
            .filter_map(|word| word.rsplit('.').next())
            .filter(|word| self.e.classes.contains(word))
            .map(|word| Rc::from(format!("{word}+")))
            .collect();
        if types.len() > MAX_TYPES {
            note(Cap::Types);
            types.truncate(MAX_TYPES);
        }
        types
    }

    fn node_at(&self, file: FileId, start: usize, end: usize) -> Option<Node<'a>> {
        let files: &'a HashMap<FileId, ParsedFile> = self.e.files;
        let node = files
            .get(&file)?
            .tree
            .root_node()
            .descendant_for_byte_range(start, end)?;
        let mut current = node;
        while current.start_byte() == start && current.end_byte() == end {
            match current.parent() {
                Some(parent)
                    if parent.start_byte() == start && parent.end_byte() == end =>
                {
                    current = parent
                }
                _ => break,
            }
        }
        Some(current)
    }

    fn seed_params(&mut self, function: &'a Function, node: Node<'a>) {
        let line = line_of(node);
        let sources = self.e.param_sources.get(&function.id);
        self.owner_params = function
            .specs
            .iter()
            .map(|spec| spec.name.clone())
            .collect();
        for (index, spec) in function.specs.iter().enumerate() {
            let mut slot = Slot::default();
            if index <= usize::from(u16::MAX) {
                slot.taint.insert(
                    Label::Param {
                        index: index as u16,
                        path: 0,
                        ops: 0,
                    },
                    None,
                );
            }
            for (param, source) in sources.into_iter().flatten() {
                if *param != index {
                    continue;
                }
                let shown = match spec.pattern {
                    Some((start, end)) => self.e.files[&function.file]
                        .source
                        .get(start..end)
                        .and_then(|text| std::str::from_utf8(text).ok())
                        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                        .unwrap_or_else(|| format!("#{index}")),
                    None => spec.name.clone(),
                };
                let step = self.step(
                    line,
                    StepKind::Source,
                    format!("modeled source parameter {shown}"),
                );
                for (rule, partner) in &self.e.rules.sources[usize::from(*source)].uses {
                    slot.taint.insert(
                        Label::Real {
                            rule: *rule,
                            source: *source,
                            state: 0,
                            partner: *partner,
                            cut: 0,
                            held: false,
                        },
                        witness_step(&None, &step),
                    );
                }
            }
            if let Some(annotation) = &spec.annotation {
                slot.types = self.annotation_types(annotation);
            }
            if index == 0
                && let Some(class) = &function.class
                && is_method(function)
                && self.file.language == AnalysisLanguage::Python
            {
                let kind = if is_classmethod(function) {
                    format!("class:{class}+")
                } else {
                    format!("{class}+")
                };
                slot.types = vec![Rc::from(kind)];
            }
            self.env.insert(spec.name.clone(), slot);
        }
        if let Some(seeds) = self.e.receiver_seeds.get(&function.id)
            && let Some(receiver) = function.specs.first()
        {
            for (member, source) in &seeds.members {
                let key = format!("{}.{member}", receiver.name);
                let step = self.step(
                    line,
                    StepKind::Source,
                    format!(
                        "receiver source {} ({key})",
                        self.e.rules.sources[usize::from(*source)].selector.raw
                    ),
                );
                let slot = self.env.entry(key).or_default();
                for (rule, partner) in &self.e.rules.sources[usize::from(*source)].uses {
                    slot.taint.insert(
                        Label::Real {
                            rule: *rule,
                            source: *source,
                            state: 0,
                            partner: *partner,
                            cut: 0,
                            held: false,
                        },
                        witness_step(&None, &step),
                    );
                }
            }
        }
        self.seed_fields(function, line);
        self.seed_defaults(function, &vec![false; function.specs.len()]);
        self.bind_param_patterns(function.file, &function.specs, line);
        self.bind_param_properties(&function.specs, line);
    }

    /// Puts on a method's receiver what a source left in its fields through
    /// the class's other methods: whoever calls them, in whatever order, is
    /// not known here. A constructor's object is fresh and has none.
    fn seed_fields(&mut self, function: &'a Function, line: u32) {
        let Some(start) = self.e.class_starts.borrow().get(&function.id).copied() else {
            return;
        };
        if matches!(
            self.e.graph.callables[&function.id].simple_name.as_str(),
            "__init__" | "__new__" | "constructor"
        ) {
            return;
        }
        let state = (function.file, class_state(start));
        self.e
            .deps
            .borrow_mut()
            .entry(Dep::Global(state.0, state.1.clone()))
            .or_default()
            .insert(self.unit);
        let Some(held) = self.e.globals.borrow().get(&state).cloned() else {
            return;
        };
        let receiver = &function.specs[0].name;
        for (field, taint) in &held.fields {
            let key = format!("{receiver}{field}");
            let step = self.call_step(
                line,
                StepKind::Mutation,
                None,
                format!("{key} set by another method"),
            );
            self.e.carried.set(true);
            let slot = self.env.entry(key.clone()).or_default();
            let mut taint = taint.with_step(&step);
            taint.hold();
            slot.taint.union(&taint);
            self.seeded.insert(key);
        }
    }

    /// Records what a source leaves in state other units read when this one
    /// ends: the receiver's fields and the names declared `global`.
    fn publish_state(&mut self) {
        if !self.owner || !self.e.carried.get() {
            return;
        }
        let Some(function) = self.current_function() else {
            return;
        };
        let start = self.e.class_starts.borrow().get(&function.id).copied();
        if let Some(start) = start
            && let receiver = function.specs[0].name.as_str()
            && !self.assigned.contains(receiver)
        {
            let mut held = Value::default();
            let given = self.given.iter().filter(|(_, built)| !**built);
            let mut given: Vec<&String> = given.map(|(key, _)| key).collect();
            given.sort_unstable();
            for key in given {
                let Some(field) = key
                    .strip_prefix(receiver)
                    .filter(|field| field.starts_with('.'))
                else {
                    continue;
                };
                let Some(value) = self.lookup(key).map(real_only) else {
                    continue;
                };
                if !value.taint.is_empty() {
                    held.field_mut(field).union(&value.taint);
                }
                for (below, taint) in &value.fields {
                    held.field_mut(&bound_path(&format!("{field}{below}")))
                        .union(taint);
                }
            }
            self.e
                .hold_state(self.unit, self.file_id, &class_state(start), held);
        }
        for name in &self.declared_globals {
            if self.assigned.contains(name)
                && let Some(value) = self.lookup(name)
            {
                self.e.hold_state(self.unit, self.file_id, name, value);
            }
        }
    }

    /// Stores each TypeScript parameter property on the object under
    /// construction.
    fn bind_param_properties(&mut self, specs: &[ParamSpec], line: u32) {
        for spec in specs.iter().filter(|spec| spec.property) {
            let value = self.lookup(&spec.name).unwrap_or_default();
            self.bind_key(&format!("this.{}", spec.name), value, line, true);
        }
    }

    fn seed_defaults(&mut self, function: &'a Function, supplied: &[bool]) {
        for (index, spec) in function.specs.iter().enumerate() {
            if supplied.get(index).copied().unwrap_or(false) {
                continue;
            }
            let Some((start, end)) = spec.default else {
                continue;
            };
            let Some(node) = self.node_at(function.file, start, end) else {
                continue;
            };
            let value = self.eval(node);
            let slot = self.env.entry(spec.name.clone()).or_default();
            slot.taint.union(&value.taint);
            for callee in value.callables {
                slot.add_callable(callee);
            }
        }
    }

    fn run_body(&mut self, node: Node<'a>) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let expression_body = self.lower(node) == FlowKind::Closure
            && body.kind() != "statement_block"
            && body.kind() != "block";
        if node.kind() == "lambda" || expression_body {
            let value = self.eval(body);
            self.on_return(value, line_of(body));
        } else {
            self.exec(body);
        }
        if self.live {
            self.publish_state();
        }
    }

    // -- environment -------------------------------------------------------

    /// `taint` with `suffix` appended to every unoperated parameter path.
    /// Real labels sort first and stay put; the rewritten parameter labels
    /// are re-sorted, keeping each one's first witness. Joining paths only
    /// merges labels, so the result never exceeds `MAX_LABELS`.
    fn extend_pseudo(&self, taint: &Taint, suffix: &str) -> Taint {
        let split = taint
            .0
            .partition_point(|(label, _)| matches!(label, Label::Real { .. }));
        if suffix.is_empty()
            || !taint.0[split..]
                .iter()
                .any(|(label, _)| matches!(label, Label::Param { ops: 0, .. }))
        {
            return taint.clone();
        }
        let mut interner = self.e.interner.borrow_mut();
        let suffix_id = interner.suffix_id(suffix);
        let mut params: Vec<(Label, Witness)> = taint.0[split..]
            .iter()
            .map(|(label, witness)| {
                let label = match *label {
                    Label::Param { index, path, ops } if ops == 0 => Label::Param {
                        index,
                        path: interner.join_suffix(path, suffix_id),
                        ops,
                    },
                    other => other,
                };
                (label, witness.clone())
            })
            .collect();
        params.sort_by_key(|(label, _)| label.sort_key());
        params.dedup_by(|later, first| later.0 == first.0);
        drop_covered(&mut params);
        let mut out = Vec::with_capacity(split + params.len());
        out.extend_from_slice(&taint.0[..split]);
        out.append(&mut params);
        let has_anywhere = out.iter().any(|(label, _)| is_anywhere(label));
        Taint(out, has_anywhere)
    }

    fn env_has_root(&self, root: &str) -> bool {
        env_has_root(&self.env, root)
    }

    /// A closure's captured environment as it runs in this frame: the caller
    /// objects this callee holds as parameters are the ones the closure's
    /// free variables denote, so they read as the callee has left them.
    fn sync_capture(&self, env: &Env) -> Env {
        let mut env = env.clone();
        for (param, key) in &self.origins {
            if env_has_root(&env, key)
                && let Some(value) = self.lookup(param)
            {
                put_value(&mut env, key, &value);
            }
        }
        env
    }

    /// `key` with its root replaced by the object it must alias, if it does.
    fn canonical(&self, key: &str) -> Option<String> {
        let (root, suffix) = access_root_and_suffix(key);
        must_target(&self.env, root).map(|target| format!("{target}{suffix}"))
    }

    /// Makes `name` another name for the object `other` names.
    fn alias(&mut self, name: &str, other: &str) {
        if name == "_"
            || self.declared_globals.contains(name)
            || self.nonlocals.contains(name)
        {
            return;
        }
        let target = must_target(&self.env, other).unwrap_or_else(|| Rc::from(other));
        // `const self = this` names the object before anything is known of it.
        let own = other == "this" && self.file.language.is_javascript_family();
        if &*target == name || !(own || self.env_has_root(other)) {
            return;
        }
        for key in root_keys(&self.env, name) {
            self.env.remove(&key);
        }
        self.env.insert(
            alias_key(name),
            Slot {
                types: vec![target],
                ..Slot::default()
            },
        );
    }

    /// The value at `key`, through every object its root may alias.
    fn lookup(&self, key: &str) -> Option<Value> {
        self.lookup_via(key, &mut Vec::new())
    }

    /// `lookup`, with the alias roots already followed, so joins that made
    /// two names alias each other cannot recurse forever.
    fn lookup_via(&self, key: &str, seen: &mut Vec<String>) -> Option<Value> {
        let (root, suffix) = access_root_and_suffix(key);
        let targets = alias_targets(&self.env, root);
        if targets.is_empty() || seen.iter().any(|done| done == root) {
            return self.lookup_own(key);
        }
        seen.push(root.to_string());
        // The name's own object, when it may still denote one.
        let mut out = self.lookup_own(key);
        for target in targets {
            if let Some(value) = self.lookup_via(&format!("{target}{suffix}"), seen) {
                match &mut out {
                    Some(joined) => {
                        joined.join(&value);
                    }
                    None => out = Some(value),
                }
            }
        }
        out
    }

    /// The value at `key` in its own slots: its own slot, every ancestor's
    /// taint (which covers all paths below it), weak `[*]` writes of
    /// enclosing containers, and the fields stored below `key`.
    fn lookup_own(&self, key: &str) -> Option<Value> {
        let mut value = Value::default();
        let mut found = false;
        if let Some(slot) = self.env.get(key) {
            found = true;
            value.taint = slot.taint.clone();
            value.types = slot.types.clone();
            value.callables = slot.callables.clone();
        }
        for ancestor in ancestors(key) {
            let remainder = &key[ancestor.len()..];
            if let Some(slot) = self.env.get(ancestor) {
                found = true;
                value
                    .taint
                    .union(&self.extend_pseudo(&slot.taint, remainder));
            }
            if let Some(next) = path_segments(remainder).first()
                && next.starts_with('[')
                && *next != "[*]"
                && let Some(slot) = self.env.get(&format!("{ancestor}[*]"))
            {
                found = true;
                // Which key it sits under is lost: a named read of a `held`
                // label written under any other is not known to see it.
                let mut taint = slot.taint.clone();
                if is_named_key(next) {
                    taint.retain(|label| !label.is_held());
                }
                value.taint.union(&taint);
            }
        }
        value.fields = below(&self.env, key)
            .map(|(candidate, slot)| {
                (candidate[key.len()..].to_string(), slot.taint.clone())
            })
            .collect();
        (found || !value.fields.is_empty()).then_some(value)
    }

    fn ancestor_taint(&self, env: &Env, key: &str) -> Option<Taint> {
        for ancestor in ancestors(key) {
            if let Some(slot) = env.get(ancestor) {
                return Some(self.extend_pseudo(&slot.taint, &key[ancestor.len()..]));
            }
        }
        None
    }

    fn join_env(&self, left: &Env, right: &Env) -> Env {
        let diverging = diverging_aliases(left, right);
        if diverging.is_empty() {
            return self.join_plain(left, right);
        }
        // A name that denotes different objects on the two paths may denote
        // any of them afterwards; a path where it had its own object keeps
        // those slots, which the plain join merges.
        let (mut left, mut right) = (left.clone(), right.clone());
        let mut merged = Vec::new();
        for name in diverging {
            let mut targets = alias_targets(&left, &name);
            for target in alias_targets(&right, &name) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
            left.remove(&alias_key(&name));
            right.remove(&alias_key(&name));
            merged.push((name, targets));
        }
        let mut out = self.join_plain(&left, &right);
        for (name, targets) in merged {
            out.insert(
                alias_key(&name),
                Slot {
                    types: targets,
                    ..Slot::default()
                },
            );
        }
        out
    }

    fn join_plain(&self, left: &Env, right: &Env) -> Env {
        let mut out = left.clone();
        for (key, slot) in right {
            match out.get_mut(key) {
                Some(existing) => {
                    existing.taint.union(&slot.taint);
                    for kind in &slot.types {
                        existing.add_type(kind.clone());
                    }
                    for callee in &slot.callables {
                        existing.add_callable(callee.clone());
                    }
                }
                None => {
                    let mut slot = slot.clone();
                    if let Some(taint) = self.ancestor_taint(left, key) {
                        slot.taint.union(&taint);
                    }
                    if let Some(fallback) = self.class_fallback(left, key) {
                        join_slot(&mut slot, &fallback);
                    }
                    out.insert(key.clone(), slot);
                }
            }
        }
        for (key, slot) in out.iter_mut() {
            if !right.contains_key(key) && left.contains_key(key) {
                if let Some(taint) = self.ancestor_taint(right, key) {
                    slot.taint.union(&taint);
                }
                if let Some(fallback) = self.class_fallback(right, key) {
                    join_slot(slot, &fallback);
                }
            }
        }
        out
    }

    /// What reading the instance attribute `key` gives in `env`, where the
    /// instance has no such attribute of its own: its class's attribute.
    fn class_fallback(&self, env: &Env, key: &str) -> Option<Slot> {
        let (root, suffix) = access_root_and_suffix(key);
        let attribute = suffix.strip_prefix('.')?;
        if attribute.contains(['.', '[']) {
            return None;
        }
        let mut out: Option<Slot> = None;
        for kind in &env.get(root)?.types {
            for class in self.e.classes.mro(kind) {
                if let Some(stored) = env.get(&format!("{class}.{attribute}")) {
                    join_slot(out.get_or_insert_with(Slot::default), stored);
                    break;
                }
            }
        }
        out
    }

    fn key_of(&self, node: Node<'a>) -> Option<String> {
        let key = access_key(self.file.language, node, &self.file.source)?;
        Some(match &self.class {
            Some(class) if key.contains(".__") => mangle(&key, class),
            _ => key,
        })
    }

    fn is_self_name(&self, name: &str) -> bool {
        self.current_function().is_some_and(|function| {
            is_method(function)
                && function.specs.first().is_some_and(|spec| spec.name == name)
        })
    }

    fn static_types(&self, node: Node<'a>) -> Vec<Rc<str>> {
        if let Some(key) = self.key_of(node)
            && let Some(slot) = self.env.get(&self.canonical(&key).unwrap_or(key))
            && !slot.types.is_empty()
        {
            return slot.types.clone();
        }
        if node.kind() == "identifier"
            && self.file.language == AnalysisLanguage::Python
            && self.is_self_name(self.text(node))
        {
            return self
                .class
                .iter()
                .map(|class| Rc::from(format!("{class}+")))
                .collect();
        }
        Vec::new()
    }

    fn is_module_global(&self, root: &str, plain: bool) -> bool {
        let Some(module) = self.e.modules.get(&self.file_id) else {
            return false;
        };
        if !module.globals.contains(root) {
            return false;
        }
        if self.module_level || self.declared_globals.contains(root) {
            return true;
        }
        !plain && !self.env_has_root(root) && !self.assigned.contains(root)
    }

    fn read_global(&mut self, name: &str, line: u32) -> Option<Value> {
        if !self.is_module_global(name, false) {
            return None;
        }
        self.read_state(self.file_id, name, line)
    }

    /// What the module-level `name` of `file` holds, as every unit that
    /// binds it leaves it.
    fn read_state(&mut self, file: FileId, name: &str, line: u32) -> Option<Value> {
        let state = (file, name.to_string());
        self.e
            .depend(self.unit, Dep::Global(state.0, state.1.clone()));
        let value = self.e.globals.borrow().get(&state).cloned()?;
        if value.is_clean() {
            return Some(value);
        }
        let step = self.call_step(
            line,
            StepKind::Mutation,
            None,
            format!("read from module global {name}"),
        );
        self.e.carried.set(true);
        Some(value.with_step(&step).held())
    }

    /// Whether `root` is not this function's own name, so that it denotes
    /// the module's.
    fn is_outer_name(&self, root: &str) -> bool {
        self.module_level
            || self.declared_globals.contains(root)
            || (!self.assigned.contains(root) && !self.env.contains_key(root))
    }

    /// The module-level mapping an indexed path reads or writes, in this file
    /// or the one its root is imported from, and the index.
    fn registry_slot(&self, key: &str) -> Option<((FileId, String), String)> {
        if self.file.language != AnalysisLanguage::Python {
            return None;
        }
        let (root, suffix) = access_root_and_suffix(key);
        if !self.is_outer_name(root) {
            return None;
        }
        let own = self.e.modules.get(&self.file_id)?.globals.contains(root);
        let (state, index) = if own {
            ((self.file_id, root.to_string()), suffix.to_string())
        } else {
            let (file, name, rest) = self.e.state_slot(self.file_id, key)?;
            ((file, name), rest)
        };
        (index.starts_with('[') && path_segments(&index).len() == 1)
            .then_some((state, index))
    }

    /// Records functions stored under a key of a module-level mapping.
    fn register(&self, key: &str, value: &Value) {
        let mut held = Value::default();
        for callee in &value.callables {
            if callee.deferred.is_none()
                && (self.module_level || callee.captured.is_none())
            {
                let mut callee = callee.clone();
                callee.captured = None;
                held.add_callable(callee);
            }
        }
        if held.callables.is_empty() {
            return;
        }
        let Some((state, index)) = self.registry_slot(key) else {
            return;
        };
        self.e
            .registrars
            .borrow_mut()
            .entry(self.unit)
            .or_default()
            .extend(
                held.callables
                    .iter()
                    .filter_map(|callee| match callee.target {
                        Target::Function(id) => Some(id),
                        _ => None,
                    }),
            );
        let changed = self
            .e
            .registries
            .borrow_mut()
            .entry(state.clone())
            .or_default()
            .entry(index)
            .or_default()
            .join(&held);
        if changed {
            self.e.changed_globals.borrow_mut().push(state);
        }
    }

    /// The functions registered under the indexed path `key`: those of its
    /// literal key and of keys written with an expression, or, when `key` is
    /// one itself (`TABLE[name]`), every one the mapping holds.
    fn registered(&self, key: &str) -> Value {
        let mut out = Value::default();
        let Some((state, index)) = self.registry_slot(key) else {
            return out;
        };
        self.e
            .depend(self.unit, Dep::Global(state.0, state.1.clone()));
        if let Some(entries) = self.e.registries.borrow().get(&state) {
            for (held, value) in entries {
                if index == "[*]" || held == "[*]" || *held == index {
                    out.join(value);
                }
            }
        }
        out
    }

    /// Access paths a `global:` selector may match for `key`: the key, its
    /// ancestors, the same paths rooted at the receiver's class name, and the
    /// unmangled spelling of a private attribute.
    fn global_candidates(&self, key: &str) -> Vec<String> {
        let mut keys = vec![key.to_string()];
        if let Some(class) = &self.class {
            let mangled = format!("._{}__", class.trim_start_matches('_'));
            if key.contains(&mangled) {
                keys.push(key.replace(&mangled, ".__"));
            }
        }
        let (root, _) = access_root_and_suffix(key);
        let root_types: Vec<Rc<str>> = match self
            .env
            .get(&self.canonical(root).unwrap_or_else(|| root.to_string()))
        {
            Some(slot) if !slot.types.is_empty() => slot.types.clone(),
            _ if self.is_self_name(root) => self.class.iter().cloned().collect(),
            _ => Vec::new(),
        };
        let mut candidates = Vec::new();
        for key in &keys {
            candidates.extend(ancestors(key).into_iter().map(str::to_string));
            candidates.push(key.clone());
        }
        let plain = candidates.clone();
        for kind in root_types {
            for candidate in &plain {
                let suffix = &candidate[root.len()..];
                if !suffix.is_empty() {
                    candidates.push(format!("{}{suffix}", class_name(&kind)));
                }
            }
        }
        candidates
    }

    fn add_global_sources(&mut self, value: &mut Value, key: &str, line: u32) {
        if self.e.global_sources.is_empty() {
            return;
        }
        let candidates = self.global_candidates(key);
        for &index in &self.e.global_sources {
            let selector = &self.e.rules.sources[usize::from(index)];
            if !candidates
                .iter()
                .any(|candidate| selector.selector.pattern.is_match(candidate))
            {
                continue;
            }
            let step = self.step(
                line,
                StepKind::Source,
                format!("modeled global source {}", selector.selector.raw),
            );
            for (rule, partner) in &selector.uses {
                value.taint.insert(
                    Label::Real {
                        rule: *rule,
                        source: index,
                        state: 0,
                        partner: *partner,
                        cut: 0,
                        held: false,
                    },
                    witness_step(&None, &step),
                );
            }
        }
    }

    fn global_sink(&mut self, key: &str, value: &Value, line: u32) {
        let candidates = self.global_candidates(key);
        let mut entries = Vec::new();
        let taint = value.whole();
        for &index in &self.e.global_sinks {
            let selector = &self.e.rules.sinks[usize::from(index)];
            if !candidates
                .iter()
                .any(|candidate| selector.selector.pattern.is_match(candidate))
            {
                continue;
            }
            let step = self.step(
                line,
                StepKind::Sink,
                format!("reached global sink {}", selector.selector.raw),
            );
            for (rule, partner) in &selector.uses {
                entries.push(Entry {
                    rule: *rule,
                    partner: *partner,
                    sink: index,
                    position: 0,
                    taint: taint.clone(),
                    ops: 0,
                    mode: self.direct_mode(*rule),
                    witness: witness_step(&None, &step),
                });
            }
        }
        self.resolve_entries(line, entries);
    }

    fn bind_key(&mut self, key: &str, value: Value, line: u32, strong: bool) {
        self.bind_key_via(key, value, line, strong, &mut Vec::new());
    }

    /// `bind_key`, with the alias roots already written through.
    fn bind_key_via(
        &mut self,
        key: &str,
        value: Value,
        line: u32,
        mut strong: bool,
        seen: &mut Vec<String>,
    ) {
        let key = bound_path(key);
        let (root, suffix) = access_root_and_suffix(&key);
        if suffix.is_empty() && strong {
            // Rebinding a name: it no longer aliases, and the names that may
            // denote it keep the old object.
            let root = root.to_string();
            detach_root(&mut self.env, &root);
        } else if suffix.is_empty() {
            // A weak rebinding (a `nonlocal` write-back, a `:=` that may not
            // run): the names aliasing it keep the old object for certain,
            // and the name may denote either that object or the new value.
            let root = root.to_string();
            let targets = alias_targets(&self.env, &root);
            let types = match detach_root(&mut self.env, &root) {
                Some(heir) => {
                    for key in root_keys(&self.env, &root) {
                        self.env.remove(&key);
                    }
                    vec![Rc::from(heir)]
                }
                None => targets,
            };
            if !types.is_empty() {
                self.env.insert(
                    alias_key(&root),
                    Slot {
                        types,
                        ..Slot::default()
                    },
                );
            }
        } else if !seen.iter().any(|done| done == root) {
            let targets = alias_targets(&self.env, root);
            if !targets.is_empty() {
                let own = !root_keys(&self.env, root).is_empty();
                seen.push(root.to_string());
                if targets.len() == 1 && !own {
                    // A must-alias writes its target exactly.
                    let target = format!("{}{suffix}", targets[0]);
                    self.bind_key_via(&target, value, line, strong, seen);
                    return;
                }
                // A may-alias may write any of its objects: each weakly.
                for target in targets {
                    self.bind_key_via(
                        &format!("{target}{suffix}"),
                        value.clone(),
                        line,
                        false,
                        seen,
                    );
                }
                if !own {
                    return;
                }
                strong = false;
            }
        }
        // A weak rebinding of an alias (a `nonlocal` write-back, a `:=` that
        // may not run) leaves the alias in place and adds the new value as
        // the name's own possible object.
        let (root, suffix) = access_root_and_suffix(&key);
        let (root, suffix) = (root.to_string(), suffix.to_string());
        if !self.e.global_sinks.is_empty()
            && !value.is_clean()
            && !root.starts_with(CELL_PREFIX)
        {
            self.global_sink(&key, &value, line);
        }
        if self.is_module_global(&root, suffix.is_empty()) {
            if self.module_level
                && value
                    .callables
                    .iter()
                    .any(|callee| callee.captured.is_some())
            {
                // A module-level lambda reads module names as globals when it
                // runs, not from a snapshot of the module body: published
                // without one, it is callable from every function.
                let mut published = value.clone();
                for callee in &mut published.callables {
                    callee.captured = None;
                }
                self.e.write_global(self.file_id, &key, &published);
            } else {
                self.e.write_global(self.file_id, &key, &value);
            }
        }
        if !value.callables.is_empty() && suffix.ends_with(']') {
            self.register(&key, &value);
        }
        if self.owner
            && (!suffix.is_empty() || !strong)
            && !self.assigned.contains(&root)
            && let Some(index) = self.owner_params.iter().position(|param| *param == root)
            && index <= usize::from(u16::MAX)
        {
            self.out.add_mutation(index as u16, &suffix, &value.taint);
            for (field, taint) in &value.fields {
                self.out.add_mutation(
                    index as u16,
                    &bound_path(&format!("{suffix}{field}"))[..],
                    taint,
                );
            }
        }
        if suffix.is_empty() && strong {
            self.assigned.insert(root.clone());
        }
        if strong {
            self.seeded.remove(&key);
            let doomed: Vec<String> = below(&self.env, &key)
                .map(|(candidate, _)| candidate.clone())
                .collect();
            for candidate in doomed {
                self.env.remove(&candidate);
            }
            self.env.insert(
                key.clone(),
                Slot {
                    taint: value.taint,
                    types: value.types,
                    callables: value.callables,
                },
            );
        } else {
            let slot = self.env.entry(key.clone()).or_default();
            if self.seeded.remove(&key) {
                // What this method does to the field explains a label better
                // than another method's write.
                let held = std::mem::replace(&mut slot.taint, value.taint);
                slot.taint.union(&held);
            } else {
                slot.taint.union(&value.taint);
            }
            for kind in value.types {
                slot.add_type(kind);
            }
            for callee in value.callables {
                slot.add_callable(callee);
            }
        }
        for (field, taint) in value.fields {
            let field_key = bound_path(&format!("{key}{field}"));
            self.env.entry(field_key).or_default().taint.union(&taint);
        }
        self.written.insert(key);
    }

    #[inline]
    fn lower(&self, node: Node<'a>) -> FlowKind {
        self.file.language.lower(node)
    }

    fn assignment_left(&self, node: Node<'a>) -> Option<Node<'a>> {
        node.child_by_field_name("left")
            .or_else(|| node.child_by_field_name("name"))
    }

    fn assignment_right(&self, node: Node<'a>) -> Option<Node<'a>> {
        node.child_by_field_name("right")
            .or_else(|| node.child_by_field_name("value"))
    }

    fn field_parts(&self, node: Node<'a>) -> Option<(Node<'a>, Node<'a>)> {
        Some((
            node.child_by_field_name("object")?,
            node.child_by_field_name("attribute")
                .or_else(|| node.child_by_field_name("property"))?,
        ))
    }

    fn index_parts(&self, node: Node<'a>) -> (Option<Node<'a>>, Option<Node<'a>>) {
        (
            node.child_by_field_name("value")
                .or_else(|| node.child_by_field_name("object")),
            node.child_by_field_name("subscript")
                .or_else(|| node.child_by_field_name("index")),
        )
    }

    fn bind(&mut self, target: Node<'a>, value: Value, line: u32) {
        if self.file.language != AnalysisLanguage::Python {
            match target.kind() {
                "object_pattern" => {
                    self.bind_object_pattern(target, value, None, line);
                    return;
                }
                "assignment_pattern" => {
                    self.bind_with_default(target, value, None, line);
                    return;
                }
                "shorthand_property_identifier_pattern" => {
                    self.bind_key(self.text(target), value, line, true);
                    return;
                }
                _ => {}
            }
        }
        match self.lower(target) {
            FlowKind::Name => {
                let name = self.text(target);
                if name != "_" {
                    self.bind_key(name, value, line, true);
                }
            }
            FlowKind::Field => {
                if let Some((object, attribute)) = self.field_parts(target) {
                    let attribute = self.text(attribute);
                    let types = self.static_types(object);
                    let mut setters: Vec<CallableId> = Vec::new();
                    let mut plain = types.is_empty();
                    for kind in &types {
                        let found = self.e.classes.dispatch(kind, attribute, true);
                        plain |= found.is_empty();
                        for id in found {
                            if !setters.contains(&id) {
                                setters.push(id);
                            }
                        }
                    }
                    if !setters.is_empty() {
                        let receiver = ArgVal {
                            value: self.eval(object),
                            key: self.key_of(object),
                            index: None,
                        };
                        let args = CallArgs {
                            positional: vec![ArgVal {
                                value: value.clone(),
                                key: None,
                                index: None,
                            }],
                            ..CallArgs::default()
                        };
                        let mut entries = Vec::new();
                        for setter in setters {
                            if self.e.functions.get(&setter).is_some_and(|f| f.stub) {
                                // An obscure setter may store its argument anywhere
                                // on the receiver.
                                if let Some(key) = &receiver.key {
                                    self.bind_key(
                                        key,
                                        Value::from_taint(value.all()),
                                        line,
                                        false,
                                    );
                                }
                                continue;
                            }
                            self.invoke(
                                &Callee::function(setter),
                                Some(receiver.clone()),
                                &args,
                                line,
                                &mut entries,
                            );
                        }
                        self.resolve_entries(line, entries);
                        if plain && let Some(key) = self.key_of(target) {
                            self.bind_key(&key, value, line, false);
                        }
                        return;
                    }
                }
                if let Some(key) = self.key_of(target) {
                    // `app.service.provider.template = v` says nothing of
                    // what else `app` or `app.service` hands out.
                    let deep = self.file.language.is_javascript_family()
                        && access_root_and_suffix(&key).1.matches('.').count() > 2;
                    let value = if deep { value.held() } else { value };
                    self.bind_key(&key, value, line, true);
                }
            }
            FlowKind::Index => {
                let (container, index) = self.index_parts(target);
                let index_value = index.map(|index| self.eval(index)).unwrap_or_default();
                if let Some(container) = container {
                    let types = self.static_types(container);
                    if let Some(method) = types
                        .iter()
                        .find_map(|kind| self.e.classes.resolve(kind, "__setitem__"))
                    {
                        let receiver = ArgVal {
                            value: self.eval(container),
                            key: self.key_of(container),
                            index: None,
                        };
                        let args = CallArgs {
                            positional: vec![
                                ArgVal {
                                    value: index_value,
                                    key: None,
                                    index: None,
                                },
                                ArgVal {
                                    value,
                                    key: None,
                                    index: None,
                                },
                            ],
                            ..CallArgs::default()
                        };
                        let mut entries = Vec::new();
                        self.invoke(
                            &Callee::function(method),
                            Some(receiver),
                            &args,
                            line,
                            &mut entries,
                        );
                        self.resolve_entries(line, entries);
                        return;
                    }
                }
                let Some(key) = self.key_of(target) else {
                    return;
                };
                if key.ends_with("[*]") {
                    let container_key = &key[..key.len() - 3];
                    if !index_value.is_clean() {
                        self.bind_key(
                            &format!("{container_key}[**keys]"),
                            Value::from_taint(index_value.all()),
                            line,
                            false,
                        );
                    }
                    self.bind_key(&key, value, line, false);
                } else {
                    self.bind_key(&key, value, line, true);
                }
            }
            FlowKind::Tuple | FlowKind::List => {
                for (position, part) in self.pattern_elements(target) {
                    if self.lower(part) == FlowKind::Spread {
                        let element = self.element(&value);
                        if let Some(inner) = first_named(part) {
                            self.bind(inner, element, line);
                        }
                    } else {
                        let item = self.index_value(&value, position);
                        self.bind(part, item, line);
                    }
                }
            }
            FlowKind::Transparent => {
                if let Some(inner) = first_named(target) {
                    self.bind(inner, value, line);
                }
            }
            _ => {}
        }
    }

    /// A JavaScript/TypeScript object destructuring pattern: each property
    /// binds the value read at its field, as `x.a` reads it (`key` is the
    /// right-hand side's access path, when it has one, so a global source
    /// named by the field's path applies). A computed key reads the whole
    /// value; `...rest` holds the fields no named property took.
    fn bind_object_pattern(
        &mut self,
        pattern: Node<'a>,
        value: Value,
        key: Option<String>,
        line: u32,
    ) {
        let mut named: Vec<String> = Vec::new();
        for part in children(pattern) {
            match part.kind() {
                "shorthand_property_identifier_pattern" => {
                    let name = self.text(part);
                    let field = format!(".{name}");
                    let item = self.pattern_field(&value, key.as_deref(), &field, line);
                    self.bind_pattern_name(part, item, line);
                    named.push(field);
                }
                "object_assignment_pattern" => {
                    let Some(left) = part.child_by_field_name("left") else {
                        continue;
                    };
                    if left.kind() == "shorthand_property_identifier_pattern" {
                        let field = format!(".{}", self.text(left));
                        let item =
                            self.pattern_field(&value, key.as_deref(), &field, line);
                        let item = self.with_default(part, item);
                        self.bind_pattern_name(left, item, line);
                        named.push(field);
                    } else {
                        let item = self.with_default(part, value.clone());
                        self.bind_pattern_target(left, item, key.clone(), line);
                    }
                }
                "pair_pattern" => {
                    let (Some(key_node), Some(target)) = (
                        part.child_by_field_name("key"),
                        part.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    let field = match key_node.kind() {
                        "property_identifier" | "identifier" => {
                            Some(format!(".{}", self.text(key_node)))
                        }
                        _ => literal_index(key_node, &self.file.source),
                    };
                    match field {
                        Some(field) => {
                            let item =
                                self.pattern_field(&value, key.as_deref(), &field, line);
                            let path = key.as_ref().map(|key| format!("{key}{field}"));
                            self.bind_pattern_target(target, item, path, line);
                            named.push(field);
                        }
                        None => {
                            // A computed key (`[k]: v`) may name any field;
                            // evaluate it for its own effects.
                            if let Some(computed) = first_named(key_node) {
                                self.eval(computed);
                            }
                            let item = Value::from_taint(value.all());
                            self.bind_pattern_target(target, item, None, line);
                        }
                    }
                }
                "rest_pattern" => {
                    let Some(inner) = first_named(part) else {
                        continue;
                    };
                    let mut rest = value.clone();
                    rest.fields.retain(|(field, _)| {
                        !named.iter().any(|taken| {
                            field == taken
                                || field
                                    .strip_prefix(taken.as_str())
                                    .is_some_and(|tail| tail.starts_with(['.', '[']))
                        })
                    });
                    self.bind_pattern_target(inner, rest, None, line);
                }
                _ => {}
            }
        }
    }

    /// The elements of a tuple or list target with their positions. A
    /// JavaScript array pattern may skip positions (`[, , t]`): each comma
    /// ends one, so the holes count.
    fn pattern_elements(&self, target: Node<'a>) -> Vec<(usize, Node<'a>)> {
        if target.kind() != "array_pattern" {
            return children(target).into_iter().enumerate().collect();
        }
        let mut out = Vec::new();
        let mut position = 0;
        let mut cursor = target.walk();
        for child in target.children(&mut cursor) {
            if child.kind() == "," {
                position += 1;
            } else if child.is_named() && child.kind() != "comment" {
                out.push((position, child));
            }
        }
        out
    }

    /// A destructured field: the value `x.field` reads.
    fn pattern_field(
        &mut self,
        value: &Value,
        key: Option<&str>,
        field: &str,
        line: u32,
    ) -> Value {
        let mut item = self.project_value(value, field);
        if let Some(key) = key {
            self.add_global_sources(&mut item, &format!("{key}{field}"), line);
        }
        item
    }

    /// One target inside a destructuring pattern: a nested pattern keeps
    /// following the access path; a plain name binds.
    fn bind_pattern_target(
        &mut self,
        target: Node<'a>,
        value: Value,
        key: Option<String>,
        line: u32,
    ) {
        match target.kind() {
            "object_pattern" => self.bind_object_pattern(target, value, key, line),
            "assignment_pattern" => self.bind_with_default(target, value, key, line),
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.bind_pattern_name(target, value, line)
            }
            _ => self.bind(target, value, line),
        }
    }

    /// A name a destructuring pattern declares. Its value is the field it
    /// reads; a name otherwise known (an imported or module function the
    /// field holds, `const { helper } = require("./lib")`) keeps that
    /// callable, since a projected field carries none.
    fn bind_pattern_name(&mut self, target: Node<'a>, mut value: Value, line: u32) {
        let name = self.text(target);
        if value.callables.is_empty() && value.types.is_empty() {
            let known = self.name_value(name);
            for callee in known.callables {
                value.add_callable(callee);
            }
            for kind in known.types {
                value.add_type(kind);
            }
        }
        self.bind_key(name, value, line, true);
    }

    /// `target = default` inside a pattern: the default applies when the
    /// value is `undefined`, so the binding may hold either.
    fn bind_with_default(
        &mut self,
        pattern: Node<'a>,
        value: Value,
        key: Option<String>,
        line: u32,
    ) {
        let Some(left) = pattern.child_by_field_name("left") else {
            return;
        };
        let value = self.with_default(pattern, value);
        self.bind_pattern_target(left, value, key, line);
    }

    fn with_default(&mut self, pattern: Node<'a>, mut value: Value) -> Value {
        if let Some(default) = pattern.child_by_field_name("right") {
            let fallback = self.eval(default);
            value.join(&fallback);
        }
        value
    }

    /// Binds the names of the destructuring parameters in `specs` from the
    /// values their synthetic names hold (arguments and defaults bound).
    fn bind_param_patterns(&mut self, file: FileId, specs: &[ParamSpec], line: u32) {
        for spec in specs {
            let Some((start, end)) = spec.pattern else {
                continue;
            };
            let Some(node) = self.node_at(file, start, end) else {
                continue;
            };
            let node = if matches!(node.kind(), "object_pattern" | "array_pattern") {
                node
            } else {
                // `node_at` widens to the outermost node of the same span.
                let mut cursor = node.walk();
                let found = node
                    .named_children(&mut cursor)
                    .find(|child| child.start_byte() == start && child.end_byte() == end);
                match found {
                    Some(found) => found,
                    None => continue,
                }
            };
            let value = self.lookup(&spec.name).unwrap_or_default();
            self.bind_pattern_target(node, value, None, line);
        }
    }

    fn index_value(&self, value: &Value, position: usize) -> Value {
        let field = format!("[{position}]");
        if value.fields.iter().any(|(candidate, _)| {
            candidate == &field
                || candidate.starts_with(&format!("{field}."))
                || candidate.starts_with(&format!("{field}["))
        }) {
            self.project_value(value, &field)
        } else if value
            .fields
            .iter()
            .any(|(candidate, _)| candidate.starts_with('['))
        {
            self.element(value)
        } else {
            Value::from_taint(self.extend_pseudo(&value.taint, &field))
        }
    }

    fn project_value(&self, value: &Value, suffix: &str) -> Value {
        let mut out = Value::from_taint(self.extend_pseudo(&value.taint, suffix));
        for (field, taint) in &value.fields {
            // A read at an unknown index `[*]` sees every indexed element.
            let normalized;
            let field: &str = if suffix.starts_with("[*]")
                && field.starts_with('[')
                && !field.starts_with("[**keys]")
            {
                let first = path_segments(field).first().copied().unwrap_or(field);
                normalized = format!("[*]{}", &field[first.len()..]);
                &normalized
            } else {
                field
            };
            if field == suffix || (field == "[*]" && suffix.starts_with('[')) {
                out.taint.union(taint);
            } else if let Some(rest) = field.strip_prefix(suffix)
                && rest.starts_with(['.', '['])
            {
                out.field_mut(rest).union(taint);
            } else if let Some(rest) = suffix.strip_prefix(field)
                && rest.starts_with(['.', '['])
            {
                out.taint.union(&self.extend_pseudo(taint, rest));
            }
        }
        out
    }

    fn project(&self, value: &Value, path: u32, whole: bool) -> Taint {
        let gather = if whole && !is_cut(path) {
            Value::whole
        } else {
            Value::all
        };
        if matches!(path, 0 | ALL_PATH | MADE_PATH) {
            return gather(value);
        }
        let suffix = self.e.interner.borrow().path_str(path);
        gather(&self.project_value(value, &suffix))
    }

    fn element(&self, value: &Value) -> Value {
        let dict = value.types.iter().any(|kind| &**kind == "dict");
        let mut out = Value::from_taint(self.extend_pseudo(&value.taint, "[*]"));
        for (field, taint) in &value.fields {
            if let Some(rest) = field.strip_prefix("[*]")
                && !rest.is_empty()
            {
                out.field_mut(rest).union(taint);
                continue;
            }
            let keys = field.starts_with("[**keys]");
            if (dict && keys) || (!dict && field.starts_with('[') && !keys) {
                out.taint.union(taint);
            }
        }
        out
    }

    /// The value read at an unknown index or key: every indexed field.
    fn any_index(&self, value: &Value) -> Value {
        let mut out = Value::from_taint(self.extend_pseudo(&value.taint, "[*]"));
        for (field, taint) in &value.fields {
            if !field.starts_with('[') || field.starts_with("[**keys]") {
                continue;
            }
            match field.strip_prefix("[*]").filter(|rest| !rest.is_empty()) {
                Some(rest) => {
                    out.field_mut(rest).union(taint);
                }
                None => {
                    out.taint.union(taint);
                }
            }
        }
        out
    }

    // -- statements --------------------------------------------------------

    fn exec(&mut self, node: Node<'a>) {
        set_cap_site(line_of(node), node.start_byte() as u32);
        if !self.live {
            return;
        }
        match self.lower(node) {
            FlowKind::ClassDefinition => {}
            FlowKind::DecoratedDefinition => {
                if let Some(definition) = node.child_by_field_name("definition") {
                    self.exec(definition);
                }
            }
            FlowKind::FunctionDefinition => self.define_nested(node),
            FlowKind::Sequence => {
                let statements = children(node);
                if node.kind() == "statement_block" {
                    // A JavaScript function declaration is bound before the
                    // block runs.
                    for child in &statements {
                        if child.kind() == "function_declaration" {
                            self.define_nested(*child);
                        }
                    }
                }
                for child in statements {
                    self.exec(child);
                }
            }
            FlowKind::Assign => {
                self.assign(node);
            }
            FlowKind::Augment => self.exec_augmented(node),
            FlowKind::Return => {
                let returned = first_named(node);
                let value = returned.map(|value| self.eval(value)).unwrap_or_default();
                self.plain |=
                    !value.is_clean() && !returned.is_some_and(|node| self.made_by(node));
                self.on_return(value, line_of(node));
                self.publish_state();
                self.leave(ExitKind::Return);
            }
            FlowKind::Raise => {
                let cause = node.child_by_field_name("cause");
                let mut exception = Value::default();
                let mut explicit = false;
                for child in children(node) {
                    let value = self.eval(child);
                    if Some(child) == cause {
                        exception.field_mut(".__cause__").union(&value.all());
                    } else {
                        explicit = true;
                        exception.join(&value);
                    }
                }
                // JavaScript chains nothing by itself (`{ cause: e }` is an
                // argument) and has no bare `throw`.
                let active = self
                    .active
                    .last()
                    .filter(|_| node.kind() != "throw_statement");
                if let Some(active) = active.cloned() {
                    if explicit {
                        // Raised while handling: chained as the context.
                        exception.field_mut(".__context__").union(&active.all());
                    } else {
                        // A bare `raise` re-raises the exception being handled.
                        exception.join(&active);
                    }
                }
                self.leave(ExitKind::Raise(exception));
            }
            FlowKind::Break => self.leave(ExitKind::Break),
            FlowKind::Continue => self.leave(ExitKind::Continue),
            FlowKind::Global | FlowKind::Nonlocal => {
                for child in children(node) {
                    let name = self.text(child).to_string();
                    if self.lower(node) == FlowKind::Global {
                        self.declared_globals.insert(name);
                    } else {
                        self.nonlocals.insert(name);
                    }
                }
            }
            FlowKind::Delete => {
                for target in children(node) {
                    let targets = if target.kind() == "expression_list" {
                        children(target)
                    } else {
                        vec![target]
                    };
                    for target in targets {
                        if let Some(key) = self.key_of(target)
                            && !key.ends_with("[*]")
                        {
                            if access_root_and_suffix(&key).1.is_empty() {
                                self.bind_key(
                                    &key,
                                    Value::default(),
                                    line_of(target),
                                    true,
                                );
                            } else {
                                // The attribute or item is gone, so a class
                                // attribute of the same name shows again.
                                let key = self.canonical(&key).unwrap_or(key);
                                for slot in root_keys(&self.env, &key) {
                                    self.env.remove(&slot);
                                }
                            }
                        }
                    }
                }
            }
            FlowKind::For => self.exec_for(node),
            FlowKind::While => self.exec_while(node),
            FlowKind::If => self.exec_if(node),
            FlowKind::Try => self.exec_try(node),
            FlowKind::With => self.exec_with(node),
            FlowKind::Match if node.kind() == "switch_statement" => {
                self.exec_switch(node)
            }
            FlowKind::Match => self.exec_match(node),
            FlowKind::Noop | FlowKind::Ignored => {}
            _ => {
                if node.is_named() {
                    self.eval(node);
                }
            }
        }
    }

    fn define_nested(&mut self, node: Node<'a>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name);
        if let Some(id) = self.e.by_start.get(&(self.file_id, node.start_byte())) {
            let mut callee = Callee::function(*id);
            if let Some(function) = self.e.functions.get(id) {
                callee.defaults =
                    self.definition_defaults(function.file, &function.specs);
            }
            let mut value = Value::default();
            value.add_callable(callee);
            self.bind_key(name, value, line_of(node), true);
        }
    }

    /// Default argument values, evaluated where the function is defined, as
    /// Python does.
    fn definition_defaults(
        &mut self,
        file: FileId,
        specs: &[ParamSpec],
    ) -> Rc<Vec<(usize, ArgVal)>> {
        let mut defaults = Vec::new();
        for (index, spec) in specs.iter().enumerate() {
            let Some((start, end)) = spec.default else {
                continue;
            };
            let Some(node) = self.node_at(file, start, end) else {
                continue;
            };
            let value = self.eval(node);
            let key = self.hold(format!("{CELL_PREFIX}{start}"), node, &value);
            defaults.push((
                index,
                ArgVal {
                    value,
                    key,
                    index: None,
                },
            ));
        }
        Rc::new(defaults)
    }

    /// Ties `value`, just evaluated from `node`, to the hidden name `cell`
    /// so that it keeps its object's identity: an alias of the local object
    /// `node` names, or its own object when `node` builds a mutable
    /// container. `None` (no identity to keep) for anything else.
    fn hold(&mut self, cell: String, node: Node<'a>, value: &Value) -> Option<String> {
        match self.lower(node) {
            FlowKind::Name => self.hold_name(cell, self.text(node)),
            FlowKind::List | FlowKind::Map | FlowKind::Set | FlowKind::Comprehension => {
                self.bind_key(&cell, value.clone(), line_of(node), true);
                Some(cell)
            }
            _ => None,
        }
    }

    /// Makes the hidden name `cell` alias the object the local `name`
    /// denotes; `None` when `name` is not a local in this frame.
    fn hold_name(&mut self, cell: String, name: &str) -> Option<String> {
        if name.contains(['.', '['])
            || !self.env_has_root(name)
            || self.declared_globals.contains(name)
        {
            return None;
        }
        detach_root(&mut self.env, &cell);
        self.alias(&cell, name);
        self.env.contains_key(&alias_key(&cell)).then_some(cell)
    }

    /// `arg` as it is now: an argument tied to a hidden name re-reads the
    /// object it holds, or keeps its snapshot outside the frame that holds
    /// it.
    fn held(&self, arg: &ArgVal) -> ArgVal {
        let mut arg = arg.clone();
        if let Some(key) = &arg.key
            && key.starts_with(CELL_PREFIX)
        {
            match self.env_has_root(key).then(|| self.lookup(key)).flatten() {
                Some(value) => arg.value = value,
                None => arg.key = None,
            }
        }
        arg
    }

    /// Fills the parameters a call left unbound from definition-time
    /// defaults.
    fn fill_defaults(&self, bound: &mut [Option<ArgVal>], defaults: &[(usize, ArgVal)]) {
        for (index, value) in defaults {
            if let Some(slot @ None) = bound.get_mut(*index) {
                *slot = Some(self.held(value));
            }
        }
    }

    fn assign(&mut self, node: Node<'a>) -> Value {
        let line = line_of(node);
        let Some(right) = self.assignment_right(node) else {
            if node.kind() == "variable_declarator"
                && let Some(name) = self.assignment_left(node)
                && self.lower(name) == FlowKind::Name
                && !self.env_has_root(self.text(name))
            {
                // `let x;` is this function's own name from here on.
                self.bind_key(self.text(name), Value::default(), line, true);
            }
            return Value::default();
        };
        if let Some(left) = self.assignment_left(node)
            && let Some(parts) = self.eval_destructured(left, right)
        {
            // Every element is evaluated before any target is bound, as
            // Python does (`a, b = b, a`).
            let value = parts.value.clone();
            self.bind_destructured(left, parts, line);
            self.give(left, false);
            return value;
        }
        let mut value = if self.lower(right) == FlowKind::Assign {
            self.assign(right)
        } else {
            self.eval(right)
        };
        if let Some(annotation) = node.child_by_field_name("type") {
            for kind in self.annotation_types(self.text(annotation)) {
                value.add_type(kind);
            }
        }
        if let Some(left) = self.assignment_left(node) {
            if left.kind() == "object_pattern"
                && self.file.language != AnalysisLanguage::Python
            {
                // The fields are read off the right-hand side's access
                // path, as `x.a` would read them.
                let key = self.key_of(self.unparenthesized(right));
                self.bind_object_pattern(left, value.clone(), key, line);
            } else {
                self.bind(left, value.clone(), line);
            }
            if !value.is_clean() {
                let built = self.made_by(right);
                self.give(left, built);
            }
            if self.lower(left) == FlowKind::Name && self.lower(right) == FlowKind::Name {
                self.alias(self.text(left), self.text(right));
            }
        }
        value
    }

    /// Records that `target` is assigned a tainted value here, `built` when
    /// it is an object an unresolved call built.
    fn give(&mut self, target: Node<'a>, built: bool) {
        match self.lower(target) {
            FlowKind::Name | FlowKind::Field | FlowKind::Index => {
                if let Some(key) = self.key_of(target) {
                    *self.given.entry(key).or_insert(true) &= built;
                }
            }
            _ => {
                for child in children(target) {
                    self.give(child, built);
                }
            }
        }
    }

    /// Whether what `plans` call in the tree returns tainted values only as
    /// objects unresolved calls made of them.
    fn returns_objects(&self, plans: &[Plan]) -> bool {
        let summaries = self.e.summaries.borrow();
        let mut tainted = false;
        for plan in plans {
            match &plan.callee.target {
                Target::External(_) => {}
                Target::Function(id) => {
                    if let Some(summary) = summaries.get(id) {
                        if summary.plain {
                            return false;
                        }
                        tainted |= !summary.ret.is_clean();
                    }
                }
                _ => return false,
            }
        }
        tainted
    }

    /// Whether an unresolved call of `names` had a source's value to make its
    /// result of: in an argument, or as the function called itself (a
    /// factory that such a call made).
    fn makes_object(&self, names: &[String], args: &CallArgs, called: &Value) -> bool {
        let given = args
            .positional
            .iter()
            .chain(args.keywords.iter().map(|(_, arg)| arg))
            .chain(&args.dsplat)
            .any(|arg| !arg.value.is_clean());
        let javascript = self.file.language.is_javascript_family();
        (given || !called.is_clean())
            && !names
                .iter()
                .any(|name| yields_its_argument(name, javascript))
    }

    /// Whether `value`, just evaluated, is an object a constructor or an
    /// unresolved call made of tainted arguments: a client opened with a tainted address holds the
    /// address, but what the client later returns is not it. Inside one
    /// function such a result stays tainted; it is not state other
    /// functions read.
    fn made_by(&self, value: Node<'a>) -> bool {
        let mut node = self.unparenthesized(value);
        while matches!(
            node.kind(),
            "await" | "await_expression" | "as_expression" | "non_null_expression"
        ) && let Some(inner) = first_named(node)
        {
            node = self.unparenthesized(inner);
        }
        // `given if given else Client()`, `given or Client()`.
        if matches!(
            node.kind(),
            "conditional_expression"
                | "ternary_expression"
                | "boolean_operator"
                | "binary_expression"
        ) {
            return children(node).into_iter().any(|side| self.made_by(side));
        }
        // `make(x).member` and `make(x).open()` are the object's too.
        let mut head = node;
        while self.maker != Some(head.id()) {
            let member = match self.lower(head) {
                FlowKind::Call => callee_node(head)
                    .filter(|callee| self.lower(*callee) == FlowKind::Field),
                FlowKind::Field => Some(head),
                _ => None,
            };
            let Some(object) =
                member.and_then(|member| member.child_by_field_name("object"))
            else {
                break;
            };
            head = object;
        }
        self.maker == Some(head.id())
            || (self.given.values().any(|built| *built) && self.reads_built(node))
    }

    /// Whether `node` reads a name or field holding such an object.
    fn reads_built(&self, node: Node<'a>) -> bool {
        if matches!(
            self.lower(node),
            FlowKind::Name | FlowKind::Field | FlowKind::Index
        ) && self
            .key_of(node)
            .is_some_and(|key| self.given.get(&key).is_some_and(|built| *built))
        {
            return true;
        }
        children(node)
            .into_iter()
            .any(|child| self.reads_built(child))
    }

    /// A Python tuple or list target assigned a literal tuple or list of
    /// the same shape, evaluated element by element (nested shapes too).
    /// `None` when the shapes differ or either side holds a `*splat`: the
    /// assignment then projects the whole value as before. Each element
    /// keeps its own callables and classes, which a sequence value's
    /// per-index taint fields do not carry, so `name, fetch = "x", lambda
    /// u: get(u)` binds `fetch` to the lambda.
    fn eval_destructured(
        &mut self,
        left: Node<'a>,
        right: Node<'a>,
    ) -> Option<Destructured> {
        if self.file.language != AnalysisLanguage::Python {
            return None;
        }
        let targets = self.sequence_items(left)?;
        let right = self.unparenthesized(right);
        if !matches!(self.lower(right), FlowKind::Tuple | FlowKind::List) {
            return None;
        }
        let values = children(right);
        if values.len() != targets.len()
            || values
                .iter()
                .any(|value| self.lower(*value) == FlowKind::Spread)
        {
            return None;
        }
        let tag = if self.lower(right) == FlowKind::List {
            "list"
        } else {
            "tuple"
        };
        let mut value = Value::default();
        value.add_type(Rc::from(tag));
        let mut parts = Vec::with_capacity(values.len());
        for (position, (target, element)) in targets.into_iter().zip(values).enumerate() {
            let part = match self.eval_destructured(target, element) {
                Some(part) => part,
                None => Destructured {
                    value: self.eval(element),
                    parts: Vec::new(),
                },
            };
            let field = indexed_field(position);
            value.field_mut(&field).union(&part.value.taint);
            for (sub, taint) in &part.value.fields {
                value
                    .field_mut(&bound_path(&format!("x{field}{sub}"))[1..])
                    .union(taint);
            }
            parts.push(part);
        }
        Some(Destructured { value, parts })
    }

    /// Binds what `eval_destructured` evaluated, target by target.
    fn bind_destructured(&mut self, left: Node<'a>, parts: Destructured, line: u32) {
        if parts.parts.is_empty() {
            self.bind(left, parts.value, line);
            return;
        }
        let Some(targets) = self.sequence_items(left) else {
            return;
        };
        for (target, part) in targets.into_iter().zip(parts.parts) {
            self.bind_destructured(target, part, line);
        }
    }

    /// The targets of a tuple or list pattern with no `*rest`, through
    /// parentheses; `None` for any other target.
    fn sequence_items(&self, node: Node<'a>) -> Option<Vec<Node<'a>>> {
        let node = self.unparenthesized(node);
        if !matches!(self.lower(node), FlowKind::Tuple | FlowKind::List) {
            return None;
        }
        let items = children(node);
        (!items.is_empty()
            && items
                .iter()
                .all(|item| self.lower(*item) != FlowKind::Spread))
        .then_some(items)
    }

    fn unparenthesized(&self, mut node: Node<'a>) -> Node<'a> {
        while node.kind() == "parenthesized_expression"
            && let Some(inner) = first_named(node)
        {
            node = inner;
        }
        node
    }

    fn exec_augmented(&mut self, node: Node<'a>) {
        let line = line_of(node);
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let current = self.eval(left);
        let operand = self.eval(right);
        let operator = node
            .child_by_field_name("operator")
            .map(|operator| self.text(operator).trim_end_matches('='))
            .unwrap_or("+");
        let result = match self
            .dispatch_operator(&current, left, operator, &operand, line, true)
        {
            Some(result) => result,
            None => {
                if operator == "*" && is_sequence(&current) {
                    // `xs *= n` repeats the elements; `n` is only a count.
                    let times = (right.kind() == "integer")
                        .then(|| self.text(right).parse().ok())
                        .flatten();
                    let mut result = repeated(&current, times);
                    result.callables.clear();
                    result
                } else {
                    let mut result = current;
                    result.join(&operand);
                    result.types.clear();
                    result.callables.clear();
                    result
                }
            }
        };
        self.bind(left, result, line);
    }

    /// Whether a callable value was defined in this frame's function body,
    /// where its free variables are this frame's current bindings.
    fn defined_here(&self, target: &Target) -> bool {
        match target {
            Target::Function(id) => self.e.functions.get(id).is_some_and(|function| {
                function.parent.is_some() && function.parent == self.function
            }),
            Target::Lambda { file, start, end } => {
                if *file != self.file_id {
                    return false;
                }
                self.node_at(*file, *start, *end)
                    .is_some_and(|node| self.e.owner_of(*file, node) == self.function)
            }
            Target::External(_) | Target::Resolve { .. } => false,
        }
    }

    fn on_return(&mut self, mut value: Value, line: u32) {
        // A closure reads its free variables when it runs, so one leaving its
        // defining frame captures the environment at the return, not at its
        // definition.
        if value
            .callables
            .iter()
            .any(|callee| self.defined_here(&callee.target))
        {
            let snapshot = Rc::new(self.env.clone());
            for callee in &mut value.callables {
                if self.defined_here(&callee.target) {
                    callee.captured = Some(snapshot.clone());
                }
            }
        }
        let sinks = self
            .function
            .and_then(|id| self.e.return_sinks.get(&id))
            .cloned()
            .unwrap_or_default();
        if !sinks.is_empty() && !value.is_clean() {
            let taint = value.all();
            let mut entries = Vec::new();
            for sink in sinks {
                let selector = &self.e.rules.sinks[usize::from(sink)];
                let step = self.step(
                    line,
                    StepKind::Sink,
                    format!("returned to sink {}", selector.selector.raw),
                );
                for (rule, partner) in &selector.uses {
                    entries.push(Entry {
                        rule: *rule,
                        partner: *partner,
                        sink,
                        position: 0,
                        taint: taint.clone(),
                        ops: 0,
                        mode: self.direct_mode(*rule),
                        witness: witness_step(&None, &step),
                    });
                }
            }
            self.resolve_entries(line, entries);
        }
        if value.is_clean() {
            self.returns.join(&value);
        } else {
            let step = self.step(line, StepKind::Return, "returned tainted value".into());
            self.returns.join(&value.with_step(&step));
        }
    }

    /// Whether an enclosing construct still needs an exit of this kind.
    fn wanted(&self, kind: &ExitKind) -> bool {
        match kind {
            ExitKind::Break => self.loop_depth + self.switch_depth > 0,
            ExitKind::Continue => self.loop_depth > 0,
            ExitKind::Raise(_) => self.try_depth > 0,
            ExitKind::Return => self.finally_depth > 0,
        }
    }

    /// Leaves the current path abruptly, recording the exit for the
    /// enclosing construct that will resume it.
    fn leave(&mut self, kind: ExitKind) {
        if self.wanted(&kind) {
            self.exits.push(Exit {
                kind,
                env: self.env.clone(),
            });
        }
        self.live = false;
    }

    /// Removes and returns the exits recorded since `mark` that `wanted`
    /// selects, keeping the others pending in order.
    fn take_exits(
        &mut self,
        mark: usize,
        wanted: impl Fn(&ExitKind) -> bool,
    ) -> Vec<Exit> {
        let (taken, kept): (Vec<Exit>, Vec<Exit>) = self
            .exits
            .split_off(mark)
            .into_iter()
            .partition(|exit| wanted(&exit.kind));
        self.exits.extend(kept);
        taken
    }

    fn join_opt(&self, joined: Option<Env>, env: Env) -> Option<Env> {
        Some(match joined {
            None => env,
            Some(previous) => self.join_env(&previous, &env),
        })
    }

    /// Runs each branch from the current environment and keeps the join of
    /// those that fall through; with no such branch the path is dead.
    fn exec_branches(&mut self, branches: &[Node<'a>], include_base: bool) {
        let base = self.env.clone();
        let mut joined: Option<Env> = include_base.then(|| base.clone());
        for branch in branches {
            self.env = base.clone();
            self.live = true;
            self.exec(*branch);
            if self.live {
                let env = std::mem::take(&mut self.env);
                joined = self.join_opt(joined, env);
            }
        }
        self.live = joined.is_some();
        self.env = joined.unwrap_or(base);
    }

    fn exec_if(&mut self, node: Node<'a>) {
        let mut branches = Vec::new();
        let mut has_else = false;
        for child in children(node) {
            match child.kind() {
                "block" | "elif_clause" | "statement_block" => branches.push(child),
                "else_clause" => {
                    has_else = true;
                    // JavaScript wraps the alternative in a statement_block;
                    // Python's clause is executed as-is.
                    let mut cursor = child.walk();
                    let block = child
                        .named_children(&mut cursor)
                        .find(|inner| inner.kind() == "statement_block");
                    branches.push(block.unwrap_or(child));
                }
                _ => {
                    self.eval(child);
                }
            }
        }
        self.exec_branches(&branches, !has_else);
    }

    /// Runs a loop body until the loop-head environment stops changing; a
    /// loop still changing when its pass budget runs out is counted as
    /// truncated. Leaves the environment the loop exits with in `self.env`
    /// and returns whether the head can exit normally, plus the join of
    /// every `break`. `may_skip`: the body may run zero times.
    fn exec_loop(
        &mut self,
        may_skip: bool,
        mut iteration: impl FnMut(&mut Self),
    ) -> (bool, Option<Env>) {
        let mark = self.exits.len();
        let passes = match self.loop_depth {
            0 => 8,
            1 => 4,
            _ => 2,
        };
        self.loop_depth += 1;
        let mut head = self.env.clone();
        // The join of every iteration's end: the exit when the body runs at
        // least once.
        let mut ends: Option<Env> = None;
        let mut stable = false;
        for _ in 0..passes {
            self.env = head.clone();
            self.live = true;
            iteration(self);
            let mut end = self.live.then(|| std::mem::take(&mut self.env));
            for exit in self.take_exits(mark, |kind| matches!(kind, ExitKind::Continue)) {
                end = self.join_opt(end, exit.env);
            }
            let Some(end) = end else {
                // No iteration falls through, so the head never changes.
                stable = true;
                break;
            };
            ends = self.join_opt(ends, end.clone());
            let next = self.join_env(&head, &end);
            if same_env(&next, &head) {
                stable = true;
                break;
            }
            head = next;
        }
        if !stable {
            note(Cap::LoopPasses);
        }
        self.loop_depth -= 1;
        let mut broken = None;
        for exit in self.take_exits(mark, |kind| matches!(kind, ExitKind::Break)) {
            broken = self.join_opt(broken, exit.env);
        }
        let exits_normally = may_skip || ends.is_some();
        self.env = if may_skip { head } else { ends.unwrap_or(head) };
        (exits_normally, broken)
    }

    /// After a loop: the `else` clause runs when the head exits normally,
    /// then `break` paths rejoin.
    fn finish_loop(&mut self, node: Node<'a>, broken: Option<Env>, head_exits: bool) {
        self.live = head_exits;
        if let Some(alternative) = node.child_by_field_name("alternative") {
            self.exec(alternative);
        }
        if let Some(broken) = broken {
            self.env = if self.live {
                self.join_env(&self.env, &broken)
            } else {
                broken
            };
            self.live = true;
        }
    }

    fn exec_for(&mut self, node: Node<'a>) {
        let line = line_of(node);
        let iterable = node
            .child_by_field_name("right")
            .map(|right| self.eval(right))
            .unwrap_or_default();
        let element = self.iterate(&iterable, line);
        let left = node.child_by_field_name("left");
        let body = node.child_by_field_name("body");
        let may_skip = node
            .child_by_field_name("right")
            .is_none_or(|right| !self.iterates_at_least_once(right));
        let (head_exits, broken) = self.exec_loop(may_skip, |frame| {
            if let Some(left) = left {
                frame.bind(left, element.clone(), line);
            }
            if let Some(body) = body {
                frame.exec(body);
            }
        });
        self.finish_loop(node, broken, head_exits);
    }

    /// A non-empty literal or `range(N)` with a positive literal `N`.
    fn iterates_at_least_once(&self, iterable: Node<'a>) -> bool {
        match iterable.kind() {
            "list" | "tuple" | "set" => !children(iterable).is_empty(),
            "call" => {
                iterable
                    .child_by_field_name("function")
                    .is_some_and(|function| self.text(function) == "range")
                    && iterable
                        .child_by_field_name("arguments")
                        .map(children)
                        .is_some_and(|args| {
                            args.len() == 1
                                && args[0].kind() == "integer"
                                && self.text(args[0]).parse::<u64>().is_ok_and(|n| n > 0)
                        })
            }
            _ => false,
        }
    }

    fn iterate(&mut self, iterable: &Value, line: u32) -> Value {
        // Iterating an async generator runs its body; what it yields are the
        // elements.
        if let Some(yielded) = self.run_deferred(iterable, Deferred::AsyncGenerator, line)
        {
            return yielded;
        }
        for kind in iterable.types.clone() {
            if let Some(method) = self.e.classes.resolve(&kind, "__iter__") {
                let receiver = ArgVal {
                    value: iterable.clone(),
                    key: None,
                    index: None,
                };
                let mut entries = Vec::new();
                let iterator = self.invoke(
                    &Callee::function(method),
                    Some(receiver),
                    &CallArgs::default(),
                    line,
                    &mut entries,
                );
                self.resolve_entries(line, entries);
                let mut element = self.element(&iterator);
                element.join(&Value::from_taint(iterator.taint.clone()));
                return element;
            }
        }
        self.element(iterable)
    }

    fn exec_while(&mut self, node: Node<'a>) {
        let condition = node.child_by_field_name("condition");
        let body = node.child_by_field_name("body");
        // `while True:` runs its body at least once and leaves only through
        // `break`.
        let forever = condition.is_some_and(|condition| condition.kind() == "true");
        let (head_exits, broken) = self.exec_loop(!forever, |frame| {
            if let Some(condition) = condition {
                frame.eval(condition);
            }
            if let Some(body) = body {
                frame.exec(body);
            }
        });
        self.finish_loop(node, broken, head_exits && !forever);
    }

    fn exec_try(&mut self, node: Node<'a>) {
        let base = self.env.clone();
        let mut body = None;
        let mut handlers = Vec::new();
        let mut else_clause = None;
        let mut finally = None;
        for child in children(node) {
            match child.kind() {
                "block" | "statement_block" if body.is_none() => body = Some(child),
                "except_clause" | "except_group_clause" | "catch_clause" => {
                    handlers.push(child);
                }
                "else_clause" => else_clause = Some(child),
                "finally_clause" => {
                    // JavaScript's names its block; Python's runs as it is.
                    finally = child.child_by_field_name("body").or(Some(child));
                }
                _ => {}
            }
        }
        let mark = self.exits.len();
        let catching = !handlers.is_empty() || finally.is_some();
        if catching {
            self.try_depth += 1;
        }
        if finally.is_some() {
            self.finally_depth += 1;
        }
        let outer_returns = finally.map(|_| std::mem::take(&mut self.returns));
        if let Some(body) = body {
            self.exec(body);
        }
        // An exception may leave the body anywhere: handlers start from the
        // join of its entry, its end, and every `raise` inside it.
        let mut handler_base = if self.live {
            self.join_env(&base, &self.env)
        } else {
            base.clone()
        };
        let mut exception = Value::default();
        if !handlers.is_empty() {
            for exit in self.take_exits(mark, |kind| matches!(kind, ExitKind::Raise(_))) {
                handler_base = self.join_env(&handler_base, &exit.env);
                if let ExitKind::Raise(value) = exit.kind {
                    exception.join(&value);
                }
            }
        }
        if catching && finally.is_none() {
            // Raises in the handlers leave this `try` for an enclosing one.
            self.try_depth -= 1;
        }
        if let Some(else_clause) = else_clause {
            self.exec(else_clause);
        }
        let mut normal = self.live.then(|| std::mem::take(&mut self.env));
        for handler in handlers {
            self.env = handler_base.clone();
            self.live = true;
            self.exec_handler(handler, &exception);
            if self.live {
                let env = std::mem::take(&mut self.env);
                normal = self.join_opt(normal, env);
            }
        }
        let (Some(finally), Some(mut returns)) = (finally, outer_returns) else {
            self.live = normal.is_some();
            self.env = normal.unwrap_or(base);
            return;
        };
        // `finally` runs on the normal exit and on every abrupt one.
        self.try_depth -= 1;
        self.finally_depth -= 1;
        let pending = std::mem::take(&mut self.returns);
        let falls_through = normal.is_some();
        let abrupt = self.exits.split_off(mark);
        let mut entry = normal;
        for exit in &abrupt {
            entry = self.join_opt(entry, exit.env.clone());
        }
        self.env = entry.unwrap_or(base);
        self.live = true;
        // A `finally` left by a raise runs with that exception active: a
        // bare `raise` in it re-raises it.
        let mut raised: Option<Value> = None;
        for exit in &abrupt {
            if let ExitKind::Raise(value) = &exit.kind {
                raised.get_or_insert_with(Value::default).join(value);
            }
        }
        let activated = raised.is_some();
        self.active.extend(raised);
        self.exec(finally);
        if activated {
            self.active.pop();
        }
        if self.live {
            // Each pending exit resumes after `finally`, with its effects; a
            // closure being returned reads its free variables as `finally`
            // left them.
            let mut pending = pending;
            if pending.callables.iter().any(|callee| {
                callee.captured.is_some() && self.defined_here(&callee.target)
            }) {
                let snapshot = Rc::new(self.env.clone());
                for callee in &mut pending.callables {
                    if callee.captured.is_some() && self.defined_here(&callee.target) {
                        callee.captured = Some(snapshot.clone());
                    }
                }
            }
            returns.join(&pending);
            for exit in abrupt {
                if self.wanted(&exit.kind) {
                    self.exits.push(Exit {
                        kind: exit.kind,
                        env: self.env.clone(),
                    });
                }
            }
        }
        // Otherwise `finally` returned or raised itself, which replaces the
        // pending exits and the result the `try` was about to return.
        returns.join(&std::mem::take(&mut self.returns));
        self.returns = returns;
        self.live &= falls_through;
    }

    /// Runs one `except` clause, binding `as name` to what the `try` raised.
    fn exec_handler(&mut self, handler: Node<'a>, exception: &Value) {
        self.active.push(exception.clone());
        self.exec_handler_clauses(handler, exception);
        self.active.pop();
    }

    fn exec_handler_clauses(&mut self, handler: Node<'a>, exception: &Value) {
        let line = line_of(handler);
        if handler.kind() == "catch_clause" {
            if let Some(parameter) = handler.child_by_field_name("parameter") {
                self.bind(parameter, exception.clone(), line);
            }
            if let Some(body) = handler.child_by_field_name("body") {
                self.exec(body);
            }
            return;
        }
        let alias = handler.child_by_field_name("alias");
        for child in children(handler) {
            if Some(child) == alias {
                self.bind(child, exception.clone(), line);
            } else if child.kind() == "as_pattern" {
                if let Some(kind) = first_named(child) {
                    self.eval(kind);
                }
                if let Some(target) = child.child_by_field_name("alias") {
                    let target = first_named(target).unwrap_or(target);
                    self.bind(target, exception.clone(), line);
                }
            } else if child.kind() == "block" {
                self.exec(child);
            } else {
                self.eval(child);
            }
        }
    }

    fn exec_with(&mut self, node: Node<'a>) {
        let is_async = node.child(0).is_some_and(|first| first.kind() == "async");
        let mark = self.exits.len();
        let mut managers = Vec::new();
        for child in children(node) {
            match child.kind() {
                "with_clause" => {
                    for item in children(child) {
                        if item.kind() == "with_item" {
                            managers.extend(self.exec_with_item(item, is_async));
                        }
                    }
                }
                "with_item" => managers.extend(self.exec_with_item(child, is_async)),
                "block" => self.exec(child),
                _ => {}
            }
        }
        // Leaving the block, normally or by `break`, `continue`, `return` or
        // a raise, runs each manager's `__exit__` (`__aexit__`), innermost
        // first.
        let line = line_of(node);
        let method_name = if is_async { "__aexit__" } else { "__exit__" };
        let abrupt = self.exits.split_off(mark);
        let live = self.live;
        let normal = std::mem::take(&mut self.env);
        let mut resumed = Vec::with_capacity(abrupt.len());
        for mut exit in abrupt {
            self.env = exit.env;
            self.live = true;
            for manager in managers.iter().rev() {
                self.call_manager(manager.clone(), method_name, is_async, line);
            }
            exit.env = std::mem::take(&mut self.env);
            resumed.push(exit);
        }
        self.env = normal;
        self.live = live;
        if live {
            for manager in managers.into_iter().rev() {
                self.call_manager(manager, method_name, is_async, line);
            }
        }
        self.exits.extend(resumed);
    }

    /// Enters one `with` item and returns its manager for the exit.
    fn exec_with_item(&mut self, item: Node<'a>, is_async: bool) -> Option<ArgVal> {
        let line = line_of(item);
        let value = item.child_by_field_name("value")?;
        let (expression, alias) = if value.kind() == "as_pattern" {
            (first_named(value)?, value.child_by_field_name("alias"))
        } else {
            (value, None)
        };
        let manager = ArgVal {
            value: self.eval(expression),
            key: self.key_of(expression),
            index: None,
        };
        let method_name = if is_async { "__aenter__" } else { "__enter__" };
        let entered = self
            .call_manager(manager.clone(), method_name, is_async, line)
            .unwrap_or_else(|| manager.value.clone());
        if let Some(alias) = alias {
            let target = first_named(alias).unwrap_or(alias);
            self.bind(target, entered, line);
        }
        Some(manager)
    }

    /// Calls a context-manager method on `manager`, awaiting it for
    /// `async with`; `None` when no class of the manager defines it.
    fn call_manager(
        &mut self,
        manager: ArgVal,
        method_name: &str,
        is_async: bool,
        line: u32,
    ) -> Option<Value> {
        let method = manager
            .value
            .types
            .iter()
            .find_map(|kind| self.e.classes.resolve(kind, method_name))?;
        let mut entries = Vec::new();
        let result = self.invoke(
            &Callee::function(method),
            Some(manager),
            &CallArgs::default(),
            line,
            &mut entries,
        );
        self.resolve_entries(line, entries);
        Some(if is_async {
            self.await_value(&result, line)
        } else {
            result
        })
    }

    /// A class attribute read through an instance or a subclass: the
    /// nearest class in the MRO that holds it.
    fn class_attribute(&self, kinds: &[Rc<str>], attribute: &str) -> Option<Value> {
        let mut out: Option<Value> = None;
        for kind in kinds {
            for class in self.e.classes.mro(kind) {
                if let Some(stored) = self.lookup(&format!("{class}.{attribute}")) {
                    match &mut out {
                        Some(joined) => {
                            joined.join(&stored);
                        }
                        None => out = Some(stored),
                    }
                    break;
                }
            }
        }
        out
    }

    fn exec_match(&mut self, node: Node<'a>) {
        let subject = node
            .child_by_field_name("subject")
            .or_else(|| first_named(node))
            .map(|subject| self.eval(subject))
            .unwrap_or_default();
        let mut cases = Vec::new();
        for child in children(node) {
            if child.kind() == "case_clause" {
                cases.push(child);
            } else if child.kind() == "block" {
                cases.extend(
                    children(child)
                        .into_iter()
                        .filter(|case| case.kind() == "case_clause"),
                );
            }
        }
        let base = self.env.clone();
        // No case may match, unless one takes everything: `case _:` or
        // `case name:` with no guard.
        let takes_all = cases.iter().any(|case| {
            case.child_by_field_name("guard").is_none()
                && case
                    .child_by_field_name("pattern")
                    .or_else(|| first_named(*case))
                    .is_some_and(|pattern| {
                        let pattern = self.text(pattern).trim();
                        !pattern.is_empty()
                            && pattern.chars().all(|c| c.is_alphanumeric() || c == '_')
                            && !pattern.starts_with(|c: char| c.is_ascii_digit())
                            && !matches!(pattern, "None" | "True" | "False")
                    })
        });
        let mut joined = (!takes_all).then(|| base.clone());
        for case in cases {
            self.env = base.clone();
            self.live = true;
            let pattern = case
                .child_by_field_name("pattern")
                .or_else(|| first_named(case));
            let consequence = case.child_by_field_name("consequence").or_else(|| {
                children(case)
                    .into_iter()
                    .find(|child| child.kind() == "block")
            });
            if let Some(pattern) = pattern {
                self.bind_pattern(pattern, subject.clone(), line_of(pattern));
            }
            for child in children(case) {
                if Some(child) != pattern && Some(child) != consequence {
                    self.eval(child);
                }
            }
            if let Some(consequence) = consequence {
                self.exec(consequence);
            }
            if self.live {
                let env = std::mem::take(&mut self.env);
                joined = self.join_opt(joined, env);
            }
        }
        self.live = joined.is_some();
        self.env = joined.unwrap_or(base);
    }

    /// JavaScript's `switch`: a case is entered from the subject or from the
    /// end of the case above it, and a `break` leaves the statement.
    fn exec_switch(&mut self, node: Node<'a>) {
        if let Some(subject) = node.child_by_field_name("value") {
            self.eval(subject);
        }
        let cases = node
            .child_by_field_name("body")
            .map(children)
            .unwrap_or_default();
        let mark = self.exits.len();
        let base = self.env.clone();
        let mut has_default = false;
        let mut above: Option<Env> = None;
        self.switch_depth += 1;
        for case in cases {
            let test = match case.kind() {
                "switch_case" => case.child_by_field_name("value"),
                "switch_default" => {
                    has_default = true;
                    None
                }
                _ => continue,
            };
            self.env = base.clone();
            self.live = true;
            if let Some(test) = test {
                self.eval(test);
            }
            if let Some(above) = above.take() {
                self.env = self.join_env(&self.env, &above);
            }
            for statement in children(case) {
                if Some(statement) != test {
                    self.exec(statement);
                }
            }
            above = self.live.then(|| std::mem::take(&mut self.env));
        }
        self.switch_depth -= 1;
        // With no `default`, no case may match.
        let mut after = if has_default {
            above
        } else {
            self.join_opt(above, base.clone())
        };
        for exit in self.take_exits(mark, |kind| matches!(kind, ExitKind::Break)) {
            after = self.join_opt(after, exit.env);
        }
        self.live = after.is_some();
        self.env = after.unwrap_or(base);
    }

    fn bind_pattern(&mut self, node: Node<'a>, value: Value, line: u32) {
        match self.lower(node) {
            FlowKind::Name => {
                if self.text(node) != "_" {
                    self.bind(node, value, line);
                }
            }
            FlowKind::Field | FlowKind::String | FlowKind::Literal => {}
            FlowKind::DottedName => {
                let parts = children(node);
                if parts.len() == 1 {
                    self.bind_pattern(parts[0], value, line);
                }
            }
            FlowKind::KeywordPattern => {
                let parts = children(node);
                if let (Some(key), Some(pattern)) = (parts.first(), parts.get(1)) {
                    let field = format!(".{}", self.text(*key));
                    let projected = self.project_value(&value, &field);
                    self.bind_pattern(*pattern, projected, line);
                }
            }
            FlowKind::ClassPattern => {
                for child in children(node).into_iter().skip(1) {
                    self.bind_pattern(child, value.clone(), line);
                }
            }
            FlowKind::AliasPattern => {
                let parts = children(node);
                if let Some(pattern) = parts.first() {
                    self.bind_pattern(*pattern, value.clone(), line);
                }
                if let Some(alias) = node
                    .child_by_field_name("alias")
                    .or_else(|| parts.last().copied())
                {
                    let target = first_named(alias).unwrap_or(alias);
                    if self.lower(target) == FlowKind::Name {
                        self.bind(target, value, line);
                    }
                }
            }
            FlowKind::Tuple => {
                for (position, child) in children(node).into_iter().enumerate() {
                    let item = self.index_value(&value, position);
                    self.bind_pattern(child, item, line);
                }
            }
            FlowKind::DictPattern => {
                let parts = children(node);
                let mut position = 0;
                while position < parts.len() {
                    let part = parts[position];
                    if self.lower(part) == FlowKind::Spread || position + 1 >= parts.len()
                    {
                        self.bind_pattern(part, value.clone(), line);
                        position += 1;
                        continue;
                    }
                    let projected = match literal_index(part, &self.file.source) {
                        Some(index) => self.project_value(&value, &index),
                        None => self.element(&value),
                    };
                    self.bind_pattern(parts[position + 1], projected, line);
                    position += 2;
                }
            }
            _ => {
                for child in children(node) {
                    self.bind_pattern(child, value.clone(), line);
                }
            }
        }
    }

    // -- expressions -------------------------------------------------------

    fn eval(&mut self, node: Node<'a>) -> Value {
        set_cap_site(line_of(node), node.start_byte() as u32);
        match self.lower(node) {
            FlowKind::Name => self.eval_name(node),
            FlowKind::Field => self.eval_attribute(node),
            FlowKind::Index => self.eval_subscript(node),
            FlowKind::Call => self.eval_call(node),
            FlowKind::String => {
                let mut parts = Vec::new();
                self.string_parts(node, &mut parts, true);
                self.eval_parts(parts, line_of(node))
            }
            FlowKind::Binary => self.eval_binary(node),
            FlowKind::Closure => self.lambda_value(node),
            FlowKind::List | FlowKind::Tuple => {
                let tag = if self.lower(node) == FlowKind::List {
                    "list"
                } else {
                    "tuple"
                };
                self.eval_sequence(node, tag)
            }
            FlowKind::Set => self.eval_sequence(node, "set"),
            FlowKind::Map => self.eval_dict(node),
            FlowKind::Comprehension => self.eval_comprehension(node),
            FlowKind::Named => {
                let value = node
                    .child_by_field_name("value")
                    .map(|value| self.eval(value))
                    .unwrap_or_default();
                if let Some(name) = node.child_by_field_name("name") {
                    self.bind(name, value.clone(), line_of(node));
                    if self.comprehension_depth > 0 && name.kind() == "identifier" {
                        self.walrus.push(self.text(name).to_string());
                    }
                }
                value
            }
            FlowKind::Assign => self.assign(node),
            FlowKind::Yield => {
                let value = first_named(node)
                    .map(|value| self.eval(value))
                    .unwrap_or_default();
                let line = line_of(node);
                if !value.is_clean() || !value.callables.is_empty() {
                    let step =
                        self.step(line, StepKind::Return, "yielded tainted value".into());
                    self.returns.join(&value.with_step(&step));
                }
                // `yield from g` evaluates to what `g` returns (a call of a
                // generator function carries its yields and its return);
                // a plain `yield` to whatever the consumer sends.
                let delegated = node
                    .children(&mut node.walk())
                    .any(|child| child.kind() == "from");
                if delegated { value } else { Value::default() }
            }
            FlowKind::Await => {
                let mut out = Value::default();
                for child in children(node) {
                    let value = self.eval(child);
                    out.join(&self.await_value(&value, line_of(node)));
                }
                out
            }
            FlowKind::Transparent => {
                let mut out = Value::default();
                for child in children(node) {
                    let value = self.eval(child);
                    out.join(&value);
                }
                out
            }
            FlowKind::Conditional => self.eval_conditional(node),
            FlowKind::FunctionDefinition
            | FlowKind::ClassDefinition
            | FlowKind::Literal
            | FlowKind::Ignored => Value::default(),
            _ => {
                let mut out = Value::default();
                for child in children(node) {
                    let value = self.eval(child);
                    out.taint.union(&value.all());
                }
                out
            }
        }
    }

    /// A conditional expression is one of its branches. The condition is
    /// evaluated (a call in it may be a sink), but its taint does not reach
    /// the result: `"a" if ok else "b"` is one of two literals whatever `ok`
    /// came from. Python's grammar gives no field names (consequence,
    /// condition, alternative, in that order); JS/TS name all three.
    fn eval_conditional(&mut self, node: Node<'a>) -> Value {
        let (condition, branches) = match node.child_by_field_name("condition") {
            Some(condition) => (
                Some(condition),
                [
                    node.child_by_field_name("consequence"),
                    node.child_by_field_name("alternative"),
                ],
            ),
            None => {
                let parts = children(node);
                (
                    parts.get(1).copied(),
                    [parts.first().copied(), parts.get(2).copied()],
                )
            }
        };
        if let Some(condition) = condition {
            self.eval(condition);
        }
        let mut out = Value::default();
        for branch in branches.into_iter().flatten() {
            let value = self.eval(branch);
            out.join(&value);
        }
        out
    }

    /// Takes from the receiver `name`'s bare `value`, handed to something
    /// else, what other methods left in its fields: a method reads that on
    /// its own account (`seed_fields`).
    fn drop_seeded(&self, name: &str, value: &mut Value) {
        if !self.seeded.is_empty() && self.is_self_name(name) {
            value
                .fields
                .retain(|(field, _)| !self.seeded.contains(&format!("{name}{field}")));
        }
    }

    fn eval_name(&mut self, node: Node<'a>) -> Value {
        let name = self.text(node);
        let line = line_of(node);
        let mut value = if let Some(mut value) = self.lookup(name) {
            self.drop_seeded(name, &mut value);
            value
        } else if let Some(value) = self.read_global(name, line) {
            value
        } else {
            let mut value = self.name_value(name);
            if self.file.language == AnalysisLanguage::Python
                && let Some((file, state, rest)) = self.e.state_slot(self.file_id, name)
                && rest.is_empty()
                && let Some(held) = self.read_state(file, &state, line)
            {
                // Another module's name: the labels it holds. Its class and
                // callables stay what the import alone tells.
                value.join(&real_only(held));
            }
            value
        };
        self.add_global_sources(&mut value, name, line);
        value
    }

    /// A name that is not a local or a module global: a function value, a
    /// class object, or an imported callable known only by name.
    fn name_value(&self, name: &str) -> Value {
        let mut value = Value::default();
        let targets = self.e.resolve_reference(self.file_id, name);
        for id in targets.iter() {
            value.add_callable(Callee::function(*id));
        }
        if !targets.is_empty() {
            return value;
        }
        if self.e.classes.contains(name) {
            value.add_type(Rc::from(format!("class:{name}")));
        } else if let Some(dotted) = self
            .e
            .modules
            .get(&self.file_id)
            .and_then(|module| module.imports.get(name))
        {
            value.add_callable(Callee::with_target(Target::External(Rc::from(
                dotted.as_str(),
            ))));
        }
        value
    }

    /// What the JavaScript `get` accessors named `attribute` return for
    /// `object`, which holds a tainted value but none under that name.
    fn read_getter(&mut self, object: Node<'a>, attribute: &str, line: u32) -> Value {
        let mut out = Value::default();
        if !self.file.language.is_javascript_family() {
            return out;
        }
        let value = self.eval(object);
        if value.is_clean() {
            return out;
        }
        let e = self.e;
        let getters = e.getters.get(attribute).map_or(&[][..], Vec::as_slice);
        if getters.len() > MAX_OVERRIDES {
            note(Cap::Overrides);
            return out;
        }
        let receiver = ArgVal {
            value,
            key: self.key_of(object),
            index: None,
        };
        let mut entries = Vec::new();
        for getter in getters {
            let returned = self.invoke(
                &Callee::function(*getter),
                Some(receiver.clone()),
                &CallArgs::default(),
                line,
                &mut entries,
            );
            out.join(&returned);
        }
        self.resolve_entries(line, entries);
        out
    }

    fn eval_attribute(&mut self, node: Node<'a>) -> Value {
        let line = line_of(node);
        let Some((object, attribute_node)) = self.field_parts(node) else {
            return Value::default();
        };
        let attribute = self.text(attribute_node);
        let key = self.key_of(node);
        let types = self.static_types(object);
        if !types.is_empty() && key.as_ref().is_none_or(|key| !self.env.contains_key(key))
        {
            let mut getters: Vec<CallableId> = Vec::new();
            let mut plain = false;
            for kind in &types {
                let found: Vec<CallableId> = self
                    .e
                    .classes
                    .dispatch(kind, attribute, false)
                    .into_iter()
                    .filter(|id| self.e.functions.get(id).is_some_and(is_property))
                    .collect();
                plain |= found.is_empty();
                for id in found {
                    if !getters.contains(&id) {
                        getters.push(id);
                    }
                }
            }
            // A property edge resolves the same read from cgg's declared
            // type evidence. It is the read's site, never a nearby call.
            for edge in self
                .function
                .and_then(|id| self.e.edges.get(&id))
                .into_iter()
                .flatten()
            {
                if edge.role == EdgeRole::Read
                    && attribute_node.start_byte() <= edge.site as usize
                    && (edge.site as usize) < attribute_node.end_byte()
                    && !getters.contains(&edge.dst)
                {
                    getters.push(edge.dst);
                }
            }
            if !getters.is_empty() {
                let receiver = ArgVal {
                    value: self.eval(object),
                    key: self.key_of(object),
                    index: None,
                };
                let mut entries = Vec::new();
                let mut value = Value::default();
                for getter in getters {
                    let returned = self.invoke(
                        &Callee::function(getter),
                        Some(receiver.clone()),
                        &CallArgs::default(),
                        line,
                        &mut entries,
                    );
                    value.join(&returned);
                }
                self.resolve_entries(line, entries);
                if plain {
                    let stored = match key.as_deref().and_then(|key| self.lookup(key)) {
                        Some(stored) => stored,
                        None => {
                            self.project_value(&receiver.value, &format!(".{attribute}"))
                        }
                    };
                    value.join(&stored);
                }
                if let Some(key) = &key {
                    self.add_global_sources(&mut value, key, line);
                }
                return value;
            }
        }
        let mut value = match key.as_deref().and_then(|key| self.lookup(key)) {
            Some(value) => value,
            None => {
                if attribute == "__dict__" {
                    let object_value = self.eval(object);
                    let mut value = Value::from_taint(object_value.taint.clone());
                    for (field, taint) in &object_value.fields {
                        if let Some(name) = field.strip_prefix('.') {
                            let name =
                                path_segments(name).first().copied().unwrap_or(name);
                            value.field_mut(&format!("[\"{name}\"]")).union(taint);
                        }
                    }
                    return value;
                }
                let object_value = self.eval(object);
                let mut value =
                    self.project_value(&object_value, &format!(".{attribute}"));
                // A class attribute is read through instances and subclasses.
                if let Some(stored) = self.class_attribute(&object_value.types, attribute)
                {
                    value.join(&stored);
                }
                for kind in &object_value.types {
                    if let Some(method) = self.e.classes.resolve(kind, attribute) {
                        let mut callee = Callee::function(method);
                        callee.receiver = Some(Rc::new(ArgVal {
                            value: object_value.clone(),
                            key: self.key_of(object),
                            index: None,
                        }));
                        value.add_callable(callee);
                    }
                }
                value
            }
        };
        if value.is_clean() && self.e.getters.contains_key(attribute) {
            value = self.read_getter(object, attribute, line);
        }
        // An attribute the instance does not hold itself is read from its
        // class, nearest in the MRO first.
        let own = key.as_deref().is_some_and(|key| {
            let key = self.canonical(key).unwrap_or_else(|| key.to_string());
            self.env.contains_key(&key)
        });
        if !own && let Some(stored) = self.class_attribute(&types, attribute) {
            value.join(&stored);
        }
        if value.callables.is_empty() {
            for kind in &types {
                if let Some(method) = self.e.classes.resolve(kind, attribute)
                    && self
                        .e
                        .functions
                        .get(&method)
                        .is_some_and(|f| !is_property(f))
                {
                    let receiver = self
                        .key_of(object)
                        .and_then(|key| self.lookup(&key))
                        .unwrap_or_default();
                    let mut callee = Callee::function(method);
                    callee.receiver = Some(Rc::new(ArgVal {
                        value: receiver,
                        key: self.key_of(object),
                        index: None,
                    }));
                    value.add_callable(callee);
                }
            }
        }
        if let Some(key) = key {
            self.add_global_sources(&mut value, &key, line);
        }
        value
    }

    fn eval_subscript(&mut self, node: Node<'a>) -> Value {
        let line = line_of(node);
        let (container, index) = self.index_parts(node);
        let index = index.map(|index| self.eval(index)).unwrap_or_default();
        let Some(container) = container else {
            return index;
        };
        let types = self.static_types(container);
        if let Some(method) = types
            .iter()
            .find_map(|kind| self.e.classes.resolve(kind, "__getitem__"))
        {
            let receiver = ArgVal {
                value: self.eval(container),
                key: self.key_of(container),
                index: None,
            };
            let args = CallArgs {
                positional: vec![ArgVal {
                    value: index,
                    key: None,
                    index: None,
                }],
                ..CallArgs::default()
            };
            let mut entries = Vec::new();
            let value = self.invoke(
                &Callee::function(method),
                Some(receiver),
                &args,
                line,
                &mut entries,
            );
            self.resolve_entries(line, entries);
            return value;
        }
        let key = self.key_of(node);
        let mut value = match key.as_deref() {
            Some(key) if !key.ends_with("[*]") => match self.lookup(key) {
                Some(value) => value,
                None => {
                    let container_value = self.eval(container);
                    let suffix = &key[access_root_and_suffix(key).0.len()..];
                    let last = path_segments(suffix).last().copied().unwrap_or("[*]");
                    self.project_value(&container_value, last)
                }
            },
            _ => {
                let container_value = self.eval(container);
                self.any_index(&container_value)
            }
        };
        if value.callables.is_empty()
            && let Some(key) = key.as_deref()
        {
            value.join(&self.registered(key));
        }
        if let Some(key) = key {
            self.add_global_sources(&mut value, &key, line);
        }
        value
    }

    fn lambda_value(&mut self, node: Node<'a>) -> Value {
        let target = match self.e.by_start.get(&(self.file_id, node.start_byte())) {
            Some(id) => Target::Function(*id),
            None => Target::Lambda {
                file: self.file_id,
                start: node.start_byte(),
                end: node.end_byte(),
            },
        };
        let specs = closure_specs(node, &self.file.source, self.file.language);
        let mut callee = Callee::with_target(target);
        callee.defaults = self.definition_defaults(self.file_id, &specs);
        callee.captured = Some(Rc::new(self.env.clone()));
        let mut value = Value::default();
        value.add_callable(callee);
        value
    }

    fn eval_sequence(&mut self, node: Node<'a>, tag: &str) -> Value {
        let mut out = Value::default();
        out.add_type(Rc::from(tag));
        // Index of the next element while every earlier one has a known
        // position; a `*splat` of unknown length ends that.
        let mut next = (tag != "set").then_some(0usize);
        for child in children(node) {
            if child.kind() == "list_splat" {
                let inner = first_named(child)
                    .map(|inner| self.eval(inner))
                    .unwrap_or_default();
                let indexed: Option<Vec<(usize, &Taint)>> = inner
                    .fields
                    .iter()
                    .map(|(field, taint)| {
                        let index = field.strip_prefix('[')?.strip_suffix(']')?;
                        Some((index.parse::<usize>().ok()?, taint))
                    })
                    .collect();
                match (next, indexed) {
                    (Some(start), Some(indexed))
                        if inner.taint.is_empty() && !indexed.is_empty() =>
                    {
                        let count = indexed.iter().map(|(index, _)| index + 1).max();
                        for (index, taint) in indexed {
                            let field = indexed_field(start + index);
                            out.field_mut(&field).union(taint);
                        }
                        next = count.map(|count| start + count);
                    }
                    _ => {
                        let element = self.element(&inner);
                        out.field_mut("[*]").union(&element.all());
                        next = None;
                    }
                }
                continue;
            }
            let value = self.eval(child);
            let field = match next {
                Some(position) => indexed_field(position),
                None => "[*]".to_string(),
            };
            next = next.map(|position| position + 1);
            out.field_mut(&field).union(&value.taint);
            for (sub, taint) in &value.fields {
                out.field_mut(&bound_path(&format!("x{field}{sub}"))[1..])
                    .union(taint);
            }
        }
        out
    }

    fn eval_dict(&mut self, node: Node<'a>) -> Value {
        let mut out = Value::default();
        out.add_type(Rc::from(
            if self.file.language == AnalysisLanguage::Python {
                "dict"
            } else {
                "object"
            },
        ));
        for child in children(node) {
            match child.kind() {
                "pair" => {
                    let key_node = child.child_by_field_name("key");
                    let key = key_node.map(|key| self.eval(key)).unwrap_or_default();
                    let value = child
                        .child_by_field_name("value")
                        .map(|value| self.eval(value))
                        .unwrap_or_default();
                    let field = key_node
                        .and_then(|key| {
                            if self.file.language != AnalysisLanguage::Python
                                && matches!(
                                    key.kind(),
                                    "property_identifier" | "identifier"
                                )
                            {
                                Some(format!(".{}", self.text(key)))
                            } else {
                                literal_index(key, &self.file.source)
                            }
                        })
                        .unwrap_or_else(|| "[*]".to_string());
                    if field != "[*]" {
                        // A later literal key replaces what an earlier entry
                        // or `**mapping` stored under it.
                        out.clear_field(&field);
                    }
                    out.field_mut(&field).union(&value.taint);
                    for (sub, taint) in &value.fields {
                        out.field_mut(&bound_path(&format!("x{field}{sub}"))[1..])
                            .union(taint);
                    }
                    if !key.is_clean() {
                        out.field_mut("[**keys]").union(&key.all());
                    }
                }
                "dictionary_splat" | "spread_element" => {
                    let inner = first_named(child)
                        .map(|inner| self.eval(inner))
                        .unwrap_or_default();
                    out.taint.union(&inner.taint);
                    for (field, taint) in &inner.fields {
                        out.field_mut(field).union(taint);
                    }
                }
                "shorthand_property_identifier" => {
                    let value = self.eval(child);
                    out.field_mut(&format!(".{}", self.text(child)))
                        .union(&value.all());
                }
                _ => {}
            }
        }
        out
    }

    fn eval_comprehension(&mut self, node: Node<'a>) -> Value {
        let saved = self.env.clone();
        let walrus = self.walrus.len();
        self.comprehension_depth += 1;
        let line = line_of(node);
        let body = node.child_by_field_name("body");
        // Whether every `for` clause runs at least once and no `if` filters:
        // then a `:=` in the body certainly runs.
        let mut runs = true;
        for child in children(node) {
            if Some(child) == body {
                continue;
            }
            runs &= child.kind() == "for_in_clause"
                && child
                    .child_by_field_name("right")
                    .is_some_and(|right| self.iterates_at_least_once(right));
            match child.kind() {
                "for_in_clause" => {
                    let iterable = child
                        .child_by_field_name("right")
                        .map(|right| self.eval(right))
                        .unwrap_or_default();
                    let element = self.iterate(&iterable, line);
                    if let Some(left) = child.child_by_field_name("left") {
                        self.bind(left, element, line);
                    }
                }
                "if_clause" => {
                    self.eval(child);
                }
                _ => {}
            }
        }
        let mut out = Value::default();
        match body {
            Some(body) if body.kind() == "pair" => {
                out.add_type(Rc::from("dict"));
                let key = body
                    .child_by_field_name("key")
                    .map(|key| self.eval(key))
                    .unwrap_or_default();
                let value = body
                    .child_by_field_name("value")
                    .map(|value| self.eval(value))
                    .unwrap_or_default();
                out.field_mut("[**keys]").union(&key.all());
                out.field_mut("[*]").union(&value.all());
            }
            Some(body) => {
                let value = self.eval(body);
                out.field_mut("[*]").union(&value.all());
            }
            None => {}
        }
        self.comprehension_depth -= 1;
        // `:=` inside a comprehension binds in the enclosing scope; unless
        // the comprehension certainly runs, the update is weak.
        let leaked: Vec<(String, Value)> = self
            .walrus
            .split_off(walrus)
            .into_iter()
            .filter_map(|name| self.lookup(&name).map(|value| (name, value)))
            .collect();
        self.env = saved;
        for (name, value) in leaked {
            if self.comprehension_depth > 0 {
                self.walrus.push(name.clone());
            }
            self.bind_key(&name, value, line, runs);
        }
        out
    }

    fn string_parts(&mut self, node: Node<'a>, parts: &mut Vec<Part>, format: bool) {
        match node.kind() {
            "string" => {
                for child in children(node) {
                    match child.kind() {
                        "string_content" | "escape_sequence" => {
                            parts.push(Part::Text(self.text(child).to_string()))
                        }
                        "interpolation" => {
                            let parts_of = children(child);
                            let mut value = parts_of
                                .first()
                                .map(|expression| self.eval(*expression))
                                .unwrap_or_default();
                            // A format specifier's expressions shape the text too.
                            for rest in parts_of.iter().skip(1) {
                                let spec = self.eval(*rest);
                                value.taint.union(&spec.all());
                            }
                            let line = line_of(child);
                            let value = if format {
                                self.stringify(
                                    value,
                                    &["__format__", "__str__", "__repr__"],
                                    line,
                                )
                            } else {
                                value
                            };
                            parts.push(Part::Value(value));
                        }
                        _ => {}
                    }
                }
            }
            "template_string" => {
                for child in children(node) {
                    match child.kind() {
                        "string_fragment" | "escape_sequence" => {
                            parts.push(Part::Text(self.text(child).to_string()))
                        }
                        "template_substitution" => {
                            let expression = first_named(child);
                            let mut value = expression
                                .map(|expression| self.eval(expression))
                                .unwrap_or_default();
                            // A nested string builder is a second
                            // construction boundary in the trace: the outer
                            // template consumes an already-built string.
                            if expression.is_some_and(|expression| {
                                self.lower(expression) == FlowKind::String
                            }) {
                                let step = self.step(
                                    line_of(child),
                                    StepKind::Template,
                                    "interpolated a built template".into(),
                                );
                                value = value.with_step(&step);
                            }
                            let line = line_of(child);
                            let value = if format {
                                self.stringify(
                                    value,
                                    &["__format__", "__str__", "__repr__"],
                                    line,
                                )
                            } else {
                                value
                            };
                            parts.push(Part::Value(value));
                        }
                        _ => {}
                    }
                }
            }
            "concatenated_string" => {
                for child in children(node) {
                    self.string_parts(child, parts, format);
                }
            }
            _ => {
                let value = self.eval(node);
                parts.push(Part::Value(value));
            }
        }
    }

    fn literal_labels(&self, text: &str, line: u32) -> Taint {
        let mut taint = Taint::default();
        for &index in &self.e.literal_sources {
            let selector = &self.e.rules.sources[usize::from(index)];
            if !selector.selector.pattern.is_match(text) {
                continue;
            }
            let step = self.step(
                line,
                StepKind::Source,
                format!("modeled literal source {}", selector.selector.raw),
            );
            for (rule, partner) in &selector.uses {
                taint.insert(
                    Label::Real {
                        rule: *rule,
                        source: index,
                        state: 0,
                        partner: *partner,
                        cut: 0,
                        held: false,
                    },
                    witness_step(&None, &step),
                );
            }
        }
        taint
    }

    fn eval_parts(&mut self, parts: Vec<Part>, line: u32) -> Value {
        self.eval_template(parts, line, None)
    }

    /// Evaluates a string built from literal and value parts. `template` is
    /// the literal format string when the values fill its placeholders
    /// (`str.format`, `%`), so string sinks match the literal itself.
    fn eval_template(
        &mut self,
        parts: Vec<Part>,
        line: u32,
        template: Option<String>,
    ) -> Value {
        let has_values = parts.iter().any(|part| matches!(part, Part::Value(_)));
        if !has_values {
            let text: String = parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => text.as_str(),
                    Part::Value(_) => "",
                })
                .collect();
            return Value::from_taint(self.literal_labels(&text, line));
        }
        let mut text = String::new();
        let mut operands = Vec::with_capacity(parts.len());
        for part in &parts {
            match part {
                Part::Text(literal) => {
                    text.push_str(literal);
                    operands.push(self.literal_labels(literal, line));
                }
                Part::Value(value) => {
                    text.push_str("{}");
                    operands.push(value.all());
                }
            }
        }
        if let Some(template) = template {
            text = template;
        }
        let mut result = Taint::default();
        for operand in &operands {
            result.union(operand);
        }
        if !self.e.literal_sinks.is_empty() && !result.is_empty() {
            let mut entries = Vec::new();
            for &index in &self.e.literal_sinks {
                let selector = &self.e.rules.sinks[usize::from(index)];
                if !selector.selector.pattern.is_match(&text) {
                    continue;
                }
                let step = self.step(
                    line,
                    StepKind::Sink,
                    format!("reached string sink {}", selector.selector.raw),
                );
                for (position, operand) in operands.iter().enumerate() {
                    if operand.is_empty() {
                        continue;
                    }
                    for (rule, partner) in &selector.uses {
                        entries.push(Entry {
                            rule: *rule,
                            partner: *partner,
                            sink: index,
                            position,
                            taint: operand.clone(),
                            ops: 0,
                            mode: self.direct_mode(*rule),
                            witness: witness_step(&None, &step),
                        });
                    }
                }
            }
            self.resolve_entries(line, entries);
        }
        Value::from_taint(result)
    }

    fn is_stringish(&self, node: Node<'a>) -> bool {
        match node.kind() {
            "string" | "concatenated_string" => true,
            "binary_operator" => {
                node.child_by_field_name("operator")
                    .is_some_and(|operator| self.text(operator) == "+")
                    && (node
                        .child_by_field_name("left")
                        .is_some_and(|left| self.is_stringish(left))
                        || node
                            .child_by_field_name("right")
                            .is_some_and(|right| self.is_stringish(right)))
            }
            "parenthesized_expression" => {
                first_named(node).is_some_and(|inner| self.is_stringish(inner))
            }
            _ => false,
        }
    }

    fn concat_parts(&mut self, node: Node<'a>, parts: &mut Vec<Part>) {
        match node.kind() {
            "binary_operator"
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|operator| self.text(operator) == "+") =>
            {
                if let Some(left) = node.child_by_field_name("left") {
                    self.concat_parts(left, parts);
                }
                if let Some(right) = node.child_by_field_name("right") {
                    self.concat_parts(right, parts);
                }
            }
            "string" | "concatenated_string" => self.string_parts(node, parts, true),
            "parenthesized_expression"
                if first_named(node).is_some_and(|inner| self.is_stringish(inner)) =>
            {
                if let Some(inner) = first_named(node) {
                    self.concat_parts(inner, parts);
                }
            }
            _ => {
                let value = self.eval(node);
                let value = self.stringify(value, &["__add__"], line_of(node));
                parts.push(Part::Value(value));
            }
        }
    }

    fn stringify(&mut self, value: Value, methods: &[&str], line: u32) -> Value {
        for kind in value.types.clone() {
            for method in methods {
                if let Some(id) = self.e.classes.resolve(&kind, method) {
                    let receiver = ArgVal {
                        value: value.clone(),
                        key: None,
                        index: None,
                    };
                    let mut entries = Vec::new();
                    let result = self.invoke(
                        &Callee::function(id),
                        Some(receiver),
                        &CallArgs::default(),
                        line,
                        &mut entries,
                    );
                    self.resolve_entries(line, entries);
                    return result;
                }
            }
        }
        value
    }

    fn eval_binary(&mut self, node: Node<'a>) -> Value {
        let line = line_of(node);
        let operator = node
            .child_by_field_name("operator")
            .map(|operator| self.text(operator))
            .unwrap_or("");
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return Value::default();
        };
        let literal_rules =
            !self.e.literal_sinks.is_empty() || !self.e.literal_sources.is_empty();
        if literal_rules && operator == "+" && self.is_stringish(node) {
            let mut parts = Vec::new();
            self.concat_parts(node, &mut parts);
            return self.eval_parts(parts, line);
        }
        if literal_rules
            && operator == "%"
            && matches!(left.kind(), "string" | "concatenated_string")
        {
            let mut parts = Vec::new();
            self.string_parts(left, &mut parts, true);
            let template = template_text(&parts);
            if right.kind() == "tuple" {
                for item in children(right) {
                    let value = self.eval(item);
                    parts.push(Part::Value(value));
                }
            } else {
                let value = self.eval(right);
                parts.push(Part::Value(value));
            }
            return self.eval_template(parts, line, Some(template));
        }
        let left_value = self.eval(left);
        let right_value = self.eval(right);
        if let Some(result) =
            self.dispatch_operator(&left_value, left, operator, &right_value, line, false)
        {
            return result;
        }
        if literal_rules && matches!(operator, "+" | "%") {
            // Without class evidence `+` and `%` may build a string, so their
            // operands meet string sinks like those of a literal format.
            return self.eval_parts(
                vec![Part::Value(left_value), Part::Value(right_value)],
                line,
            );
        }
        if operator == "*" {
            // `xs * n` (or `n * xs`) repeats the elements; `n` is a count.
            let count = |node: Node<'a>, frame: &Self| -> Option<usize> {
                (node.kind() == "integer")
                    .then(|| frame.text(node).parse().ok())
                    .flatten()
            };
            if is_sequence(&left_value) {
                let mut out = repeated(&left_value, count(right, self));
                out.callables.clear();
                return out;
            }
            if is_sequence(&right_value) {
                let mut out = repeated(&right_value, count(left, self));
                out.callables.clear();
                return out;
            }
        }
        let mut out = Value::from_taint(left_value.all());
        out.taint.union(&right_value.all());
        out
    }

    fn dispatch_operator(
        &mut self,
        left: &Value,
        left_node: Node<'a>,
        operator: &str,
        right: &Value,
        line: u32,
        in_place: bool,
    ) -> Option<Value> {
        let dunder = dunder_for(operator)?;
        let in_place_name = format!("__i{}", &dunder[2..]);
        let method = left.types.iter().find_map(|kind| {
            in_place
                .then(|| self.e.classes.resolve(kind, &in_place_name))
                .flatten()
                .or_else(|| self.e.classes.resolve(kind, dunder))
        })?;
        let receiver = ArgVal {
            value: left.clone(),
            key: self.key_of(left_node),
            index: None,
        };
        let args = CallArgs {
            positional: vec![ArgVal {
                value: right.clone(),
                key: None,
                index: None,
            }],
            ..CallArgs::default()
        };
        let mut entries = Vec::new();
        let result = self.invoke(
            &Callee::function(method),
            Some(receiver),
            &args,
            line,
            &mut entries,
        );
        self.resolve_entries(line, entries);
        Some(result)
    }

    // -- calls -------------------------------------------------------------

    fn eval_args(&mut self, call: Node<'a>) -> CallArgs {
        let mut args = CallArgs::default();
        let Some(arguments) = call.child_by_field_name("arguments") else {
            return args;
        };
        let source = &self.file.source;
        if arguments.kind() == "generator_expression" {
            let value = self.eval(arguments);
            args.positional.push(ArgVal {
                value,
                key: None,
                index: None,
            });
            return args;
        }
        for argument in children(arguments) {
            match argument.kind() {
                "keyword_argument" => {
                    let name = argument
                        .child_by_field_name("name")
                        .map(|name| self.text(name).to_string())
                        .unwrap_or_default();
                    let Some(value_node) = argument.child_by_field_name("value") else {
                        continue;
                    };
                    let value = self.eval(value_node);
                    args.keywords.push((
                        name,
                        ArgVal {
                            value,
                            key: self.key_of(value_node),
                            index: literal_index(value_node, source),
                        },
                    ));
                }
                "list_splat" | "spread_element" => {
                    let value = first_named(argument)
                        .map(|inner| self.eval(inner))
                        .unwrap_or_default();
                    // Known positions are spread exactly; elements of unknown
                    // position, a mapping (whose keys unpack) and a sequence
                    // too long to index follow as one unknown-length splat.
                    let dict = value.types.iter().any(|kind| &**kind == "dict");
                    let mut count = 0;
                    let mut unknown = dict;
                    for (field, _) in &value.fields {
                        let Some(first) = path_segments(field).first().copied() else {
                            continue;
                        };
                        match first
                            .strip_prefix('[')
                            .and_then(|rest| rest.strip_suffix(']'))
                            .map(str::parse::<usize>)
                        {
                            Some(Ok(index)) => count = count.max(index.saturating_add(1)),
                            Some(Err(_)) => unknown = true,
                            None => {}
                        }
                    }
                    if dict {
                        count = 0;
                    } else if count > MAX_INDEXED {
                        note(Cap::Indexed);
                        count = 0;
                        unknown = true;
                    }
                    for index in 0..count {
                        args.positional.push(ArgVal {
                            value: self.project_value(&value, &format!("[{index}]")),
                            key: None,
                            index: None,
                        });
                    }
                    if unknown || count == 0 {
                        let element = self.element(&value);
                        args.splat.get_or_insert(args.positional.len());
                        args.positional.push(ArgVal {
                            value: element,
                            key: None,
                            index: None,
                        });
                    }
                }
                "dictionary_splat" => {
                    let value = first_named(argument)
                        .map(|inner| self.eval(inner))
                        .unwrap_or_default();
                    for (field, taint) in &value.fields {
                        if let Some(name) = field
                            .strip_prefix("[\"")
                            .and_then(|rest| rest.strip_suffix("\"]"))
                        {
                            let mut item = Value::from_taint(value.taint.clone());
                            item.taint.union(taint);
                            args.keywords.push((
                                name.to_string(),
                                ArgVal {
                                    value: item,
                                    key: None,
                                    index: None,
                                },
                            ));
                        }
                    }
                    match &mut args.dsplat {
                        Some(existing) => {
                            existing.value.join(&value);
                            existing.key = None;
                        }
                        None => {
                            args.dsplat = Some(ArgVal {
                                value,
                                key: first_named(argument)
                                    .and_then(|inner| self.key_of(inner)),
                                index: None,
                            })
                        }
                    }
                }
                _ => {
                    let value = self.eval(argument);
                    args.positional.push(ArgVal {
                        value,
                        key: self.key_of(argument),
                        index: literal_index(argument, source),
                    });
                }
            }
        }
        // A closure passed from this frame runs with this frame's bindings
        // as they are at the call.
        let mut snapshot = None;
        for arg in args
            .positional
            .iter_mut()
            .chain(args.keywords.iter_mut().map(|(_, arg)| arg))
            .chain(args.dsplat.iter_mut())
        {
            self.capture_here(&mut arg.value, &mut snapshot);
        }
        args
    }

    /// Gives every closure in `value` that was defined in this frame the
    /// current bindings (shared through `snapshot`).
    fn capture_here(&self, value: &mut Value, snapshot: &mut Option<Rc<Env>>) {
        for callee in &mut value.callables {
            if self.defined_here(&callee.target) {
                let env = snapshot.get_or_insert_with(|| Rc::new(self.env.clone()));
                callee.captured = Some(env.clone());
            }
        }
    }

    fn direct_mode(&self, rule: u16) -> Mode {
        if self.e.rules.rules[usize::from(rule)].combined {
            Mode::Partial(0)
        } else {
            Mode::Full
        }
    }

    /// `super().__init__(…)` (or `Base.__init__(self, …)` naming an
    /// out-of-tree base) that no in-tree class answers, in a class whose base
    /// chain leaves the tree: the out-of-tree constructor may store any
    /// argument on the object, as a direct construction of an out-of-tree
    /// class (or of an in-tree class with no `__init__`) yields an object
    /// carrying its arguments.
    fn external_base_constructor(
        &mut self,
        is_super: bool,
        receiver_node: Option<Node<'a>>,
        args: &CallArgs,
        line: u32,
    ) {
        let Some(class) = self.class.clone() else {
            return;
        };
        if !self.e.classes.leaves_tree(&class) {
            return;
        }
        let (key, skip) = if is_super {
            let Some(key) = args
                .receiver
                .as_ref()
                .and_then(|receiver| receiver.key.clone())
            else {
                return;
            };
            (key, 0)
        } else {
            // `Base.__init__(self, …)`: `Base` written as an out-of-tree base
            // of the chain, the receiver passed first.
            let Some(base) = receiver_node.map(|node| self.text(node)) else {
                return;
            };
            let base = base.rsplit('.').next().unwrap_or(base);
            let names_base = self.e.classes.mro(&class).into_iter().any(|name| {
                self.e.classes.classes[name]
                    .bases
                    .iter()
                    .any(|written| written == base)
            });
            let Some(function) = self.current_function() else {
                return;
            };
            let receiver = function.specs.first().map(|spec| spec.name.as_str());
            if !names_base
                || self.e.classes.contains(base)
                || !is_method(function)
                || args.positional.first().and_then(|arg| arg.key.as_deref()) != receiver
            {
                return;
            }
            (receiver.unwrap_or_default().to_string(), 1)
        };
        let mut stored = Taint::default();
        for arg in args
            .positional
            .iter()
            .skip(skip)
            .chain(args.keywords.iter().map(|(_, arg)| arg))
            .chain(&args.dsplat)
        {
            stored.union(&arg.value.all());
        }
        if stored.is_empty() {
            return;
        }
        let step = self.step(
            line,
            StepKind::ConstructorStore,
            "stored by out-of-tree base constructor".into(),
        );
        let value = Value::from_taint(stored).with_step(&step);
        self.bind_key(&key, value, line, false);
    }

    fn super_receiver(&self) -> Option<ArgVal> {
        let function = self.current_function()?;
        let name = &function.specs.first()?.name;
        let mut value = self.lookup(name).unwrap_or_default();
        self.drop_seeded(name, &mut value);
        Some(ArgVal {
            value,
            key: Some(name.clone()),
            index: None,
        })
    }

    fn eval_call(&mut self, call: Node<'a>) -> Value {
        let line = line_of(call);
        let constructs = call.kind() == "new_expression";
        let Some(function) = callee_node(call) else {
            let mut out = Value::default();
            for child in children(call) {
                let value = self.eval(child);
                out.taint.union(&value.all());
            }
            return out;
        };
        let source = &self.file.source;
        let written = self.text(function).replace(char::is_whitespace, "");
        let mut method: Option<&'a str> = None;
        let mut receiver_node = None;
        let mut receiver = None;
        let mut callee_value = Value::default();
        let mut is_super = false;
        if self.lower(function) == FlowKind::Field {
            method = function
                .child_by_field_name("attribute")
                .or_else(|| function.child_by_field_name("property"))
                .map(|attribute| self.text(attribute));
            if let Some(object) = function.child_by_field_name("object") {
                receiver_node = Some(object);
                if object.kind() == "super" || is_super_call(object, source) {
                    is_super = true;
                    receiver = self.super_receiver();
                } else {
                    let value = self.eval(object);
                    receiver = Some(ArgVal {
                        value,
                        key: self.key_of(object),
                        index: None,
                    });
                }
            }
        } else if function.kind() == "super" {
            is_super = true;
            receiver = self.super_receiver();
        } else {
            callee_value = self.eval(function);
        }
        let mut args = self.eval_args(call);
        args.receiver = receiver;
        let mut graph_targets: Vec<CallableId> = if self.function.is_some() {
            call_targets(call, self.edges, self.e.graph, &self.file.source)
        } else {
            self.e.resolve_reference(self.file_id, &written).to_vec()
        };
        if constructs {
            // `new K(…)` yields an object, not what `K` returns: only a
            // constructor whose `this` the tracer reads says what it holds.
            callee_value.callables.clear();
            graph_targets.retain(|target| {
                self.e.functions.get(target).is_some_and(is_method)
                    && self.e.graph.callables[target].simple_name == "constructor"
            });
        }
        // A hand-off or boundary edge at this callee is the call: a
        // same-named imported value is not also invoked.
        let claimed = self.function.is_some()
            && site_claimed(call, self.edges, self.e.graph, &self.file.source);
        if claimed {
            callee_value.callables.clear();
        }
        // A silent claim (a hand-off, mapping or read) runs no target and
        // infers no argument-to-result flow, but the call is still the
        // call the rules name: its sources, sinks, sanitizers and models
        // apply, and a request/response channel returns its handler's
        // reply.
        // A callback registered with a method known to run it
        // (`p.then(f)`, `xs.forEach(f)`) is run there.
        let silent = claimed
            && site_silent(call, self.edges, self.e.graph, &self.file.source)
            && !(self.file.language.is_javascript_family()
                && method
                    .is_some_and(|method| method == "then" || runs_on_elements(method))
                && !site_handed_off(call, self.edges, self.e.graph, &self.file.source));
        if silent {
            graph_targets.clear();
        }
        let untyped_receiver = method.is_some()
            && args.receiver.as_ref().is_some_and(|receiver| {
                !receiver
                    .value
                    .types
                    .iter()
                    .any(|kind| self.e.classes.contains(kind))
            });
        if untyped_receiver && method.is_some_and(is_container_method) {
            // A builtin container method name is no evidence that an untyped
            // receiver is an instance of a class defining that method.
            graph_targets.retain(|target| {
                self.e
                    .functions
                    .get(target)
                    .is_none_or(|function| function.class.is_none())
            });
        }
        if let Some(method) = method {
            self.drop_unevidenced_guesses(function, method, &args, &mut graph_targets);
        }

        let mut entries = Vec::new();
        if !silent
            && let Some(value) = self.special_call(
                &written,
                method,
                receiver_node,
                &args,
                &graph_targets,
                line,
                &mut entries,
            )
        {
            self.resolve_entries(line, entries);
            return value;
        }

        // Targets an edge supplies (module-level calls resolve names instead).
        let graph_bound: Vec<CallableId> = if self.function.is_some() {
            graph_targets.clone()
        } else {
            Vec::new()
        };
        let mut plans = if silent {
            Vec::new()
        } else {
            self.plans(
                &written,
                method,
                receiver_node,
                is_super,
                &args,
                &callee_value,
                graph_targets,
            )
        };
        if let [plan] = plans.as_mut_slice()
            && (!plan.callee.bound.is_empty() || !plan.callee.bound_keywords.is_empty())
        {
            // A partial application's bound arguments are ordinary arguments
            // for port selection at this call site.
            let mut positional: Vec<ArgVal> = plan.callee.bound.iter().cloned().collect();
            positional.append(&mut args.positional);
            args.positional = positional;
            let mut keywords: Vec<(String, ArgVal)> =
                plan.callee.bound_keywords.iter().cloned().collect();
            keywords.append(&mut args.keywords);
            args.keywords = keywords;
            plan.callee.bound = Rc::new(Vec::new());
            plan.callee.bound_keywords = Rc::new(Vec::new());
        }
        let mut names = vec![written.clone()];
        for plan in &plans {
            let name = match &plan.callee.target {
                Target::Function(id) => self.e.qualified(*id).to_string(),
                Target::External(name) => name.to_string(),
                Target::Lambda { .. } | Target::Resolve { .. } => continue,
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let name_refs = || names.iter().map(String::as_str);
        let literals = self
            .e
            .rules
            .arg_filters
            .then(|| CallLiterals::of(call, &self.file.source));
        let literals = literals.as_ref();

        let mut return_sanitizers = Vec::new();
        for (index, sanitizer) in self.e.rules.sanitizers.iter().enumerate() {
            if !sanitizer.selector.matches(name_refs())
                || !sanitizer.selector.admits(literals)
            {
                continue;
            }
            if sanitizer.selector.port == Port::Return {
                return_sanitizers.push(index as u16);
                continue;
            }
            for position in self.port_positions(&sanitizer.selector.port, &args, &plans) {
                if let Some(arg) = args.at_mut(position) {
                    let sanitized = self.sanitize_value(&arg.value, index as u16, line);
                    arg.value = sanitized;
                }
            }
        }

        let mut return_sinks = Vec::new();
        for &sink in &self.e.call_sinks {
            let selector = &self.e.rules.sinks[usize::from(sink)];
            if !selector.selector.matches(name_refs())
                || !selector.selector.admits(literals)
            {
                continue;
            }
            if selector.selector.port == Port::Return {
                return_sinks.push(sink);
                continue;
            }
            let step = self.step(
                line,
                StepKind::Sink,
                format!("reached sink {}", selector.selector.raw),
            );
            let witness = witness_step(&None, &step);
            for position in self.port_positions(&selector.selector.port, &args, &plans) {
                let Some(arg) = args.at(position) else {
                    continue;
                };
                // The receiver's own value; what a field of it holds is not
                // handed over.
                let taint = if position == RECEIVER {
                    arg.value.all()
                } else {
                    arg.value.whole()
                };
                if taint.is_empty() {
                    continue;
                }
                for (rule, partner) in &selector.uses {
                    entries.push(Entry {
                        rule: *rule,
                        partner: *partner,
                        sink,
                        position,
                        taint: taint.clone(),
                        ops: 0,
                        mode: self.direct_mode(*rule),
                        witness: witness.clone(),
                    });
                }
            }
        }

        if !self.e.sql_sinks.is_empty()
            && let Some(site) = self
                .file
                .sql_sites
                .get(&(call.start_byte(), call.end_byte()))
        {
            self.sql_sink_entries(site, &args, line, &mut entries);
        }

        let transform = self
            .e
            .rules
            .transforms
            .iter()
            .position(|pattern| names.iter().any(|name| pattern.is_match(name)));
        let language = self.file.language.bit();
        let modeled = self.e.rules.tito.iter().any(|model| {
            model.languages & language != 0
                && model.selector.matches(name_refs())
                && model.selector.admits(literals)
        });
        let mut certain = false;
        let mut result = if let Some(transform) = transform {
            let mut value = Value::from_taint(args.all_taint());
            value.taint.union(&callee_value.all());
            self.apply_value_op(&value, Op::Transform(transform as u16))
        } else if silent {
            self.response_value(call, line)
        } else if plans.is_empty() && modeled {
            Value::default()
        } else if plans.is_empty()
            && constructs
            && written == "Promise"
            && let Some(settled) = self.new_promise(call, &args, line, &mut entries)
        {
            settled
        } else if plans.is_empty() {
            if method == Some("__init__") {
                self.external_base_constructor(is_super, receiver_node, &args, line);
            } else if function.kind() == "super" {
                // The base's constructor is not in the tree, and may store
                // any argument on the object.
                let stored =
                    args.positional
                        .iter()
                        .fold(Taint::default(), |mut stored, arg| {
                            stored.union(&arg.value.all());
                            stored
                        });
                if let Some(key) = args.receiver.as_ref().and_then(|r| r.key.clone())
                    && !stored.is_empty()
                {
                    let step = self.step(
                        line,
                        StepKind::ConstructorStore,
                        "stored by out-of-tree base constructor".into(),
                    );
                    let value = Value::from_taint(stored).with_step(&step);
                    self.bind_key(&key, value, line, false);
                }
            }
            let awaited = self.is_awaited(call);
            let made = if self.seeded_receiver(receiver_node) {
                // An unknown method of the handler itself (`self.render()`,
                // `self.get_current_user()`) does not return the request
                // data its receiver sources put on it; only the calls the
                // source names do.
                let mut args = args.clone();
                if let Some(receiver) = args.receiver.as_mut() {
                    self.drop_receiver_sources(&mut receiver.value);
                }
                self.unknown_call(
                    &written,
                    method,
                    &args,
                    &callee_value,
                    awaited,
                    line,
                    &mut entries,
                )
            } else {
                // `this.getHeader("type")` does not give what every other
                // field of the object holds.
                let own = self.file.language.is_javascript_family()
                    && method.is_some()
                    && args
                        .receiver
                        .as_ref()
                        .and_then(|receiver| receiver.key.as_deref())
                        .is_some_and(|key| {
                            key == "this"
                                || self.canonical(key).as_deref() == Some("this")
                        });
                let stripped;
                let args = if own {
                    let mut own = args.clone();
                    if let Some(receiver) = own.receiver.as_mut() {
                        receiver.value.fields.clear();
                    }
                    stripped = own;
                    &stripped
                } else {
                    &args
                };
                self.unknown_call(
                    &written,
                    method,
                    args,
                    &callee_value,
                    awaited,
                    line,
                    &mut entries,
                )
            };
            if constructs {
                // An object made of the value: the value is one of its parts.
                made.held()
            } else {
                made
            }
        } else {
            let mut result = Value::default();
            let ambiguous = plans.len() > 1;
            let site = callee_span(call).start as u32;
            let bindings = self.call_bindings(&graph_bound, call, site, method.is_some());
            // cgg is certain which method this is, though a JavaScript value
            // never carries its class here.
            certain = self.file.language.is_javascript_family()
                && !bindings.is_empty()
                // An interface's method says nothing of what it returns.
                && plans
                    .iter()
                    .all(|plan| matches!(plan.callee.target, Target::Function(_)))
                && bindings.iter().all(|(_, binding)| {
                    matches!(binding, Binding::Graph(Confidence::High, _))
                });
            let outer = std::mem::replace(&mut self.bindings, bindings);
            for plan in &plans {
                let value =
                    self.apply_plan(plan, &args, line, site, &mut entries, ambiguous);
                result.join(&value);
            }
            self.bindings = outer;
            result
        };
        if plans
            .iter()
            .any(|plan| matches!(plan.bind, Bind::Constructor(_)))
            || self.returns_objects(&plans)
            || plans
                .iter()
                .all(|plan| matches!(plan.callee.target, Target::External(_)))
                && (constructs || self.makes_object(&names, &args, &callee_value))
        {
            self.maker = Some(call.id());
        }
        if untyped_receiver
            && !certain
            && transform.is_none()
            && !plans.is_empty()
            && plans.iter().all(|plan| matches!(plan.bind, Bind::Receiver))
        {
            // A method resolved without class evidence for its receiver is a
            // guess, so the obscure argument-to-return flow is kept as well.
            result.taint.union(&args.all_taint());
        }
        if modeled {
            self.apply_tito_models(&names, literals, &args, &plans, &mut result, line);
        }

        if let (Some(method), Some(receiver)) = (method, receiver_node)
            && receiver.kind() == "identifier"
            && self.is_self_name(self.text(receiver))
            && let Some(seeds) =
                self.function.and_then(|id| self.e.receiver_seeds.get(&id))
        {
            for (call, index) in &seeds.calls {
                if call != method {
                    continue;
                }
                let selector = &self.e.rules.sources[usize::from(*index)];
                let step = self.step(
                    line,
                    StepKind::Source,
                    format!("receiver source {} ({written})", selector.selector.raw),
                );
                for (rule, partner) in &selector.uses {
                    result.taint.insert(
                        Label::Real {
                            rule: *rule,
                            source: *index,
                            state: 0,
                            partner: *partner,
                            cut: 0,
                            held: false,
                        },
                        witness_step(&None, &step),
                    );
                }
            }
        }
        for &index in &self.e.call_sources {
            let selector = &self.e.rules.sources[usize::from(index)];
            if selector.selector.port != Port::Return
                || !selector.selector.matches(name_refs())
                || !selector.selector.admits(literals)
            {
                continue;
            }
            let step = self.step(
                line,
                StepKind::Source,
                format!("source call {}", selector.selector.raw),
            );
            for (rule, partner) in &selector.uses {
                result.taint.insert(
                    Label::Real {
                        rule: *rule,
                        source: index,
                        state: 0,
                        partner: *partner,
                        cut: 0,
                        held: false,
                    },
                    witness_step(&None, &step),
                );
            }
        }
        for sanitizer in return_sanitizers {
            result = self.sanitize_value(&result, sanitizer, line);
        }
        if !return_sinks.is_empty() && !result.is_clean() {
            let taint = result.all();
            for sink in return_sinks {
                let selector = &self.e.rules.sinks[usize::from(sink)];
                let step = self.step(
                    line,
                    StepKind::Sink,
                    format!("reached result sink {}", selector.selector.raw),
                );
                for (rule, partner) in &selector.uses {
                    entries.push(Entry {
                        rule: *rule,
                        partner: *partner,
                        sink,
                        position: RECEIVER - 1,
                        taint: taint.clone(),
                        ops: 0,
                        mode: self.direct_mode(*rule),
                        witness: witness_step(&None, &step),
                    });
                }
            }
        }
        self.resolve_entries(line, entries);
        result
    }

    /// What a request/response channel call evaluates to: the source
    /// labels the handlers it reaches return. Their parameter labels stay
    /// behind, because the client's arguments are not their parameters.
    fn response_value(&mut self, call: Node<'a>, line: u32) -> Value {
        let mut out = Taint::default();
        for id in response_targets(call, self.edges, self.e.graph, &self.file.source) {
            self.e.depend(self.unit, Dep::Summary(id));
            let Some(summary) = self.e.summaries.borrow().get(&id).cloned() else {
                continue;
            };
            self.e.note_carrier(id, &summary);
            let returned = summary.ret.all();
            if !returned
                .0
                .iter()
                .any(|(label, _)| matches!(label, Label::Real { .. }))
            {
                continue;
            }
            let name = self.e.qualified(id);
            let step = self.step(
                line,
                StepKind::Response,
                format!("received response from {name}"),
            );
            for (label, witness) in &returned.0 {
                if matches!(label, Label::Real { .. }) {
                    out.insert_with(*label, || witness_step(witness, &step));
                }
            }
        }
        Value::from_taint(out)
    }

    /// Applies a sanitizer at this call. In the sanitized-flow pass the
    /// value also records the step, so a flow it stopped names its site.
    fn sanitize_value(&self, value: &Value, sanitizer: u16, line: u32) -> Value {
        let sanitized = self.apply_value_op(value, Op::Sanitize(sanitizer));
        if !self.e.rules.mark_sanitized || sanitized.is_clean() {
            return sanitized;
        }
        let selector = &self.e.rules.sanitizers[usize::from(sanitizer)].selector.raw;
        let step = self.step(line, StepKind::Sanitizer, sanitizer_operation(selector));
        sanitized.with_step(&step)
    }

    fn apply_value_op(&self, value: &Value, op: Op) -> Value {
        let apply = |taint: &Taint| {
            let mut out = Taint::default();
            for (label, witness) in &taint.0 {
                let label = match *label {
                    Label::Param { index, path, ops } => Some(Label::Param {
                        index,
                        path,
                        ops: self.e.interner.borrow_mut().push(ops, op),
                    }),
                    real => self.e.apply_op(real, op),
                };
                if let Some(label) = label {
                    out.insert(label, witness.clone());
                }
            }
            out
        };
        Value {
            taint: apply(&value.taint),
            fields: value
                .fields
                .iter()
                .map(|(field, taint)| (field.clone(), apply(taint)))
                .collect(),
            types: value.types.clone(),
            callables: value.callables.clone(),
        }
    }

    /// Applies declared taint-in-taint-out models that match this call.
    fn apply_tito_models(
        &mut self,
        names: &[String],
        literals: Option<&CallLiterals>,
        args: &CallArgs,
        plans: &[Plan],
        result: &mut Value,
        line: u32,
    ) {
        let language = self.file.language.bit();
        for model in &self.e.rules.tito {
            if model.languages & language == 0
                || !model.selector.matches(names.iter().map(String::as_str))
                || !model.selector.admits(literals)
            {
                continue;
            }
            let mut taint = Taint::default();
            for position in self.port_positions(&model.selector.port, args, plans) {
                if let Some(arg) = args.at(position) {
                    taint.union(&arg.value.all());
                }
            }
            if taint.is_empty() {
                continue;
            }
            if let Some(provenance) = &model.provenance {
                let step = self.step(
                    line,
                    StepKind::Model,
                    format!("modeled flow through {} ({provenance})", model.selector.raw),
                );
                taint = taint.with_step(&step);
            }
            if model.to == Port::Return {
                result.taint.union(&taint);
                continue;
            }
            if matches!(&model.to, Port::Name(name) if name == "self")
                && plans
                    .iter()
                    .any(|plan| matches!(plan.bind, Bind::Constructor(_)))
            {
                // Updating a constructor's receiver updates the new object.
                result.taint.union(&taint);
                continue;
            }
            for position in self.port_positions(&model.to, args, plans) {
                if let Some(key) = args.at(position).and_then(|arg| arg.key.clone()) {
                    self.bind_key(&key, Value::from_taint(taint.clone()), line, false);
                }
            }
        }
    }

    /// A method the tracer bound by name alone (`EdgeEntry::guessed`) is
    /// this call's only when the receiver's value carries a class that
    /// dispatches to it (constructed, annotated, or typed from a return),
    /// or when its classes are a bounded prefix that may hide one. An
    /// untyped parameter, an external call's result, or anything derived
    /// from them is no instance of an unrelated in-tree class.
    fn drop_unevidenced_guesses(
        &self,
        function: Node<'a>,
        method: &str,
        args: &CallArgs,
        targets: &mut Vec<CallableId>,
    ) {
        let site = function.start_byte() as u32;
        let guessed: Vec<CallableId> = self
            .edges
            .iter()
            .filter(|edge| edge.guessed && edge.site == site)
            .map(|edge| edge.dst)
            .collect();
        if guessed.is_empty() {
            return;
        }
        let types: &[Rc<str>] = args
            .receiver
            .as_ref()
            .map_or(&[], |receiver| receiver.value.types.as_slice());
        if types.len() >= MAX_TYPES {
            return;
        }
        let dispatched: Vec<CallableId> = types
            .iter()
            .filter(|kind| self.e.classes.contains(kind))
            .flat_map(|kind| self.e.classes.dispatch(kind, method, false))
            .collect();
        targets.retain(|target| !guessed.contains(target) || dispatched.contains(target));
    }

    #[allow(clippy::too_many_arguments)]
    fn plans(
        &mut self,
        written: &str,
        method: Option<&'a str>,
        receiver_node: Option<Node<'a>>,
        is_super: bool,
        args: &CallArgs,
        callee_value: &Value,
        mut targets: Vec<CallableId>,
    ) -> Vec<Plan> {
        let mut plans: Vec<Plan> = callee_value
            .callables
            .iter()
            .map(|callee| Plan {
                callee: callee.clone(),
                bind: Bind::Plain,
            })
            .collect();
        let receiver = args.receiver.as_ref().map(|receiver| &receiver.value);
        let receiver_types = receiver
            .map(|receiver| receiver.types.clone())
            .unwrap_or_default();
        // A full vector may be a bounded prefix of the receiver's classes.
        let receiver_types_widened = receiver_types.len() >= MAX_TYPES;
        let receiver_has_real_taint = receiver.is_some_and(|receiver| {
            receiver
                .taint
                .0
                .iter()
                .chain(receiver.fields.iter().flat_map(|(_, taint)| &taint.0))
                .any(|(label, _)| matches!(label, Label::Real { .. }))
        });
        let receiver_is_class = receiver_node.is_some_and(|node| {
            node.kind() == "identifier"
                && self.e.classes.contains(self.text(node))
                && !self.env_has_root(self.text(node))
        }) || (!receiver_types.is_empty()
            && receiver_types.iter().all(|kind| is_class_object(kind)));
        if let Some(method) = method {
            let mut typed: Vec<CallableId> = Vec::new();
            for kind in &receiver_types {
                if !self.e.classes.contains(kind) {
                    continue;
                }
                for id in self.e.classes.dispatch(kind, method, false) {
                    if !typed.contains(&id) {
                        typed.push(id);
                    }
                }
            }
            if is_super {
                if targets.is_empty()
                    && let Some(class) = &self.class
                    && let Some(info) = self.e.classes.classes.get(&**class)
                {
                    targets.extend(
                        info.bases
                            .iter()
                            .find_map(|base| self.e.classes.resolve(base, method)),
                    );
                }
            } else if !typed.is_empty() {
                if receiver_types_widened && receiver_has_real_taint {
                    // The retained type prefix is incomplete. For a concrete
                    // taint flow, keep a bounded set of call-graph fallbacks
                    // so an omitted receiver class cannot hide a candidate.
                    let graph_targets = std::mem::take(&mut targets);
                    targets.extend(typed);
                    let limit = targets.len() + MAX_TYPES;
                    for target in graph_targets {
                        if targets.len() >= limit {
                            break;
                        }
                        if !targets.contains(&target) {
                            targets.push(target);
                        }
                    }
                } else {
                    // Complete class evidence replaces name-based method
                    // resolution.
                    targets.retain(|target| {
                        self.e
                            .functions
                            .get(target)
                            .is_none_or(|function| function.class.is_none())
                    });
                    targets.extend(typed);
                }
            } else if !receiver_types_widened
                && !receiver_types.is_empty()
                && receiver_types.iter().all(|kind| {
                    !is_class_object(kind)
                        && self.e.classes.contains(kind)
                        && !self.e.classes.dynamic_attributes(kind)
                })
            {
                // Complete class evidence that no in-tree class answers: the
                // method is inherited from outside the tree (`Article(Model)`
                // calling `save`). A same-named method of another class is
                // not this call's; the unknown-call policy applies instead.
                targets.retain(|target| {
                    self.e
                        .functions
                        .get(target)
                        .is_none_or(|function| function.class.is_none())
                });
            } else if receiver_is_class {
                if targets.is_empty()
                    && let Some(id) = receiver_node
                        .and_then(|node| self.e.classes.resolve(self.text(node), method))
                {
                    targets.push(id);
                }
            } else {
                let mut extra = Vec::new();
                for target in &targets {
                    if let Some(function) = self.e.functions.get(target)
                        && let Some(class) = &function.class
                    {
                        extra.extend(self.e.classes.overrides(class, method, false));
                    }
                }
                targets.extend(extra);
            }
        } else if targets.is_empty()
            && callee_value.callables.is_empty()
            && self.file.language == AnalysisLanguage::Python
        {
            // A class name or a class object called as a constructor.
            let leaf = written.rsplit('.').next().unwrap_or(written);
            let mut classes: Vec<&str> = Vec::new();
            if self.e.classes.contains(leaf) {
                classes.push(leaf);
            }
            classes.extend(
                callee_value
                    .types
                    .iter()
                    .filter(|kind| is_class_object(kind))
                    .map(|kind| class_name(kind)),
            );
            for class in classes {
                if let Some(init) = self.e.classes.resolve(class, "__init__")
                    && !targets.contains(&init)
                {
                    targets.push(init);
                }
            }
        }
        let mut seen = HashSet::new();
        targets.retain(|target| seen.insert(*target));
        if targets.len() > MAX_DYNAMIC_TARGETS {
            note(Cap::DynamicTargets);
            targets.truncate(MAX_DYNAMIC_TARGETS);
        }
        let leaf = written.rsplit('.').next().unwrap_or(written);
        for target in targets {
            if plans
                .iter()
                .any(|plan| plan.callee.target == Target::Function(target))
            {
                continue;
            }
            let bind = self.classify(target, leaf, method, receiver_is_class);
            plans.push(Plan {
                callee: Callee::function(target),
                bind,
            });
        }
        plans
    }

    fn classify(
        &self,
        target: CallableId,
        leaf: &str,
        method: Option<&str>,
        receiver_is_class: bool,
    ) -> Bind {
        let Some(callable) = self.e.graph.callables.get(&target) else {
            return Bind::Plain;
        };
        let function = self.e.functions.get(&target);
        if callable.simple_name == "constructor"
            && let Some(function) = function.filter(|function| is_method(function))
            && let Some(class) = &function.class
        {
            return if leaf == "super" {
                Bind::Receiver
            } else {
                Bind::Constructor(Rc::from(class.as_str()))
            };
        }
        if callable.simple_name == "__init__" && method != Some("__init__") {
            let class = if self.e.classes.contains(leaf) {
                leaf.to_string()
            } else {
                function
                    .and_then(|function| function.class.clone())
                    .unwrap_or_else(|| leaf.to_string())
            };
            return Bind::Constructor(Rc::from(class));
        }
        let Some(function) = function else {
            return if method.is_some()
                && callable.kind == cgg_core::graph::CallableKind::Method
                && !receiver_is_class
            {
                Bind::Receiver
            } else {
                Bind::Plain
            };
        };
        if !is_method(function) || method.is_none() {
            return Bind::Plain;
        }
        if receiver_is_class && !is_classmethod(function) {
            return Bind::Plain;
        }
        Bind::Receiver
    }

    fn plan_specs(&self, plan: &Plan) -> Option<(Vec<ParamSpec>, usize)> {
        let Target::Function(id) = plan.callee.target else {
            return None;
        };
        let offset =
            usize::from(matches!(plan.bind, Bind::Receiver | Bind::Constructor(_)));
        match self.e.functions.get(&id) {
            Some(function) => Some((function.specs.clone(), offset)),
            None => {
                let callable = self.e.graph.callables.get(&id)?;
                let specs = signature_specs(callable);
                let offset =
                    offset.min(usize::from(specs.first().is_some_and(|spec| {
                        matches!(spec.name.as_str(), "self" | "cls")
                    })));
                Some((specs, offset))
            }
        }
    }

    /// Sink entries for the SQL call `site`: the labels its text argument
    /// carries, for every `sql` selector taking the site's groups. Only the
    /// argument the text is read from is checked (under its option field
    /// when it is one), so the bound parameters passed beside it never are.
    fn sql_sink_entries(
        &self,
        site: &Rc<super::sql::SqlSite>,
        args: &CallArgs,
        line: u32,
        entries: &mut Vec<Entry>,
    ) {
        let mut tainted: Option<Vec<(usize, Taint)>> = None;
        for &sink in &self.e.sql_sinks {
            let selector = &self.e.rules.sinks[usize::from(sink)].selector;
            if !selector
                .sql
                .as_ref()
                .is_some_and(|f| f.admits(&site.groups))
            {
                continue;
            }
            let tainted = tainted.get_or_insert_with(|| {
                self.port_positions(&site.port, args, &[])
                    .into_iter()
                    .filter_map(|position| {
                        let arg = args.at(position)?;
                        let taint = field_taint(&arg.value, site.field.as_deref());
                        (!taint.is_empty()).then_some((position, taint))
                    })
                    .collect()
            });
            if tainted.is_empty() {
                return;
            }
            let step = Rc::new(StepData {
                callable: self.name.clone(),
                path: self.path.clone(),
                line,
                kind: StepKind::Sink,
                binding: None,
                operation: format!(
                    "reached SQL sink {} ({})",
                    selector.raw,
                    site.describe()
                ),
                sql: Some(site.clone()),
            });
            let witness = witness_step(&None, &step);
            for (position, taint) in tainted.iter() {
                for (rule, partner) in &self.e.rules.sinks[usize::from(sink)].uses {
                    entries.push(Entry {
                        rule: *rule,
                        partner: *partner,
                        sink,
                        position: *position,
                        taint: taint.clone(),
                        ops: 0,
                        mode: self.direct_mode(*rule),
                        witness: witness.clone(),
                    });
                }
            }
        }
    }

    /// Argument positions a port selects. Beyond the explicit arguments, a
    /// `*iterable` of unknown length fills any later index and a `**mapping`
    /// may supply any parameter.
    fn port_positions(&self, port: &Port, args: &CallArgs, plans: &[Plan]) -> Vec<usize> {
        let mut out = self.explicit_port_positions(port, args, plans);
        match port {
            Port::Return => {}
            Port::Any => out.extend(args.dsplat.as_ref().map(|_| DSPLAT)),
            Port::Index(index) if out.is_empty() => match args.splat {
                Some(splat) if *index >= splat => out.push(splat),
                _ => out.extend(args.dsplat.as_ref().map(|_| DSPLAT)),
            },
            Port::Name(_) if out.is_empty() => {
                out.extend(args.dsplat.as_ref().map(|_| DSPLAT));
            }
            Port::Index(_) | Port::Name(_) => {}
        }
        out
    }

    fn explicit_port_positions(
        &self,
        port: &Port,
        args: &CallArgs,
        plans: &[Plan],
    ) -> Vec<usize> {
        let keyword_positions =
            || (0..args.keywords.len()).map(|index| KEYWORD_BASE + index);
        match port {
            Port::Return => Vec::new(),
            Port::Any => (0..args.positional.len())
                .chain(keyword_positions())
                .collect(),
            Port::Index(index) => {
                let mut out = Vec::new();
                for plan in plans {
                    let Some((specs, offset)) = self.plan_specs(plan) else {
                        continue;
                    };
                    let Some(spec) = specs.get(index + offset) else {
                        continue;
                    };
                    if spec.kind == ParamKind::VarArgs {
                        out.extend(*index..args.positional.len());
                    }
                    if let Some(keyword) = args
                        .keywords
                        .iter()
                        .position(|(name, _)| *name == spec.name)
                    {
                        out.push(KEYWORD_BASE + keyword);
                    }
                    break;
                }
                if *index < args.positional.len() && !out.contains(index) {
                    out.push(*index);
                }
                out
            }
            Port::Name(name) => {
                if let Some(keyword) = args
                    .keywords
                    .iter()
                    .position(|(keyword, _)| keyword == name)
                {
                    return vec![KEYWORD_BASE + keyword];
                }
                for plan in plans {
                    let Some((specs, offset)) = self.plan_specs(plan) else {
                        continue;
                    };
                    let Some(position) = specs.iter().position(|spec| spec.name == *name)
                    else {
                        continue;
                    };
                    return match specs[position].kind {
                        ParamKind::VarArgs => (position.saturating_sub(offset)
                            ..args.positional.len())
                            .collect(),
                        ParamKind::KwArgs => args
                            .keywords
                            .iter()
                            .enumerate()
                            .filter(|(_, (keyword, _))| {
                                !specs.iter().any(|spec| spec.name == *keyword)
                            })
                            .map(|(index, _)| KEYWORD_BASE + index)
                            .collect(),
                        ParamKind::Normal => match position.checked_sub(offset) {
                            Some(argument) if argument < args.positional.len() => {
                                vec![argument]
                            }
                            Some(_) => Vec::new(),
                            None if args.receiver.is_some() => vec![RECEIVER],
                            None => Vec::new(),
                        },
                    };
                }
                if name == "self" && args.receiver.is_some() {
                    vec![RECEIVER]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn apply_plan(
        &mut self,
        plan: &Plan,
        args: &CallArgs,
        line: u32,
        site: u32,
        entries: &mut Vec<Entry>,
        ambiguous: bool,
    ) -> Value {
        match &plan.bind {
            Bind::Constructor(class) => {
                let temp = self.e.temp.get();
                self.e.temp.set(temp + 1);
                let key = format!("$new{temp}");
                let mut fresh = Value::default();
                // Classes are indexed by name for Python alone.
                let python = self.file.language == AnalysisLanguage::Python;
                if python && let Some(new) = self.e.classes.resolve(class, "__new__") {
                    // `__new__` builds the object `__init__` then receives.
                    let mut class_object = Value::default();
                    class_object.add_type(Rc::from(format!("class:{class}")));
                    let receiver = ArgVal {
                        value: class_object,
                        key: None,
                        index: None,
                    };
                    let plain = CallArgs {
                        receiver: None,
                        ..args.clone()
                    };
                    fresh = self.invoke_budgeted(
                        &Callee::function(new),
                        Some(receiver),
                        &plain,
                        line,
                        site,
                        entries,
                        ambiguous,
                    );
                    fresh.types.clear();
                    fresh.callables.clear();
                }
                if python {
                    fresh.add_type(class.clone());
                }
                self.bind_key(&key, fresh.clone(), line, true);
                let receiver = ArgVal {
                    value: fresh,
                    key: Some(key.clone()),
                    index: None,
                };
                let plain = CallArgs {
                    receiver: None,
                    ..args.clone()
                };
                self.invoke_budgeted(
                    &plan.callee,
                    Some(receiver),
                    &plain,
                    line,
                    site,
                    entries,
                    ambiguous,
                );
                let mut object = self.lookup(&key).unwrap_or_default();
                let doomed = root_keys(&self.env, &key);
                for candidate in doomed {
                    self.env.remove(&candidate);
                    self.written.remove(&candidate);
                }
                if python {
                    object.add_type(class.clone());
                }
                if let Target::Function(id) = plan.callee.target {
                    // A source modeled on `__init__`'s receiver taints the object.
                    for (param, source) in
                        self.e.param_sources.get(&id).into_iter().flatten()
                    {
                        if *param != 0 {
                            continue;
                        }
                        let step = self.step(
                            line,
                            StepKind::Source,
                            "modeled constructor source".into(),
                        );
                        for (rule, partner) in
                            &self.e.rules.sources[usize::from(*source)].uses
                        {
                            object.taint.insert(
                                Label::Real {
                                    rule: *rule,
                                    source: *source,
                                    state: 0,
                                    partner: *partner,
                                    cut: 0,
                                    held: false,
                                },
                                witness_step(&None, &step),
                            );
                        }
                    }
                }
                object
            }
            Bind::Receiver => {
                let receiver = args.receiver.clone();
                let plain = CallArgs {
                    receiver: None,
                    ..args.clone()
                };
                self.invoke_budgeted(
                    &plan.callee,
                    receiver,
                    &plain,
                    line,
                    site,
                    entries,
                    ambiguous,
                )
            }
            Bind::Plain => {
                let plain = CallArgs {
                    receiver: None,
                    ..args.clone()
                };
                self.invoke_budgeted(
                    &plan.callee,
                    None,
                    &plain,
                    line,
                    site,
                    entries,
                    ambiguous,
                )
            }
        }
    }

    /// The result of a call cgg cannot see into: every argument's taint, and
    /// under `AWAIT` what the coroutines among the arguments would produce,
    /// since such a callee may await them.
    fn obscure(
        &mut self,
        receiver: Option<&ArgVal>,
        positional: &[ArgVal],
        args: &CallArgs,
        line: u32,
    ) -> Value {
        let mut taint = Taint::default();
        let values: Vec<&ArgVal> = args
            .receiver
            .iter()
            .chain(receiver)
            .chain(positional)
            .chain(&args.positional)
            .chain(args.keywords.iter().map(|(_, arg)| arg))
            .chain(&args.dsplat)
            .collect();
        for arg in &values {
            taint.union(&arg.value.all_with_pending());
        }
        let pending: Vec<Value> = values.iter().map(|arg| arg.value.clone()).collect();
        let mut result = Value::from_taint(taint);
        if let Some(awaiting) = self.awaiting(&pending, line) {
            result.join(&awaiting);
        }
        result
    }

    /// What a callee that may await or iterate `values` returns: awaiting
    /// it yields what they produce, and runs the coroutines among them again
    /// for their full value (types and callables too).
    fn awaiting(&mut self, values: &[Value], line: u32) -> Option<Value> {
        let produced = self.pending_of(values, line)?;
        let mut out = awaitable(produced);
        for value in values {
            for callee in &value.callables {
                if callee.deferred == Some(Deferred::Coroutine) {
                    out.add_callable(callee.clone());
                }
            }
        }
        Some(out)
    }

    /// What awaiting or iterating the coroutines and async generators among
    /// `values` would produce.
    fn pending_of(&mut self, values: &[Value], line: u32) -> Option<Value> {
        let mut out: Option<Value> = None;
        for value in values {
            for kind in [Deferred::Coroutine, Deferred::AsyncGenerator] {
                if let Some(produced) = self.run_deferred(value, kind, line) {
                    match &mut out {
                        Some(joined) => {
                            joined.join(&produced);
                        }
                        None => out = Some(produced),
                    }
                }
            }
        }
        out
    }

    /// Runs the deferred calls of `value` of `kind`: a coroutine's body when
    /// it is awaited, an async generator's when it is iterated.
    fn run_deferred(
        &mut self,
        value: &Value,
        kind: Deferred,
        line: u32,
    ) -> Option<Value> {
        let callees: Vec<Callee> = value
            .callables
            .iter()
            .filter(|callee| callee.deferred == Some(kind))
            .cloned()
            .collect();
        if callees.is_empty() {
            return None;
        }
        let mut out = Value::default();
        let mut entries = Vec::new();
        for callee in callees {
            let mut callee = callee.clone();
            callee.receiver = callee
                .receiver
                .as_deref()
                .map(|arg| Rc::new(self.held(arg)));
            callee.bound =
                Rc::new(callee.bound.iter().map(|arg| self.held(arg)).collect());
            callee.bound_keywords = Rc::new(
                callee
                    .bound_keywords
                    .iter()
                    .map(|(name, arg)| (name.clone(), self.held(arg)))
                    .collect(),
            );
            let args = CallArgs {
                dsplat: callee.bound_dsplat.as_deref().map(|arg| self.held(arg)),
                ..CallArgs::default()
            };
            let produced = self.invoke(&callee, None, &args, line, &mut entries);
            out.join(&produced);
        }
        self.resolve_entries(line, entries);
        Some(out)
    }

    /// What `await value` produces.
    fn await_value(&mut self, value: &Value, line: u32) -> Value {
        match self.run_deferred(value, Deferred::Coroutine, line) {
            Some(mut result) => {
                if value
                    .fields
                    .iter()
                    .any(|(field, _)| field.starts_with(AWAIT))
                {
                    result.join(&awaited(value));
                }
                result
            }
            None => awaited(value),
        }
    }

    fn invoke(
        &mut self,
        callee: &Callee,
        receiver: Option<ArgVal>,
        args: &CallArgs,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Value {
        self.invoke_budgeted(callee, receiver, args, line, 0, entries, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_budgeted(
        &mut self,
        callee: &Callee,
        receiver: Option<ArgVal>,
        args: &CallArgs,
        line: u32,
        site: u32,
        entries: &mut Vec<Entry>,
        budgeted: bool,
    ) -> Value {
        let receiver = callee.receiver.as_deref().cloned().or(receiver);
        let mut positional: Vec<ArgVal> = callee.bound.iter().cloned().collect();
        positional.extend(args.positional.iter().cloned());
        let mut keywords: Vec<(String, ArgVal)> =
            callee.bound_keywords.iter().cloned().collect();
        keywords.extend(args.keywords.iter().cloned());
        // The first unknown-length `*args` position in `positional`; a
        // deferred call keeps the one it was made with.
        let splat = args
            .splat
            .map(|splat| splat + callee.bound.len())
            .or(callee.bound_splat);
        match &callee.target {
            Target::External(_) => {
                self.obscure(receiver.as_ref(), &positional, args, line)
            }
            Target::Resolve { file, site } => {
                if let Some(first) = positional.first()
                    && let Some(held) =
                        self.e.promises.borrow_mut().get_mut(&(*file, *site))
                {
                    held.join(&first.value);
                }
                Value::default()
            }
            Target::Lambda { file, start, end } => {
                if self.depth >= MAX_INLINE_DEPTH {
                    note(Cap::InlineDepth);
                    return self.obscure(receiver.as_ref(), &positional, args, line);
                }
                if budgeted && !self.e.spend_inline(self.file_id, site) {
                    note(Cap::InlineBudget);
                    return self.obscure(receiver.as_ref(), &positional, args, line);
                }
                let Some(node) = self.node_at(*file, *start, *end) else {
                    return Value::default();
                };
                let specs = closure_specs(
                    node,
                    &self.e.files[file].source,
                    self.e.files[file].language,
                );
                let mut bound = bind_args(
                    &specs,
                    receiver,
                    &positional,
                    &keywords,
                    args.dsplat_value(),
                    splat,
                );
                self.fill_defaults(&mut bound, &callee.defaults);
                // The closure's code belongs to the function it is written
                // in, wherever it runs: that one has the edges of its calls.
                let owner = self.e.owner_of(*file, node);
                let name: Rc<str> = if owner == self.function && *file == self.file_id {
                    Rc::from(format!("{}.<lambda>", self.name))
                } else {
                    let written_in = match owner {
                        Some(owner) => self.e.frame_name(owner),
                        None => {
                            Rc::from(format!("{}.$toplevel", self.e.modules[file].name))
                        }
                    };
                    Rc::from(format!("{written_in}.<lambda>"))
                };
                self.inline_code(
                    *file,
                    node,
                    None,
                    owner,
                    &specs,
                    name,
                    bound,
                    callee.captured.clone(),
                    self.defined_here(&callee.target),
                    line,
                )
            }
            Target::Function(id) => {
                let functions: &'a HashMap<CallableId, Function> = self.e.functions;
                let Some(function) = functions.get(id) else {
                    return self.obscure(receiver.as_ref(), &positional, args, line);
                };
                if !callee.raw
                    && !function.decorators.is_empty()
                    && self.depth >= MAX_INLINE_DEPTH
                {
                    // The call goes to the undecorated body: whatever the
                    // decorators add is lost.
                    note(Cap::InlineDepth);
                }
                if !callee.raw
                    && !function.decorators.is_empty()
                    && self.depth < MAX_INLINE_DEPTH
                    && let Some(value) = self.invoke_decorated(
                        function,
                        receiver.clone(),
                        &positional,
                        &keywords,
                        args,
                        line,
                        entries,
                    )
                {
                    return value;
                }
                if function.stub {
                    let value = self.obscure(receiver.as_ref(), &positional, args, line);
                    if self
                        .e
                        .graph
                        .callables
                        .get(id)
                        .is_some_and(|c| c.simple_name == "__init__")
                        && let Some(key) =
                            receiver.as_ref().and_then(|receiver| receiver.key.clone())
                    {
                        // An obscure constructor may store any argument on the object.
                        let mut stored = Taint::default();
                        for arg in &positional {
                            stored.union(&arg.value.all());
                        }
                        for (_, arg) in &keywords {
                            stored.union(&arg.value.all());
                        }
                        if !stored.is_empty() {
                            self.bind_key(&key, Value::from_taint(stored), line, false);
                        }
                    }
                    return value;
                }
                if callee.deferred.is_none()
                    && let Some(kind) = self.async_kind(function)
                {
                    // Calling an `async def` only builds a coroutine (or an
                    // async generator): its body, with every sink and
                    // mutation in it, runs when it is awaited (or iterated).
                    let mut deferred = callee.clone();
                    deferred.deferred = Some(kind);
                    // The coroutine holds its argument objects, not their
                    // names: rebinding a name later does not change them.
                    let mut held = 0;
                    let mut hold = |frame: &mut Self, arg: &mut ArgVal| {
                        hold_shallow(&mut arg.value);
                        if let Some(key) = arg.key.clone() {
                            let cell = format!("{CELL_PREFIX}{line}:{held}");
                            held += 1;
                            if let Some(cell) = frame.hold_name(cell, &key) {
                                arg.key = Some(cell);
                            }
                        }
                    };
                    let mut receiver = receiver;
                    if let Some(arg) = &mut receiver {
                        hold(self, arg);
                    }
                    for arg in &mut positional {
                        hold(self, arg);
                    }
                    for (_, arg) in &mut keywords {
                        hold(self, arg);
                    }
                    let mut dsplat = args.dsplat.clone();
                    if let Some(arg) = &mut dsplat {
                        hold(self, arg);
                    }
                    deferred.receiver = receiver.map(Rc::new);
                    deferred.bound = Rc::new(positional);
                    deferred.bound_keywords = Rc::new(keywords);
                    deferred.bound_dsplat = dsplat.map(Rc::new);
                    deferred.bound_splat = splat;
                    let mut value = Value::default();
                    value.add_type(Rc::from(match kind {
                        Deferred::Coroutine => "coroutine",
                        Deferred::AsyncGenerator => "async_generator",
                    }));
                    value.add_callable(deferred);
                    return value;
                }
                let mut bound = bind_args(
                    &function.specs,
                    receiver,
                    &positional,
                    &keywords,
                    args.dsplat_value(),
                    splat,
                );
                self.fill_defaults(&mut bound, &callee.defaults);
                let nested_here =
                    function.parent.is_some() && function.parent == self.function;
                let higher_order = bound
                    .iter()
                    .flatten()
                    .any(|arg| !arg.value.callables.is_empty());
                let recursive = self.stack.contains(id);
                // A by-name guess in the callee sees the class an argument
                // carries only when the call is inlined; its summary has
                // no class.
                let class_typed = self.e.guess_sites.contains_key(id)
                    && bound.iter().flatten().any(|arg| {
                        arg.value
                            .types
                            .iter()
                            .any(|kind| self.e.answers_a_guess(kind, *id))
                    });
                let inlined = callee.captured.is_some()
                    || nested_here
                    || higher_order
                    || class_typed;
                if inlined && !recursive && self.depth >= MAX_INLINE_DEPTH {
                    // The summary stands in for an inlining that would have
                    // seen the caller's bindings and callable arguments.
                    note(Cap::InlineDepth);
                }
                if !inlined || recursive || self.depth >= MAX_INLINE_DEPTH {
                    return self.apply_summary(*id, &bound, line, entries);
                }
                if budgeted && !self.e.spend_inline(self.file_id, site) {
                    note(Cap::InlineBudget);
                    return self.apply_summary(*id, &bound, line, entries);
                }
                let Some(node) = exact_node(
                    &self.e.files[&function.file].tree,
                    function.start,
                    function.end,
                ) else {
                    return Value::default();
                };
                // In its defining frame a closure sees the current values.
                let live = nested_here;
                let name = self.e.frame_name(*id);
                self.inline_code(
                    function.file,
                    node,
                    Some(function),
                    None,
                    &function.specs,
                    name,
                    bound,
                    callee.captured.clone(),
                    live,
                    line,
                )
            }
        }
    }

    /// `Some` for an `async def`: a coroutine, or an async generator when its
    /// body yields.
    fn async_kind(&self, function: &Function) -> Option<Deferred> {
        if let Some(known) = self.e.coroutines.borrow().get(&function.id) {
            return *known;
        }
        let known = exact_node(
            &self.e.files[&function.file].tree,
            function.start,
            function.end,
        )
        .filter(|node| {
            node.kind() == "function_definition"
                && node.child(0).is_some_and(|first| first.kind() == "async")
        })
        .map(|node| {
            let mut generator = false;
            let language = self.e.files[&function.file].language;
            scan_unit(node, false, language, &|_| true, &mut |inner, _| {
                generator |= inner.kind() == "yield";
            });
            if generator {
                Deferred::AsyncGenerator
            } else {
                Deferred::Coroutine
            }
        });
        self.e.coroutines.borrow_mut().insert(function.id, known);
        known
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_decorated(
        &mut self,
        function: &'a Function,
        receiver: Option<ArgVal>,
        positional: &[ArgVal],
        keywords: &[(String, ArgVal)],
        args: &CallArgs,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Option<Value> {
        let mut wrapped = Value::default();
        let mut raw = Callee::function(function.id);
        raw.raw = true;
        wrapped.add_callable(raw);
        let mut applied = false;
        for decorator in function.decorators.iter().rev() {
            let Some(decorator_value) = self.decorator_value(function.file, decorator)
            else {
                continue;
            };
            if decorator_value.callables.is_empty() {
                continue;
            }
            let call_args = CallArgs {
                positional: vec![ArgVal {
                    value: wrapped.clone(),
                    key: None,
                    index: None,
                }],
                ..CallArgs::default()
            };
            let result = self.call_value(&decorator_value, &call_args, line, entries);
            if !result.callables.is_empty() {
                wrapped = result;
                applied = true;
            }
        }
        if !applied {
            return None;
        }
        let mut all_positional = Vec::with_capacity(positional.len() + 1);
        all_positional.extend(receiver);
        all_positional.extend(positional.iter().cloned());
        // The call's own positional arguments end `all_positional`.
        let offset = all_positional.len() - args.positional.len();
        let call_args = CallArgs {
            receiver: None,
            positional: all_positional,
            keywords: keywords.to_vec(),
            dsplat: args.dsplat.clone(),
            splat: args.splat.map(|splat| splat + offset),
        };
        Some(self.call_value(&wrapped, &call_args, line, entries))
    }

    fn decorator_value(&mut self, file: FileId, decorator: &Decorator) -> Option<Value> {
        let head = decorator.text.split('(').next().unwrap_or("").trim();
        let targets = self.e.resolve_reference(file, head);
        if targets.is_empty() {
            return None;
        }
        if !decorator.text.contains('(') {
            let mut value = Value::default();
            for id in targets.iter() {
                value.add_callable(Callee::function(*id));
            }
            return Some(value);
        }
        let node = self.node_at(file, decorator.start, decorator.end)?;
        let module = self.e.modules.get(&file)?;
        let name: Rc<str> = Rc::from(format!("{}.$toplevel", module.name));
        let mut frame = Frame::new(self.e, self.unit, file, name, None, self.depth + 1);
        frame.stack = self.stack.clone();
        let value = frame.eval(node);
        for hit in frame.out.hits {
            self.out.add_hit(hit);
        }
        Some(value)
    }

    fn call_value(
        &mut self,
        value: &Value,
        args: &CallArgs,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Value {
        let mut result = Value::default();
        for callee in value.callables.clone() {
            let returned = self.invoke(&callee, None, args, line, entries);
            result.join(&returned);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn inline_code(
        &mut self,
        file: FileId,
        node: Node<'a>,
        function: Option<&'a Function>,
        owner: Option<CallableId>,
        specs: &[ParamSpec],
        name: Rc<str>,
        bound: Vec<Option<ArgVal>>,
        captured: Option<Rc<Env>>,
        live: bool,
        line: u32,
    ) -> Value {
        let mut child = Frame::new(
            self.e,
            self.unit,
            file,
            name.clone(),
            function.map(|function| function.id),
            self.depth + 1,
        );
        if function.is_none() {
            child.function = owner;
            child.edges = owner
                .and_then(|id| self.e.edges.get(&id))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            child.class = owner
                .and_then(|id| self.e.functions.get(&id))
                .and_then(|function| function.class.as_deref())
                .map(Rc::from);
        }
        child.stack = self.stack.clone();
        child.site = Some(
            self.site
                .clone()
                .unwrap_or_else(|| (self.name.clone(), self.path.clone(), line)),
        );
        if let Some(function) = function {
            child.stack.push(function.id);
        }
        child.env = if live {
            self.env.clone()
        } else if let Some(env) = &captured {
            self.sync_capture(env)
        } else {
            Env::new()
        };
        if is_js_function(node.kind())
            && node.kind() != "arrow_function"
            && specs.first().is_none_or(|spec| spec.name != "this")
        {
            // Only an arrow function sees the `this` around it.
            for key in root_keys(&child.env, "this") {
                child.env.remove(&key);
            }
        }
        let mut supplied = vec![false; specs.len()];
        for (index, spec) in specs.iter().enumerate() {
            detach_root(&mut child.env, &spec.name);
            child.env.remove(&spec.name);
            let doomed: Vec<String> = below(&child.env, &spec.name)
                .map(|(key, _)| key.clone())
                .collect();
            for key in doomed {
                child.env.remove(&key);
            }
            if let Some(Some(arg)) = bound.get(index) {
                supplied[index] = true;
                let step = self.call_step(
                    line,
                    StepKind::Argument,
                    function.map(|function| function.id),
                    format!("passed to {name} parameter #{index}"),
                );
                let mut value = arg.value.with_step(&step);
                if let Some(annotation) = &spec.annotation {
                    for kind in child.annotation_types(annotation) {
                        value.add_type(kind);
                    }
                }
                child.bind_key(&spec.name, value, line, true);
            } else {
                child.env.insert(spec.name.clone(), Slot::default());
            }
        }
        // Which caller objects the parameters hold: a closure from the caller
        // that runs in this callee sees the callee's view of them.
        child.origins = specs
            .iter()
            .enumerate()
            .filter_map(|(index, spec)| {
                let key = bound.get(index)?.as_ref()?.key.as_ref()?;
                (!key.contains(['.', '['])).then(|| (spec.name.clone(), key.clone()))
            })
            .collect();
        if let Some(function) = function {
            child.seed_defaults(function, &supplied);
        }
        child.bind_param_patterns(file, specs, line);
        child.written.clear();
        child.assigned.clear();
        child.bind_param_properties(specs, line);
        child.run_body(node);

        for hit in std::mem::take(&mut child.out.hits) {
            self.out.add_hit(hit);
        }
        let written: Vec<String> = child.written.iter().cloned().collect();
        for (index, spec) in specs.iter().enumerate() {
            let Some(Some(arg)) = bound.get(index) else {
                continue;
            };
            let Some(key) = &arg.key else {
                continue;
            };
            for candidate in &written {
                let (root, suffix) = access_root_and_suffix(candidate);
                if root != spec.name || suffix.is_empty() {
                    continue;
                }
                if let Some(value) = child.lookup(candidate) {
                    self.bind_key(&format!("{key}{suffix}"), value, line, false);
                }
            }
        }
        if live {
            for candidate in &written {
                let (root, suffix) = access_root_and_suffix(candidate);
                let parameter = specs.iter().any(|spec| spec.name == root);
                let write_back = child.nonlocals.contains(root)
                    || (!suffix.is_empty()
                        && !parameter
                        && !child.assigned.contains(root)
                        && self.env_has_root(root));
                if write_back && let Some(value) = child.lookup(candidate) {
                    self.bind_key(
                        candidate,
                        value,
                        line,
                        !suffix.is_empty() && child.nonlocals.contains(root),
                    );
                }
            }
        }
        if !live && let Some(original) = &captured {
            // A closure from another frame shares its cells with every
            // closure captured alongside it: what it rebinds `nonlocal` or
            // mutates through a free variable, they see next.
            let mut updated: Option<Env> = None;
            for candidate in &written {
                let (root, suffix) = access_root_and_suffix(candidate);
                let parameter = specs.iter().any(|spec| spec.name == root);
                let shared = child.nonlocals.contains(root)
                    || (!suffix.is_empty()
                        && !parameter
                        && !child.assigned.contains(root)
                        && env_has_root(original, root));
                if !shared {
                    continue;
                }
                let Some(value) = child.lookup(candidate) else {
                    continue;
                };
                put_value(
                    updated.get_or_insert_with(|| (**original).clone()),
                    candidate,
                    &value,
                );
                if !suffix.is_empty() {
                    for (param, key) in self.origins.clone() {
                        if key == root {
                            self.bind_key(
                                &format!("{param}{suffix}"),
                                value.clone(),
                                line,
                                false,
                            );
                        }
                    }
                }
            }
            if let Some(env) = updated {
                let env = Rc::new(env);
                for slot in self.env.values_mut() {
                    for callee in &mut slot.callables {
                        if callee
                            .captured
                            .as_ref()
                            .is_some_and(|held| Rc::ptr_eq(held, original))
                        {
                            callee.captured = Some(env.clone());
                        }
                    }
                }
            }
        }
        let returns = std::mem::take(&mut child.returns);
        if returns.is_clean() {
            returns
        } else {
            let step = self.call_step(
                line,
                StepKind::CallReturn,
                function.map(|function| function.id),
                format!("received return from {name}"),
            );
            returns.with_step(&step)
        }
    }

    fn apply_summary(
        &mut self,
        id: CallableId,
        bound: &[Option<ArgVal>],
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Value {
        self.e.depend(self.unit, Dep::Summary(id));
        let Some(summary) = self.e.summaries.borrow().get(&id).cloned() else {
            return Value::default();
        };
        self.e.note_carrier(id, &summary);
        if summary.invokes {
            let actuals = || bound.iter().flatten().map(|arg| &arg.value);
            if actuals().any(Value::holds_param) {
                self.e.invokes.set(true);
                if actuals().any(Value::holds_real) {
                    self.e.exposed.set(true);
                }
            }
        }
        let name = self.e.qualified(id);
        let mut steps_in: Vec<Option<Rc<StepData>>> = vec![None; bound.len()];
        let mut step_in = |frame: &Frame<'e, 'a>, index: usize| -> Rc<StepData> {
            steps_in[index]
                .get_or_insert_with(|| {
                    frame.call_step(
                        line,
                        StepKind::Argument,
                        Some(id),
                        format!("passed to {name} parameter #{index}"),
                    )
                })
                .clone()
        };
        let step_out = self.call_step(
            line,
            StepKind::CallReturn,
            Some(id),
            format!("received return from {name}"),
        );

        let mut actuals = Actuals {
            bound,
            projections: FxHashMap::default(),
        };
        let mut result = Value::default();
        let ret_taint = summary.ret.taint.clone();
        let substituted = self.substitute(
            &ret_taint,
            &mut actuals,
            &mut |frame, index| step_in(frame, index),
            &step_out,
            true,
        );
        result.join(&substituted);
        for (field, taint) in &summary.ret.fields {
            let substituted = self.substitute(
                taint,
                &mut actuals,
                &mut |frame, index| step_in(frame, index),
                &step_out,
                false,
            );
            result.field_mut(field).union(&substituted.all());
        }
        for kind in &summary.ret.types {
            result.add_type(kind.clone());
        }
        for callee in &summary.ret.callables {
            let callee = self.substitute_callee(
                callee,
                &mut actuals,
                &mut |frame, index| step_in(frame, index),
                &step_out,
            );
            result.add_callable(callee);
        }

        let receiver_method = self.e.functions.get(&id).is_some_and(is_method);
        let mutation_step = |frame: &Self, param: u16| {
            let target = if param == 0 && receiver_method {
                "receiver"
            } else {
                "argument"
            };
            frame.call_step(
                line,
                StepKind::Mutation,
                Some(id),
                format!("mutated {target} through {name}"),
            )
        };
        for (param, suffix, taint) in &summary.mutations {
            let Some(Some(arg)) = bound.get(usize::from(*param)) else {
                continue;
            };
            let Some(key) = arg.key.clone() else {
                continue;
            };
            let step = mutation_step(self, *param);
            // A field of a JavaScript receiver: state the object keeps.
            let field = *param == 0
                && receiver_method
                && !suffix.is_empty()
                && self.file.language.is_javascript_family();
            if field
                && !is_certain_step(&step)
                && self.e.graph.callables[&id].simple_name != "constructor"
            {
                // The object may be another class's altogether; one just
                // constructed is not.
                continue;
            }
            // An argument stored whole keeps its fields apart, unless there
            // are too many to be worth it.
            let whole = self.file.language.is_javascript_family()
                && taint.0.iter().all(|(label, _)| match label {
                    Label::Param {
                        index,
                        path: 0 | MADE_PATH,
                        ..
                    } => bound
                        .get(usize::from(*index))
                        .and_then(Option::as_ref)
                        .is_none_or(|arg| arg.value.fields.len() <= MAX_STORED_FIELDS),
                    _ => true,
                });
            let mut value = self.substitute(
                taint,
                &mut actuals,
                &mut |frame, index| step_in(frame, index),
                &step,
                whole,
            );
            if !value.is_clean() {
                value.types.clear();
                value.callables.clear();
                // A field of an object: it does not taint the whole object.
                if field {
                    value = value.held();
                }
                self.bind_key(&format!("{key}{suffix}"), value, line, false);
            }
        }

        for hit in &summary.hits {
            let index = usize::from(hit.key.param);
            let Some(Some(arg)) = bound.get(index) else {
                continue;
            };
            let taint =
                self.projection(&mut actuals, arg, hit.key.param, hit.key.path, true);
            if taint.is_empty() {
                continue;
            }
            let taint = taint.with_step(&step_in(self, index));
            let mode = match hit.key.mode {
                Mode::Partial(group) => {
                    Mode::Partial(self.e.group(Unit::Function(id), 0, group))
                }
                other => other,
            };
            entries.push(Entry {
                rule: hit.key.rule,
                partner: hit.key.partner,
                sink: hit.key.sink,
                position: index,
                taint,
                ops: hit.key.ops,
                mode,
                witness: hit.witness.clone(),
            });
        }
        result
    }

    /// `arg`, bound to parameter `index`, projected along `path`; computed
    /// once per application of a summary.
    fn projection<'p>(
        &self,
        actuals: &'p mut Actuals<'_>,
        arg: &ArgVal,
        index: u16,
        path: u32,
        whole: bool,
    ) -> &'p Taint {
        actuals
            .projections
            .entry((index, path, whole))
            .or_insert_with(|| self.project(&arg.value, path, whole))
    }

    fn substitute(
        &mut self,
        taint: &Taint,
        actuals: &mut Actuals<'_>,
        step_in: &mut dyn FnMut(&Frame<'e, 'a>, usize) -> Rc<StepData>,
        step_out: &Rc<StepData>,
        whole: bool,
    ) -> Value {
        let bound = actuals.bound;
        let mut out = Value::default();
        for (label, witness) in &taint.0 {
            match *label {
                Label::Real { .. } => {
                    out.taint
                        .insert_with(*label, || witness_step(witness, step_out));
                }
                Label::Param { index, path, ops } => {
                    let Some(Some(arg)) = bound.get(usize::from(index)) else {
                        continue;
                    };
                    let step = step_in(self, usize::from(index));
                    let suffix = OnceCell::new();
                    let prefix_step = |w: &Witness| {
                        let suffix = suffix.get_or_init(|| {
                            witness_step(&witness_concat(&None, witness), step_out)
                        });
                        witness_concat(&witness_step(w, &step), suffix)
                    };
                    if matches!(path, 0 | MADE_PATH) && ops == 0 && whole {
                        let made = path == MADE_PATH;
                        for (inner, inner_witness) in &arg.value.taint.0 {
                            out.taint.insert_with(*inner, || prefix_step(inner_witness));
                        }
                        for (field, field_taint) in &arg.value.fields {
                            if made && field_taint.0.iter().all(|(l, _)| l.is_held()) {
                                continue;
                            }
                            let target = out.field_mut(field);
                            for (inner, inner_witness) in &field_taint.0 {
                                if made && inner.is_held() {
                                    continue;
                                }
                                target.insert_with(*inner, || prefix_step(inner_witness));
                            }
                        }
                        for kind in &arg.value.types {
                            out.add_type(kind.clone());
                        }
                        for callee in &arg.value.callables {
                            out.add_callable(callee.clone());
                        }
                        continue;
                    }
                    let projected = self.projection(actuals, arg, index, path, false);
                    for (inner, inner_witness) in &projected.0 {
                        let composed = match *inner {
                            Label::Param {
                                index: inner_index,
                                path: inner_path,
                                ops: inner_ops,
                            } => Some(Label::Param {
                                index: inner_index,
                                path: inner_path,
                                ops: self.e.interner.borrow_mut().concat(inner_ops, ops),
                            }),
                            real => self.e.apply_ops(real, ops),
                        };
                        if let Some(composed) = composed {
                            out.taint
                                .insert_with(composed, || prefix_step(inner_witness));
                        }
                    }
                }
            }
        }
        out
    }

    fn substitute_callee(
        &mut self,
        callee: &Callee,
        actuals: &mut Actuals<'_>,
        step_in: &mut dyn FnMut(&Frame<'e, 'a>, usize) -> Rc<StepData>,
        step_out: &Rc<StepData>,
    ) -> Callee {
        let mut out = callee.clone();
        if let Some(env) = &callee.captured {
            let mut substituted = Env::new();
            for (key, slot) in env.iter() {
                let value =
                    self.substitute(&slot.taint, actuals, step_in, step_out, true);
                let mut slot = slot.clone();
                slot.taint = value.taint;
                for callee in value.callables {
                    slot.add_callable(callee);
                }
                substituted.insert(key.clone(), slot);
                for (field, taint) in value.fields {
                    substituted
                        .entry(bound_path(&format!("{key}{field}")))
                        .or_default()
                        .taint
                        .union(&taint);
                }
            }
            out.captured = Some(Rc::new(substituted));
        }
        if let Some(receiver) = &callee.receiver {
            let receiver = self.substitute_arg(receiver, actuals, step_in, step_out);
            out.receiver = Some(Rc::new(receiver));
        }
        if !callee.bound.is_empty() {
            let values: Vec<ArgVal> = callee
                .bound
                .iter()
                .map(|arg| self.substitute_arg(arg, actuals, step_in, step_out))
                .collect();
            out.bound = Rc::new(values);
        }
        if !callee.bound_keywords.is_empty() {
            let keywords: Vec<(String, ArgVal)> = callee
                .bound_keywords
                .iter()
                .map(|(name, arg)| {
                    (
                        name.clone(),
                        self.substitute_arg(arg, actuals, step_in, step_out),
                    )
                })
                .collect();
            out.bound_keywords = Rc::new(keywords);
        }
        if let Some(dsplat) = &callee.bound_dsplat {
            let dsplat = self.substitute_arg(dsplat, actuals, step_in, step_out);
            out.bound_dsplat = Some(Rc::new(dsplat));
        }
        if !callee.defaults.is_empty() {
            let defaults: Vec<(usize, ArgVal)> = callee
                .defaults
                .iter()
                .map(|(index, arg)| {
                    (*index, self.substitute_arg(arg, actuals, step_in, step_out))
                })
                .collect();
            out.defaults = Rc::new(defaults);
        }
        out
    }

    /// An argument a callable value holds, in the caller's terms. Hidden
    /// cell names belong to the callee's frame and are dropped.
    fn substitute_arg(
        &mut self,
        arg: &ArgVal,
        actuals: &mut Actuals<'_>,
        step_in: &mut dyn FnMut(&Frame<'e, 'a>, usize) -> Rc<StepData>,
        step_out: &Rc<StepData>,
    ) -> ArgVal {
        let mut value =
            self.substitute(&arg.value.taint, actuals, step_in, step_out, true);
        for (field, taint) in &arg.value.fields {
            let substituted = self.substitute(taint, actuals, step_in, step_out, false);
            value.field_mut(field).union(&substituted.all());
        }
        for kind in &arg.value.types {
            value.add_type(kind.clone());
        }
        for callee in &arg.value.callables {
            let callee = self.substitute_callee(callee, actuals, step_in, step_out);
            value.add_callable(callee);
        }
        ArgVal {
            value,
            key: None,
            index: arg.index.clone(),
        }
    }

    /// Whether `receiver` is the bare receiver of a method receiver
    /// sources apply to.
    fn seeded_receiver(&self, receiver: Option<Node<'a>>) -> bool {
        receiver.is_some_and(|receiver| {
            receiver.kind() == "identifier"
                && self.is_self_name(self.text(receiver))
                && self
                    .function
                    .is_some_and(|id| self.e.receiver_seeds.contains_key(&id))
        })
    }

    /// `value` without the labels of receiver sources.
    fn drop_receiver_sources(&self, value: &mut Value) {
        let sources = &self.e.rules.sources;
        let keep = |label: &Label| match label {
            Label::Real { source, .. } => {
                sources[usize::from(*source)].selector.receiver.is_none()
            }
            _ => true,
        };
        value.taint.retain(keep);
        for (_, taint) in &mut value.fields {
            taint.retain(keep);
        }
        value.fields.retain(|(_, taint)| !taint.is_empty());
    }

    /// Whether a JavaScript call is the operand of an `await`.
    fn is_awaited(&self, call: Node<'a>) -> bool {
        self.file.language.is_javascript_family()
            && call
                .parent()
                .is_some_and(|parent| parent.kind() == "await_expression")
    }

    #[allow(clippy::too_many_arguments)]
    fn unknown_call(
        &mut self,
        written: &str,
        method: Option<&'a str>,
        args: &CallArgs,
        callee_value: &Value,
        awaited: bool,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Value {
        if callee_value.holds_param()
            || args
                .receiver
                .as_ref()
                .is_some_and(|receiver| receiver.value.holds_param())
        {
            self.e.invokes.set(true);
            if args.all_taint().holds_real() {
                self.e.exposed.set(true);
            }
        }
        let javascript = self.file.language.is_javascript_family();
        if javascript
            && let Some(value) =
                self.javascript_call(written, method, args, line, entries)
        {
            return value;
        }
        // What an awaited call settles to is an answer: the options it was
        // given (`{ headers, timeout }`) are not in it.
        let answered;
        let args = if awaited {
            let mut own = args.clone();
            for arg in &mut own.positional {
                arg.value
                    .fields
                    .retain(|(field, _)| !field.starts_with('.') && !is_named_key(field));
            }
            answered = own;
            &answered
        } else {
            args
        };
        let leaf = written.rsplit('.').next().unwrap_or(written);
        let class = if javascript {
            None
        } else if self.e.classes.contains(leaf) {
            Some(leaf)
        } else {
            callee_value
                .types
                .iter()
                .find(|kind| is_class_object(kind))
                .map(|kind| class_name(kind))
        };
        if method.is_none()
            && callee_value.callables.is_empty()
            && let Some(class) = class
            && self.e.classes.contains(class)
            && let Some(info) = self
                .e
                .classes
                .mro(class)
                .into_iter()
                .map(|name| &self.e.classes.classes[name])
                .find(|info| info.synthesized)
                .or_else(|| self.e.classes.classes.get(class))
        {
            let mut object = Value::default();
            object.add_type(Rc::from(class));
            if info.typed_dict {
                object.add_type(Rc::from("dict"));
                for (name, arg) in &args.keywords {
                    let field = format!("[\"{name}\"]");
                    object.field_mut(&field).union(&arg.value.taint);
                    for (sub, taint) in &arg.value.fields {
                        object
                            .field_mut(&bound_path(&format!("x{field}{sub}"))[1..])
                            .union(taint);
                    }
                }
                for arg in &args.positional {
                    object.taint.union(&arg.value.taint);
                    for (field, taint) in &arg.value.fields {
                        object.field_mut(field).union(taint);
                    }
                }
            } else if info.synthesized {
                for (index, field) in info.fields.iter().enumerate() {
                    let arg = args.positional.get(index).or_else(|| {
                        args.keywords
                            .iter()
                            .find(|(name, _)| name == field)
                            .map(|(_, arg)| arg)
                    });
                    if let Some(arg) = arg {
                        let taint = arg.value.all();
                        object.field_mut(&format!(".{field}")).union(&taint);
                        // Named tuples alias each field to its index.
                        object.field_mut(&indexed_field(index)).union(&taint);
                        if !self.e.global_sinks.is_empty() && !taint.is_empty() {
                            self.global_sink(
                                &format!("{class}.{field}"),
                                &arg.value,
                                line,
                            );
                        }
                    }
                }
            } else {
                object.taint = args.all_taint();
            }
            return object;
        }
        if let (Some(method), Some(receiver)) = (method, args.receiver.as_ref())
            && let Some(value) = self.container_call(method, receiver, args, line)
        {
            return value;
        }
        let mut result = Value::from_taint(args.all_taint());
        result.taint.union(&callee_value.all());
        let arg_values: Vec<Value> = args
            .positional
            .iter()
            .chain(args.keywords.iter().map(|(_, arg)| arg))
            .chain(&args.dsplat)
            .map(|arg| arg.value.clone())
            .collect();
        if let Some(awaiting) = self.awaiting(&arg_values, line) {
            // Such a callee may await or iterate them: `await gather(...)`.
            result.join(&awaiting);
        }
        let mut callables: Vec<Callee> = args
            .positional
            .iter()
            .chain(args.keywords.iter().map(|(_, arg)| arg))
            .flat_map(|arg| arg.value.callables.iter().cloned())
            .filter(|callee| callee.deferred.is_none())
            .collect();
        if callables.len() > 4 {
            note(Cap::Callables);
            callables.truncate(4);
        }
        if !callables.is_empty() && self.depth >= MAX_INLINE_DEPTH {
            // The callbacks would run inside the unknown callee, too deep to
            // inline: what they return is lost.
            note(Cap::InlineDepth);
        } else if !callables.is_empty() {
            let mut element = Value::default();
            for arg in &args.positional {
                if arg.value.callables.is_empty() {
                    let item = self.element(&arg.value);
                    element.join(&item);
                    element.taint.union(&arg.value.taint);
                }
            }
            let call_args = CallArgs {
                positional: vec![ArgVal {
                    value: element,
                    key: None,
                    index: None,
                }],
                ..CallArgs::default()
            };
            for callee in callables {
                let returned = self.invoke(&callee, None, &call_args, line, entries);
                result.field_mut("[*]").union(&returned.all());
            }
        }
        result
    }

    /// A call of the JavaScript runtime that runs a callback on values only
    /// its receiver holds, or whose result is more exact than all of its
    /// arguments: promises, array iteration and `Object.assign`. `None`
    /// leaves the call to the unknown-call policy.
    fn javascript_call(
        &mut self,
        written: &str,
        method: Option<&'a str>,
        args: &CallArgs,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Option<Value> {
        let first = args.positional.first()?;
        match written {
            "Promise.resolve" | "Promise.all" | "Promise.allSettled" => {
                return Some(first.value.clone());
            }
            "Promise.race" | "Promise.any" => return Some(self.element(&first.value)),
            "Object.assign" => {
                let mut out = first.value.clone();
                for source in &args.positional[1..] {
                    out.join(&Value {
                        types: Vec::new(),
                        callables: Vec::new(),
                        ..source.value.clone()
                    });
                }
                if let Some(key) = &first.key {
                    self.bind_key(key, out.clone(), line, false);
                }
                return Some(out);
            }
            _ => {}
        }
        if self.depth >= MAX_INLINE_DEPTH
            || !first.value.callables.iter().any(|c| c.deferred.is_none())
        {
            return None;
        }
        let method = method?;
        let held = args.receiver.as_ref()?;
        let mut receiver = held.value.clone();
        // A parameter's label on what a call returned (`Object.entries(p)`)
        // says the value came of the parameter, not where in it an element
        // is: read below, it may be anywhere in it. One of a part of the
        // parameter stays on the result, as an unknown call would leave it.
        let mut kept = Taint::default();
        if held.key.is_none() {
            for (label, witness) in &held.value.taint.0 {
                match *label {
                    Label::Param {
                        index,
                        path: 0,
                        ops,
                    } => {
                        receiver.taint.insert(anywhere(index, ops), witness.clone());
                    }
                    Label::Param { .. } => {
                        kept.insert(*label, witness.clone());
                    }
                    Label::Real { .. } => {}
                }
            }
        }
        if method == "then" {
            // The settled value reaches the first callback alone; what the
            // callbacks return is what the new promise yields.
            let mut out = self.run_callback(first, vec![receiver], line, entries);
            if let Some(rejected) = args.positional.get(1) {
                out.join(&self.run_callback(rejected, Vec::new(), line, entries));
            }
            out.taint.union(&kept);
            return Some(out);
        }
        if !runs_on_elements(method) {
            return None;
        }
        let element = self.element(&receiver);
        if matches!(method, "reduce" | "reduceRight") {
            let mut carried = match args.positional.get(1) {
                Some(initial) => initial.value.clone(),
                None => element.clone(),
            };
            // The second round sees what the first one returned.
            for _ in 0..2 {
                let returned = self.run_callback(
                    first,
                    vec![carried.clone(), element.clone()],
                    line,
                    entries,
                );
                if !carried.join(&returned) {
                    break;
                }
            }
            return Some(carried);
        }
        let returned = self.run_callback(
            first,
            vec![element, Value::default(), receiver.clone()],
            line,
            entries,
        );
        if !matches!(method, "map" | "flatMap") {
            let mut out = Value::from_taint(args.all_taint());
            out.field_mut("[*]").union(&returned.all());
            return Some(out);
        }
        let mut out = Value::default();
        out.add_type(Rc::from("list"));
        if method == "flatMap" {
            let item = self.element(&returned);
            out.field_mut("[*]").union(&item.all());
        }
        out.field_mut("[*]").union(&returned.taint);
        out.taint.union(&kept);
        for (field, taint) in &returned.fields {
            out.field_mut(&bound_path(&format!("x[*]{field}"))[1..])
                .union(taint);
        }
        Some(out)
    }

    /// Runs the functions `callback` holds with `values` as arguments, and
    /// joins what they return.
    fn run_callback(
        &mut self,
        callback: &ArgVal,
        values: Vec<Value>,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Value {
        let call_args = CallArgs {
            positional: values
                .into_iter()
                .map(|value| ArgVal {
                    value,
                    key: None,
                    index: None,
                })
                .collect(),
            ..CallArgs::default()
        };
        let mut out = Value::default();
        for (count, callee) in callback
            .value
            .callables
            .iter()
            .filter(|callee| callee.deferred.is_none())
            .enumerate()
        {
            if count == 4 {
                note(Cap::Callables);
                break;
            }
            out.join(&self.invoke(callee, None, &call_args, line, entries));
        }
        out
    }

    /// `new Promise(executor)`: runs the executor and yields what it passes
    /// to `resolve`. What it rejects with never reaches a `then` callback.
    fn new_promise(
        &mut self,
        call: Node<'a>,
        args: &CallArgs,
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Option<Value> {
        let executor = args.positional.first()?;
        if self.depth >= MAX_INLINE_DEPTH || executor.value.callables.is_empty() {
            return None;
        }
        let key = (self.file_id, call.start_byte());
        let mut resolve = Value::default();
        resolve.add_callable(Callee::with_target(Target::Resolve {
            file: key.0,
            site: key.1,
        }));
        // One of the same place still running belongs to a caller.
        let outer = self.e.promises.borrow_mut().insert(key, Value::default());
        self.run_callback(executor, vec![resolve, Value::default()], line, entries);
        let mut promises = self.e.promises.borrow_mut();
        let settled = promises.remove(&key);
        if let Some(outer) = outer {
            promises.insert(key, outer);
        }
        settled
    }

    fn container_call(
        &mut self,
        method: &str,
        receiver: &ArgVal,
        args: &CallArgs,
        line: u32,
    ) -> Option<Value> {
        let first = args.positional.first();
        let first_index = first.and_then(|arg| arg.index.clone());
        match method {
            "append" | "add" | "appendleft" | "insert" | "push" | "put" => {
                let key = receiver.key.as_ref()?;
                let value = args.positional.last()?;
                self.bind_key(
                    &format!("{key}[*]"),
                    Value::from_taint(value.value.all()),
                    line,
                    false,
                );
                Some(Value::default())
            }
            "extend" => {
                let key = receiver.key.as_ref()?;
                let value = first?;
                let element = self.element(&value.value);
                self.bind_key(
                    &format!("{key}[*]"),
                    Value::from_taint(element.all()),
                    line,
                    false,
                );
                Some(Value::default())
            }
            "update" => {
                // Like `dict.update`'s model: a mapping literal updates its keys;
                // any other argument taints the whole receiver.
                let key = receiver.key.as_ref()?;
                if let Some(value) = first {
                    if value.value.types.iter().any(|kind| &**kind == "dict") {
                        for (field, taint) in &value.value.fields {
                            self.bind_key(
                                &format!("{key}{field}"),
                                Value::from_taint(taint.clone()),
                                line,
                                false,
                            );
                        }
                        if !value.value.taint.is_empty() {
                            self.bind_key(
                                &format!("{key}[*]"),
                                Value::from_taint(value.value.taint.clone()),
                                line,
                                false,
                            );
                        }
                    } else if !value.value.is_clean() {
                        self.bind_key(
                            key,
                            Value::from_taint(value.value.all()),
                            line,
                            false,
                        );
                    }
                }
                for (name, value) in &args.keywords {
                    self.bind_key(
                        &format!("{key}[\"{name}\"]"),
                        value.value.clone(),
                        line,
                        false,
                    );
                    if !value.value.is_clean() {
                        self.bind_key(
                            key,
                            Value::from_taint(value.value.all()),
                            line,
                            false,
                        );
                    }
                }
                Some(Value::default())
            }
            "setdefault" => {
                let key = receiver.key.as_ref()?;
                let field = first_index.unwrap_or_else(|| "[*]".to_string());
                if let Some(value) = args.positional.get(1) {
                    self.bind_key(
                        &format!("{key}{field}"),
                        Value::from_taint(value.value.all()),
                        line,
                        false,
                    );
                }
                let current = self.project_value(&receiver.value, &field);
                Some(current)
            }
            "get" | "pop" => {
                let mut value = match &first_index {
                    Some(field) => self.project_value(&receiver.value, field),
                    None => self.any_index(&receiver.value),
                };
                if let Some(default) = args.positional.get(1) {
                    value.join(&default.value);
                }
                if let Some(key) = &receiver.key {
                    let index = first_index.as_deref().unwrap_or("[*]");
                    value.join(&self.registered(&format!("{key}{index}")));
                }
                if method == "pop"
                    && let (Some(key), Some(field)) = (&receiver.key, &first_index)
                {
                    self.bind_key(&format!("{key}{field}"), Value::default(), line, true);
                }
                Some(value)
            }
            "keys" => {
                let mut value = Value::default();
                let mut keys = receiver.value.taint.clone();
                for (field, taint) in &receiver.value.fields {
                    if field.starts_with("[**keys]") {
                        keys.union(taint);
                    }
                }
                value.field_mut("[*]").union(&keys);
                Some(value)
            }
            "values" => {
                let element = self.element(&Value {
                    types: Vec::new(),
                    ..receiver.value.clone()
                });
                let mut value = Value::default();
                value.field_mut("[*]").union(&element.all());
                Some(value)
            }
            "items" => {
                let mut keys = receiver.value.taint.clone();
                let mut values = receiver.value.taint.clone();
                for (field, taint) in &receiver.value.fields {
                    if field.starts_with("[**keys]") {
                        keys.union(taint);
                    } else if field.starts_with('[') {
                        values.union(taint);
                    }
                }
                let mut value = Value::default();
                value.field_mut("[*][0]").union(&keys);
                value.field_mut("[*][1]").union(&values);
                Some(value)
            }
            "copy" => Some(receiver.value.clone()),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn special_call(
        &mut self,
        written: &str,
        method: Option<&'a str>,
        receiver_node: Option<Node<'a>>,
        args: &CallArgs,
        graph_targets: &[CallableId],
        line: u32,
        entries: &mut Vec<Entry>,
    ) -> Option<Value> {
        let literal_rules =
            !self.e.literal_sinks.is_empty() || !self.e.literal_sources.is_empty();
        if method == Some("format")
            && literal_rules
            && let Some(receiver) = receiver_node
            && matches!(receiver.kind(), "string" | "concatenated_string")
        {
            let mut parts = Vec::new();
            self.string_parts(receiver, &mut parts, true);
            let template = template_text(&parts);
            for arg in &args.positional {
                parts.push(Part::Value(arg.value.clone()));
            }
            for (_, arg) in &args.keywords {
                parts.push(Part::Value(arg.value.clone()));
            }
            return Some(self.eval_template(parts, line, Some(template)));
        }
        if !graph_targets.is_empty() {
            return None;
        }
        if method == Some("format")
            && literal_rules
            && let Some(receiver) = &args.receiver
            && !receiver
                .value
                .types
                .iter()
                .any(|kind| self.e.classes.contains(kind))
        {
            // `str.format` on a string held in a variable.
            let mut parts = vec![Part::Value(receiver.value.clone())];
            let literal = |arg: &ArgVal| {
                arg.index
                    .as_deref()
                    .and_then(|index| index.strip_prefix("[\"")?.strip_suffix("\"]"))
                    .map(str::to_string)
            };
            for arg in args
                .positional
                .iter()
                .chain(args.keywords.iter().map(|(_, arg)| arg))
            {
                parts.push(match literal(arg) {
                    Some(text) => Part::Text(text),
                    None => Part::Value(arg.value.clone()),
                });
            }
            return Some(self.eval_parts(parts, line));
        }
        let leaf = written.rsplit('.').next().unwrap_or(written);
        match written {
            "partial" | "functools.partial" => {
                let first = args.positional.first()?;
                let mut value = Value::default();
                for callee in &first.value.callables {
                    let mut partial = callee.clone();
                    let mut bound: Vec<ArgVal> = partial.bound.iter().cloned().collect();
                    bound.extend(args.positional.iter().skip(1).cloned());
                    let mut keywords: Vec<(String, ArgVal)> =
                        partial.bound_keywords.iter().cloned().collect();
                    keywords.extend(args.keywords.iter().cloned());
                    partial.bound = Rc::new(bound);
                    partial.bound_keywords = Rc::new(keywords);
                    value.add_callable(partial);
                }
                if value.callables.is_empty() {
                    value.taint = args.all_taint();
                }
                return Some(value);
            }
            "getattr" => {
                let object = args.positional.first()?;
                let name = args.positional.get(1)?.index.as_ref()?;
                let name = name.strip_prefix("[\"")?.strip_suffix("\"]")?;
                let mut value = match &object.key {
                    Some(key) => {
                        self.lookup(&format!("{key}.{name}")).unwrap_or_else(|| {
                            self.project_value(&object.value, &format!(".{name}"))
                        })
                    }
                    None => self.project_value(&object.value, &format!(".{name}")),
                };
                let mut getters = Vec::new();
                for kind in &object.value.types {
                    for method in self.e.classes.dispatch(kind, name, false) {
                        if self.e.functions.get(&method).is_some_and(is_property) {
                            if !getters.contains(&method) {
                                getters.push(method);
                            }
                        } else {
                            let mut callee = Callee::function(method);
                            callee.receiver = Some(Rc::new(object.clone()));
                            value.add_callable(callee);
                        }
                    }
                }
                for getter in getters {
                    let returned = self.invoke(
                        &Callee::function(getter),
                        Some(object.clone()),
                        &CallArgs::default(),
                        line,
                        entries,
                    );
                    value.join(&returned);
                }
                if let Some(default) = args.positional.get(2) {
                    value.join(&default.value);
                }
                return Some(value);
            }
            "setattr" => {
                let object = args.positional.first()?;
                let name = args.positional.get(1)?.index.as_ref()?;
                let name = name.strip_prefix("[\"")?.strip_suffix("\"]")?;
                let value = args.positional.get(2)?;
                if let Some(key) = &object.key {
                    self.bind_key(
                        &format!("{key}.{name}"),
                        value.value.clone(),
                        line,
                        true,
                    );
                }
                return Some(Value::default());
            }
            "type" if args.positional.len() == 1 => {
                let mut value = Value::default();
                for kind in &args.positional[0].value.types {
                    if self.e.classes.contains(kind) {
                        value.add_type(Rc::from(format!("class:{}", class_name(kind))));
                    }
                }
                return Some(value);
            }
            "locals" | "vars" if args.positional.is_empty() => {
                let mut value = Value::default();
                value.add_type(Rc::from("dict"));
                let roots: BTreeSet<String> = self
                    .env
                    .keys()
                    .map(|key| access_root_and_suffix(key).0.to_string())
                    .filter(|root| !root.starts_with('$'))
                    .collect();
                for root in roots {
                    if let Some(local) = self.lookup(&root) {
                        let taint = local.all();
                        if !taint.is_empty() {
                            value.field_mut(&format!("[\"{root}\"]")).union(&taint);
                        }
                    }
                }
                return Some(value);
            }
            "str" | "repr" | "format" | "ascii" => {
                let first = args.positional.first()?;
                if first.value.types.is_empty() {
                    return None;
                }
                let methods: &[&str] = match written {
                    "repr" | "ascii" => &["__repr__"],
                    "format" => &["__format__", "__str__", "__repr__"],
                    _ => &["__str__", "__repr__"],
                };
                return Some(self.stringify(first.value.clone(), methods, line));
            }
            _ => {}
        }
        if matches!(leaf, "Process" | "Thread")
            && let Some((_, target)) =
                args.keywords.iter().find(|(name, _)| name == "target")
            && !target.value.callables.is_empty()
        {
            let mut call_args = CallArgs::default();
            if let Some((_, tuple)) =
                args.keywords.iter().find(|(name, _)| name == "args")
            {
                let mut index = 0;
                while index < MAX_INDEXED {
                    let field = format!("[{index}]");
                    if !tuple
                        .value
                        .fields
                        .iter()
                        .any(|(candidate, _)| *candidate == field)
                    {
                        break;
                    }
                    let item = self.project_value(&tuple.value, &field);
                    call_args.positional.push(ArgVal {
                        value: item,
                        key: None,
                        index: None,
                    });
                    index += 1;
                }
                let covered = index;
                if index == 0
                    || tuple.value.fields.iter().any(|(field, _)| {
                        let first = path_segments(field).first().copied().unwrap_or("");
                        first.starts_with('[')
                            && first
                                .strip_prefix('[')
                                .and_then(|rest| rest.strip_suffix(']'))
                                .and_then(|index| index.parse::<usize>().ok())
                                .is_none_or(|index| index >= covered)
                    })
                {
                    // Arguments past the indexed ones (or all of them, when
                    // none is indexed) arrive with unknown positions.
                    let element = self.element(&tuple.value);
                    call_args.splat = Some(call_args.positional.len());
                    call_args.positional.push(ArgVal {
                        value: element,
                        key: None,
                        index: None,
                    });
                }
            }
            if let Some((_, kwargs)) =
                args.keywords.iter().find(|(name, _)| name == "kwargs")
            {
                call_args.dsplat = Some(ArgVal {
                    value: kwargs.value.clone(),
                    key: None,
                    index: None,
                });
            }
            let target = target.value.clone();
            self.call_value(&target, &call_args, line, entries);
            return Some(Value::default());
        }
        None
    }

    // -- sinks -------------------------------------------------------------

    /// Reports a finding here, or at the outermost inlining call site when
    /// the source entered this inlined body from its caller.
    fn report(&self, rule: u16, label: Label, sink: u16, line: u32, witness: &Witness) {
        if let Some((name, path, site_line)) = &self.site
            && witness_root(witness).is_none_or(|(callable, _, _)| callable != self.name)
        {
            self.e
                .report(rule, label, sink, name, path, *site_line, witness);
        } else {
            self.e
                .report(rule, label, sink, &self.name, &self.path, line, witness);
        }
    }

    fn resolve_entries(&mut self, line: u32, entries: Vec<Entry>) {
        if entries.is_empty() {
            return;
        }
        let mut groups: BTreeMap<(u16, u32), [Vec<Side>; 2]> = BTreeMap::new();
        for entry in entries {
            let mut side = Side {
                position: entry.position,
                sink: entry.sink,
                real: None,
                pseudo: Vec::new(),
            };
            for (label, witness) in &entry.taint.0 {
                match *label {
                    Label::Real { rule, partner, .. } => {
                        if rule != entry.rule || partner != entry.partner {
                            continue;
                        }
                        let Some(label) = self.e.apply_ops(*label, entry.ops) else {
                            continue;
                        };
                        if !self.e.complete(label) {
                            continue;
                        }
                        let witness = witness_concat(witness, &entry.witness);
                        match entry.mode {
                            Mode::Full | Mode::Triggered => {
                                self.report(rule, label, entry.sink, line, &witness)
                            }
                            Mode::Partial(_) => {
                                if side.real.is_none() {
                                    side.real = Some((label, witness));
                                }
                            }
                        }
                    }
                    Label::Param { index, path, ops } => {
                        let ops = self.e.interner.borrow_mut().concat(ops, entry.ops);
                        let witness = witness_concat(witness, &entry.witness);
                        match entry.mode {
                            Mode::Full | Mode::Triggered => {
                                self.out.add_hit(Hit {
                                    key: HitKey {
                                        param: index,
                                        path,
                                        ops,
                                        rule: entry.rule,
                                        sink: entry.sink,
                                        partner: entry.partner,
                                        mode: entry.mode,
                                    },
                                    witness,
                                });
                            }
                            Mode::Partial(_) => {
                                side.pseudo.push((index, path, ops, witness))
                            }
                        }
                    }
                }
            }
            if let Mode::Partial(group) = entry.mode
                && (side.real.is_some() || !side.pseudo.is_empty())
            {
                groups.entry((entry.rule, group)).or_default()
                    [usize::from(entry.partner)]
                .push(side);
            }
        }
        for ((rule, group), sides) in groups {
            let [primary, partner] = &sides;
            let mut reported = false;
            'pairs: for left in primary {
                let Some((label, left_witness)) = &left.real else {
                    continue;
                };
                for right in partner {
                    if right.position == left.position {
                        continue;
                    }
                    if let Some((_, right_witness)) = &right.real {
                        let witness = witness_concat(right_witness, left_witness);
                        self.report(rule, *label, left.sink, line, &witness);
                        reported = true;
                        break 'pairs;
                    }
                }
            }
            if reported {
                continue;
            }
            for (real_sides, pseudo_sides, pseudo_partner) in
                [(primary, partner, true), (partner, primary, false)]
            {
                for left in real_sides {
                    let Some((_, left_witness)) = &left.real else {
                        continue;
                    };
                    for right in pseudo_sides {
                        if right.position == left.position {
                            continue;
                        }
                        for (index, path, ops, witness) in &right.pseudo {
                            self.out.add_hit(Hit {
                                key: HitKey {
                                    param: *index,
                                    path: *path,
                                    ops: *ops,
                                    rule,
                                    sink: right.sink,
                                    partner: pseudo_partner,
                                    mode: Mode::Triggered,
                                },
                                witness: witness_concat(left_witness, witness),
                            });
                        }
                    }
                }
            }
            if primary.iter().any(|side| !side.pseudo.is_empty())
                && partner.iter().any(|side| !side.pseudo.is_empty())
            {
                let fresh = self.e.group(self.unit, line, group);
                for (position, sides) in [primary, partner].into_iter().enumerate() {
                    for side in sides {
                        for (index, path, ops, witness) in &side.pseudo {
                            self.out.add_hit(Hit {
                                key: HitKey {
                                    param: *index,
                                    path: *path,
                                    ops: *ops,
                                    rule,
                                    sink: side.sink,
                                    partner: position == 1,
                                    mode: Mode::Partial(fresh),
                                },
                                witness: witness.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
}

fn bind_args(
    specs: &[ParamSpec],
    receiver: Option<ArgVal>,
    positional: &[ArgVal],
    keywords: &[(String, ArgVal)],
    dsplat: Option<&Value>,
    splat: Option<usize>,
) -> Vec<Option<ArgVal>> {
    let mut out: Vec<Option<ArgVal>> = vec![None; specs.len()];
    let mut next = 0;
    if let Some(receiver) = receiver {
        if !specs.is_empty() {
            out[0] = Some(receiver);
        }
        next = 1;
    }
    let first_free = next;
    let mut extra = Vec::new();
    let mut slot_of = Vec::with_capacity(positional.len());
    for arg in positional {
        match specs.get(next) {
            Some(spec) if spec.kind == ParamKind::Normal => {
                out[next] = Some(arg.clone());
                slot_of.push(Some(next));
                next += 1;
            }
            _ => {
                extra.push(arg);
                slot_of.push(None);
            }
        }
    }
    // Parameters a `*iterable` of unknown length only may fill: a keyword or
    // `**mapping` argument may still supply them.
    let mut maybe_splat = vec![false; specs.len()];
    if let Some(splat) = splat
        && let Some(element) = positional.get(splat)
    {
        // The splat may fill any later parameter, and the arguments written
        // after it may land later than they appear.
        for slot in slot_of.iter().skip(splat + 1).flatten() {
            if let Some(arg) = out[*slot].as_mut() {
                arg.value.join(&element.value);
                arg.key = None;
            }
        }
        for (index, spec) in specs.iter().enumerate().skip(next) {
            if spec.kind == ParamKind::Normal && out[index].is_none() {
                out[index] = Some(element.clone());
                maybe_splat[index] = true;
            }
        }
    }
    if let Some(variadic) = specs
        .iter()
        .position(|spec| spec.kind == ParamKind::VarArgs)
        && !extra.is_empty()
    {
        let mut value = Value::default();
        value.add_type(Rc::from("tuple"));
        for (index, arg) in extra.iter().enumerate() {
            let field = if index < MAX_INDEXED {
                format!("[{index}]")
            } else {
                note(Cap::Indexed);
                "[*]".to_string()
            };
            value.field_mut(&field).union(&arg.value.all());
        }
        out[variadic] = Some(ArgVal {
            value,
            key: None,
            index: None,
        });
    }
    let mut rest = Value::default();
    for (name, arg) in keywords {
        match specs
            .iter()
            .position(|spec| spec.kind == ParamKind::Normal && spec.name == *name)
        {
            Some(index) => out[index] = Some(arg.clone()),
            None => {
                rest.field_mut(&format!("[\"{name}\"]"))
                    .union(&arg.value.all());
            }
        }
    }
    if let Some(dsplat) = dsplat {
        for (index, spec) in specs.iter().enumerate().skip(first_free) {
            if spec.kind != ParamKind::Normal
                || (out[index].is_some() && !maybe_splat[index])
            {
                continue;
            }
            let field = format!("[\"{}\"]", spec.name);
            let mut taint = dsplat.taint.clone();
            if let Some((_, field_taint)) = dsplat
                .fields
                .iter()
                .find(|(candidate, _)| *candidate == field)
            {
                taint.union(field_taint);
            }
            if !taint.is_empty() {
                let mut value = Value::from_taint(taint);
                if let Some(splatted) = out[index].take() {
                    value.join(&splatted.value);
                }
                out[index] = Some(ArgVal {
                    value,
                    key: None,
                    index: None,
                });
            }
        }
        rest.join(dsplat);
    }
    if let Some(kwargs) = specs.iter().position(|spec| spec.kind == ParamKind::KwArgs)
        && (!rest.is_clean() || !rest.fields.is_empty())
    {
        rest.add_type(Rc::from("dict"));
        out[kwargs] = Some(ArgVal {
            value: rest,
            key: None,
            index: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_overflow_widens_parameter_paths() {
        take_cap_events();
        let mut taint = Taint::default();
        for path in (1..=(MAX_LABELS as u32 + 1)).map(|path| path * 2) {
            assert!(taint.insert(
                Label::Param {
                    index: 2,
                    path,
                    ops: 3,
                },
                None,
            ));
        }

        assert_eq!(taint.0.len(), 1);
        assert_eq!(taint.0[0].0, anywhere(2, 3));
        let events = take_cap_events();
        assert_eq!(events.counts[Cap::Labels as usize], 0);
        assert_eq!(events.counts[Cap::LabelsWidened as usize], 1);
    }

    #[test]
    fn hit_overflow_widens_parameter_paths() {
        take_cap_events();
        let mut summary = Summary::default();
        for path in 1..=(MAX_HITS as u32 + 1) {
            assert!(summary.add_hit(Hit {
                key: HitKey {
                    param: 2,
                    path,
                    ops: 3,
                    rule: 4,
                    sink: 5,
                    partner: false,
                    mode: Mode::Full,
                },
                witness: None,
            }));
        }

        assert_eq!(summary.hits.len(), 1);
        assert_eq!(summary.hits[0].key.path, 0);
        let events = take_cap_events();
        assert_eq!(events.counts[Cap::Hits as usize], 0);
        assert_eq!(events.counts[Cap::HitsWidened as usize], 1);
    }

    #[test]
    fn mutation_overflow_widens_parameter_suffixes() {
        take_cap_events();
        let mut summary = Summary::default();
        let mut taint = Taint::default();
        assert!(taint.insert(
            Label::Param {
                index: 7,
                path: 0,
                ops: 0,
            },
            None,
        ));
        for suffix in 0..=MAX_MUTATIONS {
            assert!(summary.add_mutation(2, &format!(".field{suffix}"), &taint));
        }

        assert_eq!(summary.mutations.len(), 1);
        assert_eq!(summary.mutations[0].0, 2);
        assert!(summary.mutations[0].1.is_empty());
        assert!(summary.widened_mutations.contains(&2));
        let events = take_cap_events();
        assert_eq!(events.counts[Cap::Mutations as usize], 0);
        assert_eq!(events.counts[Cap::MutationsWidened as usize], 1);
    }

    #[test]
    fn extending_saturated_path_widens_to_its_first_segment() {
        take_cap_events();
        let mut interner = Interner::new();
        let base_suffix = interner.suffix_id(".one.two.three.four");
        let base = interner.join_suffix(0, base_suffix);
        assert_eq!(&*interner.path_str(base), ".one.two.three.four");
        let suffix_id = interner.suffix_id(".five");

        let widened = interner.join_suffix(base, suffix_id);
        assert_ne!(widened, ALL_PATH);
        assert_eq!(&*interner.path_str(widened), ".one");
        let paths = interner.paths.len();
        assert_eq!(interner.join_suffix(base, suffix_id), widened);
        assert_eq!(interner.paths.len(), paths);
        let events = take_cap_events();
        assert_eq!(events.counts[Cap::PathDepth as usize], 1);
    }

    #[test]
    fn inline_budget_keys_are_file_and_exact_site_not_line() {
        let rules = RuleSet::load(&["a$".into()], &["b$".into()], &[], None).unwrap();
        let graph = Graph::new();
        let files = HashMap::new();
        let functions = HashMap::new();
        let edges = HashMap::new();
        let engine = Engine::new(&graph, &files, &functions, &edges, &rules);
        assert!(engine.inferred.is_empty());
        let file = FileId::new(1);
        // First evaluation of a callee expression is free; a repeat of the
        // same byte is budgeted.
        assert!(engine.spend_inline(file, 100));
        assert!(!engine.spend_inline(file, 100));
        // A sibling call later on the same line is a distinct site.
        assert!(engine.spend_inline(file, 140));
        // The same byte offset in another file is also distinct.
        assert!(engine.spend_inline(FileId::new(2), 100));
    }

    #[test]
    fn path_bound_counts_bracket_contents_as_one_segment() {
        assert_eq!(
            bound_path("root.one[\"two.three\"].four.five.six"),
            "root.one[\"two.three\"].four.five"
        );
    }

    #[test]
    fn cap_examples_name_the_callable_and_keep_same_line_sites_apart() {
        take_cap_events();
        note(Cap::Labels);
        let unknown = take_cap_events();
        let labels = Cap::Labels as usize;
        assert_eq!(unknown.counts[labels], 1);
        assert!(unknown.callables[labels].is_empty());
        assert!(unknown.sites[labels].is_empty());

        let guard = CapGuard::enter(Rc::from("pkg.main"), Rc::from("app.py"));
        set_cap_site(7, 10);
        note(Cap::Labels);
        // A second call on the same line is a distinct site.
        set_cap_site(7, 40);
        note(Cap::Labels);
        // A repeat of one site is not an example twice, and examples are
        // bounded.
        note(Cap::Labels);
        for byte in [70, 90, 110] {
            set_cap_site(7, byte);
            note(Cap::Labels);
        }
        drop(guard);
        // Leaving the frame goes back to unknown scope.
        note(Cap::Labels);

        let events = take_cap_events();
        assert_eq!(events.counts[labels], 7);
        assert_eq!(events.callables[labels].len(), 1);
        assert_eq!(&*events.callables[labels][0], "pkg.main");
        assert_eq!(
            events.sites[labels]
                .iter()
                .map(|site| (site.line, site.byte))
                .collect::<Vec<_>>(),
            [(7, 10), (7, 40), (7, 70)]
        );
        assert_eq!(&*events.sites[labels][0].path, "app.py");
        assert!(events.callables[Cap::Types as usize].is_empty());
    }

    #[test]
    fn take_cap_events_clears_scope_left_behind() {
        take_cap_events();
        let _guard = CapGuard::enter(Rc::from("pkg.main"), Rc::from("app.py"));
        set_cap_site(3, 5);
        note(Cap::Hits);
        take_cap_events();
        note(Cap::Hits);
        let events = take_cap_events();
        assert!(events.callables[Cap::Hits as usize].is_empty());
        assert!(events.sites[Cap::Hits as usize].is_empty());
    }
}
