//! R plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, RAlias, RBound, RClass, RClassKind,
    RDispatch, RDispatchKind, RFacts, RField, RefRecord, ids::FileId,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct RPlugin;

impl LanguagePlugin for RPlugin {
    fn id(&self) -> &'static str {
        "r"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".r", ".R", ".Rmd", ".rmd", ".qmd"]
    }
    /// An R Markdown or Quarto document is prose around ```` ```{r} ````
    /// chunks: the grammar reads only the chunks, every other line blanked
    /// to spaces so offsets and line numbers stay the file's own.
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        r_chunks_only(source)
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            value_refs: true,
            ..Default::default()
        }
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["Rscript"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_r::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "r");
        let has = |t: &[u8]| source.windows(t.len()).any(|w| w == t);
        let mut w = RWalker {
            source,
            facts: &mut facts,
            r: RFacts::default(),
            values: ctx.reference_sites,
            constructs: has(b"new("),
            scopes: vec![Scope {
                at: usize::MAX,
                end: source.len(),
                name: None,
                writes: BTreeMap::new(),
            }],
            data: HashMap::new(),
            published: false,
            class_variable: None,
        };
        if w.values {
            w.collect_data(tree.root_node());
        }
        w.walk(tree.root_node());
        w.finish();
        facts
    }
}

struct RWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    r: RFacts,
    /// Record functions named as values.
    values: bool,
    /// The file constructs an object somewhere (`$new(`): what names hold
    /// is worth recording.
    constructs: bool,
    /// What each function around the walk is called; `None` for one with
    /// no name. Never empty: the file's own level comes first.
    scopes: Vec<Scope>,
    /// The names bound to data, per function by its first byte (the file's
    /// under `usize::MAX`): only for [`Self::values`].
    data: HashMap<usize, HashSet<String>>,
    /// The comments right above the statement being walked publish it.
    published: bool,
    /// The variable the class made by the call at this byte is assigned to.
    class_variable: Option<(usize, String)>,
}

struct Scope {
    /// The first byte of the function; `usize::MAX` for the file.
    at: usize,
    end: usize,
    name: Option<String>,
    /// How often each name is written, and the class it is built with.
    writes: BTreeMap<String, (u32, String)>,
}

/// The function a call runs, as written.
enum Callee {
    /// `f`, `` `f` ``, `"f"`, `(f)`.
    Bare(String),
    /// `pkg::f`, `pkg:::f`.
    In(String, String),
    /// `x$m`, `x[["m"]]`.
    Member(String, String),
}

/// R functions recorded as calls only where the tree defines one of the
/// name: every file calls them hundreds of times.
const UBIQUITOUS: &[&str] = &[
    "print",
    "cat",
    "paste",
    "paste0",
    "c",
    "list",
    "data.frame",
    "matrix",
    "vector",
    "length",
    "nrow",
    "ncol",
    "names",
    "class",
    "is.null",
    "is.na",
    "stop",
    "warning",
    "message",
];

/// Whether a bare call of `name` is dropped unless the tree defines it: a
/// ubiquitous function, an operator, a replacement function.
fn needs_definition(name: &str) -> bool {
    UBIQUITOUS.contains(&name)
        || name.ends_with("<-")
        || (name.len() > 2 && name.starts_with('%') && name.ends_with('%'))
}

/// A name without the backticks or quotes it is written in.
fn plain_name(text: &str) -> &str {
    let t = text.trim();
    for q in ['`', '"', '\''] {
        if let Some(inner) = t.strip_prefix(q).and_then(|t| t.strip_suffix(q)) {
            return inner;
        }
    }
    t
}

fn unparenthesized(mut n: Node) -> Node {
    while n.kind() == "parenthesized_expression" {
        match n.child_by_field_name("body") {
            Some(b) => n = b,
            None => break,
        }
    }
    n
}

/// The functions a value may be: the one it is, or that of either branch
/// of an `if`; none when a branch is anything else.
fn function_values<'t>(value: Node<'t>, out: &mut Vec<Node<'t>>) -> bool {
    let v = unparenthesized(value);
    match v.kind() {
        "function_definition" => {
            out.push(v);
            true
        }
        "braced_expression" if v.named_child_count() == 1 => {
            v.named_child(0).is_some_and(|b| function_values(b, out))
        }
        "if_statement" => {
            let branch = |f: &str| v.child_by_field_name(f);
            match (branch("consequence"), branch("alternative")) {
                (Some(a), Some(b)) => function_values(a, out) && function_values(b, out),
                _ => false,
            }
        }
        _ => false,
    }
}

impl<'a> RWalker<'a> {
    fn text<'t>(&self, n: Node<'t>) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn operator(&self, n: Node) -> &'a str {
        n.child_by_field_name("operator")
            .map_or("", |o| self.text(o))
    }

    /// The text of a string literal, or the name an identifier is.
    fn name(&self, n: Node) -> Option<String> {
        matches!(n.kind(), "identifier" | "string")
            .then(|| plain_name(self.text(n)).to_string())
            .filter(|s| !s.is_empty())
    }

    fn string(&self, n: Node) -> Option<String> {
        (n.kind() == "string").then(|| self.name(n)).flatten()
    }

    /// The arguments of a call: name (empty when positional) and value.
    fn arguments<'t>(&self, call: Node<'t>) -> Vec<(String, Node<'t>)> {
        let Some(args) = call.child_by_field_name("arguments") else {
            return Vec::new();
        };
        let mut c = args.walk();
        args.children_by_field_name("argument", &mut c)
            .filter_map(|a| {
                let name = a
                    .child_by_field_name("name")
                    .map_or(String::new(), |n| plain_name(self.text(n)).to_string());
                Some((name, a.child_by_field_name("value")?))
            })
            .collect()
    }

    fn callee(&self, function: Node) -> Option<Callee> {
        let f = unparenthesized(function);
        match f.kind() {
            "identifier" | "string" => self.name(f).map(Callee::Bare),
            // `return`, `next`, `break` are keywords here.
            "namespace_operator" => {
                let pkg = f.child_by_field_name("lhs")?;
                let name = f.child_by_field_name("rhs")?;
                Some(Callee::In(self.name(pkg)?, self.name(name)?))
            }
            "extract_operator" if self.operator(f) == "$" => {
                let of = f.child_by_field_name("lhs")?;
                let name = f.child_by_field_name("rhs")?;
                Some(Callee::Member(self.text(of).to_string(), self.name(name)?))
            }
            "subset2" => {
                let of = f.child_by_field_name("function")?;
                let args = self.arguments(f);
                let [(_, key)] = args.as_slice() else {
                    return None;
                };
                Some(Callee::Member(
                    self.text(of).to_string(),
                    self.string(*key)?,
                ))
            }
            _ => None,
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "binary_operator" => return self.binary(node),
            "call" => self.call(node),
            "function_definition" => return self.function(node),
            _ => {}
        }
        self.walk_children(node);
    }

    fn walk_children(&mut self, node: Node) {
        let program = node.kind() == "program";
        let mut published = false;
        let mut plumbed = false;
        let mut c = node.walk();
        if !c.goto_first_child() {
            return;
        }
        loop {
            let child = c.node();
            if child.kind() == "comment" {
                let text = self.text(child);
                plumbed |= text.starts_with("#*");
                published |= text.starts_with("#'")
                    && text
                        .split_whitespace()
                        .any(|w| w.starts_with("@export") && w != "@exportPattern");
            } else {
                if program
                    && child.kind() == "function_definition"
                    && (plumbed || is_last_statement(child))
                {
                    // plumber's annotated handler, and the server function
                    // a `server.R` ends in.
                    let line = child.start_position().row + 1;
                    let i = self.define(
                        format!("handler_at_{line}"),
                        child,
                        Place::File,
                        DefVariant::NamedClosure,
                    );
                    self.facts.definitions[i]
                        .attributes
                        .push("synthetic".to_string());
                    self.r.published.push(child.start_byte() as u32);
                }
                self.published = published || plumbed;
                (published, plumbed) = (false, false);
                self.walk(child);
                self.published = false;
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
    }

    fn function(&mut self, node: Node) {
        let name = self
            .facts
            .definitions
            .last()
            .filter(|d| {
                d.start_byte as usize <= node.start_byte()
                    && d.end_byte as usize >= node.end_byte()
                    && self.scopes.last().is_none_or(|s| {
                        s.at == usize::MAX || s.at < d.start_byte as usize
                    })
            })
            .map(|d| d.simple_name.clone());
        self.scopes.push(Scope {
            at: node.start_byte(),
            end: node.end_byte(),
            name,
            writes: BTreeMap::new(),
        });
        if let Some(ps) = node.child_by_field_name("parameters") {
            let mut c = ps.walk();
            let ps: Vec<Node> = ps.children_by_field_name("parameter", &mut c).collect();
            for p in ps {
                if self.constructs
                    && let Some(n) = p.child_by_field_name("name")
                {
                    self.write(
                        plain_name(self.text(n)).to_string(),
                        String::new(),
                        false,
                    );
                }
                if let Some(d) = p.child_by_field_name("default") {
                    self.value(d);
                }
            }
        }
        if self.values
            && let Some(b) = node.child_by_field_name("body")
        {
            self.returned(b);
        }
        self.walk_children(node);
        self.close_scope();
    }

    /// The value a function's body ends in, where it names one.
    fn returned(&mut self, n: Node) {
        match n.kind() {
            "braced_expression" => {
                let last = n.named_child_count().checked_sub(1);
                if let Some(l) = last.and_then(|i| n.named_child(i as u32)) {
                    self.returned(l);
                }
            }
            "if_statement" => {
                for f in ["consequence", "alternative"] {
                    if let Some(b) = n.child_by_field_name(f) {
                        self.returned(b);
                    }
                }
            }
            _ => self.value(n),
        }
    }

    fn close_scope(&mut self) {
        let Some(s) = self.scopes.pop() else { return };
        let (start, end) = match s.at {
            usize::MAX => (0, self.source.len()),
            at => (at, s.end),
        };
        for (name, (writes, class)) in s.writes {
            self.r.bound.push(RBound {
                name,
                class: if writes == 1 { class } else { String::new() },
                start_byte: start as u32,
                end_byte: end as u32,
            });
        }
    }

    /// `name` is given a value: a `class` it constructs, or anything else.
    /// `outer`: by `<<-`, which writes the variable of a scope further out.
    fn write(&mut self, name: String, class: String, outer: bool) {
        let n = self.scopes.len();
        let at = if outer && n > 1 {
            self.scopes[..n - 1]
                .iter()
                .rposition(|s| s.writes.contains_key(&name))
                .unwrap_or(0)
        } else {
            n - 1
        };
        let e = self.scopes[at]
            .writes
            .entry(name)
            .or_insert((0, String::new()));
        e.0 += 1;
        e.1 = class;
    }

    /// The class `C$new(…)` or `new("C", …)` makes.
    fn constructed(&self, value: Node) -> Option<String> {
        let v = unparenthesized(value);
        if v.kind() != "call" {
            return None;
        }
        match self.callee(v.child_by_field_name("function")?)? {
            Callee::Member(class, new) if new == "new" => Some(class),
            Callee::Bare(new) if new == "new" => {
                self.string(self.arguments(v).first()?.1)
            }
            _ => None,
        }
    }

    /// Records a function under `name`; returns its index.
    fn define(
        &mut self,
        name: String,
        node: Node,
        place: Place,
        variant: DefVariant,
    ) -> usize {
        let start = node.start_byte() as u32;
        if place.at_file_level() {
            self.facts.module_level_defs.push(start);
        }
        let simple = match variant {
            DefVariant::InherentMethod => {
                name.rsplit_once('$').map_or(name.as_str(), |(_, m)| m)
            }
            _ => name.as_str(),
        };
        self.facts.definitions.push(DefRecord {
            conditional: place.conditional(),
            simple_name: simple.to_string(),
            qualified_name: name.replacen('$', ".", usize::from(simple != name)),
            variant,
            start_line: node.start_position().row as u32 + 1,
            end_line: node.end_position().row as u32 + 1,
            start_byte: start,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            nested_in: (place.inside() && variant == DefVariant::FreeFunction)
                .then(|| visible_in(node))
                .flatten(),
            ..Default::default()
        });
        self.facts.definitions.len() - 1
    }

    fn publish(&mut self, node: Node, published: bool) {
        if published {
            self.r.published.push(node.start_byte() as u32);
        }
    }

    fn binary(&mut self, node: Node) {
        let (Some(lhs), Some(rhs)) = (
            node.child_by_field_name("lhs"),
            node.child_by_field_name("rhs"),
        ) else {
            return self.walk_children(node);
        };
        let op = self.operator(node);
        match op {
            "<-" | "<<-" | "=" => self.assign(node, lhs, rhs, op == "<<-"),
            "->" | "->>" => self.assign(node, rhs, lhs, op == "->>"),
            _ => {
                if op.starts_with('%') {
                    if cgg_core::stdlib::R_CALLING_PIPES.contains(&op)
                        && matches!(
                            rhs.kind(),
                            "identifier" | "namespace_operator" | "extract_operator"
                        )
                        && let Some(callee) = self.callee(rhs)
                    {
                        self.refer(callee, rhs, false);
                    }
                    self.refer(Callee::Bare(op.to_string()), node, false);
                }
                self.walk_children(node);
            }
        }
    }

    fn assign(&mut self, node: Node, target: Node, value: Node, outer: bool) {
        let published = std::mem::take(&mut self.published);
        let mut place = assigned_at(node);
        let named = self.name(target);
        let held = unparenthesized(value);
        let mut functions = Vec::new();
        if !function_values(value, &mut functions) {
            functions.clear();
        }
        if let Some(name) = &named {
            // `f <<- function() …` in a function makes a function of the
            // file's level, once that one has run.
            if outer && place.inside() && !functions.is_empty() {
                place = Place::Conditional;
            }
            match functions.as_slice() {
                [] => {
                    if place == Place::File {
                        self.name_for_another(name, held);
                    }
                    if held.kind() == "call" {
                        self.class_variable = Some((held.start_byte(), name.clone()));
                        self.published = published;
                    }
                }
                [f] if f.id() == unparenthesized(value).id() => {
                    self.define(name.clone(), node, place, DefVariant::FreeFunction);
                    self.publish(node, published);
                }
                branches => {
                    let place = match place {
                        Place::File => Place::Conditional,
                        Place::Inside => Place::InsideConditional,
                        p => p,
                    };
                    for f in branches {
                        self.define(name.clone(), *f, place, DefVariant::FreeFunction);
                        self.publish(*f, published);
                    }
                }
            }
            if self.constructs {
                let class = self.constructed(value).unwrap_or_default();
                self.write(name.clone(), class, outer);
            }
        } else if let (Some((object, member)), [f]) =
            (self.member_path(target), functions.as_slice())
            && place.at_file_level()
        {
            // `x$m <- function() …`.
            let start = f.start_byte() as u32;
            self.define(
                format!("{object}${member}"),
                *f,
                Place::Inside,
                DefVariant::InherentMethod,
            );
            self.r.published.push(start);
            self.r.classes.push(RClass {
                kind: RClassKind::Object,
                name: object,
                base: None,
                members: vec![(member, start)],
            });
        } else if let Some(generic) = self.s7_method(target)
            && let [f] = functions.as_slice()
        {
            // Registered for good wherever it is written.
            if place.inside() {
                place = Place::Conditional;
            }
            self.define(generic, *f, place, DefVariant::FreeFunction);
            self.publish(*f, published);
        } else if self.constructs
            && let Some(Callee::Member(this, field)) = self.callee(target)
            && matches!(this.as_str(), "self" | "private" | ".self")
            && held.kind() != "null"
        {
            self.r.fields.push(RField {
                site_byte: node.start_byte() as u32,
                name: field,
                class: self.constructed(value).unwrap_or_default(),
            });
        }
        if place.at_file_level()
            && let Some(object) = named
            && held.kind() == "call"
            && matches!(self.callee_of(held), Some(Callee::Bare(l)) if l == "list")
        {
            self.object(&object, held);
        }
        self.value(value);
        self.assigned(target, false);
        self.walk(value);
        self.published = false;
    }

    fn callee_of(&self, call: Node) -> Option<Callee> {
        self.callee(call.child_by_field_name("function")?)
    }

    /// `g <- f`: another name for `f`.
    fn name_for_another(&mut self, name: &str, value: Node) {
        let target = match value.kind() {
            "identifier" => self.name(value),
            "namespace_operator" => Some(self.text(value).to_string()),
            // `h <- k <- function() …`.
            "binary_operator" if matches!(self.operator(value), "<-" | "=") => {
                value.child_by_field_name("lhs").and_then(|l| self.name(l))
            }
            _ => None,
        };
        if let Some(target) = target.filter(|t| t != name) {
            self.r.aliases.push(RAlias {
                name: name.to_string(),
                target,
                site_byte: value.start_byte() as u32,
            });
        }
    }

    /// The object and member of `x$m`, `x[["m"]]`, `x$y$m`.
    fn member_path(&self, n: Node) -> Option<(String, String)> {
        match self.callee(n)? {
            Callee::Member(of, m)
                if of.split('$').all(|s| {
                    !s.is_empty()
                        && s.chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
                }) =>
            {
                Some((of.replace('$', "."), m))
            }
            _ => None,
        }
    }

    /// The functions of `x <- list(m = function() …)`, nested lists too.
    fn object(&mut self, name: &str, list: Node) {
        let mut members = Vec::new();
        for (key, v) in self.arguments(list) {
            if key.is_empty() {
                continue;
            }
            if v.kind() == "function_definition" {
                self.define(
                    format!("{name}${key}"),
                    v,
                    Place::Inside,
                    DefVariant::InherentMethod,
                );
                self.r.published.push(v.start_byte() as u32);
                members.push((key, v.start_byte() as u32));
            } else if v.kind() == "call"
                && matches!(self.callee_of(v), Some(Callee::Bare(l)) if l == "list")
            {
                self.object(&format!("{name}.{key}"), v);
            }
        }
        if !members.is_empty() {
            self.r.classes.push(RClass {
                kind: RClassKind::Object,
                name: name.to_string(),
                base: None,
                members,
            });
        }
    }

    /// The name of the S7 method `method(g, C) <- function() …` defines.
    fn s7_method(&self, target: Node) -> Option<String> {
        if target.kind() != "call" {
            return None;
        }
        match self.callee_of(target)? {
            Callee::Bare(m) if m == "method" => {}
            Callee::In(p, m) if p == "S7" && m == "method" => {}
            _ => return None,
        }
        let args = self.arguments(target);
        let [(_, generic), (_, class), ..] = args.as_slice() else {
            return None;
        };
        let generic = plain_name(self.text(*generic).rsplit(':').next()?);
        Some(format!("{generic},{}", self.classes_named(*class)))
    }

    /// The classes an S4 signature or an S7 class argument names, by comma.
    fn classes_named(&self, n: Node) -> String {
        if n.kind() == "call" {
            return self
                .arguments(n)
                .iter()
                .map(|(_, v)| self.classes_named(*v))
                .collect::<Vec<_>>()
                .join(",");
        }
        // `S7::class_list`, `element_line | element_text`.
        self.text(n)
            .split('|')
            .map(|c| plain_name(c.rsplit("::").next().unwrap_or(c)))
            .collect::<Vec<_>>()
            .join("|")
    }

    /// The left side of an assignment: `f(x) <- v` calls `f<-`, and what
    /// is written there is no call of `f`. `read`: it is inside another
    /// such call, which reads it first.
    fn assigned(&mut self, target: Node, read: bool) {
        match target.kind() {
            "call" => {
                if self.s7_method(target).is_some() {
                    return self.walk_children(target);
                }
                if read {
                    self.call(target);
                }
                match self.callee_of(target) {
                    Some(Callee::Bare(f)) => {
                        self.refer(Callee::Bare(format!("{f}<-")), target, false)
                    }
                    Some(Callee::In(p, f)) => {
                        self.refer(Callee::In(p, format!("{f}<-")), target, false)
                    }
                    _ => {}
                }
                for (i, (_, v)) in self.arguments(target).into_iter().enumerate() {
                    if i == 0 {
                        self.assigned(v, true);
                    } else {
                        self.walk(v);
                    }
                }
            }
            "extract_operator" => {
                if let Some(of) = target.child_by_field_name("lhs") {
                    self.assigned(of, true);
                }
            }
            "subset" | "subset2" => {
                if let Some(of) = target.child_by_field_name("function") {
                    self.assigned(of, true);
                }
                if let Some(args) = target.child_by_field_name("arguments") {
                    self.walk_children(args);
                }
            }
            _ => self.walk(target),
        }
    }

    /// Records a reference to `callee` at `site`.
    fn refer(&mut self, callee: Callee, site: Node, value_ref: bool) {
        let (name, receiver_hint, path_receiver) = match callee {
            Callee::Bare(n) => (n, String::new(), false),
            Callee::In(p, n) => (n, p, true),
            Callee::Member(of, n) => (n, of, false),
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint,
            path_receiver,
            value_ref,
            site_line: site.start_position().row as u32 + 1,
            site_byte: site.start_byte() as u32,
            ..Default::default()
        });
    }

    /// Records the function a value names, when the run asks for those.
    /// One bound to data in a function around it, or by the file, is none.
    fn value(&mut self, v: Node) {
        if !self.values
            || !matches!(
                v.kind(),
                "identifier" | "namespace_operator" | "extract_operator"
            )
        {
            return;
        }
        let Some(callee) = self.callee(v) else {
            return;
        };
        if let Callee::Bare(n) = &callee
            && self
                .scopes
                .iter()
                .any(|s| self.data.get(&s.at).is_some_and(|d| d.contains(n)))
        {
            return;
        }
        self.refer(callee, v, true);
    }

    fn call(&mut self, node: Node) {
        let published = self.published;
        let variable = self
            .class_variable
            .take_if(|(at, _)| *at == node.start_byte())
            .map(|(_, n)| n);
        let Some(callee) = self.callee_of(node) else {
            return;
        };
        let args = self.arguments(node);
        let (short, bare) = match &callee {
            Callee::Bare(n) => (n.clone(), true),
            Callee::In(_, n) => (n.clone(), false),
            Callee::Member(of, n) => {
                self.class_members_added(of.clone(), n, &args, published);
                (String::new(), false)
            }
        };
        if bare && matches!(short.as_str(), "library" | "require" | "source") {
            self.import(&short, node, &args);
            return;
        }
        // targets' `tar_source()` runs every R script under a directory
        // (`R/` by default): the includes are known only once every file
        // is read, so it is recorded as a `source-dir` import and expanded
        // by [`expand_source_dirs`].
        if short == "tar_source" {
            for dir in self.tar_source_dirs(node) {
                self.facts.imports.push(ImportRecord {
                    scope: None,
                    kind: SOURCE_DIR_KIND.into(),
                    path: dir,
                    alias: String::new(),
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                });
            }
        }
        if matches!(short.as_str(), "return" | "Recall") && bare {
            if short == "Recall"
                && let Some(name) = self.scopes.last().and_then(|s| s.name.clone())
            {
                self.refer(Callee::Bare(name), node, false);
            }
            for (_, v) in args {
                self.value(v);
            }
            return;
        }
        let named = |n: &str| args.iter().find(|(k, _)| k == n).map(|(_, v)| *v);
        let positional = |i: usize| {
            args.iter()
                .filter(|(k, _)| k.is_empty())
                .nth(i)
                .map(|(_, v)| *v)
        };
        match short.as_str() {
            "UseMethod" | "standardGeneric" => {
                if let Some(generic) = args.first().and_then(|(_, v)| self.string(*v)) {
                    let kind = match short.as_str() {
                        "UseMethod" => RDispatchKind::S3,
                        _ => RDispatchKind::S4,
                    };
                    self.dispatch(kind, generic, node);
                }
            }
            "NextMethod" => self.dispatch(RDispatchKind::Next, String::new(), node),
            "R6Class" | "setRefClass" | "ggproto" => {
                self.class(&short, variable, &args, published)
            }
            "setGeneric" | "setMethod" | "setReplaceMethod" | "assign" => {
                let place = assigned_at(node);
                let name = named("name")
                    .or(named("f"))
                    .or(named("x"))
                    .or(positional(0))
                    .and_then(|v| self.string(v));
                let function = args
                    .iter()
                    .map(|(_, v)| *v)
                    .find(|v| v.kind() == "function_definition");
                if let (Some(mut name), Some(f)) = (name, function) {
                    if short.ends_with("Method") {
                        if short == "setReplaceMethod" && !name.ends_with("<-") {
                            name.push_str("<-");
                        }
                        let classes = named("signature")
                            .or(positional(1))
                            .filter(|s| s.id() != f.id())
                            .map_or(String::new(), |s| self.classes_named(s));
                        name = format!("{name},{classes}");
                    }
                    // `assign` in a function writes there, or in an
                    // environment it is given.
                    let place = match short.as_str() {
                        "assign" => place,
                        _ if place.inside() => Place::Conditional,
                        _ => place,
                    };
                    self.define(name, f, place, DefVariant::FreeFunction);
                    self.publish(f, published);
                }
            }
            _ => {}
        }
        let mut run = None;
        if cgg_core::stdlib::R_CALL_FUNCTIONS.contains(&short.as_str())
            && let Some(f) = named("what").or(named(".fn")).or(positional(0))
            && matches!(
                f.kind(),
                "identifier" | "string" | "namespace_operator" | "extract_operator"
            )
            && let Some(callee) = self.callee(f)
        {
            self.refer(callee, f, false);
            run = Some(f.id());
        }
        if self.values {
            let by_string = cgg_core::stdlib::R_FUNCTIONALS.contains(&short.as_str());
            for (_, v) in &args {
                if run == Some(v.id()) {
                    continue;
                }
                match self.string(*v) {
                    Some(f) if by_string => self.refer(Callee::Bare(f), *v, true),
                    _ => self.value(*v),
                }
            }
        }
        self.refer(callee, node, false);
    }

    fn dispatch(&mut self, kind: RDispatchKind, generic: String, node: Node) {
        self.r.dispatches.push(RDispatch {
            kind,
            generic,
            site_byte: node.start_byte() as u32,
            site_line: node.start_position().row as u32 + 1,
        });
    }

    /// `library(p)`, `require(p)` and `source("f.R")` are imports.
    fn import(&mut self, function: &str, node: Node, args: &[(String, Node)]) {
        let arg = args
            .first()
            .map(|(_, v)| self.text(*v).trim_matches(['"', '\'']).to_string())
            .unwrap_or_default();
        let (kind, arg) = match function {
            "source" => super::include_path::r(&arg).unwrap_or(("source", arg)),
            _ => ("import", arg),
        };
        if !arg.is_empty() {
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: kind.into(),
                path: arg,
                alias: String::new(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    /// The class a call of `R6Class`, `setRefClass` or `ggproto` makes.
    fn class(
        &mut self,
        maker: &str,
        variable: Option<String>,
        args: &[(String, Node)],
        published: bool,
    ) {
        let written = args.first().and_then(|(_, v)| self.string(*v));
        let Some(name) = variable.or(written) else {
            return;
        };
        let named = |n: &str| args.iter().find(|(k, _)| k == n).map(|(_, v)| *v);
        let (kind, base, lists): (_, _, Vec<Node>) = match maker {
            "R6Class" => (
                RClassKind::R6,
                named("inherit"),
                ["public", "private", "active"]
                    .iter()
                    .filter_map(|l| named(l))
                    .collect(),
            ),
            "setRefClass" => (
                RClassKind::Reference,
                named("contains"),
                named("methods").into_iter().collect(),
            ),
            _ => (
                RClassKind::Proto,
                args.get(1).filter(|(k, _)| k.is_empty()).map(|(_, v)| *v),
                Vec::new(),
            ),
        };
        let active = named("active").map(|n| n.id());
        let mut functions: Vec<(String, Node, bool)> = Vec::new();
        for list in lists {
            for (k, v) in self.arguments(list) {
                functions.push((k, v, published || Some(list.id()) == active));
            }
        }
        if kind == RClassKind::Proto {
            functions = args
                .iter()
                .map(|(k, v)| (k.clone(), *v, published))
                .collect();
        }
        let base = base
            .filter(|b| b.kind() != "null")
            .map(|b| plain_name(self.text(b)).to_string());
        self.members(kind, name, base, functions);
    }

    /// Records the functions among `functions` as members of a class.
    fn members(
        &mut self,
        kind: RClassKind,
        name: String,
        base: Option<String>,
        functions: Vec<(String, Node, bool)>,
    ) {
        let mut members = Vec::new();
        for (member, f, published) in functions {
            if member.is_empty() || f.kind() != "function_definition" {
                continue;
            }
            self.define(
                format!("{name}${member}"),
                f,
                Place::Inside,
                DefVariant::InherentMethod,
            );
            self.publish(f, published);
            members.push((member, f.start_byte() as u32));
        }
        self.r.classes.push(RClass {
            kind,
            name,
            base,
            members,
        });
    }

    /// `C$methods(m = function() …)` of a reference class and
    /// `C$set("public", "m", function() …)` of an R6 one.
    fn class_members_added(
        &mut self,
        class: String,
        by: &str,
        args: &[(String, Node)],
        published: bool,
    ) {
        match by {
            "methods" => {
                let mut functions = Vec::new();
                for (k, v) in args {
                    if v.kind() == "call" {
                        functions.extend(
                            self.arguments(*v)
                                .into_iter()
                                .map(|(k, v)| (k, v, published)),
                        );
                    } else {
                        functions.push((k.clone(), *v, published));
                    }
                }
                if functions
                    .iter()
                    .any(|(_, f, _)| f.kind() == "function_definition")
                {
                    self.members(RClassKind::Reference, class, None, functions);
                }
            }
            "set" => {
                if let [(_, which), (_, member), (_, f), ..] = args
                    && let Some(which) = self.string(*which)
                    && matches!(which.as_str(), "public" | "private" | "active")
                    && let Some(member) = self.string(*member)
                    && f.kind() == "function_definition"
                {
                    let published = published || which == "active";
                    self.members(
                        RClassKind::R6,
                        class,
                        None,
                        vec![(member, *f, published)],
                    );
                }
            }
            _ => {}
        }
    }

    /// The names each function (and the file) binds to anything but a
    /// function: parameters, `for` variables, assigned data.
    fn collect_data(&mut self, root: Node) {
        let mut at = vec![usize::MAX];
        let mut functions: HashSet<(usize, String)> = HashSet::new();
        let mut c = root.walk();
        loop {
            let n = c.node();
            if n.kind() == "function_definition" {
                at.push(n.start_byte());
            }
            let here = *at.last().unwrap_or(&usize::MAX);
            let bound = match n.kind() {
                "parameter" => n.child_by_field_name("name"),
                "for_statement" => n.child_by_field_name("variable"),
                "binary_operator" => {
                    let (target, value) = match self.operator(n) {
                        "<-" | "=" | "<<-" => ("lhs", "rhs"),
                        "->" | "->>" => ("rhs", "lhs"),
                        _ => ("", ""),
                    };
                    let target = n.child_by_field_name(target);
                    let function = n
                        .child_by_field_name(value)
                        .is_some_and(|v| function_values(v, &mut Vec::new()));
                    match target.and_then(|t| self.name(t)) {
                        Some(name) if function => {
                            functions.insert((here, name));
                            None
                        }
                        _ => target,
                    }
                }
                _ => None,
            };
            if let Some(name) = bound.and_then(|b| self.name(b)) {
                self.data.entry(here).or_default().insert(name);
            }
            if c.goto_first_child() {
                continue;
            }
            loop {
                if c.node().kind() == "function_definition" {
                    at.pop();
                }
                if c.goto_next_sibling() {
                    break;
                }
                if !c.goto_parent() {
                    for (at, name) in functions {
                        if let Some(d) = self.data.get_mut(&at) {
                            d.remove(&name);
                        }
                    }
                    return;
                }
            }
        }
    }

    fn finish(mut self) {
        self.close_scope();
        let typed: HashSet<String> = self
            .r
            .bound
            .iter()
            .filter(|b| !b.class.is_empty())
            .map(|b| b.name.clone())
            .collect();
        self.r.bound.retain(|b| typed.contains(&b.name));
        if self.r != RFacts::default() {
            self.facts.r = Some(Box::new(self.r));
        }
    }
}

/// Whether nothing but comments follows a top-level statement.
fn is_last_statement(n: Node) -> bool {
    let mut next = n.next_named_sibling();
    while let Some(s) = next {
        if s.kind() != "comment" {
            return false;
        }
        next = s.next_named_sibling();
    }
    true
}

/// Where an assignment is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// At the file's own level, in braces or not.
    File,
    /// There, under an `if` or in a loop.
    Conditional,
    /// In a function or an argument of a call.
    Inside,
    /// There, under an `if` or in a loop.
    InsideConditional,
}

impl Place {
    fn at_file_level(self) -> bool {
        !self.inside()
    }
    fn inside(self) -> bool {
        matches!(self, Place::Inside | Place::InsideConditional)
    }
    fn conditional(self) -> bool {
        matches!(self, Place::Conditional | Place::InsideConditional)
    }
}

/// What sees a function assigned at `node`: the function around it, or the
/// call it is an argument of (`test_that("…", { f <- function() … })`).
fn visible_in(node: Node) -> Option<(u32, u32)> {
    let mut at = node.parent();
    while let Some(n) = at {
        if matches!(n.kind(), "function_definition" | "call") {
            return Some((n.start_byte() as u32, n.end_byte() as u32));
        }
        at = n.parent();
    }
    None
}

fn assigned_at(node: Node) -> Place {
    let mut conditional = false;
    let mut at = node.parent();
    while let Some(n) = at {
        match n.kind() {
            "program" if conditional => return Place::Conditional,
            "program" => return Place::File,
            "braced_expression" | "parenthesized_expression" => {}
            // `f <- g <- function() …`.
            "binary_operator" => {}
            "if_statement" | "for_statement" | "while_statement" | "repeat_statement" => {
                conditional = true
            }
            _ if conditional => return Place::InsideConditional,
            _ => return Place::Inside,
        }
        at = n.parent();
    }
    Place::File
}

/// Whether a line opens an R code chunk: ```` ```{r} ````, ```` ```{r label,
/// echo=FALSE} ````, ```` ```{R} ````, indented up to three spaces. Returns
/// the fence's backtick count.
fn r_chunk_open(line: &[u8]) -> Option<usize> {
    let indent = line.iter().take_while(|b| **b == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ticks = rest.iter().take_while(|b| **b == b'`').count();
    if ticks < 3 {
        return None;
    }
    let info = rest[ticks..].trim_ascii_start();
    let info = info.strip_prefix(b"{")?;
    let lang = info.trim_ascii_start();
    let is_r = matches!(lang.first(), Some(b'r' | b'R'))
        && !lang
            .get(1)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
    is_r.then_some(ticks)
}

/// Whether a line closes a fence of `ticks` backticks.
fn closes_fence(line: &[u8], ticks: usize) -> bool {
    let t = line.trim_ascii();
    t.len() >= ticks && t.iter().all(|b| *b == b'`')
}

/// `source` with every byte outside R chunks (fences included) turned into
/// a space, newlines kept; `None` when the source holds no R chunk, so a
/// plain script parses as written.
fn r_chunks_only(source: &[u8]) -> Option<Vec<u8>> {
    let mut out = source.to_vec();
    let mut open: Option<usize> = None;
    let mut any = false;
    let mut start = 0;
    while start < source.len() {
        let end = source[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(source.len(), |i| start + i);
        let line = &source[start..end];
        let keep = match open {
            Some(ticks) if closes_fence(line, ticks) => {
                open = None;
                false
            }
            Some(_) => true,
            None => {
                open = r_chunk_open(line);
                any |= open.is_some();
                false
            }
        };
        if !keep {
            for b in &mut out[start..end] {
                if *b != b'\r' {
                    *b = b' ';
                }
            }
        }
        start = end + 1;
    }
    any.then_some(out)
}

/// Import kind of a `tar_source()` directory, before expansion.
pub const SOURCE_DIR_KIND: &str = "source-dir";

impl RWalker<'_> {
    /// The directories a `tar_source(…)` call sources: its `files`
    /// argument (first positional or named, a string or `c(…)` of
    /// strings), `R` when it has none.
    fn tar_source_dirs(&self, node: Node) -> Vec<String> {
        let Some(args) = node.child_by_field_name("arguments") else {
            return vec!["R".to_string()];
        };
        let mut c = args.walk();
        let list: Vec<Node> = args
            .children(&mut c)
            .filter(|n| n.kind() == "argument")
            .collect();
        let pick = list
            .iter()
            .find(|a| {
                a.child_by_field_name("name")
                    .is_some_and(|n| self.text(n) == "files")
            })
            .or_else(|| {
                list.iter()
                    .find(|a| a.child_by_field_name("name").is_none())
            });
        let Some(value) = pick.and_then(|a| a.child_by_field_name("value")) else {
            return vec!["R".to_string()];
        };
        let mut out = Vec::new();
        self.collect_strings(value, &mut out);
        out
    }

    fn collect_strings(&self, n: Node, out: &mut Vec<String>) {
        if n.kind() == "string" {
            let t = self.text(n).trim_matches(|c| c == '"' || c == '\'');
            if !t.is_empty() {
                out.push(t.to_string());
            }
            return;
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            self.collect_strings(ch, out);
        }
    }
}

/// Drops the calls [`needs_definition`] names that no R function the
/// caller can see answers: one of its own file or package, or, where the
/// file is in no package but loads others, of any such script.
pub fn drop_undefined(facts: &mut [&mut FileFacts]) {
    let loads = |f: &FileFacts| f.imports.iter().any(|i| i.kind == "source");
    let mut defined: HashSet<(String, String)> = HashSet::new();
    let own = |f: &FileFacts| match &f.r_package {
        Some(p) => p.root.clone(),
        None => f.path.to_string_lossy().into_owned(),
    };
    for f in facts.iter() {
        let root = own(f);
        for d in &f.definitions {
            if d.variant == DefVariant::FreeFunction && needs_definition(&d.simple_name) {
                defined.insert((root.clone(), d.simple_name.clone()));
                if f.r_package.is_none() {
                    defined.insert((String::new(), d.simple_name.clone()));
                }
            }
        }
    }
    for f in facts.iter_mut() {
        let root = own(f);
        let shared = f.r_package.is_none() && loads(f);
        f.references.retain(|r| {
            !r.receiver_hint.is_empty()
                || !needs_definition(&r.name)
                || (!defined.is_empty()
                    && (defined.contains(&(root.clone(), r.name.clone()))
                        || shared && defined.contains(&(String::new(), r.name.clone()))))
        });
    }
}

/// Expand each `tar_source()` directory into one `source` import per R
/// script under it (recursively, as `tar_source` lists them), relative to
/// the calling file's directory, in path order. Run once every file is
/// read; the `source-dir` records are consumed.
pub fn expand_source_dirs(facts: &mut [&mut FileFacts]) {
    let scripts: Vec<std::path::PathBuf> = {
        let mut v: Vec<std::path::PathBuf> = facts
            .iter()
            .filter(|f| f.path.extension().is_some_and(|e| e == "R" || e == "r"))
            .map(|f| f.path.clone())
            .collect();
        v.sort();
        v
    };
    for f in facts.iter_mut() {
        if !f.imports.iter().any(|i| i.kind == SOURCE_DIR_KIND) {
            continue;
        }
        let base = f.path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let mut imports = Vec::with_capacity(f.imports.len());
        for imp in std::mem::take(&mut f.imports) {
            if imp.kind != SOURCE_DIR_KIND {
                imports.push(imp);
                continue;
            }
            let dir = base.join(imp.path.trim_start_matches("./"));
            for s in &scripts {
                if *s == f.path || !s.starts_with(&dir) {
                    continue;
                }
                let Ok(rel) = s.strip_prefix(&base) else {
                    continue;
                };
                imports.push(ImportRecord {
                    scope: None,
                    kind: "source".into(),
                    path: rel.to_string_lossy().replace('\\', "/"),
                    alias: String::new(),
                    site_line: imp.site_line,
                    site_byte: imp.site_byte,
                });
            }
        }
        f.imports = imports;
    }
}

/// A `DESCRIPTION` larger than this is not read.
const MAX_DESCRIPTION_BYTES: u64 = 1 << 20;

/// Gives each file of an R package (a `DESCRIPTION` with a `Package:`
/// field) its package: the files directly in `R/`, which the package
/// loads into one namespace, and those under `tests/`.
pub fn settle_packages(facts: &mut [&mut FileFacts], tree: &crate::TreeFiles) {
    use std::collections::HashMap;
    use std::path::PathBuf;
    let mut read: HashMap<PathBuf, Option<(String, Vec<String>)>> = HashMap::new();
    let mut members: HashMap<PathBuf, Vec<(usize, String)>> = HashMap::new();
    for (i, f) in facts.iter_mut().enumerate() {
        let path = f.path.clone();
        for root in path.ancestors().skip(1) {
            let manifest = root.join("DESCRIPTION");
            if !tree.contains(&manifest) {
                continue;
            }
            let package = read.entry(root.to_path_buf()).or_insert_with(|| {
                tree.read_text(&manifest, MAX_DESCRIPTION_BYTES)
                    .and_then(|t| read_description(&t))
            });
            let Some((name, _)) = package else {
                continue;
            };
            let below: Vec<String> = path
                .strip_prefix(root)
                .map(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            let package = cgg_core::RPackage {
                name: name.clone(),
                root: root.to_string_lossy().into_owned(),
                load_order: None,
            };
            match below.as_slice() {
                [dir, file] if dir == "R" => {
                    members
                        .entry(root.to_path_buf())
                        .or_default()
                        .push((i, file.clone()));
                    f.r_package = Some(package);
                }
                [dir, _, ..] if dir == "tests" => f.r_package = Some(package),
                _ => {}
            }
            break;
        }
    }
    for (root, mut files) in members {
        // `Collate:` lists the files in order; without it they load in the
        // C locale's order of their names. A file it leaves out is not
        // loaded, and comes last.
        let collate = match read.get(&root) {
            Some(Some((_, c))) => c.as_slice(),
            _ => &[],
        };
        let listed = |file: &str| {
            collate
                .iter()
                .position(|c| c == file)
                .unwrap_or(collate.len())
        };
        files.sort_by(|(_, a), (_, b)| (listed(a), a).cmp(&(listed(b), b)));
        for (order, (i, _)) in files.iter().enumerate() {
            if let Some(p) = &mut facts[*i].r_package {
                p.load_order = Some(order as u32);
            }
        }
    }
}

/// The `Package:` name and `Collate:` files of a `DESCRIPTION`; `None`
/// when it names no package.
fn read_description(text: &str) -> Option<(String, Vec<String>)> {
    let mut package = None;
    let mut collate = String::new();
    let mut in_collate = false;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if in_collate {
                collate.push(' ');
                collate.push_str(line.trim());
            }
            continue;
        }
        in_collate = false;
        let Some((field, value)) = line.split_once(':') else {
            continue;
        };
        match field.trim() {
            "Package" => package = Some(value.trim().to_string()),
            "Collate" => {
                in_collate = true;
                collate = value.trim().to_string();
            }
            _ => {}
        }
    }
    let files = collate
        .split_whitespace()
        .map(|f| f.trim_matches(['\'', '"']).to_string())
        .collect();
    package.filter(|p| !p.is_empty()).map(|p| (p, files))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_r::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        RPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.R"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn a_description_names_the_package_and_its_order() {
        let got = read_description(
            "Package: p\nTitle: a: b\nCollate:\n    'z.R'\n    \"a.R\" b.R\nImports: x\n",
        );
        let files = ["z.R", "a.R", "b.R"].map(String::from).to_vec();
        assert_eq!(got, Some(("p".to_string(), files)));
        assert_eq!(read_description("Title: x\n"), None);
    }

    #[test]
    fn where_a_function_is_assigned() {
        let f = extract(
            "a <- function() { b <- function() 1 }\n\
             if (x) c <- function() 1 else { d <- function() 2 }\n\
             local({ e <- function() 1 })\n\
             lapply(xs, function(i) { g <- function() 1 })\n\
             h <- k <- function() 1\n",
        );
        let of = |level: bool, cond: bool| -> Vec<&str> {
            f.definitions
                .iter()
                .filter(|d| {
                    f.module_level_defs.contains(&d.start_byte) == level
                        && d.conditional == cond
                })
                .map(|d| d.simple_name.as_str())
                .collect()
        };
        assert_eq!(of(true, false), ["a", "k"]);
        assert_eq!(of(true, true), ["c", "d"]);
        assert_eq!(of(false, false), ["b", "e", "g"]);
        let r = extract("p::f(1)\nq:::g(1)\nx$h(1)\n");
        let got: Vec<(&str, &str, bool)> = r
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.path_receiver))
            .collect();
        assert_eq!(got, [("f", "p", true), ("g", "q", true), ("h", "x", false)]);
    }

    #[test]
    fn function_definitions() {
        let f = extract(
            "greet <- function(name) { print(name) }\nprocess <- function(x) { x + 1 }\n",
        );
        assert!(f.definitions.iter().any(|d| d.simple_name == "greet"));
        assert!(f.definitions.iter().any(|d| d.simple_name == "process"));
    }

    #[test]
    fn library_is_import() {
        let f = extract("library(dplyr)\nsource(\"helpers.R\")\nf <- function() {}\n");
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "import" && i.path == "dplyr")
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "source" && i.path == "helpers.R")
        );
    }

    #[test]
    fn a_plain_script_parses_as_written() {
        assert!(r_chunks_only(b"f <- function(x) x\n").is_none());
    }

    #[test]
    fn an_rmd_keeps_only_its_r_chunks_at_their_offsets() {
        let src = "---\ntitle: x\n---\n\nSome prose f(x).\n\n```{r setup, echo=FALSE}\nlocal_fn <- function(x) summarise_data(x)\n```\n\n```{python}\ndef p(): pass\n```\n\n```{r}\nlocal_fn(1)\n```\n";
        let out = r_chunks_only(src.as_bytes()).unwrap();
        assert_eq!(out.len(), src.len());
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), src.lines().count());
        assert!(text.contains("local_fn <- function(x) summarise_data(x)"));
        assert!(text.contains("local_fn(1)"));
        assert!(
            !text.contains("prose") && !text.contains("def p") && !text.contains("```")
        );
        // Extraction over the rewritten parse finds the chunk's function
        // and its call.
        let mut p = Parser::new();
        p.set_language(&tree_sitter_r::LANGUAGE.into()).unwrap();
        let tree = p.parse(&text, None).unwrap();
        assert!(!tree.root_node().has_error(), "{text}");
        let f = RPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("report.Rmd"),
            &tree,
            src.as_bytes(),
        );
        assert!(f.definitions.iter().any(|d| d.simple_name == "local_fn"));
        assert!(f.references.iter().any(|r| r.name == "summarise_data"));
    }

    #[test]
    fn tar_source_names_its_directory() {
        let f = extract(
            "library(targets)\ntar_source()\ntar_source(files = c(\"lib\", \"x\"))\n",
        );
        let dirs: Vec<&str> = f
            .imports
            .iter()
            .filter(|i| i.kind == SOURCE_DIR_KIND)
            .map(|i| i.path.as_str())
            .collect();
        assert_eq!(dirs, vec!["R", "lib", "x"]);
    }

    #[test]
    fn a_source_dir_expands_to_the_scripts_under_it() {
        let mut main = FileFacts::new(FileId::new(0), PathBuf::from("p/_targets.R"), "r");
        main.imports.push(ImportRecord {
            scope: None,
            kind: SOURCE_DIR_KIND.into(),
            path: "R".into(),
            alias: String::new(),
            site_line: 2,
            site_byte: 9,
        });
        let mut a = FileFacts::new(FileId::new(1), PathBuf::from("p/R/b.R"), "r");
        let mut b = FileFacts::new(FileId::new(2), PathBuf::from("p/R/sub/a.R"), "r");
        let mut c = FileFacts::new(FileId::new(3), PathBuf::from("p/other/c.R"), "r");
        expand_source_dirs(&mut [&mut main, &mut a, &mut b, &mut c]);
        let got: Vec<(&str, &str)> = main
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str()))
            .collect();
        assert_eq!(got, vec![("source", "R/b.R"), ("source", "R/sub/a.R")]);
    }

    #[test]
    fn calls_captured() {
        let f = extract("f <- function() { greet(\"x\"); dplyr::filter(df, x > 0) }\n");
        assert!(f.references.iter().any(|r| r.name == "greet"));
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "filter" && r.receiver_hint == "dplyr")
        );
    }
}
