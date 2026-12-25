//! Erlang plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct ErlangPlugin;

impl LanguagePlugin for ErlangPlugin {
    fn id(&self) -> &'static str {
        "erlang"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".erl", ".hrl"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["escript"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_erlang::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "erlang");
        let mut w = ErlangWalker {
            reference_sites: ctx.reference_sites,
            source,
            facts: &mut facts,
            module: String::new(),
            last_function: None,
            module_macros: HashMap::new(),
            call_macros: HashMap::new(),
            exports: HashSet::new(),
            export_all: false,
            suite: path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with("_SUITE.erl")),
            state_functions: None,
        };
        w.collect_header(tree.root_node());
        w.walk(tree.root_node());
        facts
    }
}

struct ErlangWalker<'a> {
    /// Record function values; see `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    module: String,
    /// The function (name, arity) the last recorded definition is: a
    /// further clause of it extends that definition.
    last_function: Option<(String, usize)>,
    /// The module a parameterless `-define` of this file names
    /// (`-define(SRV, ?MODULE)`); `None` when its definitions disagree.
    module_macros: HashMap<String, Option<String>>,
    /// The calls a `-define` of this file stands for, by macro name and
    /// parameter count.
    call_macros: HashMap<(String, Option<usize>), Vec<MacroCall>>,
    /// The functions `-export` lists name, at any arity.
    exports: HashSet<String>,
    export_all: bool,
    /// The file is a Common Test suite.
    suite: bool,
    /// Whether the module's states may be functions of it, and their arity
    /// when known (`state_functions` of a `gen_statem`: 3).
    state_functions: Option<Option<u32>>,
}

#[derive(Clone, PartialEq)]
struct MacroCall {
    name: String,
    receiver: String,
    arity: Option<u32>,
    /// Another definition of the macro (`-ifdef(DEBUG)` … `-else`) does
    /// not make this call.
    conditional: bool,
}

impl<'a> ErlangWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    /// An atom's name: `'f'` is `f`; one that needs its quotes keeps them.
    fn atom(&self, n: Node) -> &str {
        let t = self.text(n);
        match t.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
            Some(bare) if is_plain_atom(bare) => bare,
            _ => t,
        }
    }
    fn qn(&self, simple: &str) -> String {
        if self.module.is_empty() {
            simple.to_string()
        } else {
            format!("{}:{simple}", self.module)
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "module_attribute" => {
                self.extract_module(node);
                self.walk_children(node);
            }
            "import_attribute" => {
                self.record_import(node);
                self.walk_children(node);
            }
            // `-include_lib("eunit/include/eunit.hrl").` is how an Erlang
            // module pulls in a library's macros — for eunit, the only
            // evidence the module is a test suite.
            "pp_include_lib" | "pp_include" => {
                if let Some(file) = node.child_by_field_name("file") {
                    let path = self.text(file).trim_matches('"').to_string();
                    if !path.is_empty() {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: if node.kind() == "pp_include_lib" {
                                "include_lib"
                            } else {
                                "include"
                            }
                            .to_string(),
                            path,
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                self.walk_children(node);
            }
            // `-behaviour(gen_server).` is how Erlang declares that a
            // module implements an OTP contract, and it is the ONLY
            // evidence of it — the callbacks are ordinary exported
            // functions. Without recording it no Erlang framework rule
            // can detect anything, since `-import` is rare in practice.
            "attribute" | "behaviour_attribute" => {
                self.record_behaviour(node);
                self.walk_children(node);
            }
            "function_clause" | "function" => {
                self.record_function(node);
                if self.reference_sites
                    && self.suite
                    && let Some((name, 0)) = &self.last_function
                    && matches!(name.as_str(), "all" | "groups")
                    && let Some(body) = node.child_by_field_name("body")
                {
                    self.record_listed_tests(body);
                }
                self.walk_children(node);
            }
            "call" => {
                self.record_call(node);
                self.walk_children(node);
            }
            "macro_call_expr" => {
                self.record_macro_calls(node);
                self.walk_children(node);
            }
            // `fun f/1`: a local function value, of that arity.
            "internal_fun" if self.reference_sites => {
                if let (Some(f), Some(a)) = (
                    node.child_by_field_name("fun")
                        .filter(|f| f.kind() == "atom"),
                    self.arity_of(node),
                ) {
                    let name = self.atom(f).to_string();
                    self.push_value_ref(f, name, String::new(), Some(a));
                }
                self.walk_children(node);
            }
            // `fun m:f/2` (or `fun ?MODULE:f/2`): a remote function value.
            "external_fun" if self.reference_sites => {
                let module = node
                    .child_by_field_name("module")
                    .and_then(|m| m.child_by_field_name("name").or(Some(m)))
                    .and_then(|m| self.module_name(m));
                if let (Some(m), Some(f), Some(a)) = (
                    module,
                    node.child_by_field_name("fun")
                        .filter(|f| f.kind() == "atom"),
                    self.arity_of(node),
                ) {
                    let name = format!("{m}:{}", self.atom(f));
                    self.push_value_ref(f, name, m, Some(a));
                }
                self.walk_children(node);
            }
            // `{M, F}` / `{M, F, A}` of atoms: a callback named by module
            // and function (kept only when `M` is a module of the tree that
            // declares `F`, `value_refs::prune`).
            "tuple" if self.reference_sites => {
                self.record_mfa_tuple(node);
                self.record_next_state(node);
                self.walk_children(node);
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

    fn extract_module(&mut self, node: Node) {
        // -module(name).
        // Find the atom child
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32)
                && child.kind() == "atom"
            {
                self.module = self.atom(child).to_string();
                break;
            }
        }
    }

    fn record_import(&mut self, node: Node) {
        // -import(module, [func/arity, ...]).
        let mut module_name = String::new();
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32)
                && child.kind() == "atom"
                && module_name.is_empty()
            {
                module_name = self.atom(child).to_string();
                break;
            }
        }
        if !module_name.is_empty() {
            // The functions the list names (`g/1`): a bare `g(…)` in this
            // module is `module_name:g`.
            let mut names: Vec<String> = Vec::new();
            let mut functions: Vec<(String, u32)> = Vec::new();
            let mut complete = !node.has_error();
            let mut stack = vec![node];
            while let Some(n) = stack.pop() {
                if n.kind() == "fa" {
                    if let Some(a) =
                        n.child_by_field_name("fun").filter(|a| a.kind() == "atom")
                    {
                        let name = self.atom(a).to_string();
                        if let Some(arity) = self.arity_of(n) {
                            functions.push((name.clone(), arity));
                        } else {
                            complete = false;
                        }
                        names.push(name);
                    } else {
                        complete = false;
                    }
                    continue;
                }
                let mut c = n.walk();
                stack.extend(n.named_children(&mut c));
            }
            if !names.is_empty() {
                names.sort();
                names.dedup();
                self.facts.import_lists.push(cgg_core::ImportList {
                    path: module_name.clone(),
                    site_byte: node.start_byte() as u32,
                    hiding: false,
                    names,
                });
            }
            self.erlang_facts().imports.push(cgg_core::ErlangImport {
                site_byte: node.start_byte() as u32,
                functions,
                complete,
            });
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "import".to_string(),
                path: module_name,
                alias: String::new(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    /// `-behaviour(gen_server).` / `-behavior(...)` (both spellings).
    fn record_behaviour(&mut self, node: Node) {
        let text = self.text(node);
        let t = text.trim_start_matches('-').trim_start();
        if !(t.starts_with("behaviour") || t.starts_with("behavior")) {
            return;
        }
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32)
                && child.kind() == "atom"
            {
                let name = self.atom(child).to_string();
                if name.is_empty() || name.starts_with("behavi") {
                    continue;
                }
                self.facts.imports.push(ImportRecord {
                    scope: None,
                    kind: "behaviour".to_string(),
                    path: name,
                    alias: String::new(),
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                });
                return;
            }
        }
    }

    /// One clause of a function. A function is one callable: the clauses
    /// after its first extend it (those of a `-ifdef` branch beside it
    /// too), so what any clause calls, the function calls.
    fn record_function(&mut self, node: Node) {
        let Some(name_node) = node.child(0).filter(|n| n.kind() == "atom") else {
            return;
        };
        let name = self.atom(name_node).to_string();
        let arity = node
            .child_by_field_name("args")
            .map_or(0, |a| named_items(a).len());
        let end_line = (node.end_position().row as u32) + 1;
        let end_byte = node.end_byte() as u32;
        let function = (name.clone(), arity);
        if self.last_function.as_ref() == Some(&function)
            && let Some(d) = self.facts.definitions.last_mut()
        {
            d.end_line = end_line;
            d.end_byte = end_byte;
            return;
        }
        self.last_function = Some(function);
        self.facts.definitions.push(DefRecord {
            qualified_name: self.qn(&name),
            signature_hint: self.signature(node, &name),
            simple_name: name,
            variant: DefVariant::FreeFunction,
            start_line: (node.start_position().row as u32) + 1,
            end_line,
            start_byte: node.start_byte() as u32,
            end_byte,
            ..Default::default()
        });
    }

    /// A clause's head (`f(X, {ok, Y}) when X > 1`), comments left out.
    fn signature(&self, clause: Node, name: &str) -> String {
        let Some(args) = clause.child_by_field_name("args") else {
            return name.to_string();
        };
        let end = clause
            .child_by_field_name("body")
            .map_or(clause.end_byte(), |b| b.start_byte());
        let mut comments = Vec::new();
        let mut stack = vec![clause];
        while let Some(n) = stack.pop() {
            if n.kind() == "comment" {
                comments.push((n.start_byte(), n.end_byte()));
            } else if n.start_byte() < end {
                let mut c = n.walk();
                stack.extend(n.named_children(&mut c));
            }
        }
        comments.retain(|(from, _)| *from < end);
        comments.sort_unstable();
        comments.push((end, end));
        let mut out = name.as_bytes().to_vec();
        let mut at = args.start_byte();
        for (from, to) in comments {
            if from > at {
                out.extend_from_slice(&self.source[at..from]);
            }
            at = at.max(to);
        }
        String::from_utf8_lossy(&out)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn record_call(&mut self, node: Node) {
        let Some((name, receiver_hint)) = self.callee(node) else {
            return;
        };
        let runs = self.record_mfa_call(node, &name);
        if self.reference_sites && !runs {
            self.record_own_pair(node, &name);
        }
        // `f(A, B)` is `f/2`; the arity is part of the callee's name.
        let arity = node
            .child_by_field_name("args")
            .map(|a| named_items(a).len() as u32);
        self.push_call(node, name, receiver_hint, arity);
    }

    fn push_call(&mut self, site: Node, name: String, recv: String, arity: Option<u32>) {
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            arity,
            ..Default::default()
        });
    }

    /// The callee of a `call` node as `(name, module)`: `("m:f", "m")`
    /// for `m:f(…)`, `("f", "")` for a local one.
    fn callee(&self, node: Node) -> Option<(String, String)> {
        let func = node.child(0)?;
        let name = if func.kind() == "atom" {
            self.atom(func)
        } else {
            self.text(func)
        };
        if name.is_empty() {
            return None;
        }
        // `m:f(…)` parses as `remote(module: m, fun: call(f, …))`: the
        // module is the parent's, and names the callee (`m:f`).
        let module = node
            .parent()
            .filter(|p| {
                p.kind() == "remote"
                    && p.child_by_field_name("fun")
                        .is_some_and(|f| f.id() == node.id())
            })
            .and_then(|p| p.child_by_field_name("module"))
            .and_then(|m| m.child_by_field_name("module").or(Some(m)));
        let Some(module) = module else {
            return Some((name.to_string(), String::new()));
        };
        // `Mod:f()` through a variable (or any other expression) names a
        // module chosen at run time: recorded with it as written, it binds
        // no module of the tree and never the caller's own `f`.
        // `?MODULE:f()` is the module itself.
        let written = self.text(module).trim();
        let known = self.module_name(module);
        if written.is_empty()
            || written == "?MODULE"
            || (module.kind() != "atom" && known.as_ref() == Some(&self.module))
        {
            return Some((name.to_string(), String::new()));
        }
        let m = known.unwrap_or_else(|| written.to_string());
        Some((format!("{m}:{name}"), m))
    }

    /// Read what the module's attributes say before its functions are:
    /// what it exports, the callbacks it asks of others, and what each
    /// `-define` stands for: a module (`-define(SRV, ?MODULE)`) or calls
    /// (`-define(CALL(X), f(X))`).
    fn collect_header(&mut self, root: Node) {
        let mut defines = Vec::new();
        let mut callbacks: Vec<(String, u32)> = Vec::new();
        let (mut statem, mut by_event, mut by_function) = (false, false, false);
        let mut c = root.walk();
        for n in root.named_children(&mut c) {
            match n.kind() {
                "module_attribute" => self.extract_module(n),
                "export_attribute" => {
                    let mut c = n.walk();
                    for f in n.named_children(&mut c) {
                        if let Some(f) = f.child_by_field_name("fun") {
                            self.exports.insert(self.atom(f).to_string());
                        }
                    }
                }
                "compile_options_attribute" => {
                    self.export_all |= self.text(n).contains("export_all");
                }
                "behaviour_attribute" => {
                    statem |= n
                        .child_by_field_name("name")
                        .is_some_and(|b| self.atom(b) == "gen_statem");
                }
                "callback" => {
                    if let (Some(f), Some(args)) = (
                        n.child_by_field_name("fun"),
                        n.child_by_field_name("sigs")
                            .and_then(|s| s.child_by_field_name("args")),
                    ) {
                        let arity = named_items(args).len() as u32;
                        callbacks.push((self.atom(f).to_string(), arity));
                    }
                }
                "fun_decl" => {
                    let Some(clause) = n.child_by_field_name("clause") else {
                        continue;
                    };
                    match clause.child_by_field_name("name").map(|f| self.atom(f)) {
                        Some("callback_mode") => {
                            let text = self.text(clause);
                            by_event |= text.contains("handle_event_function");
                            by_function |= text.contains("state_functions");
                        }
                        Some("behaviour_info") => {
                            self.listed_callbacks(clause, &mut callbacks)
                        }
                        _ => {}
                    }
                }
                "pp_define" => {
                    if let (Some(lhs), Some(body)) = (
                        n.child_by_field_name("lhs"),
                        n.child_by_field_name("replacement"),
                    ) && let Some(name) = lhs.child_by_field_name("name")
                    {
                        let params = lhs
                            .child_by_field_name("args")
                            .map(|a| named_items(a).len());
                        defines.push((self.text(name).to_string(), params, body));
                    }
                }
                _ => {}
            }
        }
        self.state_functions = if by_function {
            Some(Some(3))
        } else if statem || by_event {
            None
        } else {
            Some(None)
        };
        if !callbacks.is_empty() {
            self.erlang_facts().callbacks = callbacks;
        }
        // Modules first: a call in a replacement may go through one.
        for (name, _, body) in defines.iter().filter(|(_, p, _)| p.is_none()) {
            let module = self.module_name(*body);
            self.module_macros
                .entry(name.clone())
                .and_modify(|m| {
                    if *m != module {
                        *m = None;
                    }
                })
                .or_insert(module);
        }
        for (name, params, body) in defines {
            let mut calls = self.calls_in(body);
            calls.dedup();
            match self.call_macros.entry((name, params)) {
                Entry::Vacant(e) => {
                    e.insert(calls);
                }
                Entry::Occupied(mut e) => {
                    let same = |a: &MacroCall, b: &MacroCall| {
                        (&a.name, a.arity) == (&b.name, b.arity)
                    };
                    let known = e.get_mut();
                    for k in known.iter_mut() {
                        k.conditional |= !calls.iter().any(|c| same(c, k));
                    }
                    for mut c in calls {
                        if !known.iter().any(|k| same(k, &c)) {
                            c.conditional = true;
                            known.push(c);
                        }
                    }
                }
            }
        }
    }

    /// The `{name, arity}` pairs `behaviour_info(callbacks)` returns.
    fn listed_callbacks(&self, clause: Node, out: &mut Vec<(String, u32)>) {
        let mut stack = vec![clause];
        while let Some(n) = stack.pop() {
            if n.kind() == "tuple"
                && let [f, a] = named_items(n).as_slice()
                && f.kind() == "atom"
                && let Ok(arity) = self.text(*a).parse()
            {
                out.push((self.atom(*f).to_string(), arity));
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
    }

    /// The calls written in a macro's replacement.
    fn calls_in(&self, body: Node) -> Vec<MacroCall> {
        let mut out = Vec::new();
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            if n.kind() == "call"
                && let Some((name, receiver)) = self.callee(n)
            {
                out.push(MacroCall {
                    name,
                    receiver,
                    arity: n
                        .child_by_field_name("args")
                        .map(|a| named_items(a).len() as u32),
                    conditional: false,
                });
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
        out.reverse();
        out
    }

    /// `?CALL(X)` runs the calls its `-define` in this file writes. One
    /// from an included header is not read, nor a macro another uses.
    fn record_macro_calls(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let params = node
            .child_by_field_name("args")
            .map(|a| named_items(a).len());
        let key = (self.text(name).to_string(), params);
        let Some(calls) = self.call_macros.get(&key).cloned() else {
            return;
        };
        for c in calls {
            self.push_call(node, c.name, c.receiver, c.arity);
            if c.conditional
                && let Some(r) = self.facts.references.last_mut()
            {
                r.weak_receiver_type = true;
            }
        }
    }
}

impl ErlangWalker<'_> {
    /// The `/N` of a `fun f/N` / `fun m:f/N`.
    fn arity_of(&self, fun: Node) -> Option<u32> {
        fun.child_by_field_name("arity")
            .and_then(|a| a.child_by_field_name("value"))
            .and_then(|v| self.text(v).parse().ok())
    }

    fn erlang_facts(&mut self) -> &mut cgg_core::ErlangFacts {
        let module = &self.module;
        self.facts.erlang.get_or_insert_with(|| {
            Box::new(cgg_core::ErlangFacts {
                module: module.clone(),
                ..Default::default()
            })
        })
    }

    fn push_value_ref(
        &mut self,
        site: Node,
        name: String,
        recv: String,
        arity: Option<u32>,
    ) {
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            arity,
            value_ref: true,
            ..Default::default()
        });
    }

    /// The module a node names: an atom, or `?MODULE`, which is always
    /// the file's own `-module` (the macro cannot be redefined).
    fn module_name(&self, m: Node) -> Option<String> {
        match m.kind() {
            "atom" => Some(self.atom(m).to_string()),
            "macro_call_expr"
                if !self.module.is_empty() && self.text(m).trim() == "?MODULE" =>
            {
                Some(self.module.clone())
            }
            "macro_call_expr" if m.child_by_field_name("args").is_none() => {
                let name = self.text(m.child_by_field_name("name")?);
                self.module_macros.get(name)?.clone()
            }
            _ => None,
        }
    }

    /// `M` (an atom or `?MODULE`), `F` atoms and, when `A` is a literal
    /// list, its length: the callee `M:F/len(A)` they name.
    fn push_mfa(&mut self, m: Node, f: Node, arity: Option<u32>) {
        if f.kind() != "atom" {
            return;
        }
        let Some(module) = self.module_name(m) else {
            return;
        };
        let name = format!("{module}:{}", self.atom(f));
        self.push_value_ref(f, name, module, arity);
    }

    /// A bare `{M, F}` as an argument or a value: a callback as often as
    /// data, so its binding is never `high` (`weak_receiver_type`).
    /// `arity` is the least the callee takes, when known.
    fn push_mfa_weak(&mut self, m: Node, f: Node, arity: Option<u32>) {
        let before = self.facts.references.len();
        self.push_mfa(m, f, arity);
        if let Some(r) = self.facts.references.get_mut(before) {
            r.weak_receiver_type = true;
        }
    }

    /// `?MODULE, f` (or the module's own name) among a call's arguments,
    /// `f` a function the module exports: a callback the callee keeps
    /// (`hooks:add(user_send, Host, ?MODULE, on_send, 50)`). As a call's
    /// first arguments the pair is a process and a message, or a table and
    /// a key (`gen_server:call(?MODULE, stop)`), unless an argument list
    /// follows it (`run(?MODULE, f, [X])`). What number of arguments the
    /// callee passes is not known.
    fn record_own_pair(&mut self, call: Node, callee: &str) {
        if self.module.is_empty()
            || cgg_core::stdlib::ERLANG_DATA_PAIR_CALLS.contains(&callee)
        {
            return;
        }
        let Some(args) = call.child_by_field_name("args") else {
            return;
        };
        let items = named_items(args);
        for (i, pair) in items.windows(2).enumerate() {
            let &[m, f] = pair else { continue };
            if f.kind() == "atom"
                && (i > 0 || items.get(2).is_some_and(|a| a.kind() == "list"))
                && self.module_name(m).as_ref() == Some(&self.module)
                && (self.export_all || self.exports.contains(self.atom(f)))
            {
                self.push_mfa_weak(m, f, None);
            }
        }
    }

    /// `{next_state, S, …}`, and the `{ok, S, …}` of `init/1`: the state
    /// function `S` of a module whose states are functions (a `gen_fsm`,
    /// or a `gen_statem` in `state_functions` mode).
    fn record_next_state(&mut self, tuple: Node) {
        let Some(arity) = self.state_functions else {
            return;
        };
        let items = named_items(tuple);
        let [tag, state, _, ..] = items.as_slice() else {
            return;
        };
        if tag.kind() != "atom" || state.kind() != "atom" || in_pattern(tuple) {
            return;
        }
        let names_state = match self.atom(*tag) {
            "next_state" => true,
            "ok" => self
                .last_function
                .as_ref()
                .is_some_and(|(f, n)| f == "init" && *n == 1),
            _ => false,
        };
        if names_state {
            let name = self.atom(*state).to_string();
            self.push_value_ref(*state, name, String::new(), arity);
        }
    }

    /// The test cases the literal lists of a suite's `all/0` and
    /// `groups/0` name, each a `Name/1` of the suite.
    fn record_listed_tests(&mut self, node: Node) {
        for item in named_items(node) {
            if node.kind() == "list" && item.kind() == "atom" {
                let name = self.atom(item).to_string();
                self.push_value_ref(item, name, String::new(), Some(1));
            } else if node.kind() == "list" && item.kind() == "tuple" {
                match named_items(item).as_slice() {
                    // `{group, G}`, `{group, G, Props}`.
                    [tag, ..] if self.text(*tag) == "group" => {}
                    // `{testcase, T, Props}`.
                    [tag, t, _] if self.text(*tag) == "testcase" => {
                        if t.kind() == "atom" {
                            let name = self.atom(*t).to_string();
                            self.push_value_ref(*t, name, String::new(), Some(1));
                        }
                    }
                    // `{Name, Props, Tests}`.
                    [_, _, tests] => {
                        if tests.kind() == "list" {
                            self.record_listed_tests(*tests);
                        } else {
                            self.record_nested_lists(*tests);
                        }
                    }
                    _ => {}
                }
            } else {
                self.record_nested_lists(item);
            }
        }
    }

    /// The lists of tests inside another expression (`[a, b] ++ more()`,
    /// a `case`); a call's arguments are not read.
    fn record_nested_lists(&mut self, node: Node) {
        match node.kind() {
            "list" => self.record_listed_tests(node),
            "binary_op_expr" | "paren_expr" | "case_expr" | "cr_clause"
            | "clause_body" | "if_expr" | "if_clause" | "block_expr" => {
                for item in named_items(node) {
                    self.record_nested_lists(item);
                }
            }
            _ => {}
        }
    }

    /// The arity an `A` argument states: a literal list's length, else
    /// unknown.
    fn args_arity(a: Option<Node>) -> Option<u32> {
        let items = named_items(a.filter(|a| a.kind() == "list")?);
        // `[X | Rest]`: at least one.
        let open = items.iter().any(|i| i.kind() == "pipe");
        (!open).then_some(items.len() as u32)
    }

    /// `{M, F, [A…]}` (a callback with its arguments), `{M, F, N}` (a
    /// function by arity, as `erlang:trace_pattern` takes it) and a bare
    /// `{M, F}` standing as an argument or a value (`push_mfa_weak`).
    ///
    /// A `{M, F, [A…]}` tuple is handed to a registry far more often than
    /// to `apply/3` (`emqx_hooks:add(H, {?MODULE, f, [X]}, P)`, a
    /// supervisor's start MFA), and a hook appends its own arguments to
    /// `A`, so `len(A)` is not `F`'s arity: the tuple names every arity of
    /// `F`, never certainly (`spawn(M, F, A)`-shaped calls keep the exact
    /// arity, `record_mfa_call`).
    fn record_mfa_tuple(&mut self, tuple: Node) {
        if in_pattern(tuple) {
            return;
        }
        let items = named_items(tuple);
        match items.as_slice() {
            [m, f, a] if a.kind() == "list" => self.push_mfa_weak(*m, *f, None),
            [m, f] if bare_value_position(tuple) => self.push_mfa_weak(*m, *f, None),
            [m, f, n] if n.kind() == "integer" => {
                let arity = self.text(*n).parse().ok();
                if arity.is_some() {
                    self.push_mfa(*m, *f, arity);
                }
            }
            _ => {}
        }
    }

    /// `spawn(M, F, A)`, `timer:apply_after(T, M, F, A)`, …
    /// (`cgg_core::stdlib::ERLANG_MFA_CALLS`).
    fn record_mfa_call(&mut self, call: Node, callee: &str) -> bool {
        let callee = callee
            .strip_prefix(cgg_core::stdlib::ERLANG_BIF_MODULE)
            .and_then(|c| c.strip_prefix(':'))
            .unwrap_or(callee);
        let Some(args) = call.child_by_field_name("args") else {
            return false;
        };
        let items = named_items(args);
        let Some(&(_, _, pos)) = cgg_core::stdlib::ERLANG_MFA_CALLS
            .iter()
            .find(|(f, n, _)| *f == callee && *n == items.len())
        else {
            return false;
        };
        if let (Some(m), Some(f)) = (items.get(pos), items.get(pos + 1)) {
            // The function runs: a call of `M:F`, as `m:f(…)` is.
            if f.kind() != "atom" {
                return false;
            }
            let Some(module) = self.module_name(*m) else {
                return false;
            };
            let arity = Self::args_arity(items.get(pos + 2).copied());
            let name = self.atom(*f).to_string();
            if module == self.module {
                self.push_call(*f, name, String::new(), arity);
            } else {
                self.push_call(*f, format!("{module}:{name}"), module, arity);
            }
        }
        true
    }
}

/// A node's named children, comments left out: a comment between two
/// arguments is no argument.
fn named_items(node: Node<'_>) -> Vec<Node<'_>> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .filter(|n| !n.is_extra())
        .collect()
}

/// Whether an atom reads the same without its quotes.
fn is_plain_atom(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "after", "and", "andalso", "band", "begin", "bnot", "bor", "bsl", "bsr", "bxor",
        "case", "catch", "cond", "div", "else", "end", "fun", "if", "let", "maybe",
        "not", "of", "or", "orelse", "receive", "rem", "try", "when", "xor",
    ];
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '@')
        && !RESERVED.contains(&name)
}

/// Whether a tuple stands as a call argument, the right of `=`, a
/// record field's value or an expression of a clause body — not inside a
/// list, a map, a binary or another tuple, where a pair of atoms is data.
fn bare_value_position(tuple: Node) -> bool {
    let Some(p) = tuple.parent() else {
        return false;
    };
    match p.kind() {
        "expr_args" => p.parent().is_some_and(|g| g.kind() == "call"),
        "match_expr" => field_of(p, tuple) == Some("rhs"),
        "field_expr" => p.parent().is_some_and(|g| g.kind() == "record_field"),
        "clause_body" => true,
        // `#{handler => {?MODULE, f}}` (OTP `argparse`): a map
        // association's value, never its key.
        "map_field" => field_of(p, tuple) == Some("value"),
        _ => false,
    }
}

/// Whether `node` is (inside) a pattern — a clause head, a `case`/
/// `receive`/`catch` pattern, the left of `=` or of a generator — where a
/// tuple of atoms matches a value rather than naming a function.
fn in_pattern(node: Node) -> bool {
    let mut n = node;
    while let Some(p) = n.parent() {
        match p.kind() {
            "tuple" | "list" | "cons" | "paren_expr" | "map_expr" | "map_field"
            | "record_expr" | "record_field" | "binary" | "bin_element" => n = p,
            "cr_clause" | "catch_clause" => return field_of(p, n) == Some("pat"),
            "match_expr" | "cond_match_expr" | "generator" | "b_generator"
            | "map_generator" => return field_of(p, n) == Some("lhs"),
            "expr_args" => {
                return p.parent().is_some_and(|g| {
                    matches!(g.kind(), "function_clause" | "fun_clause")
                });
            }
            _ => return false,
        }
    }
    false
}

/// The field `child` fills in `parent`.
fn field_of(parent: Node, child: Node) -> Option<&'static str> {
    let mut c = parent.walk();
    let i = parent.children(&mut c).position(|x| x.id() == child.id())?;
    parent.field_name_for_child(i as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_erlang::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        ErlangPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.erl"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn module_and_functions() {
        let src = "-module(mymod).\n\ngreet(Name) ->\n    io:format(\"Hello, ~s~n\", [Name]).\n";
        let f = extract(src);
        assert!(!f.definitions.is_empty(), "Expected definitions, got none");
        assert_eq!(f.definitions[0].simple_name, "greet");
    }

    /// FINDINGS R14: `m:f(…)` names module `m` — the resolver binds it
    /// to `m`'s `f` only, so the module must reach it as the receiver.
    #[test]
    fn a_remote_call_records_its_module_as_the_receiver() {
        let f = extract("-module(a).\nrun(X) -> other_mod:gen(X), local(X).\n");
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(refs, vec![("other_mod:gen", "other_mod"), ("local", "")]);
    }

    /// `Mod:f()` through a variable names a module chosen at run time: it
    /// is recorded with the variable as its module, never as the bare
    /// local `f`; `?MODULE:f()` is the module's own `f`.
    #[test]
    fn a_call_through_a_variable_module_is_not_a_local_call() {
        let f = extract("-module(a).\nrun(Mod) -> Mod:handle(1), ?MODULE:local(2).\n");
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(refs, vec![("Mod:handle", "Mod"), ("local", "")]);
    }

    fn extract_with_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_erlang::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        ErlangPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.erl"),
            &tree,
            src.as_bytes(),
        )
    }

    fn value_refs(f: &FileFacts) -> Vec<(&str, &str, Option<u32>)> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.arity))
            .collect()
    }

    /// WS26: `fun f/N`, `fun m:f/N`, `{M, F, A}` callbacks and the
    /// M/F arguments of `spawn`/`apply`/`timer:apply_after` name functions.
    #[test]
    fn function_values_are_value_references() {
        let src = "-module(a).\n\
            run(X) ->\n\
            \x20 lists:map(fun step/1, X),\n\
            \x20 F = fun b:go/2,\n\
            \x20 S = {worker, start_link, [X]},\n\
            \x20 spawn(c, loop, [X, 1]),\n\
            \x20 erlang:apply(d, h, []),\n\
            \x20 timer:apply_after(10, e, tick, [X]),\n\
            \x20 erlang:trace_pattern({g, init, 1}, true, []),\n\
            \x20 {F, S}.\n";
        let f = extract_with_refs(src);
        assert_eq!(
            value_refs(&f),
            vec![
                ("step", "", Some(1)),
                ("b:go", "b", Some(2)),
                ("worker:start_link", "worker", None),
                ("g:init", "g", Some(1)),
            ]
        );
        // `spawn`, `apply` and kin run the function they name.
        let calls: Vec<(&str, Option<u32>)> = f
            .references
            .iter()
            .filter(|r| {
                !r.value_ref && matches!(r.receiver_hint.as_str(), "c" | "d" | "e")
            })
            .map(|r| (r.name.as_str(), r.arity))
            .collect();
        assert_eq!(
            calls,
            vec![("c:loop", Some(2)), ("d:h", Some(0)), ("e:tick", Some(1))]
        );
    }

    /// Data tuples are recorded only as atom pairs (the resolver drops a
    /// module the tree does not declare); a variable M/F names nothing,
    /// and nothing is recorded without `reference_sites`.
    #[test]
    fn non_literal_callbacks_and_plain_runs_record_nothing() {
        let src = "-module(a).\n\
            run(M, F, X) ->\n\
            \x20 spawn(M, F, X),\n\
            \x20 apply(a, F, []),\n\
            \x20 {ok, X},\n\
            \x20 [{worker, start}],\n\
            \x20 {{x, y}, z},\n\
            \x20 #{{gen, stop} => 1},\n\
            \x20 case X of {c, h} -> 1; _ -> 2 end,\n\
            \x20 {d, e} = X,\n\
            \x20 [1 || {g, h} <- X],\n\
            \x20 {1, 2, 3}.\n\
            exc({erlang, error}, [E]) -> E.\n";
        assert!(value_refs(&extract_with_refs(src)).is_empty());
        let off =
            extract("-module(a).\nrun() -> fun f/1, {m, f, []}, spawn(m, f, []).\n");
        assert!(value_refs(&off).is_empty());
    }

    /// A bare `{M, F}` as an argument or a value is recorded, but its
    /// binding is never certain.
    #[test]
    fn a_bare_module_function_pair_is_a_weak_value_reference() {
        let f = extract_with_refs(
            "-module(a).\nrun(X) -> register_cb({m, f}), C = {n, g}, #s{cb = {o, h}}, {p, i}.\n",
        );
        let refs: Vec<(&str, bool)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.weak_receiver_type))
            .collect();
        assert_eq!(
            refs,
            vec![("m:f", true), ("n:g", true), ("o:h", true), ("p:i", true)]
        );
    }

    /// BACKLOG P1: `?MODULE` is the file's own module in `fun ?MODULE:f/N`
    /// and `{?MODULE, f, A}` / `{?MODULE, f}` (telemetry, `emqx_hooks`), a
    /// `{M, F, A}` tuple names `F` at any arity (a hook appends its own
    /// arguments), and a map association's value is a value position
    /// (`argparse`'s `handler => {?MODULE, f}`).
    #[test]
    fn module_macro_tuples_and_map_values_name_functions() {
        let src = "-module(hk).\n\
            start() ->\n\
            \x20 emqx_hooks:add('m.p', {?MODULE, on_pub, []}, 10),\n\
            \x20 emqx_hooks:add('c.c', {?MODULE, on_conn}, 10),\n\
            \x20 telemetry:attach(<<\"i\">>, [a], fun ?MODULE:on_fun/2, #{}),\n\
            \x20 #{cmds => #{\"l\" => #{handler => {?MODULE, do_list}}}}.\n";
        let f = extract_with_refs(src);
        let refs: Vec<(&str, &str, Option<u32>, bool)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.arity,
                    r.weak_receiver_type,
                )
            })
            .collect();
        assert_eq!(
            refs,
            vec![
                ("hk:on_pub", "hk", None, true),
                ("hk:on_conn", "hk", None, true),
                ("hk:on_fun", "hk", Some(2), false),
                ("hk:do_list", "hk", None, true),
            ]
        );
    }

    #[test]
    fn include_lib_is_recorded() {
        let f = extract(
            "-module(m).\n-include_lib(\"eunit/include/eunit.hrl\").\nf() -> ok.\n",
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "include_lib" && i.path == "eunit/include/eunit.hrl"),
            "{:?}",
            f.imports
        );
    }
}
