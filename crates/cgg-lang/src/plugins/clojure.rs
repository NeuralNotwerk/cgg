//! Clojure plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, LocalBinding, RefRecord, ids::FileId,
};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct ClojurePlugin;

impl LanguagePlugin for ClojurePlugin {
    fn id(&self) -> &'static str {
        "clojure"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".clj", ".cljs", ".cljc", ".edn"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_clojure_orchard::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "clojure");
        // The file's bindings, read once (WS37): its locals table (not in a
        // minified file, as for every language) and, under
        // `reference_sites`, the value filter's shadow table.
        let minified = crate::longest_line_bytes(source) > crate::MINIFIED_LINE_BYTES;
        let bindings = if ctx.reference_sites || !minified {
            binding_spans(tree, source)
        } else {
            Vec::new()
        };
        let mut w = ClojureWalker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            namespace: String::new(),
            bound: if ctx.reference_sites {
                let mut m: HashMap<String, Vec<(u32, u32, u32)>> = HashMap::new();
                for b in &bindings {
                    m.entry(b.name.clone()).or_default().push((
                        b.start_byte,
                        b.end_byte,
                        b.decl_byte,
                    ));
                }
                m
            } else {
                HashMap::new()
            },
            letfn_bound: HashMap::new(),
            branch: None,
            classes: Vec::new(),
            gen_classes: Vec::new(),
            referred: Vec::new(),
            refer_all: false,
            aliases: Vec::new(),
        };
        w.walk(tree.root_node());
        w.mark_gen_class_methods();
        if ctx.reference_sites {
            let (referred, refer_all) = (std::mem::take(&mut w.referred), w.refer_all);
            keep_reachable_values(&mut facts, &referred, refer_all);
        }
        if !minified {
            facts.locals = bindings;
        }
        scope_to_namespaces(&mut facts, tree, source);
        facts
    }
}

/// A file declaring several namespaces (`(ns a …) … (ns b …)`): each
/// `require`/`refer`/`use` belongs to the namespace in force where it is
/// written, from its `ns` form to the next. Scope every import written
/// after the first `ns` form to its namespace's stretch of the file,
/// unless two `ns` forms name one namespace.
fn scope_to_namespaces(facts: &mut FileFacts, tree: &Tree, source: &[u8]) {
    let root = tree.root_node();
    let mut c = root.walk();
    let ns_forms: Vec<(u32, &str)> = root
        .named_children(&mut c)
        .filter(|n| n.kind() == "list_lit")
        .filter_map(|n| {
            let f = forms(n);
            f.first()
                .is_some_and(|h| {
                    h.utf8_text(source)
                        .is_ok_and(|t| matches!(t, "ns" | "in-ns"))
                })
                .then(|| {
                    (
                        n.start_byte() as u32,
                        f.get(1)
                            .and_then(|x| x.utf8_text(source).ok())
                            .unwrap_or("")
                            .trim_start_matches('\''),
                    )
                })
        })
        .collect();
    // A second `ns` form naming the same namespace re-enters it, keeping
    // its aliases and refers: then the file is one namespace's.
    let names: std::collections::HashSet<&str> =
        ns_forms.iter().map(|&(_, n)| n).collect();
    if ns_forms.len() < 2 || names.len() < ns_forms.len() {
        return;
    }
    let starts: Vec<u32> = ns_forms.iter().map(|&(b, _)| b).collect();
    let end = source.len() as u32;
    for imp in facts.imports.iter_mut().filter(|i| i.scope.is_none()) {
        let Some(k) = starts.iter().rposition(|&b| b <= imp.site_byte) else {
            continue;
        };
        imp.scope = Some((starts[k], starts.get(k + 1).copied().unwrap_or(end)));
    }
}

struct ClojureWalker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    namespace: String,
    /// Under `reference_sites`: where each name is bound (`binding_spans`,
    /// the file's locals table), for the value filter.
    bound: HashMap<String, Vec<(u32, u32, u32)>>,
    /// Under `reference_sites`: the `letfn` forms binding each name, by the
    /// declaration byte their bindings carry (WS37). Such a binding is the
    /// local function the form defines, so a value naming it is that
    /// function, not a value it shadows.
    letfn_bound: HashMap<String, Vec<u32>>,
    /// The platform whose reader-conditional branch the walk is in.
    branch: Option<u32>,
    /// `(:import [java.util Date])`: `(Date, java.util.Date)`.
    classes: Vec<(String, String)>,
    /// The classes the file generates (`:gen-class`).
    gen_classes: Vec<GenClass>,
    /// Names the `ns` form `:refer`s, and whether it refers or `:use`s a
    /// whole namespace (then any bare name may come from it).
    referred: Vec<String>,
    refer_all: bool,
    /// `(:require [a.b :as x])`: `(x, a.b)`, to read a qualified operator.
    aliases: Vec<(String, String)>,
}

impl<'a> ClojureWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    /// A symbol as written, without its metadata (`^:private f` is `f`,
    /// `^String a/b` is `a/b`); any other node's text.
    fn sym_text(&self, n: Node) -> String {
        if n.kind() != "sym_lit" {
            return self.text(n).to_string();
        }
        let Some(name) = n.child_by_field_name("name") else {
            return self.text(n).to_string();
        };
        match n.child_by_field_name("namespace") {
            Some(ns) => format!("{}/{}", self.text(ns), self.text(name)),
            None => self.text(name).to_string(),
        }
    }

    /// The keyword flags in a definition name's metadata, as `^:key`
    /// attributes: `(defn ^:export init! …)`, `^:dev/after-load`,
    /// `^{:export true}` (a `false`/`nil` value is no flag). A type hint
    /// (`^String`) is not a flag. ClojureScript's `^:export` keeps a name
    /// callable from JavaScript, and shadow-cljs calls the reload hooks.
    fn name_metadata_flags(&self, name_node: Node) -> Vec<String> {
        let mut metas: Vec<Node> = Vec::new();
        for field in ["meta", "old_meta"] {
            let mut c = name_node.walk();
            metas.extend(name_node.children_by_field_name(field, &mut c));
        }
        let mut out = Vec::new();
        for m in metas {
            let Some(v) = m.child_by_field_name("value") else {
                continue;
            };
            match v.kind() {
                "kwd_lit" => out.push(format!("^{}", self.text(v))),
                "map_lit" => {
                    let kv = forms(v);
                    for pair in kv.chunks(2) {
                        if let [k, val] = pair {
                            let off = matches!(val.kind(), "nil_lit")
                                || (val.kind() == "bool_lit"
                                    && self.text(*val) == "false");
                            if k.kind() == "kwd_lit" && !off {
                                out.push(format!("^{}", self.text(*k)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn qn(&self, simple: &str) -> String {
        if self.namespace.is_empty() {
            simple.to_string()
        } else {
            format!("{}/{simple}", self.namespace)
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            // `#_form`: commented-out code — no callable, call or value.
            "dis_expr" => {}
            // `(comment …)`: a rich comment, never evaluated (it expands to
            // `nil`) — the same as a discarded form.
            "list_lit" if self.is_comment_form(node) => {}
            // `#(f %)` is a function whose body is the call `(f %)`.
            "list_lit" | "anon_fn_lit" => {
                if self.is_ns_form(node) {
                    self.extract_namespace(node);
                    return;
                }
                let core = self
                    .core_head(node)
                    .and_then(|h| SPECIAL_FORMS.iter().find(|f| **f == h))
                    .map_or("", |f| *f);
                match core {
                    "quote" => {
                        self.walk_quoted(node);
                        return;
                    }
                    "in-ns" => self.enter_namespace(node),
                    "require" | "use" | "import" | "require-macros" | "alias" => {
                        self.record_loaded(node, core);
                    }
                    "gen-class" => {
                        let options = forms(node);
                        self.note_gen_class(&options[1..]);
                    }
                    _ => {}
                }
                if let Some(m) = self.method_spec(node) {
                    self.record_method(node, m);
                } else if self.is_letfn_spec(node) {
                    self.record_letfn(node);
                } else if self.is_defn_form(node) {
                    self.record_callable(node);
                    self.record_var_calls(node);
                } else if self.is_test_form(node) {
                    let at = self.facts.definitions.len();
                    self.record_callable(node);
                    if let Some(d) = self.facts.definitions.get_mut(at) {
                        d.attributes.push(TEST_ATTR.to_string());
                    }
                    self.record_call(node);
                } else if self.head_name(node).is_some_and(|h| {
                    cgg_core::frameworks::rules::CLOJURE_REEXPORT_FORMS.contains(&h)
                }) {
                    self.record_call(node);
                    self.record_reexports(node);
                } else if let Some(via) = self.qualified_def_head(node) {
                    // `(s/defn f :- T [x] …)`: a definition if `s` names a
                    // schema library or a namespace defining that macro —
                    // settled once every file is read (`settle_defn_macros`).
                    let before = self.facts.definitions.len();
                    self.record_callable(node);
                    self.record_call(node);
                    if let Some(d) = self.facts.definitions.get_mut(before) {
                        d.attributes.push(format!("{DEFN_VIA}{via}"));
                    }
                } else {
                    self.record_call(node);
                }
                for f in self.called_args(node) {
                    self.push_call(f, f);
                }
                if self.ctx.reference_sites {
                    if self.head_name(node) == Some("letfn") {
                        self.note_letfn(node);
                    }
                    self.enter_form(node);
                }
                match core {
                    "case" => self.walk_case(node),
                    "." | ".." => self.walk_members(node),
                    _ => self.walk_children(node),
                }
            }
            // `'(f x)` is data, no call.
            "quoting_lit" => self.walk_quoted(node),
            "read_cond_lit" | "splicing_read_cond_lit" => self.walk_branches(node),
            // `#'f`, `#'ns/f`: the var itself, never a local.
            "var_quoting_lit" if self.ctx.reference_sites => {
                if let Some(sym) = forms(node).into_iter().find(|n| n.kind() == "sym_lit")
                {
                    self.push_value(sym, false);
                }
            }
            _ => self.walk_children(node),
        }
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Quoted data: nothing in it runs but what a macro unquotes in it
    /// (`'~(f x)`). The operator of a quoted list (`(eval '(f 1))`) is
    /// named there, which the dead-code report reads.
    fn walk_quoted(&mut self, node: Node) {
        let mut c = node.walk();
        let kids: Vec<Node> = node.named_children(&mut c).collect();
        for k in kids {
            match k.kind() {
                "dis_expr" => {}
                "unquoting_lit" | "unquote_splicing_lit" => self.walk(k),
                _ => {
                    if k.kind() == "list_lit"
                        && let Some(h) =
                            forms(k).first().filter(|h| h.kind() == "sym_lit")
                    {
                        self.facts.name_mentions.push(cgg_core::NameMention {
                            name: self.sym_parts(*h).1.to_string(),
                            via: "quoted".to_string(),
                            site_line: (h.start_position().row as u32) + 1,
                            site_byte: h.start_byte() as u32,
                        });
                    }
                    self.walk_quoted(k);
                }
            }
        }
    }

    /// `(case x (a b) (f) :c 1 (g))`: the test constants are data.
    fn walk_case(&mut self, node: Node) {
        let items = forms(node);
        // `(-> x (case :a (f) (g)))`: the value is threaded in.
        let first = 2 - usize::from(self.threaded_first(node));
        for (i, n) in items.iter().enumerate() {
            let constant = i >= first && (i - first) % 2 == 0 && i + 1 < items.len();
            if !constant {
                self.walk(*n);
            }
        }
    }

    /// `(.. x (getFoo 1) bar)`, `(. x (getFoo 1))`: a list after the
    /// object names a member of it, not a function; its arguments run.
    fn walk_members(&mut self, node: Node) {
        let first = 2 - usize::from(self.threaded_first(node));
        for (i, n) in forms(node).into_iter().enumerate() {
            if i < first || n.kind() != "list_lit" {
                self.walk(n);
                continue;
            }
            let args: Vec<Node> = forms(n).into_iter().skip(1).collect();
            if self.ctx.reference_sites {
                self.value_forms(&args);
            }
            for a in args {
                self.walk(a);
            }
        }
    }

    /// `#?(:clj a :cljs b)`: what a branch defines carries its platform,
    /// so that two definitions of one name in different branches are
    /// alternatives (`DefRecord::preproc_branches`).
    fn walk_branches(&mut self, node: Node) {
        let outer = self.branch;
        for n in forms(node) {
            if n.kind() == "kwd_lit" {
                self.branch = Some(match self.text(n) {
                    ":clj" => cgg_core::CLOJURE_CLJ_BRANCH,
                    ":cljs" => cgg_core::CLOJURE_CLJS_BRANCH,
                    ":cljr" => 2,
                    ":bb" => 3,
                    _ => 4,
                });
                continue;
            }
            let from = self.facts.definitions.len();
            self.walk(n);
            if let Some(b) = self.branch {
                for d in &mut self.facts.definitions[from..] {
                    if d.preproc_branches.is_empty() {
                        d.preproc_branches.push((0, b));
                    }
                }
            }
        }
        self.branch = outer;
    }

    fn core_head(&self, list: Node) -> Option<&str> {
        core_head(list, self.source)
    }

    fn threaded_first(&self, list: Node) -> bool {
        threaded_first(list, self.source)
    }

    /// The symbols among a form's arguments that the form itself calls: a
    /// bare step of a threading macro (`(-> x f)` is `(f x)`), and the
    /// function of `(apply f xs)`, `(trampoline f)` and `(condp f x …)`.
    fn called_args<'n>(&self, list: Node<'n>) -> Vec<Node<'n>> {
        let mut out = Vec::new();
        let Some(h) = self.core_head(list) else {
            // `((partial f 1) x)`, `(#'f x)`: the operator is an
            // expression naming the function.
            if let Some(head) = first_form(list).filter(|h| h.kind() != "sym_lit") {
                self.fn_expr(head, &mut out);
            }
            return out;
        };
        let (first, every) = match h {
            "->" | "->>" | "some->" | "some->>" | "doto" => (2, 1),
            "cond->" | "cond->>" => (3, 2),
            "apply" | "trampoline" | "condp" => (1, 0),
            _ => return out,
        };
        let items = forms(list);
        let threaded = self.threaded_first(list);
        if every == 0 {
            if !threaded && let Some(f) = items.get(1) {
                self.fn_expr(*f, &mut out);
            }
            return out;
        }
        // Itself a step: its first argument is the value threaded in.
        let first = first - usize::from(threaded);
        out.extend(
            items
                .into_iter()
                .skip(first)
                .step_by(every)
                .filter(|n| n.kind() == "sym_lit" && !self.text(*n).starts_with('.')),
        );
        out
    }

    /// The functions a function-valued expression calls when it is called:
    /// `f`, `#'f`, `(var f)`, `@#'f`, `(partial f 1)`, `(comp f g)`.
    fn fn_expr<'n>(&self, n: Node<'n>, out: &mut Vec<Node<'n>>) {
        match n.kind() {
            "sym_lit" => out.push(n),
            "var_quoting_lit" => {
                out.extend(forms(n).into_iter().filter(|s| s.kind() == "sym_lit"));
            }
            "derefing_lit" => {
                if let Some(v) =
                    forms(n).first().filter(|v| v.kind() == "var_quoting_lit")
                {
                    self.fn_expr(*v, out);
                }
            }
            "list_lit" => {
                let items = forms(n);
                match self.core_head(n) {
                    Some("var" | "partial" | "memoize" | "fnil" | "complement") => {
                        if let Some(f) = items.get(1) {
                            self.fn_expr(*f, out);
                        }
                    }
                    // `((requiring-resolve 'a.b/f) x)`.
                    Some("requiring-resolve" | "resolve") => {
                        out.extend(items.get(1).and_then(|q| self.quoted_var(*q)));
                    }
                    Some("comp" | "juxt" | "some-fn" | "every-pred") => {
                        for f in &items[1..] {
                            self.fn_expr(*f, out);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The symbol of `'a.b/f`, which names one var wherever it is written;
    /// `'f` and `'x/f` are data.
    fn quoted_var<'n>(&self, q: Node<'n>) -> Option<Node<'n>> {
        if q.kind() != "quoting_lit" {
            return None;
        }
        forms(q)
            .into_iter()
            .next()
            .filter(|s| s.kind() == "sym_lit" && self.sym_parts(*s).0.contains('.'))
    }

    /// What calling a var calls when its value is an expression naming a
    /// function: `(def g (partial f 1))`, `(def h (comp f g))`, the
    /// dispatch function of `(defmulti m f)`, and `(def g f)` where `f`
    /// turns out to be a function (`settle_forms`).
    fn record_var_calls(&mut self, node: Node) {
        let items = forms(node);
        let mut found = Vec::new();
        let mut alias = false;
        match self.head_name(node) {
            Some("def" | "defonce") if items.len() >= 3 => {
                let value = items[items.len() - 1];
                alias = value.kind() != "list_lit";
                self.fn_expr(value, &mut found);
            }
            Some("defmulti") => {
                if let Some(d) = items
                    .iter()
                    .skip(2)
                    .find(|n| !matches!(n.kind(), "str_lit" | "map_lit"))
                {
                    self.fn_expr(*d, &mut found);
                }
            }
            _ => {}
        }
        for f in found {
            let at = self.facts.references.len();
            self.push_call(f, f);
            if alias && let Some(r) = self.facts.references.get_mut(at) {
                r.slot = ALIAS_SLOT.to_string();
            }
        }
    }

    /// `(deftest name …)`, `(t/deftest name …)`, `(defspec name …)`.
    fn is_test_form(&self, node: Node) -> bool {
        let items = forms(node);
        items.get(1).is_some_and(|n| n.kind() == "sym_lit")
            && self
                .head_name(node)
                .is_some_and(|h| cgg_core::stdlib::CLOJURE_TEST_FORMS.contains(&h))
    }

    /// `(in-ns 'a.b)` at the file's level: what follows is defined there.
    fn enter_namespace(&mut self, node: Node) {
        if node.parent().is_none_or(|p| p.kind() != "source") {
            return;
        }
        if let Some(name) = forms(node)
            .get(1)
            .filter(|q| q.kind() == "quoting_lit")
            .and_then(|q| forms(*q).first().copied())
            .filter(|n| n.kind() == "sym_lit")
        {
            self.namespace = self.sym_text(name);
        }
    }

    /// `(require '[a.b :as x])` and its kin outside an `ns` form.
    fn record_loaded(&mut self, node: Node, form: &str) {
        let items: Vec<Node> = forms(node)
            .into_iter()
            .skip(1)
            .filter(|q| q.kind() == "quoting_lit")
            .filter_map(|q| forms(q).first().copied())
            .collect();
        if form == "alias" {
            if let [alias, ns] = items[..] {
                let (alias, path) = (self.sym_text(alias), self.sym_text(ns));
                self.aliases.push((alias.clone(), path.clone()));
                self.push_import("require", path, alias, node);
            }
            return;
        }
        for i in items {
            self.record_require_entry(i, &format!(":{form}"), "");
        }
    }

    fn push_import(&mut self, kind: &str, path: String, alias: String, at: Node) {
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: kind.into(),
            path,
            alias,
            site_line: (at.start_position().row as u32) + 1,
            site_byte: at.start_byte() as u32,
        });
    }

    /// `(:import [java.util Date Map] java.net.URL)`: the class each bare
    /// name is.
    fn note_imports(&mut self, entry: Node) {
        if entry.kind() == "sym_lit" {
            let full = self.sym_text(entry);
            if let Some((_, class)) = full.rsplit_once('.') {
                self.classes.push((class.to_string(), full.clone()));
            }
            return;
        }
        let items = forms(entry);
        let Some(package) = items.first().filter(|n| n.kind() == "sym_lit") else {
            return;
        };
        let package = self.sym_text(*package);
        for c in items.iter().skip(1).filter(|n| n.kind() == "sym_lit") {
            let class = self.sym_text(*c);
            self.classes
                .push((class.clone(), format!("{package}.{class}")));
        }
    }

    /// The options of a `(:gen-class …)` or `(gen-class …)`: which
    /// `prefix`ed functions of the namespace are methods of the class.
    fn note_gen_class(&mut self, options: &[Node]) {
        let mut g = GenClass {
            namespace: self.namespace.clone(),
            prefix: "-".to_string(),
            main: true,
            inherits: false,
            methods: Vec::new(),
        };
        for pair in options.chunks(2) {
            let [key, value] = pair else { continue };
            match self.text(*key) {
                ":prefix" => {
                    g.prefix = match value.kind() {
                        "str_lit" => super::registrar::unquote(self.text(*value)),
                        _ => self.sym_text(*value),
                    };
                }
                ":main" => g.main = !matches!(self.text(*value), "false" | "nil"),
                ":extends" | ":implements" => g.inherits = true,
                ":init" | ":post-init" => g.methods.push(self.sym_text(*value)),
                ":methods" => {
                    for m in forms(*value) {
                        if let Some(n) = forms(m).first() {
                            g.methods.push(self.sym_text(*n));
                        }
                    }
                }
                _ => {}
            }
        }
        self.gen_classes.push(g);
    }

    /// Mark the functions a generated class calls: its declared methods,
    /// `init`, `main`, `java.lang.Object`'s, and any prefixed function of a
    /// class with a superclass or interfaces, whose methods cgg cannot see.
    fn mark_gen_class_methods(&mut self) {
        for g in std::mem::take(&mut self.gen_classes) {
            let start = if g.namespace.is_empty() {
                g.prefix.clone()
            } else {
                format!("{}/{}", g.namespace, g.prefix)
            };
            for d in &mut self.facts.definitions {
                let Some(m) = d.qualified_name.strip_prefix(&start) else {
                    continue;
                };
                if m == "main" && g.main {
                    d.attributes
                        .push(cgg_core::CLOJURE_GEN_CLASS_MAIN_ATTR.to_string());
                } else if g.inherits && !m.is_empty()
                    || g.methods.iter().any(|n| n == m)
                    || cgg_core::stdlib::JAVA_OBJECT_METHODS.contains(&m)
                {
                    d.attributes
                        .push(cgg_core::CLOJURE_GEN_CLASS_ATTR.to_string());
                }
            }
        }
    }

    fn is_ns_form(&self, node: Node) -> bool {
        if let Some(first) = first_form(node) {
            self.text(first) == "ns"
        } else {
            false
        }
    }

    fn is_defn_form(&self, node: Node) -> bool {
        if let Some(first) = first_form(node) {
            let text = self.text(first);
            matches!(
                text,
                "defn"
                    | "defn-"
                    | "defmacro"
                    | "defmacro-"
                    | "def"
                    | "defonce"
                    | "defprotocol"
                    | "definterface"
                    | "deftype"
                    | "defrecord"
                    | "defstruct"
                    | "defmulti"
                    | "defmethod"
            )
        } else {
            false
        }
    }

    fn extract_namespace(&mut self, node: Node) {
        // (ns name (:require [foo.bar :as fb] [baz]) (:use [qux]) ...)
        if let Some(name_node) = forms(node).get(1).copied() {
            // `(ns ^{:added "1.0"} a.b …)`: the metadata is not part of
            // the namespace's name.
            let name_node = name_node.child_by_field_name("name").unwrap_or(name_node);
            // "`(ns ~name)" is a template.
            if name_node.kind() == "unquoting_lit" {
                return;
            }
            self.namespace = self.text(name_node).to_string();
            // Each top-level form after the namespace name is its own
            // `list_lit` like `(:require ...)`. Walk siblings, look for
            // those that start with `:require` / `:use` / `:import`.
            let mut c = node.walk();
            if c.goto_first_child() {
                let _ = c.goto_next_sibling(); // past `(`
                let _ = c.goto_next_sibling(); // past `ns`
                let _ = c.goto_next_sibling(); // past name
                loop {
                    let n = c.node();
                    // `#?(:clj (:require …))`: the reader conditional's
                    // branches hold the directives.
                    for d in reader_branches(n) {
                        self.record_ns_directive(d);
                    }
                    if !c.goto_next_sibling() {
                        break;
                    }
                }
            }
        }
    }

    /// `(:require …)` / `(:use …)` / `(:import …)` inside `ns`.
    fn record_ns_directive(&mut self, n: Node) {
        if n.kind() == "kwd_lit" && self.text(n) == ":gen-class" {
            self.note_gen_class(&[]);
        }
        if n.kind() != "list_lit" {
            return;
        }
        let items = forms(n);
        // First inner child after `(` is the keyword.
        let kw = items
            .first()
            .map(|k| self.text(*k).to_string())
            .unwrap_or_default();
        match kw.as_str() {
            ":require" | ":use" | ":import" | ":require-macros" | ":use-macros" => {
                // The rest of the form is a sequence of vec_lits / sym_lits,
                // some inside reader conditionals (`#?@(:clj ([a :as x]))`).
                for entry in items.into_iter().skip(1) {
                    for e in reader_branches(entry) {
                        self.record_require_entry(e, &kw, "");
                    }
                }
            }
            ":gen-class" => self.note_gen_class(&items[1..]),
            _ => {}
        }
    }

    /// `foo.bar`, `[foo.bar :as fb :refer [f]]`, or a prefix list
    /// (`[foo [bar :as fb] baz]`), whose names follow `prefix`.
    fn record_require_entry(&mut self, node: Node, kw: &str, prefix: &str) {
        let mut kind = match kw {
            ":use" | ":use-macros" => "use",
            ":import" => "import",
            _ => "require",
        };
        if kind == "import" {
            self.note_imports(node);
        }
        let mut alias = String::new();
        let path = match node.kind() {
            "sym_lit" => format!("{prefix}{}", self.sym_text(node)),
            "vec_lit" | "list_lit" => {
                let items = forms(node);
                // `["react" :as react]` names no namespace.
                let path = items
                    .first()
                    .filter(|n| n.kind() == "sym_lit")
                    .map(|n| format!("{prefix}{}", self.sym_text(*n)))
                    .unwrap_or_default();
                if kind == "import" {
                    if node.kind() == "list_lit" {
                        return;
                    }
                } else if items.get(1).is_some_and(|n| n.kind() != "kwd_lit") {
                    for e in items.into_iter().skip(1) {
                        for e in reader_branches(e) {
                            self.record_require_entry(e, kw, &format!("{path}."));
                        }
                    }
                    return;
                }
                let mut refers_all = false;
                let mut refer_names: Vec<String> = Vec::new();
                let mut renames: Vec<(String, String)> = Vec::new();
                for pair in items[items.len().min(1)..].chunks(2) {
                    let [key, value] = pair else { continue };
                    match self.text(*key) {
                        ":as" | ":as-alias" => alias = self.sym_text(*value),
                        // `:refer [a b]` / `:refer (a b)` / `:refer :all`:
                        // the names the file may use bare (a value
                        // reference's scope).
                        ":refer" | ":refer-macros" | ":only" => match value.kind() {
                            "vec_lit" | "list_lit" => {
                                if self.text(*key) == ":only" {
                                    kind = "require";
                                }
                                refer_names.extend(self.symbols_of(*value));
                            }
                            _ => refers_all = true,
                        },
                        ":exclude" => {
                            for name in self.symbols_of(*value) {
                                self.push_import(EXCLUDE, path.clone(), name, node);
                            }
                        }
                        ":rename" => {
                            for kv in forms(*value).chunks(2) {
                                if let [from, to] = kv {
                                    renames
                                        .push((self.sym_text(*from), self.sym_text(*to)));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if refers_all {
                    self.refer_all_from(&path);
                }
                // `:refer [f]` / `:refer :all`: the bare names the file
                // reaches in that namespace (`refer` / `refer-all`).
                for (from, to) in &renames {
                    self.referred.push(to.clone());
                    if !path.is_empty() {
                        let var = format!("{path}/{from}");
                        self.push_import(REFER_AS, var, to.clone(), node);
                        self.push_import(EXCLUDE, path.clone(), from.clone(), node);
                    }
                }
                refer_names.retain(|n| !renames.iter().any(|(from, _)| from == n));
                for name in refer_names {
                    if !path.is_empty() {
                        self.push_import("refer", path.clone(), name.clone(), node);
                    }
                    self.referred.push(name);
                }
                if refers_all && !path.is_empty() {
                    self.push_import("refer-all", path.clone(), String::new(), node);
                }
                path
            }
            _ => return,
        };
        if path.is_empty() {
            return;
        }
        if kind == "use" {
            self.refer_all_from(&path);
        }
        if !alias.is_empty() {
            self.aliases.push((alias.clone(), path.clone()));
        }
        self.push_import(kind, path, alias, node);
    }

    /// The symbols directly in a vector or list, without their metadata.
    fn symbols_of(&self, n: Node) -> Vec<String> {
        forms(n)
            .into_iter()
            .filter(|n| n.kind() == "sym_lit")
            .map(|n| self.sym_parts(n).1.to_string())
            .collect()
    }

    fn record_callable(&mut self, node: Node) {
        // (defn name [...] ...) — `(defn ^:private name …)`, `^{…}`,
        // `#^Tag` and stacked metadata belong to the symbol node but are
        // not part of the name (`sym_text`), nor is metadata on the form.
        if let Some(name_node) = forms(node).get(1).copied() {
            // `(defmulti ^:private ~n …)`: a template's unquoted name.
            if name_node.kind() == "unquoting_lit" {
                return;
            }
            let name = self.sym_text(name_node);
            // `(defn ~n …)` / `(defn ~(symbol …) …)` inside a syntax-quote:
            // a template whose name the macro computes, not a definition.
            if name.is_empty() || name.starts_with('~') {
                return;
            }

            let mut qn = self.qn(&name);
            let mut simple = name;
            let variant = DefVariant::FreeFunction;
            // A macro: `settle_defn_macros` reads which namespaces define a
            // `defn`-style one.
            let mut attributes = self.name_metadata_flags(name_node);
            match self.head_name(node) {
                Some("defmacro" | "defmacro-") => attributes.push(MACRO_ATTR.to_string()),
                Some("defmulti") => attributes.push(format!("{MULTI_ATTR}{qn}")),
                // `(defmethod m :k [x] …)` / `(defmethod alias/m :k …)`: one
                // implementation of the multimethod `m`, named by its
                // dispatch value (`m[:k]`) — reached through the
                // multimethod's dispatch, never by a call naming `m`.
                Some("defmethod") => {
                    let (ns, m) = self.sym_parts(name_node);
                    let target = if ns.is_empty() {
                        self.qn(m)
                    } else {
                        format!("{}/{m}", self.resolve_ns(ns))
                    };
                    attributes.push(format!("{MULTI_ATTR}{target}"));
                    let dispatch = forms(node)
                        .get(2)
                        .map(|d| {
                            let t: String = self
                                .text(*d)
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            t.chars().take(60).collect::<String>()
                        })
                        .unwrap_or_default();
                    qn = format!("{qn}[{dispatch}]");
                    simple = format!("{simple}[{dispatch}]");
                }
                _ => {}
            }
            let (sl, el) = (
                (node.start_position().row as u32) + 1,
                (node.end_position().row as u32) + 1,
            );
            self.facts.definitions.push(DefRecord {
                simple_name: simple,
                qualified_name: qn,
                variant,
                start_line: sl,
                end_line: el,
                start_byte: node.start_byte() as u32,
                end_byte: node.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(node)),
                visibility: String::new(),
                attributes,
                ..Default::default()
            });
        }
    }

    /// The namespace an alias (or a full name) stands for in this file.
    fn resolve_ns<'s>(&'s self, ns: &'s str) -> &'s str {
        self.aliases
            .iter()
            .find(|(a, _)| a == ns)
            .map_or(ns, |(_, p)| p.as_str())
    }

    /// `(import-vars [a.b f g] …)`: this namespace re-exports `a.b/f` as
    /// `this/f` — a `reexport` import record, `path` the source var and
    /// `alias` the re-exported one (read by `settle_defn_macros`).
    fn record_reexports(&mut self, node: Node) {
        for v in forms(node).into_iter().skip(1) {
            if v.kind() != "vec_lit" {
                continue;
            }
            let items = forms(v);
            let Some(src) = items.first().filter(|n| n.kind() == "sym_lit") else {
                continue;
            };
            let src_ns = self.resolve_ns(&self.sym_text(*src)).to_string();
            for n in items.iter().skip(1).filter(|n| n.kind() == "sym_lit") {
                let name = self.sym_parts(*n).1.to_string();
                self.facts.imports.push(ImportRecord {
                    scope: None,
                    kind: REEXPORT.into(),
                    path: format!("{src_ns}/{name}"),
                    alias: self.qn(&name),
                    site_line: (n.start_position().row as u32) + 1,
                    site_byte: n.start_byte() as u32,
                });
            }
        }
    }

    /// `(x/defn …)` / `(a.b/defmethod …)`: the operator's namespace (through
    /// the file's aliases) and name, `a.b/defn`, when the name is one of
    /// `CLOJURE_DEFN_MACRO_NAMES` and a symbol follows.
    fn qualified_def_head(&self, node: Node) -> Option<String> {
        let items = forms(node);
        let head = *items.first()?;
        if head.kind() != "sym_lit" || items.get(1)?.kind() != "sym_lit" {
            return None;
        }
        let (ns, name) = self.sym_parts(head);
        if ns.is_empty()
            || !cgg_core::frameworks::rules::CLOJURE_DEFN_MACRO_NAMES.contains(&name)
        {
            return None;
        }
        Some(format!("{}/{name}", self.resolve_ns(ns)))
    }

    /// A method list of a `defprotocol`/`definterface` (a declaration) or of
    /// a `deftype`/`defrecord`/`reify`/`proxy`/`extend-type`/
    /// `extend-protocol` (an implementation): `(m [this x] …)`.
    fn method_spec(&self, list: Node) -> Option<MethodSpec> {
        use cgg_core::stdlib as std_t;
        let parent = list.parent().filter(|p| p.kind() == "list_lit")?;
        let h = self.head_name(parent)?;
        if !std_t::CLOJURE_PROTOCOL_DECL_FORMS.contains(&h)
            && !std_t::CLOJURE_METHOD_IMPL_FORMS.contains(&h)
        {
            return None;
        }
        let items = forms(list);
        let name = *items.first().filter(|n| n.kind() == "sym_lit")?;
        let shape = items.get(1).is_some_and(|n| {
            n.kind() == "vec_lit"
                || n.kind() == "list_lit"
                    && forms(*n).first().is_some_and(|v| v.kind() == "vec_lit")
        });
        if !shape {
            return None;
        }
        let siblings = forms(parent);
        let pos = siblings.iter().position(|n| n.id() == list.id())?;
        let sym = |i: usize| {
            siblings
                .get(i)
                .filter(|n| n.kind() == "sym_lit")
                .map(|n| self.sym_parts(*n).1.to_string())
        };
        // The nearest symbol before the method, at or after `from`.
        // The nearest type or protocol before the method, at or after
        // `from`: the last form that is not itself a method list (`nil`
        // and `String` alike in `extend-protocol`).
        let last_sym = |from: usize| {
            (from..pos).rev().find_map(|i| {
                let n = siblings[i];
                match n.kind() {
                    "list_lit" => None,
                    "sym_lit" => Some(self.sym_parts(n).1.to_string()),
                    _ => Some(self.text(n).to_string()),
                }
            })
        };
        let method = self.sym_parts(name).1.to_string();
        if std_t::CLOJURE_PROTOCOL_DECL_FORMS.contains(&h) {
            let protocol = sym(1)?;
            return Some(MethodSpec {
                method,
                owner: None,
                protocol,
                decl: true,
            });
        }
        if !std_t::CLOJURE_METHOD_IMPL_FORMS.contains(&h) {
            return None;
        }
        let (owner, protocol) = match h {
            "deftype" | "defrecord" => (sym(1), last_sym(3)),
            "extend-type" => (sym(1), last_sym(2)),
            "extend-protocol" => (last_sym(2), sym(1)),
            "proxy" => (
                None,
                siblings
                    .get(1)
                    .filter(|v| v.kind() == "vec_lit")
                    .and_then(|v| forms(*v).into_iter().find(|n| n.kind() == "sym_lit"))
                    .map(|n| self.sym_parts(n).1.to_string()),
            ),
            _ => (None, last_sym(1)),
        };
        let protocol = protocol?;
        Some(MethodSpec {
            method,
            owner,
            protocol,
            decl: false,
        })
    }

    /// A protocol method's declaration is a var of the namespace
    /// (`ns/m`, abstract); an implementation is a method of its type, or
    /// of the protocol for `reify`/`proxy` (`ns/T.m`). Both carry
    /// `protocol:P`, which links a declaration to its implementations
    /// (`dispatch::fanout`).
    fn record_method(&mut self, node: Node, m: MethodSpec) {
        let qn = if m.decl {
            self.qn(&m.method)
        } else {
            let owner = m.owner.as_deref().unwrap_or(&m.protocol);
            self.qn(&format!("{owner}.{}", m.method))
        };
        let mut attributes = vec![format!("{PROTOCOL_ATTR}{}", m.protocol)];
        if m.decl {
            attributes.push("abstract".to_string());
        }
        // An implementation is reached through its protocol's dispatch,
        // never by a call naming `m`, which is the protocol's var: its
        // simple name is `Type.m` (`dispatch::fanout` reads the method
        // back off it).
        let simple = if m.decl {
            m.method
        } else {
            qn.rsplit_once('/')
                .map_or(m.method.clone(), |(_, s)| s.to_string())
        };
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: if m.decl {
                DefVariant::TraitMethod
            } else {
                DefVariant::InherentMethod
            },
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes,
            ..Default::default()
        });
    }

    /// `(k [x] …)` / `(k ([x] …) ([x y] …))` in a `letfn` vector.
    fn is_letfn_spec(&self, node: Node) -> bool {
        // `fn_spec_owner` places a spec in the form's binding vector only.
        node.kind() == "list_lit"
            && fn_spec_owner(node, self.source)
                .is_some_and(|owner| self.head_name(owner) == Some("letfn"))
    }

    /// A `letfn` spec is a local function of the form (WS37): a callable
    /// nested in the definition holding the form (`ns/outer.k`), simple
    /// name `k`, tagged [`cgg_core::CLOJURE_LETFN_ATTR`]. It is reached by
    /// a bare call inside the form's scope, never from another file.
    fn record_letfn(&mut self, node: Node) {
        let Some(name_node) = forms(node).first().copied() else {
            return;
        };
        if name_node.kind() != "sym_lit" {
            return;
        }
        let name = self.sym_text(name_node);
        if name.is_empty() || name.starts_with('~') || name.contains('/') {
            return;
        }
        let (start, end) = (node.start_byte() as u32, node.end_byte() as u32);
        let parent = self
            .facts
            .definitions
            .iter()
            .filter(|d| d.start_byte <= start && end <= d.end_byte)
            .min_by_key(|d| d.end_byte - d.start_byte)
            .map(|d| d.qualified_name.clone());
        let qn = match parent {
            Some(p) => format!("{p}.{name}"),
            None => self.qn(&name),
        };
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: start,
            end_byte: end,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: vec![cgg_core::CLOJURE_LETFN_ATTR.to_string()],
            ..Default::default()
        });
    }

    /// Remember the names a `letfn` binds, with the declaration byte
    /// `binding_spans` gives them.
    fn note_letfn(&mut self, node: Node) {
        let Some(v) = forms(node)
            .get(1)
            .copied()
            .filter(|v| v.kind() == "vec_lit")
        else {
            return;
        };
        // `binding_spans` declares a `letfn`'s names at the form's start.
        let decl = node.start_byte() as u32;
        for spec in forms(v) {
            if let Some(n) = forms(spec).first().copied()
                && n.kind() == "sym_lit"
            {
                let name = self.sym_parts(n).1.to_string();
                self.letfn_bound.entry(name).or_default().push(decl);
            }
        }
    }

    fn record_call(&mut self, node: Node) {
        // (func_name ...)
        // `^String (f x)`: the type hint is the form's metadata, not its
        // operator.
        if let Some(func_node) = first_form(node)
            && func_node.kind() == "sym_lit"
        {
            let name = self.push_call(func_node, node);
            if name.is_empty() {
                return;
            }

            // The rule engine matches `registrars` against the last
            // dotted segment of the context, and it does not split
            // on `/` — so a namespace-qualified operator like
            // `compojure.core/GET` has to be reduced to `GET` here
            // or no rule could ever see it.
            let verb = super::registrar::last_segment(&name).to_string();
            if self.ctx.is_registrar_verb(&verb)
                && self.operator_admits(&name, &verb, node)
            {
                self.record_registrar(node, &verb);
            }
        }
    }

    /// Record a call of the function `sym` names, at `site`; the name as
    /// written, empty when nothing is recorded.
    fn push_call(&mut self, sym: Node, site: Node) -> String {
        let name = self.sym_text(sym);
        if name.is_empty() || name.starts_with(':') {
            return String::new();
        }
        // `(Foo. x)`, `(new Foo x)`: the class, which may be a type of the
        // tree (`settle_forms`).
        let class = match name.strip_suffix('.') {
            Some(c) if !c.is_empty() && !c.starts_with('.') => Some(c.to_string()),
            _ if name == "new" => forms(site)
                .get(1)
                .filter(|c| c.kind() == "sym_lit")
                .map(|c| self.sym_text(*c)),
            _ => None,
        };
        let slot = class.map_or(String::new(), |c| {
            let full = if c.contains('.') {
                c
            } else if let Some((_, full)) = self.classes.iter().find(|(n, _)| *n == c) {
                full.clone()
            } else {
                class_name(&self.namespace, &c)
            };
            format!("{CLASS_SLOT}{full}")
        });
        self.facts.references.push(RefRecord {
            property_read: false,
            name: name.clone(),
            receiver_hint: String::new(),
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            slot,
            ..Default::default()
        });
        name
    }

    /// Whether the operator as written (`GET`, `c/GET`, `http/get`) can be
    /// a registrar of a rule listing its verb, judged by the namespace it
    /// names: a qualified operator only through an alias (or a full
    /// namespace) under one of those rules' `detect` prefixes, so
    /// clj-http's `(http/get url opts)` is no route. A bare operator
    /// with a leading route string keeps its reading; without one it is
    /// admitted only when the file refers the verb (or all of a
    /// namespace) from such a namespace, so `(get m k)`-shaped forms of
    /// other libraries capture nothing. A verb no rule names (a user
    /// verb) is admitted as before.
    fn operator_admits(&self, written: &str, verb: &str, node: Node) -> bool {
        let prefixes: Vec<&str> = cgg_core::frameworks::rules::SPECS
            .iter()
            .filter(|s| s.language == "clojure")
            .filter(|s| {
                s.registrars.iter().any(|r| {
                    cgg_core::frameworks::split_registrar_slot(r)
                        .0
                        .eq_ignore_ascii_case(verb)
                })
            })
            .flat_map(|s| s.detect.iter().copied())
            .collect();
        if prefixes.is_empty() {
            return true;
        }
        let under = |ns: &str| prefixes.iter().any(|d| ns.starts_with(d));
        if let Some((qualifier, _)) = written.rsplit_once('/') {
            let ns = self
                .aliases
                .iter()
                .find(|(a, _)| a == qualifier)
                .map_or(qualifier, |(_, p)| p.as_str());
            return under(ns);
        }
        match forms(node).get(1).map(|n| n.kind()) {
            Some("str_lit") => return true,
            // An id-keyed registration (re-frame's `(reg-sub ::items …)`)
            // in a file requiring the library at all; core.match's
            // `(options :guard …)` pattern is none.
            Some("kwd_lit") => return self.facts.imports.iter().any(|i| under(&i.path)),
            _ => {}
        }
        self.facts.imports.iter().any(|i| {
            under(&i.path)
                && match i.kind.as_str() {
                    "refer" => i.alias == verb,
                    "refer-all" | "use" => true,
                    _ => false,
                }
        })
    }

    /// Capture the argument slots of a Compojure/Ring registration form.
    ///
    /// `(GET "/users" [] list-users)` hands control to `list-users`
    /// without calling it, which is exactly what
    /// `super::registrar::capture` exists to record. That helper cannot
    /// be used here: it locates arguments through `arguments_of`, which
    /// wants a distinct argument-list node, and Clojure has none — a
    /// call is a `list_lit` whose operator and operands are siblings
    /// under the same parent. So the same shapes are read off the
    /// s-expression directly, emitting the same
    /// `VALUE_REF_HINT`/`STRING_REF_HINT` records with the same
    /// `context`/`route` slots.
    ///
    /// Like that helper this is deliberately over-eager and gated only
    /// on the verb; the framework rule engine decides whether a record
    /// means anything, and an unmatched one is inert.
    fn record_registrar(&mut self, node: Node, verb: &str) {
        if !self.ctx.is_registrar_verb(verb) {
            return;
        }
        // Everything after the operator symbol.
        let elems: Vec<Node> = forms(node).into_iter().skip(1).collect();
        if elems.is_empty() {
            return;
        }

        let core_verb =
            cgg_core::stdlib::stdlib_names("clojure").is_some_and(|s| s.contains(verb));
        // Only a *leading* string is a route. `(get headers "accept")`
        // shares the verb `get` with every HTTP router in the table, and
        // treating its second argument as an identity would make Clojure's
        // single most common map lookup look like a route registration.
        // A leading keyword is the identity of a registration keyed by id
        // (re-frame's `(reg-event-db ::save (fn [db _] …))`), except on a
        // `clojure.core` verb, where it is that function's argument.
        let (route, keyword_route) = match elems.first() {
            Some(n) if n.kind() == "str_lit" => {
                (super::registrar::unquote(self.text(*n)), false)
            }
            Some(n) if n.kind() == "kwd_lit" && !core_verb => {
                (self.text(*n).to_string(), true)
            }
            _ => (String::new(), false),
        };

        // Compojure's arity is `(VERB path binding & body)`. The slot
        // right after the path destructures the request — `req`, `[]`,
        // `{:keys [id]}` — and never names a handler, so claiming it
        // would bind every route to whatever definition happens to
        // share the binding's name. An id-keyed registration has no
        // binding slot.
        let binding_pos = (!route.is_empty() && !keyword_route).then_some(1usize);
        // Without a route, a verb that is also a `clojure.core` function
        // is that function: `(get table k)` reads a map, and `table` is no
        // handler. (`(defroutes app handler)` keeps its captures.)
        let core_call = route.is_empty() && core_verb;

        let mut out: Vec<RefRecord> = Vec::new();
        let mut body: Vec<Node> = Vec::new();
        let mut named_target = false;

        for (i, el) in elems.iter().enumerate() {
            let line = (el.start_position().row as u32) + 1;
            let byte = el.start_byte() as u32;
            match el.kind() {
                "str_lit" => {
                    // The leading string is the route itself, already
                    // carried in `route`; a later one may name the
                    // target. A lone string is both at once, so it is
                    // kept — the same rule `registrar::capture` applies.
                    if i == 0 && !route.is_empty() && elems.len() > 1 {
                        continue;
                    }
                    let s = super::registrar::unquote(self.text(*el));
                    if s.is_empty() {
                        continue;
                    }
                    out.push(RefRecord {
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
                        name: s,
                        receiver_hint: cgg_core::STRING_REF_HINT.to_string(),
                        site_line: line,
                        site_byte: byte,
                        context: verb.to_string(),
                        route: route.clone(),
                        kwargs: Vec::new(),
                        retyped_receiver: false,
                        receiver_module: None,
                        name_arg: String::new(),
                        slot: String::new(),
                        kotlin: None,
                    });
                }
                "sym_lit" => {
                    if Some(i) == binding_pos || core_call {
                        continue;
                    }
                    let t = super::registrar::last_segment(self.text(*el))
                        .trim_start_matches(['\'', '#', '@']);
                    if t.is_empty()
                        || !t.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    {
                        continue;
                    }
                    named_target = true;
                    out.push(RefRecord {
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
                        name: t.to_string(),
                        receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                        site_line: line,
                        site_byte: byte,
                        context: verb.to_string(),
                        route: route.clone(),
                        kwargs: Vec::new(),
                        retyped_receiver: false,
                        receiver_module: None,
                        name_arg: String::new(),
                        slot: String::new(),
                        kotlin: None,
                    });
                }
                "list_lit" | "anon_fn_lit" if Some(i) != binding_pos => {
                    body.push(*el);
                }
                // A vector or map in a route form is data — the binding
                // vector, a middleware stack, a Reitit route table. None
                // of them is a handler reference.
                _ => {}
            }
        }

        self.synthesize_inline_handler(&route, named_target, &body, verb, &mut out);
        self.facts.references.extend(out);
    }

    /// Name the body of a route registration so it can be a handler.
    ///
    /// Compojure's dominant idiom writes the handler in place —
    /// `(GET "/" [] (home-page))` — so there is no callable for a rule
    /// to mark and the whole framework enumerates nothing. Worse, the
    /// body usually sits inside `(defroutes …)`, which is not a
    /// definition either, so the calls it makes have no owner at all.
    /// Mirrors `ruby.rs::extract_inline_handler` and is gated the same
    /// way — on the registrar verb and a leading route string (or id
    /// keyword, re-frame's `(reg-sub ::items (fn [db] …))`), and only
    /// when no argument already names a handler — so `(wrap-defaults
    /// app-routes site-defaults)` and every ordinary form mint nothing.
    fn synthesize_inline_handler(
        &mut self,
        route: &str,
        named_target: bool,
        body: &[Node],
        verb: &str,
        out: &mut Vec<RefRecord>,
    ) {
        if route.is_empty() || named_target || body.is_empty() {
            return;
        }
        let first = body[0];
        let last = body[body.len() - 1];
        let line = (first.start_position().row as u32) + 1;
        let simple = format!("handler_at_{line}");
        let qn = self.qn(&simple);
        self.facts.definitions.push(DefRecord {
            simple_name: simple.clone(),
            qualified_name: qn,
            variant: DefVariant::NamedClosure,
            start_line: line,
            end_line: (last.end_position().row as u32) + 1,
            start_byte: first.start_byte() as u32,
            end_byte: last.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(first)),
            visibility: String::new(),
            attributes: vec!["synthetic".to_string()],
            ..Default::default()
        });
        out.push(RefRecord {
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
            site_line: line,
            site_byte: first.start_byte() as u32,
            context: verb.to_string(),
            route: route.to_string(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
    }
}

/// The forms `ClojureWalker::walk` reads in their own way.
const SPECIAL_FORMS: &[&str] = &[
    "quote",
    "in-ns",
    "require",
    "use",
    "import",
    "require-macros",
    "alias",
    "gen-class",
    "case",
    ".",
    "..",
];
/// Marks a test's callable.
const TEST_ATTR: &str = "test";
/// `ImportRecord::kind` of a renamed refer: `path` is the var (`a.b/f`),
/// `alias` its name in this file.
const REFER_AS: &str = cgg_core::CLOJURE_REFER_AS_KIND;
/// `ImportRecord::kind` of a name (`alias`) a `:use` or `:refer :all` of
/// `path` leaves out.
const EXCLUDE: &str = cgg_core::CLOJURE_EXCLUDE_KIND;
/// `RefRecord::slot` of `(def g f)`'s reference to `f`, and the start of
/// that of a construction (`new:a_b.Foo`), until `settle_forms` reads it.
const ALIAS_SLOT: &str = "alias";
const CLASS_SLOT: &str = "new:";

/// A class `:gen-class` generates from a namespace's functions.
struct GenClass {
    namespace: String,
    prefix: String,
    main: bool,
    /// It has a superclass or interfaces.
    inherits: bool,
    methods: Vec<String>,
}

/// The Java name of the type `name` of namespace `ns` (`a-b.c` makes
/// `a_b.c.Name`).
fn class_name(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{}.{name}", ns.replace('-', "_"))
    }
}

/// Marks a definition made by a qualified `x/defn`-style head, with the
/// macro it names (`a.b/defn`), until `settle_defn_macros` decides it.
const DEFN_VIA: &str = "defn-via:";
/// `ImportRecord::kind` of an `import-vars` re-export.
const REEXPORT: &str = cgg_core::CLOJURE_REEXPORT_KIND;
/// Names the multimethod a `defmulti` declares or a `defmethod` implements.
const MULTI_ATTR: &str = cgg_core::CLOJURE_MULTIMETHOD_ATTR;
/// Marks a `defmacro` definition.
const MACRO_ATTR: &str = "macro";
/// Names the protocol (or interface) a method declares or implements.
const PROTOCOL_ATTR: &str = cgg_core::CLOJURE_PROTOCOL_ATTR;

/// A method list inside a protocol declaration or a type's body.
struct MethodSpec {
    method: String,
    /// The implementing type (`deftype T`, `extend-type T`); none for
    /// `reify`/`proxy` and declarations.
    owner: Option<String>,
    protocol: String,
    decl: bool,
}

/// What takes every file to know: a construction (`(Foo. x)`, `(new Foo
/// x)`) of a type the tree defines is a call of its `->Foo`, and `(def g
/// f)` a call of `f` when `f` is a function; else the record goes. Runs
/// after [`settle_defn_macros`].
pub fn settle_forms(facts: &mut [&mut FileFacts]) {
    let mut types: HashMap<String, String> = HashMap::new();
    let mut functions: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let aliased = facts
        .iter()
        .any(|f| f.references.iter().any(|r| r.slot == ALIAS_SLOT));
    for d in facts.iter().flat_map(|f| f.definitions.iter()) {
        let (ns, name) = d
            .qualified_name
            .split_once('/')
            .unwrap_or(("", &d.simple_name));
        if d.is_clojure_type() {
            let slash = if ns.is_empty() { "" } else { "/" };
            types.insert(class_name(ns, name), format!("{ns}{slash}->{name}"));
        } else if aliased && is_function(d) {
            functions.insert(d.qualified_name.clone());
        }
    }
    for f in facts.iter_mut() {
        let f = &mut **f;
        let mut dropped = false;
        for r in f.references.iter_mut().filter(|r| !r.slot.is_empty()) {
            if let Some(class) = r.slot.strip_prefix(CLASS_SLOT) {
                if let Some(ctor) = types.get(class) {
                    r.name = ctor.clone();
                }
                r.slot.clear();
            } else if r.slot == ALIAS_SLOT {
                let own = f
                    .definitions
                    .iter()
                    .filter(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte)
                    .find_map(|d| d.qualified_name.split_once('/'))
                    .map_or("", |(ns, _)| ns);
                let named = |n: &str| functions.contains(n);
                let function = match r.name.split_once('/') {
                    Some((q, v)) => f
                        .imports
                        .iter()
                        .filter(|i| i.kind == "require" && i.alias == q)
                        .map(|i| i.path.as_str())
                        .chain([q])
                        .any(|ns| named(&format!("{ns}/{v}"))),
                    None => {
                        named(&format!("{own}/{}", r.name))
                            || named(&r.name)
                            || f.imports.iter().any(|i| match i.kind.as_str() {
                                "refer" if i.alias == r.name => {
                                    named(&format!("{}/{}", i.path, r.name))
                                }
                                REFER_AS if i.alias == r.name => named(&i.path),
                                "use" | "refer-all" => {
                                    named(&format!("{}/{}", i.path, r.name))
                                }
                                _ => false,
                            })
                    }
                };
                if function {
                    r.slot.clear();
                } else {
                    dropped = true;
                }
            }
        }
        if dropped {
            f.references.retain(|r| r.slot != ALIAS_SLOT);
        }
    }
}

/// Whether a definition is certainly a function: a `defn` of any macro, a
/// multimethod or a protocol's method.
fn is_function(d: &DefRecord) -> bool {
    let head = d.signature_hint.trim_start_matches('(');
    let head = head.split_whitespace().next().unwrap_or("");
    matches!(head.rsplit('/').next(), Some("defn" | "defn-" | "defmulti"))
        || d.attributes.iter().any(|a| a == "abstract")
}

/// Keep a qualified `x/defn`-style definition only when its macro is a
/// schema library's (`CLOJURE_DEFN_MACRO_NAMESPACES`) or a macro of that
/// name some namespace of the tree defines; the operator's call record at
/// the form is then dropped, as a plain `defn` records none. Otherwise the
/// form stays a call.
pub fn settle_defn_macros(facts: &mut [&mut FileFacts]) {
    use cgg_core::frameworks::rules::CLOJURE_DEFN_MACRO_NAMESPACES as LIBS;
    if !facts.iter().any(|f| {
        f.definitions
            .iter()
            .any(|d| d.attributes.iter().any(|a| a.starts_with(DEFN_VIA)))
    }) {
        return;
    }
    let mut macros: std::collections::HashSet<String> = facts
        .iter()
        .flat_map(|f| f.definitions.iter())
        .filter(|d| d.attributes.iter().any(|a| a == MACRO_ATTR))
        .map(|d| d.qualified_name.clone())
        .collect();
    // A macro re-exported (`import-vars`) is that namespace's too; chains
    // settle in a few passes.
    let reexports: Vec<(&str, &str)> = facts
        .iter()
        .flat_map(|f| f.imports.iter())
        .filter(|i| i.kind == REEXPORT)
        .map(|i| (i.path.as_str(), i.alias.as_str()))
        .collect();
    for _ in 0..4 {
        let more: Vec<String> = reexports
            .iter()
            .filter(|(src, dst)| macros.contains(*src) && !macros.contains(*dst))
            .map(|(_, dst)| dst.to_string())
            .collect();
        if more.is_empty() {
            break;
        }
        macros.extend(more);
    }
    for f in facts.iter_mut() {
        let mut dropped_calls: Vec<u32> = Vec::new();
        f.definitions.retain_mut(|d| {
            let Some(i) = d.attributes.iter().position(|a| a.starts_with(DEFN_VIA))
            else {
                return true;
            };
            let via = d.attributes.remove(i);
            let via = &via[DEFN_VIA.len()..];
            let ns = via.rsplit_once('/').map_or("", |(n, _)| n);
            let keep = macros.contains(via) || LIBS.contains(&ns);
            if keep {
                dropped_calls.push(d.start_byte);
            }
            keep
        });
        if !dropped_calls.is_empty() {
            f.references.retain(|r| {
                r.value_ref
                    || !r.receiver_hint.is_empty()
                    || !dropped_calls.contains(&r.site_byte)
            });
        }
    }
}

/// A form, or — for a reader conditional (`#?(:clj a :cljs b)`) — the
/// forms of every branch, spliced ones (`#?@(:clj (a b))`) unwrapped.
fn reader_branches(n: Node) -> Vec<Node> {
    match n.kind() {
        "read_cond_lit" | "splicing_read_cond_lit" => {
            let splice = n.kind() == "splicing_read_cond_lit";
            forms(n)
                .into_iter()
                .filter(|f| f.kind() != "kwd_lit")
                .flat_map(|f| {
                    if splice && matches!(f.kind(), "list_lit" | "vec_lit") {
                        forms(f)
                    } else {
                        vec![f]
                    }
                })
                .collect()
        }
        _ => vec![n],
    }
}

/// The forms of a collection or list: its named children, less metadata,
/// comments and `#_` discards.
fn forms(node: Node) -> Vec<Node> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .filter(|n| {
            !matches!(
                n.kind(),
                "meta_lit" | "old_meta_lit" | "comment" | "dis_expr"
            )
        })
        .collect()
}

/// The operator, when it can be `clojure.core`'s: written bare or through
/// that namespace.
fn core_head<'s>(list: Node, src: &'s [u8]) -> Option<&'s str> {
    let head = first_form(list)?;
    if head.kind() != "sym_lit" {
        return None;
    }
    let text = |n: Node| n.utf8_text(src).unwrap_or("");
    match head.child_by_field_name("namespace").map(text) {
        None | Some("clojure.core" | "cljs.core") => {
            Some(text(head.child_by_field_name("name").unwrap_or(head)))
        }
        _ => None,
    }
}

/// Whether `list` is a step of a thread-first form around it, which puts
/// the threaded value before its written arguments.
fn threaded_first(list: Node, src: &[u8]) -> bool {
    let Some(p) = list
        .parent()
        .filter(|p| matches!(p.kind(), "list_lit" | "anon_fn_lit"))
    else {
        return false;
    };
    let at = || forms(p).iter().position(|n| n.id() == list.id());
    match core_head(p, src) {
        Some("->" | "some->" | "doto") => at().is_some_and(|i| i >= 2),
        Some("cond->") => at().is_some_and(|i| i >= 3 && i % 2 == 1),
        _ => false,
    }
}

/// The first of [`forms`], without collecting the others.
fn first_form(node: Node) -> Option<Node> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| {
        !matches!(
            n.kind(),
            "meta_lit" | "old_meta_lit" | "comment" | "dis_expr"
        )
    })
}

/// A bare symbol names a var of its own namespace or one the `ns` form
/// refers (`:refer [f]`, `:refer :all`, `:use`); it never reaches
/// another namespace's function by name, so a bare value reference to
/// neither is a local cgg cannot see (a library macro's binding) and is
/// dropped. `alias/f` is kept: it resolves through the alias.
fn keep_reachable_values(facts: &mut FileFacts, referred: &[String], refer_all: bool) {
    if refer_all {
        return;
    }
    let own: std::collections::HashSet<&str> = facts
        .definitions
        .iter()
        .map(|d| d.simple_name.as_str())
        .collect();
    let constructs = |name: &str| {
        name.strip_prefix("map->")
            .or_else(|| name.strip_prefix("->"))
            .is_some_and(|t| own.contains(t))
    };
    let keep: Vec<bool> = facts
        .references
        .iter()
        .map(|r| {
            !r.value_ref
                || r.name.contains('/') && r.name.len() > 1
                || own.contains(r.name.as_str())
                || constructs(&r.name)
                || referred.contains(&r.name)
        })
        .collect();
    let mut i = 0;
    facts.references.retain(|_| {
        i += 1;
        keep[i - 1]
    });
}

/// WS26: function values. Recorded only under `reference_sites`.
impl ClojureWalker<'_> {
    /// `(:require [x :refer :all])` / `(:use x)`: any bare name may come
    /// from `x` — unless `x` is the standard library (`clojure.test`),
    /// which defines none of the tree's functions.
    fn refer_all_from(&mut self, ns: &str) {
        if !cgg_core::stdlib::stdlib_modules("clojure").contains(&ns) {
            self.refer_all = true;
        }
    }

    /// `(ns, name)` of a symbol, read without its metadata.
    fn sym_parts(&self, sym: Node) -> (&str, &str) {
        let name = sym
            .child_by_field_name("name")
            .map_or_else(|| self.text(sym), |n| self.text(n));
        let ns = sym
            .child_by_field_name("namespace")
            .map_or("", |n| self.text(n));
        (ns, name)
    }

    /// `(comment …)` or `(clojure.core/comment …)`.
    fn is_comment_form(&self, list: Node) -> bool {
        let Some(head) = first_form(list) else {
            return false;
        };
        if head.kind() != "sym_lit" {
            return false;
        }
        matches!(self.sym_parts(head), ("" | "clojure.core", "comment"))
    }

    /// The operator's name, without namespace (`clojure.core/let` is `let`).
    fn head_name(&self, list: Node) -> Option<&str> {
        let head = first_form(list)?;
        (head.kind() == "sym_lit").then(|| self.sym_parts(head).1)
    }

    /// A symbol in value position: a reference to the function it names,
    /// unless a local binds the name (`check_locals`).
    fn push_value(&mut self, sym: Node, check_locals: bool) {
        let (ns, name) = self.sym_parts(sym);
        // A Java class or a namespace (`java.util.Date`, `clojure.string`)
        // is not a function; nor are `&`, `_` or a reader literal.
        if name.is_empty()
            || name == "&"
            || name == "_"
            || name.starts_with(['%', '.'])
            || (ns.is_empty() && name.contains('.'))
            || name.ends_with('.')
        {
            return;
        }
        let at = sym.start_byte() as u32;
        if check_locals && ns.is_empty() {
            // The innermost binding of the name around the value; a
            // `letfn`'s is the local function itself (WS37).
            let innermost = self.bound.get(name).and_then(|v| {
                v.iter()
                    .filter(|&&(s, e, _)| s <= at && at < e)
                    .min_by_key(|&&(s, e, _)| e - s)
                    .copied()
            });
            if let Some((_, _, decl)) = innermost
                && !self
                    .letfn_bound
                    .get(name)
                    .is_some_and(|v| v.contains(&decl))
            {
                return;
            }
        }
        let full = if ns.is_empty() {
            name.to_string()
        } else {
            format!("{ns}/{name}")
        };
        self.facts.references.push(RefRecord {
            property_read: false,
            name: full,
            site_line: (sym.start_position().row as u32) + 1,
            site_byte: sym.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }

    /// A form in value position: a symbol, or the elements of a vector or
    /// the values of a map holding one (`{:handler f}`, `[f g]`). Lists
    /// are calls and are walked on their own.
    fn value_form(&mut self, n: Node) {
        match n.kind() {
            "sym_lit" => self.push_value(n, true),
            "quoting_lit" => {
                if let Some(s) = self.quoted_var(n) {
                    self.push_value(s, false);
                }
            }
            // "`f": the var's full name.
            "syn_quoting_lit" => {
                for s in forms(n).into_iter().filter(|s| s.kind() == "sym_lit") {
                    self.push_value(s, false);
                }
            }
            "vec_lit" => {
                for e in forms(n) {
                    self.value_form(e);
                }
            }
            "map_lit" => {
                for (i, e) in forms(n).into_iter().enumerate() {
                    if i % 2 == 1 {
                        self.value_form(e);
                    }
                }
            }
            _ => {}
        }
    }

    fn value_forms(&mut self, items: &[Node]) {
        for n in items {
            self.value_form(*n);
        }
    }

    /// `[pattern init …]`: each init is a value (what each pattern binds
    /// is in `binding_spans`). `:let [..]` in `for`/`doseq` nests another
    /// such vector.
    fn bind_pairs(&mut self, vec: Node) {
        let items = forms(vec);
        for pair in items.chunks(2) {
            let pat = pair[0];
            let init = pair.get(1).copied();
            if pat.kind() == "kwd_lit" {
                if self.text(pat) == ":let"
                    && let Some(v) = init.filter(|v| v.kind() == "vec_lit")
                {
                    self.bind_pairs(v);
                }
                continue;
            }
            if let Some(init) = init {
                self.value_form(init);
            }
        }
    }

    /// The index of the first body form after a single parameter vector
    /// from `items[start..]` (a docstring or attribute map before it
    /// skipped); `None` for arity lists, which carry their own bodies.
    fn body_after_params(&self, items: &[Node], start: usize) -> Option<usize> {
        for (i, n) in items.iter().enumerate().skip(start) {
            match n.kind() {
                "str_lit" | "map_lit" => continue,
                // A schema annotation (`(mu/defn f :- :int [x] …)`): the
                // keyword and the schema after it.
                "kwd_lit" if self.text(*n) == ":-" => continue,
                _ if i > start
                    && items.get(i - 1).is_some_and(|p| self.text(*p) == ":-") =>
                {
                    continue;
                }
                "vec_lit" => return Some(i + 1),
                _ => return None,
            }
        }
        None
    }

    /// Record the function values among a form's arguments (what it
    /// binds, and where, is `binding_spans`).
    fn enter_form(&mut self, list: Node) {
        use cgg_core::stdlib as std_t;
        let items = forms(list);
        if fn_spec_owner(list, self.source).is_some() {
            if let Some(body) = self.body_after_params(&items, 1) {
                self.value_forms(&items[body..]);
            }
            return;
        }
        let Some(head) = items.first().copied() else {
            return;
        };
        let h = if head.kind() == "sym_lit" {
            self.sym_parts(head).1.to_string()
        } else {
            String::new()
        };
        let h = h.as_str();
        let first_vec = items.get(1).copied().filter(|v| v.kind() == "vec_lit");
        if let Some(&(_, skip)) = std_t::CLOJURE_FN_FORMS.iter().find(|(f, _)| *f == h) {
            let mut start = 1 + skip;
            if skip == 0 && items.get(1).is_some_and(|n| n.kind() == "sym_lit") {
                start += 1;
            }
            // The body's forms are values too: a function returning a
            // handler or a route table (`(defn routes [] [["/" {:get h}]])`).
            if let Some(body) = self.body_after_params(&items, start) {
                self.value_forms(&items[body..]);
            }
        } else if std_t::CLOJURE_BINDING_FORMS.contains(&h) || var_rebinding(h) {
            if let Some(v) = first_vec {
                self.bind_pairs(v);
                self.value_forms(&items[2..]);
            }
        } else if std_t::CLOJURE_TYPE_FIELD_FORMS.contains(&h) {
            // The methods are walked on their own.
        } else if first_vec.is_some()
            && (h == "letfn"
                || std_t::CLOJURE_BINDING_FORM_PREFIXES
                    .iter()
                    .any(|p| h.starts_with(p)))
        {
            // The specs are walked on their own; the body's forms are
            // values, as in `let`.
            self.value_forms(&items[2..]);
        } else if h == "letfn" {
        } else if std_t::CLOJURE_TEST_FORMS.contains(&h) {
            if items.len() > 2 {
                self.value_forms(&items[2..]);
            }
        } else if std_t::CLOJURE_DEF_FORMS.contains(&h) {
            if items.len() >= 3
                && let Some(last) = items.last()
            {
                self.value_form(*last);
            }
        } else if !(std_t::CLOJURE_NON_VALUE_FORMS.contains(&h)
            || std_t::CLOJURE_METHOD_BODY_FORMS.contains(&h)
            || head.kind() == "kwd_lit")
        {
            // A call: every argument in value position, but what the form
            // calls (`(-> x f)`, `(apply f xs)`), which has its call.
            let called = self.called_args(list);
            for n in &items[1..] {
                if !called.iter().any(|c| c.id() == n.id()) {
                    self.value_form(*n);
                }
            }
        }
    }
}

/// WS27: the Clojure locals table, the one record of what binds a name and
/// where. `cgg_lang::locals` hands it to the resolver (a bare call through
/// a local is `shadowed-by-local`), and the WS26 value filter reads it (a
/// value naming a local is not a function value).
///
/// - `fn`/`defn`/`defn-`/`defmacro`/`defmethod` parameters
///   (`CLOJURE_FN_FORMS`) over their arity's body, every arity, `&` rest
///   and destructuring included; `(fn self [x] …)` binds `self` over the
///   whole `fn`.
/// - Method parameters of `deftype`/`defrecord`/`reify`/`proxy`/
///   `extend-type`/`extend-protocol` bodies and `letfn` specs over the
///   method; `deftype`/`defrecord` fields over the type's methods.
/// - `letfn` names over the whole `letfn` (mutually recursive).
/// - `let`/`loop`/`doseq`/`for`/`when-let`/… (`CLOJURE_BINDING_FORMS`):
///   each pattern from the end of its init to the end of the form; a
///   `:let` in `for`/`doseq` binds the same way, `:when`/`:while` bind
///   nothing. `binding`, `with-redefs` and any `…-redefs` macro
///   (`CLOJURE_VAR_REBINDING_FORMS`/`_SUFFIXES`) rebind vars and bind no
///   local; another `with-…` vector binds the symbols directly in it over
///   the form.
/// - A `catch` binding over the rest of its clause.
///
/// Inside a syntax-quote, the code a macro generates names vars, not the
/// macro's locals: no binding is in scope there except under `~`/`~@`,
/// and nothing the template itself binds is recorded. Namespace-level
/// `def`s, the `defn` name, keywords and `#()` `%` arguments are not
/// locals.
pub(crate) fn binding_spans(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut w = SpanWalk {
        src,
        out: Vec::new(),
        dead: Vec::new(),
    };
    w.walk(tree.root_node(), false);
    // Carve the syntax-quoted regions (minus their unquotes) out of every
    // binding.
    w.dead.sort_unstable();
    let mut out = Vec::with_capacity(w.out.len());
    for b in w.out {
        let mut from = b.start_byte;
        for &(s, e) in &w.dead {
            if e <= from || s >= b.end_byte {
                continue;
            }
            if from < s {
                out.push(LocalBinding {
                    start_byte: from,
                    end_byte: s,
                    ..b.clone()
                });
            }
            from = from.max(e);
        }
        if from < b.end_byte {
            out.push(LocalBinding {
                start_byte: from,
                ..b
            });
        }
    }
    out.sort_by_key(|b| (b.start_byte, b.end_byte));
    out.dedup();
    out
}

struct SpanWalk<'s> {
    src: &'s [u8],
    out: Vec<LocalBinding>,
    /// Syntax-quoted regions outside any unquote, where no local is in
    /// scope.
    dead: Vec<(u32, u32)>,
}

impl<'s> SpanWalk<'s> {
    fn name(&self, sym: Node<'_>) -> &'s str {
        let n = sym.child_by_field_name("name").unwrap_or(sym);
        n.utf8_text(self.src).unwrap_or("")
    }

    fn ns(&self, sym: Node<'_>) -> bool {
        sym.child_by_field_name("namespace").is_some()
    }

    fn bind(
        &mut self,
        syms: &[Node<'_>],
        start: usize,
        end: usize,
        decl: usize,
        param: bool,
    ) {
        for &s in syms {
            let name = self.name(s);
            if name.is_empty() || name == "&" || name == "_" || start >= end {
                continue;
            }
            self.out.push(LocalBinding {
                name: name.to_string(),
                start_byte: start as u32,
                end_byte: end as u32,
                decl_byte: decl.min(start) as u32,
                param,
            });
        }
    }

    fn walk(&mut self, node: Node<'_>, in_template: bool) {
        match node.kind() {
            "dis_expr" | "quoting_lit" => return,
            "syn_quoting_lit" if !in_template => {
                self.dead
                    .push((node.start_byte() as u32, node.end_byte() as u32));
                self.children(node, true);
                return;
            }
            // `~x` / `~@xs` inside a template: the macro's own code, where
            // its locals are in scope again.
            "unquoting_lit" | "unquote_splicing_lit" if in_template => {
                self.reopen(node);
                self.children(node, false);
                return;
            }
            // `#(let [x …] …)`: the `#(…)` is the form itself.
            "list_lit" | "anon_fn_lit" if !in_template => self.form(node),
            _ => {}
        }
        self.children(node, in_template);
    }

    /// Re-open `node`'s span inside the dead region holding it.
    fn reopen(&mut self, node: Node<'_>) {
        let (s, e) = (node.start_byte() as u32, node.end_byte() as u32);
        if let Some(i) = self.dead.iter().rposition(|&(a, b)| a <= s && e <= b) {
            let (a, b) = self.dead.remove(i);
            if a < s {
                self.dead.push((a, s));
            }
            if e < b {
                self.dead.push((e, b));
            }
        }
    }

    fn children(&mut self, node: Node<'_>, in_template: bool) {
        let mut c = node.walk();
        let kids: Vec<Node<'_>> = node.children(&mut c).collect();
        for k in kids {
            self.walk(k, in_template);
        }
    }

    /// What one list form binds.
    fn form(&mut self, list: Node<'_>) {
        use cgg_core::stdlib as std_t;
        let items = forms(list);
        let Some(head) = items.first().copied() else {
            return;
        };
        if head.kind() != "sym_lit" {
            return;
        }
        // A method body or `letfn` spec (`(m [this x] …)`).
        if fn_spec_owner(list, self.src).is_some() {
            self.params(&items, 1, list);
            return;
        }
        let h = self.name(head);
        let first_vec = items.get(1).copied().filter(|v| v.kind() == "vec_lit");
        let (start, end) = (list.start_byte(), list.end_byte());
        if let Some(&(_, skip)) = std_t::CLOJURE_FN_FORMS.iter().find(|(f, _)| *f == h) {
            let mut at = 1 + skip;
            if skip == 0 && items.get(1).is_some_and(|n| n.kind() == "sym_lit") {
                self.bind(&[items[1]], start, end, start, false);
                at += 1;
            }
            self.params(&items, at, list);
        } else if h == "letfn" {
            if let Some(v) = first_vec {
                let names: Vec<Node<'_>> = forms(v)
                    .into_iter()
                    .filter_map(|spec| forms(spec).first().copied())
                    .filter(|n| n.kind() == "sym_lit" && !self.ns(*n))
                    .collect();
                self.bind(&names, start, end, start, false);
            }
        } else if std_t::CLOJURE_BINDING_FORMS.contains(&h) {
            if let Some(v) = first_vec {
                // `(if-let [x …] then else)`: not in `else`.
                let end = match (h, items.get(2)) {
                    ("if-let" | "if-some", Some(then)) => then.end_byte(),
                    _ => end,
                };
                self.pairs(v, end, start);
            }
        } else if var_rebinding(h) {
            // Vars, not locals.
        } else if let Some(v) = first_vec.filter(|_| {
            std_t::CLOJURE_BINDING_FORM_PREFIXES
                .iter()
                .any(|p| h.starts_with(p))
        }) {
            let syms: Vec<Node<'_>> = forms(v)
                .into_iter()
                .filter(|n| n.kind() == "sym_lit" && !self.ns(*n))
                .collect();
            self.bind(&syms, v.end_byte(), end, start, false);
        } else if std_t::CLOJURE_TYPE_FIELD_FORMS.contains(&h) {
            if let Some(fields) = items.get(2).filter(|v| v.kind() == "vec_lit") {
                let syms = pattern_syms(*fields, self.src);
                self.bind(&syms, fields.end_byte(), end, start, false);
            }
        } else if h == "as->" {
            // `(as-> x name form …)`; `(-> x (as-> name form …))`.
            let at = 2 - usize::from(threaded_first(list, self.src));
            if let Some(pat) = items.get(at) {
                let syms = pattern_syms(*pat, self.src);
                self.bind(&syms, pat.end_byte(), end, start, false);
            }
        } else if h == "catch" {
            if let Some(e) = items.get(2).filter(|n| n.kind() == "sym_lit") {
                self.bind(&[*e], e.end_byte(), end, start, false);
            }
        }
    }

    /// `[pattern init …]`, sequential: each pattern binds from the end of
    /// its init; `:let [..]` nests, `:when`/`:while` bind nothing.
    fn pairs(&mut self, vec: Node<'_>, end: usize, decl: usize) {
        let items = forms(vec);
        for pair in items.chunks(2) {
            let pat = pair[0];
            let init = pair.get(1).copied();
            if pat.kind() == "kwd_lit" {
                if pat.utf8_text(self.src).unwrap_or("") == ":let"
                    && let Some(v) = init.filter(|v| v.kind() == "vec_lit")
                {
                    self.pairs(v, end, decl);
                }
                continue;
            }
            let from = init.map_or(pat.end_byte(), |i| i.end_byte());
            let syms = pattern_syms(pat, self.src);
            self.bind(&syms, from, end, decl, false);
        }
    }

    /// The parameter vector(s) of a function form from `items[at..]`: one
    /// vector over the rest of the form, or arity lists each over its own
    /// body. A docstring, attribute map or schema annotation is skipped.
    fn params(&mut self, items: &[Node<'_>], at: usize, form: Node<'_>) {
        let decl = form.start_byte();
        for (i, n) in items.iter().enumerate().skip(at) {
            match n.kind() {
                "str_lit" | "map_lit" => continue,
                "kwd_lit" if n.utf8_text(self.src).unwrap_or("") == ":-" => continue,
                _ if i > at
                    && items
                        .get(i - 1)
                        .is_some_and(|p| p.utf8_text(self.src).unwrap_or("") == ":-") =>
                {
                    continue;
                }
                "vec_lit" => {
                    let syms = pattern_syms(*n, self.src);
                    self.bind(&syms, n.end_byte(), form.end_byte(), decl, true);
                    return;
                }
                "list_lit" => {
                    if let Some(p) = forms(*n).first().filter(|p| p.kind() == "vec_lit") {
                        let syms = pattern_syms(*p, self.src);
                        self.bind(&syms, p.end_byte(), n.end_byte(), decl, true);
                    } else {
                        return;
                    }
                }
                _ => return,
            }
        }
    }
}

/// The symbols a destructuring pattern binds: a symbol; a vector's
/// elements (`&` and `:as` read through; never a schema after `:-`); a
/// map's `:keys`/`:strs`/`:syms` (`::keys`, `:ns/keys` too; `[a/b]`
/// binding `b`), its `:as`, and each `pattern key` entry's pattern —
/// never an `:or` default or a lookup key.
pub(crate) fn pattern_syms<'n>(p: Node<'n>, src: &[u8]) -> Vec<Node<'n>> {
    let text = |n: Node<'_>| n.utf8_text(src).unwrap_or("").to_string();
    let mut out = Vec::new();
    match p.kind() {
        "sym_lit" => out.push(p),
        "vec_lit" => {
            let items = forms(p);
            for (i, e) in items.iter().enumerate() {
                // A schema annotation (`[x :- [:fn pred?]]`) binds nothing.
                let schema = i > 0
                    && items[i - 1].kind() == "kwd_lit"
                    && items[i - 1].utf8_text(src).unwrap_or("") == ":-";
                if e.kind() != "kwd_lit" && !schema {
                    out.extend(pattern_syms(*e, src));
                }
            }
        }
        "map_lit" => {
            let items = forms(p);
            for pair in items.chunks(2) {
                let (k, v) = (pair[0], pair.get(1).copied());
                if k.kind() == "kwd_lit" {
                    // `:keys`, `::keys`, `:ns/keys`, `::alias/keys`.
                    let kw = text(k);
                    let kw = kw.rsplit('/').next().unwrap_or("").trim_start_matches(':');
                    match kw {
                        "keys" | "strs" | "syms" => {
                            if let Some(v) = v.filter(|v| v.kind() == "vec_lit") {
                                // `{:keys [a :b ::c]}` binds all three.
                                out.extend(forms(v).into_iter().filter(|s| {
                                    matches!(s.kind(), "sym_lit" | "kwd_lit")
                                }));
                            }
                        }
                        "as" => {
                            if let Some(v) = v.filter(|v| v.kind() == "sym_lit") {
                                out.push(v);
                            }
                        }
                        _ => {}
                    }
                } else {
                    // `{pattern lookup-key}`.
                    out.extend(pattern_syms(k, src));
                }
            }
        }
        _ => {}
    }
    out
}

/// A form whose binding vector rebinds vars (`binding`, `with-redefs`,
/// any `…-redefs` macro), binding no local.
fn var_rebinding(head: &str) -> bool {
    cgg_core::stdlib::CLOJURE_VAR_REBINDING_FORMS.contains(&head)
        || cgg_core::stdlib::CLOJURE_VAR_REBINDING_SUFFIXES
            .iter()
            .any(|s| head.ends_with(s))
}

/// The form a method or `letfn` spec (`(m [this x] …)`) belongs to, when
/// `list` is one.
fn fn_spec_owner<'n>(list: Node<'n>, src: &[u8]) -> Option<Node<'n>> {
    let p = list.parent()?;
    let owner = match p.kind() {
        "vec_lit" => p.parent().filter(|g| g.kind() == "list_lit")?,
        "list_lit" => p,
        _ => return None,
    };
    let head = first_form(owner)?;
    if head.kind() != "sym_lit" {
        return None;
    }
    let h = head
        .child_by_field_name("name")
        .unwrap_or(head)
        .utf8_text(src)
        .unwrap_or("");
    if !cgg_core::stdlib::CLOJURE_METHOD_BODY_FORMS.contains(&h) {
        return None;
    }
    if p.kind() == "vec_lit" && h != "letfn" {
        return None;
    }
    // A `letfn` spec sits in the form's binding vector, its first argument
    // (WS37); a list in its body (`(f (or x []) g)`) is a call, and a list
    // in a vector of its body is data.
    if h == "letfn" && (p.kind() != "vec_lit" || forms(owner).get(1).copied() != Some(p))
    {
        return None;
    }
    forms(list)
        .get(1)
        .is_some_and(|n| matches!(n.kind(), "vec_lit" | "list_lit"))
        .then_some(owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_clojure_orchard::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        ClojurePlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.clj"),
            &tree,
            src.as_bytes(),
        )
    }

    fn defs(f: &FileFacts) -> Vec<String> {
        f.definitions
            .iter()
            .map(|d| d.qualified_name.clone())
            .collect()
    }

    #[test]
    fn plugin_loads() {
        let p = ClojurePlugin;
        assert_eq!(p.id(), "clojure");
        assert_eq!(p.extensions(), &[".clj", ".cljs", ".cljc", ".edn"]);
        assert!(p.shebangs().is_empty());
    }

    #[test]
    fn defn_is_a_callable() {
        let f = extract("(defn greet [n] (str \"hi \" n))\n");
        assert!(
            f.definitions.iter().any(|d| d.simple_name == "greet"),
            "defs: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn every_def_form_is_recognised() {
        // The plugin claims twelve `def*` heads; a head that silently
        // stops matching turns its whole construct invisible.
        let src = concat!(
            "(defn a [] 1)\n",
            "(defn- b [] 1)\n",
            "(defmacro c [] 1)\n",
            "(def d 1)\n",
            "(defonce e 1)\n",
            "(defprotocol f)\n",
            "(definterface g)\n",
            "(deftype h [x])\n",
            "(defrecord i [x])\n",
            "(defstruct j)\n",
            "(defmulti k identity)\n",
            "(defmethod l :x [_] 1)\n",
        );
        let f = extract(src);
        for name in [
            "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l[:x]",
        ] {
            assert!(
                f.definitions.iter().any(|d| d.simple_name == name),
                "`{name}` was not captured; defs: {:?}",
                defs(&f)
            );
        }
    }

    /// A11: a `defn` inside a syntax-quote whose name is unquoted is a
    /// template the macro fills in, not a definition.
    #[test]
    fn unquoted_defn_names_are_not_definitions() {
        let f = extract(
            "(ns app.gen)\n(defmacro defgetter [n]\n  `(defn ~(symbol (str \"get-\" n)) [] ~(str n)))\n(defmacro defh [n & body] `(defn ~n [] ~@body))\n(defmacro defm [n] `(defmulti ^:private ~n identity))\n(defn real [] 1)\n",
        );
        assert_eq!(
            defs(&f),
            vec![
                "app.gen/defgetter",
                "app.gen/defh",
                "app.gen/defm",
                "app.gen/real"
            ]
        );
    }

    #[test]
    fn the_namespace_qualifies_every_definition() {
        let f = extract("(ns my.app)\n(defn handler [] 1)\n");
        assert!(
            defs(&f).contains(&"my.app/handler".to_string()),
            "definitions must be namespace-qualified: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn without_a_namespace_the_bare_name_is_used() {
        let f = extract("(defn handler [] 1)\n");
        assert!(defs(&f).contains(&"handler".to_string()), "{:?}", defs(&f));
    }

    #[test]
    fn require_with_an_alias_records_path_and_alias() {
        let f = extract("(ns my.app\n  (:require [foo.bar :as fb]))\n");
        let i = f
            .imports
            .iter()
            .find(|i| i.path == "foo.bar")
            .unwrap_or_else(|| panic!("imports: {:?}", f.imports));
        assert_eq!(i.kind, "require");
        assert_eq!(i.alias, "fb", "the `:as` alias must survive");
    }

    #[test]
    fn a_bare_require_vector_has_no_alias() {
        let f = extract("(ns my.app\n  (:require [baz]))\n");
        let i = f
            .imports
            .iter()
            .find(|i| i.path == "baz")
            .expect("baz imported");
        assert_eq!(i.kind, "require");
        assert!(i.alias.is_empty());
    }

    #[test]
    fn use_and_import_keep_their_own_kinds() {
        // `:use` and `:import` are different relationships from
        // `:require`; collapsing them would lose that in the audit.
        let f = extract("(ns my.app\n  (:use [qux])\n  (:import [java.util Date]))\n");
        assert!(
            f.imports.iter().any(|i| i.path == "qux" && i.kind == "use"),
            "imports: {:?}",
            f.imports
        );
        assert!(
            f.imports.iter().any(|i| i.kind == "import"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn calls_inside_a_body_are_references() {
        let f = extract("(ns my.app)\n(defn outer [] (inner 1))\n(defn inner [x] x)\n");
        assert!(
            f.references.iter().any(|r| r.name == "inner"),
            "refs: {:?}",
            f.references.iter().map(|r| &r.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn keywords_in_call_position_are_not_references() {
        // `(:key m)` is a map lookup, not a call to a function named
        // `:key`; recording it would invent a callee that cannot exist.
        let f = extract("(defn f [m] (:some-key m))\n");
        assert!(
            !f.references.iter().any(|r| r.name.starts_with(':')),
            "keyword lookups must not become references: {:?}",
            f.references.iter().map(|r| &r.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn definition_spans_cover_the_whole_form() {
        // Spans drive `--since` seeding and dead-code line reporting, so
        // a multi-line form has to report its real extent.
        let f = extract("(defn multi\n  [x]\n  (+ x\n     1))\n");
        let d = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "multi")
            .unwrap();
        assert_eq!(d.start_line, 1);
        assert!(
            d.end_line >= 4,
            "end_line was {} for a 4-line form",
            d.end_line
        );
        assert!(d.end_byte > d.start_byte);
    }

    #[test]
    fn an_empty_file_yields_nothing_and_does_not_panic() {
        let f = extract("");
        assert!(f.definitions.is_empty());
        assert!(f.references.is_empty());
        assert!(f.imports.is_empty());
    }

    #[test]
    fn unbalanced_source_does_not_panic() {
        // tree-sitter yields an ERROR tree; extraction must survive it.
        let f = extract("(defn broken [x]\n  (+ x\n");
        let _ = defs(&f);
    }

    fn hinted<'a>(f: &'a FileFacts, hint: &str) -> Vec<&'a RefRecord> {
        f.references
            .iter()
            .filter(|r| r.receiver_hint == hint)
            .collect()
    }

    #[test]
    fn a_compojure_route_captures_its_named_handler_and_path() {
        // `(GET "/users" [] list-users)` hands control to `list-users`
        // without calling it; without the capture the framework rule
        // engine has nothing to match and the route enumerates nothing.
        let f = extract("(ns app)\n(GET \"/users\" [] list-users)\n");
        let v = hinted(&f, cgg_core::VALUE_REF_HINT);
        let r = v
            .iter()
            .find(|r| r.name == "list-users")
            .unwrap_or_else(|| panic!("value refs: {v:?}"));
        assert_eq!(r.context, "GET", "the operator symbol is the context");
        assert_eq!(r.route, "/users", "the leading string is the route");
    }

    #[test]
    fn the_request_binding_slot_is_not_a_handler() {
        // Compojure is `(VERB path binding & body)`. Claiming `req`
        // would bind the route to any definition sharing that name.
        let f = extract("(ns app)\n(POST \"/users\" req (create-user req))\n");
        assert!(
            !hinted(&f, cgg_core::VALUE_REF_HINT)
                .iter()
                .any(|r| r.name == "req"),
            "refs: {:?}",
            hinted(&f, cgg_core::VALUE_REF_HINT)
        );
    }

    #[test]
    fn an_inline_route_body_becomes_a_named_handler() {
        // The dominant Compojure idiom writes the handler in place, and
        // it usually sits inside `(defroutes …)` — not a definition —
        // so without this the body has no callable at all.
        let f = extract("(ns app)\n(GET \"/\" [] (home-page))\n");
        let d = f
            .definitions
            .iter()
            .find(|d| d.simple_name.starts_with("handler_at_"))
            .unwrap_or_else(|| panic!("defs: {:?}", defs(&f)));
        assert_eq!(d.variant, DefVariant::NamedClosure);
        assert!(d.attributes.iter().any(|a| a == "synthetic"));
        assert!(
            hinted(&f, cgg_core::VALUE_REF_HINT)
                .iter()
                .any(|r| r.name == d.simple_name && r.route == "/"),
            "the synthetic handler needs a reference naming it"
        );
    }

    #[test]
    fn a_named_handler_suppresses_the_synthetic_one() {
        let f = extract("(ns app)\n(GET \"/\" [] home-handler)\n");
        assert!(
            !f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_")),
            "defs: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn a_non_registrar_form_captures_nothing() {
        // The gate is what keeps this off the hot path: an ordinary
        // call must not pay for an argument scan or contribute records.
        let f = extract("(ns app)\n(defn f [] (my-helper a b \"lit\"))\n");
        assert!(
            f.references.iter().all(|r| r.receiver_hint.is_empty()),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn a_map_lookup_does_not_mint_a_handler() {
        // `get` is a route verb in every HTTP rule table and also
        // Clojure's most common function. Only a *leading* string is a
        // route, so `(get (headers r) "accept")` stays a map lookup
        // instead of becoming a route with a synthesized handler.
        let f = extract("(ns app)\n(defn f [r] (get (headers r) \"accept\"))\n");
        assert!(
            !f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_")),
            "defs: {:?}",
            defs(&f)
        );
    }

    /// `(get table k)` without a route is `clojure.core/get`: `table` is a
    /// map, not a handler.
    #[test]
    fn a_core_get_without_a_route_captures_no_handler() {
        let f = extract("(ns app)\n(defn f [k] (get table k))\n");
        assert!(
            hinted(&f, cgg_core::VALUE_REF_HINT).is_empty(),
            "refs: {:?}",
            hinted(&f, cgg_core::VALUE_REF_HINT)
        );
    }

    #[test]
    fn a_namespaced_operator_reduces_to_its_verb() {
        // The rule engine splits the context on `.`/`:`/`-`/`>` and not
        // on `/`, so `compojure.core/GET` has to arrive as `GET`.
        let f = extract("(ns app)\n(compojure.core/GET \"/x\" [] show)\n");
        assert!(
            hinted(&f, cgg_core::VALUE_REF_HINT)
                .iter()
                .any(|r| r.name == "show" && r.context == "GET"),
            "refs: {:?}",
            hinted(&f, cgg_core::VALUE_REF_HINT)
        );
    }

    /// A verb written through an alias is a registrar only when the alias
    /// names the framework's namespace, and a route-less form only when
    /// the verb is referred from it.
    #[test]
    fn a_registrar_verb_counts_only_through_the_frameworks_namespace() {
        let values = |src: &str| -> Vec<String> {
            hinted(&extract(src), cgg_core::VALUE_REF_HINT)
                .iter()
                .map(|r| r.name.clone())
                .collect()
        };
        let http = "(ns app (:require [clj-http.client :as http]))\n\
                    (defn f [] (http/post api-url {:a 1}) (http/get \"/x\" opts))\n";
        assert!(values(http).is_empty(), "{:?}", values(http));
        let aliased =
            "(ns app (:require [compojure.core :as c]))\n(c/GET \"/x\" [] show)\n";
        assert_eq!(values(aliased), ["show"]);
        let unreferred = "(ns app)\n(defroutes app-routes home-routes)\n";
        assert!(values(unreferred).is_empty(), "{:?}", values(unreferred));
        let referred = "(ns app (:require [compojure.core :refer [defroutes]]))\n\
                        (defroutes app-routes home-routes)\n";
        assert!(values(referred).contains(&"home-routes".to_string()));
        let matched = "(ns app (:require [clojure.core.match :refer [match]]))\n\
                       (defn f [x] (options :guard map? options))\n";
        assert!(values(matched).is_empty(), "{:?}", values(matched));
    }

    fn extract_with_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_clojure_orchard::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        ClojurePlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/x.clj"),
            &tree,
            src.as_bytes(),
        )
    }

    fn value_names(f: &FileFacts) -> Vec<&str> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| r.name.as_str())
            .collect()
    }

    /// WS26: symbols passed to a function, threaded, var-quoted or held
    /// in a map or vector name functions.
    #[test]
    fn function_values_are_value_references() {
        let f = extract_with_refs(
            "(ns app (:require [a.util :as u :refer [step norm]]))\n\
             (def state (atom 0))\n(defn update-fn [x] x)\n(defn wrap [x] x)\n(defn f1 [x] x)\n\
             (defn f2 [x] x)\n(defn key-fn [x] x)\n(defn handler [x] x)\n(defn on-req [x] x)\n\
             (defn r1 [x] x)\n(defn r2 [x] x)\n(defn a-fn [x] x)\n\
             (defn run [xs]\n\
             \x20 (map step xs)\n\
             \x20 (reduce u/merge {} xs)\n\
             \x20 (swap! state update-fn)\n\
             \x20 (partial wrap 1)\n\
             \x20 (comp f1 f2)\n\
             \x20 (-> xs norm (sort-by key-fn))\n\
             \x20 #'handler\n\
             \x20 #'u/hook\n\
             \x20 {:handler on-req :routes [r1 r2]})\n\
             (def table [a-fn])\n",
        );
        let mut got = value_names(&f);
        got.sort_unstable();
        let mut want = vec![
            "step",
            "xs",
            "u/merge",
            "xs",
            "state",
            "update-fn",
            "wrap",
            "f1",
            "f2",
            "xs",
            "key-fn",
            "handler",
            "u/hook",
            "on-req",
            "r1",
            "r2",
            "a-fn",
        ];
        want.retain(|n| *n != "xs");
        want.sort_unstable();
        assert_eq!(got, want);
        // A bare threading step is a call.
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "norm" && !r.value_ref)
        );
    }

    /// Locals bound by `let`, `fn`/`defn` parameters, `loop`, `doseq`,
    /// `for` (with `:let`), `letfn` parameters, destructuring and `with-*`
    /// vectors are not functions; quoted data and `case` constants are not
    /// values; and nothing is recorded without `reference_sites`.
    #[test]
    fn locals_and_data_are_not_function_values() {
        let f = extract_with_refs(
            "(defn g [{:keys [a]} [b & more] ^String c]\n\
             \x20 (let [d (inc a) {e :e} a] (map d [a b c e more]))\n\
             \x20 (fn self [h] (map h (map self [])))\n\
             \x20 (loop [i 0] (recur (inc i)))\n\
             \x20 (doseq [x xs :let [y x]] (run! y x))\n\
             \x20 (letfn [(k [z] (map z []))] (map k []))\n\
             \x20 (with-temp [Model m {:a 1}] (use-it m))\n\
             \x20 (case v foo 1 bar 2)\n\
             \x20 (quote (map nope []))\n\
             \x20 '(map nope2 []))\n\
             (deftype T [field] P (meth [this q] (map q [field this])))\n\
             (mu/defn sch :- [:map {:x 1}] [p :- :int] (map p []))\n(defn p [x] x)\n\
             (def xs [])\n(defn a [x] x)\n(defn d [x] x)\n(defn h [x] x)\n(defn field [x] x)\n\
             (defn run! [f x] x)\n(defn k [x] x)\n(defn m [x] x)\n(defn nope [x] x)\n\
             (defn self [x] x)\n(defn y [x] x)\n(defn q [x] x)\n(defn z [x] x)\n(defn more [x] x)\n",
        );
        // `k` in the `letfn` body is the local function the form defines
        // (WS37), a value; the `letfn` parameter `z` is not.
        assert_eq!(value_names(&f), vec!["xs", "k"]);
        // A bare name neither defined here nor referred is a local of a
        // macro cgg cannot read, never another namespace's function.
        let f = extract_with_refs(
            "(ns b (:require [c :as c]))\n(defn g [] (map elsewhere []))\n",
        );
        assert!(value_names(&f).is_empty());
        let off = extract("(defn r [] (map step []) #'h)\n");
        assert!(value_names(&off).is_empty());
    }

    /// WS37: each `letfn` spec, multi-arity included, is a callable nested
    /// in the definition around it, tagged `letfn`; a spec is not a call.
    #[test]
    fn letfn_specs_are_local_functions() {
        let f = extract(
            "(ns a)\n(defn outer [xs]\n  (letfn [(ev? [n] (od? n))\n          (od? [n] (ev? n))\n\
             \x20         (multi ([x] (multi x 1)) ([x y] y))]\n    (ev? 1)))\n\
             (letfn [(top [] 1)] (top))\n\
             (letfn [(w [k] k)] [:fn (fn [m] (w m))])\n\
             (defn g [p] (letfn [(sw [x] x)] (walk (or p []) sw)))\n",
        );
        let letfns: Vec<(&str, &str)> = f
            .definitions
            .iter()
            .filter(|d| {
                d.attributes
                    .iter()
                    .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
            })
            .map(|d| (d.simple_name.as_str(), d.qualified_name.as_str()))
            .collect();
        assert_eq!(
            letfns,
            vec![
                ("ev?", "a/outer.ev?"),
                ("od?", "a/outer.od?"),
                ("multi", "a/outer.multi"),
                ("top", "a/top"),
                ("w", "a/w"),
                ("sw", "a/g.sw"),
            ]
        );
        let calls: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            calls.iter().filter(|n| **n == "ev?").count(),
            2,
            "{calls:?}"
        );
        assert_eq!(
            calls.iter().filter(|n| **n == "multi").count(),
            1,
            "{calls:?}"
        );
        // The file's locals are recorded by the plugin, once.
        assert!(f.locals.iter().any(|b| b.name == "ev?"));
        // A list in the body is a call, not a spec: its arguments are
        // values, the local function among them.
        let f =
            extract_with_refs("(defn g [p] (letfn [(sw [x] x)] (walk (or p []) sw)))\n");
        assert_eq!(value_names(&f), vec!["sw"]);
        assert!(!f.locals.iter().any(|b| b.name == "p" && b.start_byte > 12));
    }

    /// WS27: the value filter reads the locals table. `binding` and
    /// `with-redefs` rebind vars, so a name they rebind is still the var's
    /// value; a macro's parameter does not hide a name in the code its
    /// syntax-quote generates, only under `~`.
    #[test]
    fn rebound_vars_and_defaults_are_values() {
        let f = extract_with_refs(
            "(defn h [x] x)
(defn g [x] x)
(defn dflt [x] x)
(defn mp [x] x)
             (defn run [{:keys [a] :or {a dflt}}]
               (binding [h g] (map h []))
               (with-redefs [g h] (map g [])))
             (defmacro mac [mp] `(map mp ~mp))
",
        );
        let mut got = value_names(&f);
        got.sort_unstable();
        assert_eq!(got, vec!["g", "g", "h", "h", "mp"]);
    }

    /// Metadata on a definition's name (`^:private`, `^{…}`, `#^Tag`,
    /// stacked) is not part of the name, for every def form.
    #[test]
    fn name_metadata_is_not_part_of_any_definition_name() {
        let cases = [
            ("(defn ^:private f [x] x)", "f"),
            ("(defn- ^:deprecated f [x] x)", "f"),
            ("(defn ^{:arglists '([x])} f [x] x)", "f"),
            ("(defn #^String f [x] x)", "f"),
            ("(defn ^:private ^:deprecated ^String f [x] x)", "f"),
            ("(defmacro ^:private m [x] x)", "m"),
            ("(defmulti ^:private mm (fn [x] x))", "mm"),
            ("(defmethod ^:private mm :a [x] x)", "mm[:a]"),
            ("(defmethod ^:private other/mm :a [x] x)", "other/mm[:a]"),
            ("(defprotocol ^:private P (pm [this]))", "P"),
            ("(definterface ^:private I (im []))", "I"),
            ("(defrecord ^:private R [a])", "R"),
            ("(deftype ^{:private true} T [a])", "T"),
            ("(defstruct ^:private S :a)", "S"),
            ("(def ^:private d 1)", "d"),
            ("(def ^{:doc \"x\" :private true} d 1)", "d"),
            ("(defonce ^:private o 1)", "o"),
            ("^:x (defn k [] 1)", "k"),
        ];
        for (src, want) in cases {
            let f = extract(&format!("(ns a.b)\n{src}\n"));
            // The first definition is the form's own (a protocol's method
            // signatures follow it).
            assert_eq!(
                f.definitions.first().map(|d| d.simple_name.as_str()),
                Some(want),
                "{src}"
            );
            assert_eq!(
                f.definitions[0].qualified_name,
                format!("a.b/{want}"),
                "{src}"
            );
        }
    }

    /// 0.14.0: keyword flags in a name's metadata are attributes, so a
    /// `^:export` or shadow-cljs reload hook can be an entry; a type hint
    /// and a `false` flag are not.
    #[test]
    fn name_metadata_flags_are_attributes() {
        let cases: [(&str, &[&str]); 5] = [
            ("(defn ^:export init! [] 1)", &["^:export"]),
            ("(defn ^:dev/after-load mount! [] 1)", &["^:dev/after-load"]),
            (
                "(defn ^{:export true :doc \"x\"} f [] 1)",
                &["^:export", "^:doc"],
            ),
            ("(defn ^{:export false} g [] 1)", &[]),
            ("(defn ^String ^:private h [] 1)", &["^:private"]),
        ];
        for (src, want) in cases {
            let f = extract(&format!("(ns a.b)\n{src}\n"));
            let got: Vec<&str> = f.definitions[0]
                .attributes
                .iter()
                .map(String::as_str)
                .collect();
            assert_eq!(got, want, "{src}");
        }
    }

    /// 0.14.0: re-frame registers a handler under a keyword id; the id is
    /// the route, and an inline `(fn …)` becomes `handler_at_<line>`.
    #[test]
    fn a_keyword_id_registration_names_its_inline_handler() {
        let f = extract(concat!(
            "(ns app.events (:require [re-frame.core :as rf]))\n",
            "(rf/reg-event-db ::save [rf/trim-v]\n  (fn [db [v]] (assoc db :v v)))\n",
            "(rf/reg-sub :items items-sub)\n",
        ));
        let refs = hinted(&f, cgg_core::VALUE_REF_HINT);
        let h = f
            .definitions
            .iter()
            .find(|d| d.simple_name.starts_with("handler_at_"))
            .unwrap_or_else(|| panic!("defs: {:?}", defs(&f)));
        assert!(
            refs.iter()
                .any(|r| r.name == h.simple_name && r.route == "::save"),
            "refs: {refs:?}"
        );
        assert!(
            refs.iter()
                .any(|r| r.name == "items-sub" && r.route == ":items"),
            "refs: {refs:?}"
        );
        // A core verb keeps its keyword as an argument: `(get :k m)` is
        // no registration.
        let g = extract("(ns app)\n(defn f [m] (get :k m))\n");
        assert!(hinted(&g, cgg_core::VALUE_REF_HINT).is_empty());
    }

    /// A type hint on a call form (`^String (f x)`) is its metadata, not
    /// its operator.
    #[test]
    fn a_hinted_call_is_still_a_call() {
        let f = extract("(defn g [s] ^String (f s) #^Foo (h s) (^:once k s))\n");
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["f", "h", "k"]);
    }

    /// A `defmethod` is one implementation of its multimethod, named by
    /// its dispatch value; both name the multimethod (through aliases).
    #[test]
    fn defmethods_name_their_multimethod() {
        let f = extract(
            "(ns a (:require [x.y :as xy]))\n(defmulti area :shape)\n(defmethod area :circle [c] 1)\n(defmethod xy/render [:a :b] [v] 2)\n",
        );
        let got: Vec<(&str, &str, Vec<&str>)> = f
            .definitions
            .iter()
            .map(|d| {
                (
                    d.qualified_name.as_str(),
                    d.simple_name.as_str(),
                    d.attributes.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("a/area", "area", vec!["multimethod:a/area"]),
                (
                    "a/area[:circle]",
                    "area[:circle]",
                    vec!["multimethod:a/area"]
                ),
                (
                    "a/xy/render[[:a :b]]",
                    "xy/render[[:a :b]]",
                    vec!["multimethod:x.y/render"]
                ),
            ]
        );
    }

    /// `#(f %)` calls `f`.
    #[test]
    fn calls_inside_an_anonymous_fn_literal_are_calls() {
        let f = extract("(ns a)\n(defn g [xs] (map #(h % 1) xs) #(k))\n");
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["map", "h", "k"]);
    }

    /// `#_form` is commented-out code: nothing in it is extracted.
    #[test]
    fn a_discarded_form_yields_nothing() {
        let f = extract_with_refs(
            "(ns a)\n#_(defn gone [] (call-it x))\n#_ #_(def a 1) (def b 2)\n(defn kept [] 1)\n",
        );
        assert_eq!(defs(&f), vec!["a/kept"]);
        assert!(f.references.is_empty(), "{:?}", f.references);
    }

    /// `(comment …)` is a rich comment, never evaluated: nothing in it is
    /// a callable, a call or a value.
    #[test]
    fn a_comment_form_yields_nothing() {
        let f = extract_with_refs(
            "(ns a)\n(defn kept [] (comment (inner 1)) (inner 2))\n(comment\n  (defn scratch [] (inner 9))\n  (run)\n  (map inner [1]))\n",
        );
        assert_eq!(defs(&f), vec!["a/kept"]);
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["inner"]);
    }

    /// A type's method lists are method definitions, not calls; a
    /// protocol's signatures are abstract declarations; both name the
    /// protocol.
    #[test]
    fn protocol_methods_are_definitions() {
        let f = extract(
            "(ns a (:require [p.q :as p]))\n\
             (defprotocol Store (put! [this k v] \"doc\") (fetch [this k]))\n\
             (deftype Mem [m] p/Store (put! [this k v] (save v)) Object (toString [_] \"m\"))\n\
             (defrecord R [x] Store (fetch [this k] k))\n\
             (extend-type String Store (fetch [s k] s))\n\
             (extend-protocol Store Long (fetch [n k] n) nil (fetch [_ k] nil))\n\
             (reify Store (fetch [_ k] k))\n",
        );
        let got: Vec<(String, Vec<String>)> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.clone(), d.attributes.clone()))
            .collect();
        let want = |qn: &str, attrs: &[&str]| {
            (
                qn.to_string(),
                attrs.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            got,
            vec![
                want("a/Store", &[]),
                want("a/put!", &["protocol:Store", "abstract"]),
                want("a/fetch", &["protocol:Store", "abstract"]),
                want("a/Mem", &[]),
                want("a/Mem.put!", &["protocol:Store"]),
                want("a/Mem.toString", &["protocol:Object"]),
                want("a/R", &[]),
                want("a/R.fetch", &["protocol:Store"]),
                want("a/String.fetch", &["protocol:Store"]),
                want("a/Long.fetch", &["protocol:Store"]),
                want("a/nil.fetch", &["protocol:Store"]),
                want("a/Store.fetch", &["protocol:Store"]),
            ]
        );
        let simple: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert_eq!(
            simple,
            vec![
                "Store",
                "put!",
                "fetch",
                "Mem",
                "Mem.put!",
                "Mem.toString",
                "R",
                "R.fetch",
                "String.fetch",
                "Long.fetch",
                "nil.fetch",
                "Store.fetch"
            ],
            "an implementation is never named by a call to the protocol's var"
        );
        let calls: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(calls.contains(&"save"), "{calls:?}");
        for m in ["put!", "fetch", "toString"] {
            assert!(
                !calls.contains(&m),
                "a method list is not a call to {m}: {calls:?}"
            );
        }
    }

    /// `(s/defn f :- T [x :- T] …)` through a schema library's alias is a
    /// tentative definition, settled once every file is read; a macro of
    /// the tree named `defn` makes its namespace's head one too.
    #[test]
    fn schema_defn_heads_are_settled_definitions() {
        let mut lib =
            extract("(ns lib.m)\n(defmacro defn [& a] a)\n(defmacro other [& a] a)\n");
        let mut reexp = extract(
            "(ns lib.m2 (:require [potemkin :as p] [lib.m :as m]))\n(p/import-vars [m defn other])\n",
        );
        let mut app = extract(
            "(ns app (:require [schema.core :as s] [lib.m :as mu] [lib.m2 :as m2]\n\
             [clojure.core :as core] [elsewhere :as e]))\n\
             (s/defn checked :- s/Int [x :- s/Int] x)\n\
             (mu/defn ^:private typed :- :int [x] x)\n\
             (m2/defn via-reexport [x] x)\n\
             (core/defn plain [x] x)\n\
             (mu/defmethod not-defined :x [y] y)\n\
             (e/defn foreign [x] x)\n",
        );
        settle_defn_macros(&mut [&mut lib, &mut reexp, &mut app]);
        assert_eq!(
            defs(&app),
            vec!["app/checked", "app/typed", "app/via-reexport", "app/plain"]
        );
        // Only the names' own metadata flags remain (`^:private`).
        assert!(
            app.definitions
                .iter()
                .all(|d| d.attributes.iter().all(|a| a.starts_with("^:")))
        );
        let calls: Vec<&str> = app.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(calls, vec!["mu/defmethod", "e/defn"], "{calls:?}");
    }

    /// Requires inside reader conditionals are requires too.
    #[test]
    fn reader_conditional_requires_are_recorded() {
        let f = extract(
            "(ns a (:require #?@(:clj ([b.c :as x] [d :as y])) #?(:clj [e :as z]) [f :as w])\n  #?(:cljs (:require [g :as v])))\n",
        );
        let got: Vec<(&str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![("b.c", "x"), ("d", "y"), ("e", "z"), ("f", "w"), ("g", "v")]
        );
    }

    /// WS16: namespace metadata is not part of the namespace's name.
    #[test]
    fn namespace_metadata_is_not_part_of_the_name() {
        let f = extract("(ns ^{:added \"0.46.0\"} a.util.sql-2)\n(defn format [x] x)\n");
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(qns, vec!["a.util.sql-2/format"]);
    }
}
