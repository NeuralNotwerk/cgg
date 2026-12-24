//! Ruby plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::HashSet;
use std::path::Path;
use tree_sitter::{Node, Tree};

pub(crate) mod facts;

#[derive(Debug)]
pub struct RubyPlugin;

impl LanguagePlugin for RubyPlugin {
    fn id(&self) -> &'static str {
        "ruby"
    }
    fn extensions(&self) -> &'static [&'static str] {
        // `.haml` and `.erb` views are rewritten to Ruby first
        // (`crate::haml`, `crate::erb`).
        &[".rb", ".rake", ".gemspec", ".haml", ".erb", ".rhtml"]
    }
    fn filenames(&self) -> &'static [&'static str] {
        &["Gemfile", "Rakefile", "config.ru"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["ruby", "irb", "jruby"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            dyn_uses: true,
            impls: true,
            value_refs: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_ruby::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "ruby");
        let mut w = RubyWalker {
            ctx: *ctx,
            dsl: super::ruby_blocks::FileDsl::of(path, source),
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            locals: vec![HashSet::new()],
            loose_self: false,
            vis: Vec::new(),
            named_vis: Vec::new(),
            memoized: HashSet::new(),
            ruby: facts::Collector::default(),
        };
        w.walk(tree.root_node());
        w.drop_memoized_calls();
        w.apply_named_vis();
        let (ruby, reads_locals) = std::mem::take(&mut w.ruby).finish();
        facts.ruby = ruby;
        // No receiver is a local: what one holds says nothing of a call.
        if reads_locals {
            crate::constructed_locals::record(
                "ruby",
                tree.root_node(),
                source,
                &mut facts,
            );
        }
        if super::rails_routes::is_routes_file(path) {
            facts
                .view_refs
                .extend(super::rails_routes::read(tree.root_node(), source));
        }
        facts
            .view_refs
            .extend(super::rails_routes::gems(path, tree.root_node(), source));
        if ctx.deadcode_signals {
            facts.dyn_uses = super::dynuse::extract(tree, source, "ruby");
        }
        facts
    }
}

struct RubyWalker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    dsl: super::ruby_blocks::FileDsl,
    /// Names the test file's `let`s define.
    memoized: HashSet<String>,
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// `class X < Y` superclasses **and** `include M` mixins of the
    /// enclosing class. Sidekiq declares its contract with `include
    /// Sidekiq::Job`, which is a call rather than a superclass, so both
    /// forms have to land in the same slot.
    bases: Vec<Vec<String>>,
    /// Local variables in scope, innermost last. Ruby's own parser decides
    /// that a bare `x` is a variable when an assignment to `x` (or a
    /// parameter `x`) precedes it in the scope, and a method call
    /// otherwise; the grammar does not, so the walker does. `def`, `class`
    /// and `module` open a fresh scope; a block sees its enclosing one.
    locals: Vec<HashSet<String>>,
    /// Whether `self` here may be an object the source does not show: in
    /// a block, or in a class or module reopened by a qualified name with
    /// no superclass written (see `RefRecord::loose_self`).
    loose_self: bool,
    /// The visibility a `def` takes in each enclosing class or module
    /// body, innermost last: `Unknown` (public, the default) until a bare
    /// `private`/`protected` line switches it, `public` switching back.
    vis: Vec<cgg_core::Vis>,
    /// `private :a, :b` after the fact: (qualified name, visibility).
    named_vis: Vec<(String, cgg_core::Vis)>,
    ruby: facts::Collector,
}

impl<'a> RubyWalker<'a> {
    /// Run `f` in a new local scope: fresh, or (`inherit`) a copy of the
    /// enclosing one, with the names `params` binds already in it.
    fn in_scope(
        &mut self,
        inherit: bool,
        params: Option<Node>,
        f: impl FnOnce(&mut Self),
    ) {
        let mut set = if inherit {
            self.locals.last().cloned().unwrap_or_default()
        } else {
            HashSet::new()
        };
        if let Some(p) = params {
            self.collect_param_names(p, &mut set);
        }
        self.locals.push(set);
        f(self);
        self.locals.pop();
    }

    /// The names a parameter list binds: its identifiers and the `name`
    /// of each optional/keyword/splat/block parameter, through
    /// destructuring — never a default value's expression.
    fn collect_param_names(&self, n: Node, out: &mut HashSet<String>) {
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            match ch.kind() {
                "identifier" => {
                    out.insert(self.text(ch).to_string());
                }
                "destructured_parameter" => self.collect_param_names(ch, out),
                _ => {
                    if let Some(name) = ch.child_by_field_name("name") {
                        out.insert(self.text(name).to_string());
                    }
                }
            }
        }
    }

    /// Bind the variables an assignment target names (`x = …`,
    /// `a, (b, *c) = …`).
    fn bind_target(&mut self, n: Node) {
        match n.kind() {
            "identifier" => {
                let name = self.text(n).to_string();
                if let Some(top) = self.locals.last_mut() {
                    top.insert(name);
                }
            }
            "left_assignment_list"
            | "destructured_left_assignment"
            | "rest_assignment" => {
                let mut c = n.walk();
                let kids: Vec<Node> = n.named_children(&mut c).collect();
                for k in kids {
                    self.bind_target(k);
                }
            }
            _ => {}
        }
    }

    /// A bare `user` in a file with `let(:user) { … }` is that block's
    /// value, never some class's `user` method.
    fn drop_memoized_calls(&mut self) {
        if self.memoized.is_empty() {
            return;
        }
        let memoized = std::mem::take(&mut self.memoized);
        self.facts.references.retain(|r| {
            !(r.receiver_hint.is_empty()
                && r.context.is_empty()
                && memoized.contains(&r.name))
        });
    }

    /// A bare identifier that is not a variable in scope: Ruby calls the
    /// method of that name with no arguments.
    fn record_bare_identifier(&mut self, node: Node) {
        let name = self.text(node);
        if name.is_empty() || self.locals.last().is_some_and(|l| l.contains(name)) {
            return;
        }
        self.facts.references.push(RefRecord {
            loose_self: self.loose_self,
            property_read: false,
            name: name.to_string(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            paren_less: true,
            ..Default::default()
        });
    }

    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.scope.join("::"))
        }
    }

    /// Run `f` in a class or module body, whose `def`s start public.
    fn in_body(&mut self, f: impl FnOnce(&mut Self)) {
        self.vis.push(cgg_core::Vis::Unknown);
        f(self);
        self.vis.pop();
    }

    /// The visibility a keyword names: Ruby's `private`, `protected`, or
    /// `public` (recorded as unknown, the default).
    fn vis_keyword(word: &str) -> Option<cgg_core::Vis> {
        match word {
            "private" => Some(cgg_core::Vis::Private),
            "protected" => Some(cgg_core::Vis::Protected),
            "public" => Some(cgg_core::Vis::Unknown),
            _ => None,
        }
    }

    /// A bare `private`/`protected`/`public` line of a class or module
    /// body: the `def`s after it take that visibility.
    fn record_vis_line(&mut self, node: Node) {
        let Some(v) = Self::vis_keyword(self.text(node)) else {
            return;
        };
        let in_body = node.parent().is_some_and(|p| {
            p.kind() == "body_statement"
                && p.parent().is_some_and(|c| {
                    matches!(c.kind(), "class" | "module" | "singleton_class")
                })
        });
        if in_body && let Some(top) = self.vis.last_mut() {
            *top = v;
        }
    }

    /// `private def x … end` names its own method's visibility, `private
    /// :a, :b` (and `private "a"`) those of methods of the enclosing body.
    fn record_vis_call(&mut self, node: Node, method: &str) {
        let Some(v) = Self::vis_keyword(method) else {
            return;
        };
        if node.child_by_field_name("receiver").is_some() || self.vis.is_empty() {
            return;
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let mut c = args.walk();
        for a in args.named_children(&mut c) {
            let name = match a.kind() {
                "simple_symbol" => self.text(a).trim_start_matches(':').to_string(),
                "string" => self.text(a).trim_matches(['"', '\'']).to_string(),
                _ => continue,
            };
            if !name.is_empty() {
                let qn = self.qn(&name);
                self.named_vis.push((qn, v));
            }
        }
    }

    /// The visibility of a `def` written as the argument of `private`,
    /// `protected` or `public`.
    fn inline_vis(&self, node: Node) -> Option<cgg_core::Vis> {
        let call = node
            .parent()
            .filter(|p| p.kind() == "argument_list")?
            .parent()?;
        if call.kind() != "call" || call.child_by_field_name("receiver").is_some() {
            return None;
        }
        Self::vis_keyword(self.text(call.child_by_field_name("method")?))
    }

    fn apply_named_vis(&mut self) {
        for (qn, v) in std::mem::take(&mut self.named_vis) {
            let mut own = false;
            for d in self.facts.definitions.iter_mut() {
                if d.qualified_name == qn && d.variant == DefVariant::InherentMethod {
                    d.vis = v;
                    own = true;
                }
            }
            if !own && v == cgg_core::Vis::Unknown {
                self.facts.view_refs.push(cgg_core::ViewRef {
                    kind: crate::RUBY_PUBLISHED_KIND.to_string(),
                    name: qn.rsplit("::").next().unwrap_or(&qn).to_string(),
                    site_line: 0,
                    site_byte: 0,
                    detail: String::new(),
                });
            }
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "class" | "singleton_class" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let mut bases = node
                    .child_by_field_name("superclass")
                    .map(|n| self.text(n).trim_start_matches('<').trim().to_string())
                    .filter(|s| !s.is_empty())
                    .into_iter()
                    .collect::<Vec<_>>();
                bases.extend(self.included_modules(node));
                // A class record, bodiless ones included: an empty
                // `class ApplicationTool < RubyLLM::Tool; end` has no
                // method to carry its base, and without it a chain
                // through it (`WeatherTool < ApplicationTool`) ends there.
                if node.kind() == "class" && !name.is_empty() {
                    self.facts.classes.push(cgg_core::ClassDecl {
                        class_qn: self.qn(&name),
                        base_types: bases.clone(),
                        line: (node.start_position().row as u32) + 1,
                    });
                    if let Some(up) = node
                        .child_by_field_name("superclass")
                        .and_then(|s| s.named_child(0))
                    {
                        self.record_ancestor(up, "super");
                    }
                }
                // `class << self` keeps its class's reading.
                let outer_loose = self.loose_self;
                if node.kind() == "class" {
                    self.loose_self = name.contains("::") && bases.is_empty();
                }
                let outer = if node.kind() == "class" {
                    let superclass = node
                        .child_by_field_name("superclass")
                        .and_then(|s| s.named_child(0))
                        .map(|s| match s.kind() {
                            "constant" | "scope_resolution" => self.text(s).to_string(),
                            _ => "?".to_string(),
                        });
                    self.enter_type(node, &name, false, superclass)
                } else {
                    self.enter_singleton(node)
                };
                self.bases.push(bases);
                self.in_scope(false, None, |w| {
                    w.in_body(|w| {
                        if !name.is_empty() {
                            w.scope.push(name);
                            w.walk_children(node);
                            w.scope.pop();
                        } else {
                            w.walk_children(node);
                        }
                    })
                });
                self.bases.pop();
                self.leave(outer);
                self.loose_self = outer_loose;
                return;
            }
            "module" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.facts.view_refs.push(cgg_core::ViewRef {
                        kind: crate::RUBY_MODULE_KIND.to_string(),
                        name: self.qn(&name),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        detail: String::new(),
                    });
                }
                let outer_loose = self.loose_self;
                self.loose_self = name.contains("::");
                let outer = self.enter_type(node, &name, true, None);
                self.in_scope(false, None, |w| {
                    w.in_body(|w| {
                        if !name.is_empty() {
                            w.scope.push(name);
                            w.walk_children(node);
                            w.scope.pop();
                        } else {
                            w.walk_children(node);
                        }
                    })
                });
                self.leave(outer);
                self.loose_self = outer_loose;
                return;
            }
            "method" | "singleton_method" => {
                let variant = if node.kind() == "method" {
                    DefVariant::InherentMethod
                } else {
                    DefVariant::StaticMethod
                };
                self.record_method(node, variant);
                let params = node.child_by_field_name("parameters");
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let outer = self.enter_method(node, &name);
                self.in_scope(false, params, |w| {
                    w.walk_children(node);
                    w.leave_method(node, outer);
                });
                return;
            }
            "block" | "do_block" | "lambda" => {
                let params = node.child_by_field_name("parameters");
                let outer_loose = self.loose_self;
                self.loose_self = true;
                let outer = self.enter_block(node);
                self.in_scope(true, params, |w| w.walk_children(node));
                self.leave(outer);
                self.loose_self = outer_loose;
                return;
            }
            "assignment" | "operator_assignment" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.bind_target(left);
                }
                if let Some((name, base, module, call)) = self.built_type(node) {
                    self.walk_built_type(node, call, name, base, module);
                    return;
                }
                self.record_value(node);
                self.walk_children(node);
                return;
            }
            "return" => {
                self.record_return(node);
                self.walk_children(node);
                return;
            }
            "exception_variable" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node.named_children(&mut c).collect();
                for k in kids {
                    self.bind_target(k);
                }
                return;
            }
            "for" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.bind_target(pattern);
                }
                self.walk_children(node);
                return;
            }
            "identifier" if bare_call_position(node) => {
                self.record_vis_line(node);
                if self.text(node) == "module_function" {
                    self.record_module_function();
                }
                self.record_bare_identifier(node);
                return;
            }
            "call" => {
                self.record_call(node);
                if let Some(m) = node.child_by_field_name("method") {
                    let method = self.text(m).to_string();
                    self.record_vis_call(node, &method);
                    self.record_type_call(node, &method);
                    if matches!(method.as_str(), "include" | "extend" | "prepend")
                        && let Some(args) = node.child_by_field_name("arguments")
                    {
                        let mut c = args.walk();
                        for a in args.named_children(&mut c) {
                            self.record_ancestor(a, "mixin");
                        }
                    }
                }
                self.record_undispatched_block(node);
                self.walk_children(node);
                return;
            }
            "alias" => {
                self.record_alias_names(node);
                if self.ctx.reference_sites {
                    self.record_alias(node);
                }
                self.walk_children(node);
                return;
            }
            // A bare `super`: the enclosing method's own name, up the
            // class's ancestry.
            "super" => {
                self.record_super(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// `Point = Struct.new(:x) do … end`, `Err = Class.new(Base)`: a class
    /// like one written with `class`, its body the block.
    fn walk_built_type(
        &mut self,
        node: Node,
        call: Node,
        name: String,
        base: Option<String>,
        module: bool,
    ) {
        let mut bases: Vec<String> = base
            .iter()
            .filter(|b| !matches!(b.as_str(), "?" | "::Struct" | "::Data"))
            .cloned()
            .collect();
        bases.extend(self.included_modules(call));
        if !module {
            self.facts.classes.push(cgg_core::ClassDecl {
                class_qn: self.qn(&name),
                base_types: bases.clone(),
                line: (node.start_position().row as u32) + 1,
            });
        }
        let outer = self.enter_type(node, &name, module, base);
        let mut c = call.walk();
        let body = call
            .children(&mut c)
            .find(|k| matches!(k.kind(), "do_block" | "block"));
        let Some(body) = body else {
            self.leave(outer);
            self.walk_children(node);
            return;
        };
        self.leave(outer);
        self.record_call(call);
        let mut c = call.walk();
        let args: Vec<Node> = call
            .named_children(&mut c)
            .filter(|k| *k != body && k.kind() == "argument_list")
            .collect();
        for a in args {
            self.walk(a);
        }
        // The type entered above, whose block is walked now.
        let ty = self.ruby_type_at(node);
        let outer = self.reenter_type(ty);
        let outer_loose = std::mem::replace(&mut self.loose_self, false);
        self.bases.push(bases);
        self.in_scope(true, body.child_by_field_name("parameters"), |w| {
            w.in_body(|w| {
                w.scope.push(name);
                w.walk_children(body);
                w.scope.pop();
            })
        });
        self.bases.pop();
        self.loose_self = outer_loose;
        self.leave(outer);
    }

    /// A module mixed in or a superclass, as the constant the source
    /// writes ([`crate::RUBY_ANCESTOR_KIND`]).
    fn record_ancestor(&mut self, constant: Node, how: &str) {
        if matches!(constant.kind(), "constant" | "scope_resolution") {
            self.facts.view_refs.push(cgg_core::ViewRef {
                kind: crate::RUBY_ANCESTOR_KIND.to_string(),
                name: self.text(constant).to_string(),
                site_line: (constant.start_position().row as u32) + 1,
                site_byte: constant.start_byte() as u32,
                detail: format!("{how}\n{}", self.scope.join("::")),
            });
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

    fn record_method(&mut self, node: Node, variant: DefVariant) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let variant = if name == "initialize" {
            DefVariant::Constructor
        } else {
            variant
        };
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            // `private` and `protected` are recorded; a public method
            // (Ruby's default) keeps `Unknown`, as a singleton method does.
            vis: if variant == DefVariant::InherentMethod {
                self.inline_vis(node)
                    .unwrap_or_else(|| self.vis.last().copied().unwrap_or_default())
            } else {
                cgg_core::Vis::Unknown
            },
            ..Default::default()
        });
    }

    /// A block whose methods a host dispatching public methods skips
    /// (Thor's `no_commands do … end`,
    /// `cgg_core::frameworks::rules::RUBY_UNDISPATCHED_BLOCKS`), recorded
    /// as a container named by its call.
    fn record_undispatched_block(&mut self, node: Node) {
        if node.child_by_field_name("receiver").is_some() {
            return;
        }
        let Some(method) = node.child_by_field_name("method") else {
            return;
        };
        let name = self.text(method);
        if !cgg_core::frameworks::rules::RUBY_UNDISPATCHED_BLOCKS.contains(&name) {
            return;
        }
        let has_block = {
            let mut c = node.walk();
            node.children(&mut c)
                .any(|k| matches!(k.kind(), "do_block" | "block"))
        };
        if has_block {
            self.facts
                .attributed_containers
                .push(cgg_core::AttributedContainer {
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                    attributes: vec![name.to_string()],
                    owner: String::new(),
                });
        }
    }

    /// Modules mixed in at the top of a class body — `include
    /// Sidekiq::Job`, `extend ActiveSupport::Concern`. Only direct
    /// children of the body, so a conditional `include` deep inside a
    /// method is not mistaken for a declaration.
    fn included_modules(&self, class_node: Node) -> Vec<String> {
        let mut out = Vec::new();
        let body = class_node.child_by_field_name("body").or_else(|| {
            // `X = Class.new do … end`.
            let block = class_node.child_by_field_name("block")?;
            block.child_by_field_name("body")
        });
        let Some(body) = body else {
            return out;
        };
        let mut cursor = body.walk();
        for stmt in body.named_children(&mut cursor) {
            if stmt.kind() != "call" {
                continue;
            }
            let m = stmt
                .child_by_field_name("method")
                .map(|n| self.text(n))
                .unwrap_or("");
            if m != "include" && m != "extend" && m != "prepend" {
                continue;
            }
            let Some(args) = stmt.child_by_field_name("arguments") else {
                continue;
            };
            let mut ac = args.walk();
            for a in args.named_children(&mut ac) {
                let t = self.text(a).trim();
                if !t.is_empty() && t.starts_with(char::is_uppercase) {
                    out.push(t.to_string());
                }
            }
        }
        out
    }

    /// `super` / `super(…)`: a call of the enclosing method's name on
    /// the class's ancestors, never on the class itself.
    fn record_super(&mut self, node: Node) {
        let Some(name) = std::iter::successors(node.parent(), |n| n.parent())
            .find(|n| matches!(n.kind(), "method" | "singleton_method"))
            .and_then(|m| m.child_by_field_name("name"))
            .map(|n| self.text(n).to_string())
            .filter(|n| !n.is_empty())
        else {
            return;
        };
        self.facts.references.push(RefRecord {
            loose_self: self.loose_self,
            property_read: false,
            name,
            receiver_hint: "super".to_string(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
    }

    fn record_call(&mut self, node: Node) {
        if let Some(m) = node.child_by_field_name("method")
            && m.kind() == "super"
        {
            self.record_super(node);
            return;
        }
        let method = node
            .child_by_field_name("method")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        let recv = node
            .child_by_field_name("receiver")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if method.is_empty() {
            return;
        }
        // require/require_relative -> import
        if (method == "require" || method == "require_relative") && recv.is_empty() {
            let arg = node
                .child_by_field_name("arguments")
                .and_then(|a| a.child(0))
                .map(|n| {
                    self.text(n)
                        .trim_matches('\'')
                        .trim_matches('"')
                        .to_string()
                })
                .unwrap_or_default();
            if !arg.is_empty() {
                self.facts.imports.push(ImportRecord {
                    scope: None,
                    kind: "require".into(),
                    path: arg,
                    alias: String::new(),
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                });
            }
            return;
        }
        let context = if recv.is_empty() {
            method.clone()
        } else {
            format!("{recv}.{method}")
        };
        // `(x).m`, `Foo.new.m`: the value or the class the receiver's
        // shape stands for (`crate::receiver`).
        let receiver = node
            .child_by_field_name("receiver")
            .map(|r| super::ruby_blocks::mailer_with(r, self.source).unwrap_or(r));
        let (recv, typed_receiver) = match receiver {
            Some(r) => {
                let p = crate::receiver::peel("ruby", r, self.source);
                match p.type_name() {
                    Some(t) => (t, true),
                    None => (self.text(p.node).to_string(), false),
                }
            }
            None => (recv, false),
        };
        // `Foo.new(…)` builds a `Foo`: besides `new` itself (a class may
        // define `self.new`), it calls `Foo#initialize`, looked up on the
        // class and its ancestors.
        if let Some(ty) = crate::receiver::constructed_type("ruby", node, self.source) {
            self.facts.references.push(RefRecord {
                loose_self: self.loose_self,
                property_read: false,
                name: "initialize".to_string(),
                receiver_hint: ty,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                typed_receiver: true,
                ..Default::default()
            });
        }
        if let Some(r) = node.child_by_field_name("receiver")
            && !typed_receiver
        {
            self.record_receiver(node, r, &recv);
        }
        if method == "new"
            && node
                .child_by_field_name("receiver")
                .is_none_or(|r| !matches!(r.kind(), "constant" | "scope_resolution"))
        {
            self.record_built(node);
        }
        if self.ctx.reference_sites {
            self.record_method_naming(node, &method, &recv, typed_receiver);
        }
        self.facts.references.push(RefRecord {
            loose_self: self.loose_self,
            property_read: false,
            name: method,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            ..Default::default()
        });
        // `config/routes.rb` is ordinary Ruby: `get 'photos', to:
        // 'photos#index'`. The target is a string, so nothing here
        // becomes an edge — only an entry node, once a rule supplies
        // the premise that Rails invokes it.
        // A block DSL's arguments (`let(:user)`, `task seed: :env`) name no
        // handler; its block is one.
        if let Some(route) =
            super::ruby_blocks::route(&self.ctx, self.dsl, node, &context, self.source)
        {
            if let Some(name) = super::ruby_blocks::memoized_helper(
                &self.ctx,
                node,
                &context,
                self.source,
            ) {
                self.memoized.insert(name);
            }
            if let Some(block) = super::registrar::trailing_block(node) {
                self.mint_handler(node, block, &context, &route);
            }
            return;
        }
        let extra = super::registrar::capture(&self.ctx, node, self.source, &context);
        extra.into_facts(self.facts);
        self.extract_inline_handler(node, &context);
    }

    /// `method(:m)`, `obj.method(:m)`, `Klass.instance_method(:m)`,
    /// `alias_method :new, :old`, `validate :m`: a symbol naming a method
    /// without calling it (`cgg_core::stdlib::RUBY_METHOD_NAMING_CALLS`,
    /// `cgg_core::frameworks::rules::RUBY_SYMBOL_CALLBACK_VERBS`), recorded as the
    /// call through the same receiver it stands for, marked `value_ref`.
    /// `&method(:m)` is the same call inside a block argument.
    fn record_method_naming(
        &mut self,
        call: Node,
        method: &str,
        recv: &str,
        typed: bool,
    ) {
        // `validate :a, :b` in a class body: every symbol argument
        // (`cgg_core::frameworks::rules::RUBY_SYMBOL_CALLBACK_VERBS`).
        if recv.is_empty()
            && cgg_core::frameworks::rules::RUBY_SYMBOL_CALLBACK_VERBS.contains(&method)
        {
            let Some(args) = call.child_by_field_name("arguments") else {
                return;
            };
            let mut c = args.walk();
            let syms: Vec<Node> = args
                .named_children(&mut c)
                .filter(|a| a.kind() == "simple_symbol")
                .collect();
            for sym in syms {
                self.push_symbol_ref(sym, String::new(), false);
            }
            return;
        }
        // `validates :a, if: :b?`, `has_many :xs, after_add: :c`: the class
        // macro calls the method of the object.
        if recv.is_empty() {
            for sym in super::ruby_blocks::condition_symbols(call, self.source) {
                self.push_symbol_ref(sym, String::new(), false);
            }
        }
        let Some(&(_, pos)) = cgg_core::stdlib::RUBY_METHOD_NAMING_CALLS
            .iter()
            .find(|(m, _)| *m == method)
        else {
            return;
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut c = args.walk();
        let Some(sym) = args
            .named_children(&mut c)
            .nth(pos)
            .filter(|a| a.kind() == "simple_symbol")
        else {
            return;
        };
        self.push_symbol_ref(sym, recv.to_string(), typed);
    }

    /// `alias new old`: the old name is used.
    fn record_alias(&mut self, node: Node) {
        if let Some(old) = node
            .child_by_field_name("alias")
            .filter(|n| matches!(n.kind(), "identifier" | "simple_symbol" | "constant"))
        {
            self.push_symbol_ref(old, String::new(), false);
        }
    }

    fn push_symbol_ref(&mut self, sym: Node, recv: String, typed: bool) {
        let name = self.text(sym).trim_start_matches(':').to_string();
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            loose_self: self.loose_self,
            property_read: false,
            name,
            receiver_hint: recv,
            site_line: (sym.start_position().row as u32) + 1,
            site_byte: sym.start_byte() as u32,
            typed_receiver: typed,
            value_ref: true,
            ..Default::default()
        });
    }

    /// Name the `do … end` block of a route registration so it can be a
    /// handler.
    ///
    /// Sinatra writes `get "/x" do … end`: the body is an anonymous
    /// block, so there is no callable for a rule to mark and the whole
    /// framework enumerates nothing. Mirrors the JavaScript inline-handler
    /// case, and is gated the same way — on the registrar verb and on a
    /// leading string literal — so an ordinary `items.each do |i| … end`
    /// mints nothing.
    fn extract_inline_handler(&mut self, node: Node, context: &str) {
        if !self
            .ctx
            .is_registrar_verb(super::registrar::last_segment(context))
        {
            return;
        }
        let Some(route) = super::registrar::is_registration_shape(node, self.source)
        else {
            return;
        };
        for closure in super::registrar::inline_closures(node) {
            self.mint_handler(node, closure, context, &route);
        }
    }

    fn mint_handler(&mut self, node: Node, closure: Node, context: &str, route: &str) {
        let line = (closure.start_position().row as u32) + 1;
        let simple = format!("handler_at_{line}");
        let qn = self.qn(&simple);
        self.facts.definitions.push(DefRecord {
            simple_name: simple.clone(),
            qualified_name: qn,
            variant: DefVariant::NamedClosure,
            start_line: line,
            end_line: (closure.end_position().row as u32) + 1,
            start_byte: closure.start_byte() as u32,
            end_byte: closure.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(closure)),
            visibility: String::new(),
            attributes: vec!["synthetic".to_string()],
            ..Default::default()
        });
        self.facts.references.push(RefRecord {
            loose_self: self.loose_self,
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
            site_byte: closure.start_byte() as u32,
            context: context.to_string(),
            route: route.to_string(),
            kwargs: Vec::new(),
            retyped_receiver: false,
            receiver_module: None,
            name_arg: super::registrar::name_arg_of(node, self.source),
            slot: String::new(),
            kotlin: None,
        });
    }
}

/// Whether an identifier stands where Ruby evaluates it: a statement, an
/// operand, an argument, an assigned value, a condition or branch, the
/// receiver of a call. Names, parameters and assignment targets are not.
fn bare_call_position(node: Node) -> bool {
    let Some(p) = node.parent() else {
        return false;
    };
    let is = |field: &str| p.child_by_field_name(field) == Some(node);
    match p.kind() {
        "body_statement"
        | "then"
        | "else"
        | "begin"
        | "ensure"
        | "parenthesized_statements"
        | "argument_list"
        | "interpolation"
        | "array"
        | "if_modifier"
        | "unless_modifier"
        | "while_modifier"
        | "until_modifier"
        | "splat_argument"
        | "hash_splat_argument"
        | "block_argument"
        | "block_body" => true,
        "binary" => is("left") || is("right"),
        "unary" => is("operand"),
        "assignment" | "operator_assignment" => is("right"),
        "if" | "unless" | "while" | "until" | "elsif" => is("condition"),
        "conditional" => is("condition") || is("consequence") || is("alternative"),
        "call" => is("receiver"),
        "element_reference" => is("object"),
        "pair" => is("value"),
        "range" => is("begin") || is("end"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_ruby::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        RubyPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.rb"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn every_named_class_is_recorded_with_its_bases() {
        let f = extract(
            "module App\n  class ApplicationTool < RubyLLM::Tool\n  end\n  class Plain\n    include Helpers\n  end\nend\nclass << self\nend\n",
        );
        let got: Vec<(&str, Vec<String>)> = f
            .classes
            .iter()
            .map(|c| (c.class_qn.as_str(), c.base_types.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("App::ApplicationTool", vec!["RubyLLM::Tool".to_string()]),
                ("App::Plain", vec!["Helpers".to_string()]),
            ]
        );
    }

    #[test]
    fn a_bare_identifier_that_is_no_local_is_a_paren_less_call() {
        // Ruby's parser rule: an identifier assigned (or a parameter)
        // earlier in the scope is a variable; otherwise a method call.
        let f = extract(
            "class Foo\n  def run(a)\n    x = 1\n    helper\n    x\n    a\n    y = helper + x\n    [1].each { |e| e; helper }\n  end\n  def other\n    x\n  end\nend\n",
        );
        let bare: Vec<(&str, u32)> = f
            .references
            .iter()
            .filter(|r| r.paren_less)
            .map(|r| (r.name.as_str(), r.site_line))
            .collect();
        assert_eq!(
            bare,
            vec![("helper", 4), ("helper", 7), ("helper", 8), ("x", 11)],
            "{bare:?}"
        );
    }

    #[test]
    fn class_methods() {
        let src = "class Service\n  def initialize(name)\n    @name = name\n  end\n  def run\n    greet\n  end\n  def self.create\n    Service.new\n  end\nend\n";
        let f = extract(src);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"Service::initialize"), "got: {qns:?}");
        assert!(qns.contains(&"Service::run"), "got: {qns:?}");
        assert!(qns.contains(&"Service::create"), "got: {qns:?}");
        assert!(f.definitions.iter().any(
            |d| d.simple_name == "initialize" && d.variant == DefVariant::Constructor
        ));
        assert!(
            f.definitions
                .iter()
                .any(|d| d.simple_name == "create"
                    && d.variant == DefVariant::StaticMethod)
        );
    }

    #[test]
    fn require_is_import() {
        let src = "require './helper'\nrequire_relative 'utils'\ndef f; end\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "require" && i.path == "./helper")
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "require" && i.path == "utils")
        );
    }

    #[test]
    fn call_expressions() {
        let src = "def f\n  greet('x')\n  obj.run\nend\n";
        let f = extract(src);
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "greet" && r.receiver_hint.is_empty())
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "run" && r.receiver_hint == "obj")
        );
    }

    #[test]
    fn new_reaches_initialize_and_super_names_the_enclosing_method() {
        let f = extract(
            "class C < B\n  def initialize(a)\n    super\n  end\n  def run\n    super(1)\n    x = Mod::K.new(2)\n    y = k.new\n  end\nend\n",
        );
        let refs: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.typed_receiver))
            .collect();
        assert!(refs.contains(&("initialize", "super", false)), "{refs:?}");
        assert!(refs.contains(&("run", "super", false)), "{refs:?}");
        assert!(refs.contains(&("initialize", "Mod::K", true)), "{refs:?}");
        assert!(refs.contains(&("new", "Mod::K", false)), "{refs:?}");
        // Near miss: `new` on a value is an ordinary call.
        assert!(refs.contains(&("new", "k", false)), "{refs:?}");
        assert!(!refs.iter().any(|r| r.0 == "super"), "{refs:?}");
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_ruby::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        RubyPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.rb"),
            &tree,
            src.as_bytes(),
        )
    }

    fn value_refs(f: &FileFacts) -> Vec<(String, String)> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect()
    }

    /// WS26 (gap 25): a symbol naming a method without calling it —
    /// `method(:m)`, `&method(:m)`, `obj.method(:m)`,
    /// `K.instance_method(:m)`, the old name of `alias_method` and of
    /// `alias` — is a reference site, only when the run asks for them.
    /// `send`, `respond_to?`, `define_method`'s new name and the new name
    /// of an alias are not.
    #[test]
    fn method_naming_symbols_are_reference_sites() {
        let src = "class A\n\
                     alias_method :fresh, :old_one\n\
                     alias newer older\n\
                     def go(obj)\n\
                       xs.each(&method(:each_one))\n\
                       h = method(:plain)\n\
                       obj.method(:through)\n\
                       B.instance_method(:inst)\n\
                       send(:sent)\n\
                       respond_to?(:asked)\n\
                       define_method(:made) { }\n\
                       puts :sym\n\
                     end\n\
                   end\n";
        let got = value_refs(&extract_with_refs(src, true));
        let want = [
            ("", "old_one"),
            ("", "older"),
            ("", "each_one"),
            ("", "plain"),
            ("obj", "through"),
            ("B", "inst"),
        ];
        for (recv, name) in want {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        assert_eq!(got.len(), want.len(), "{got:?}");
        assert!(value_refs(&extract_with_refs(src, false)).is_empty());
    }

    /// A class-body callback DSL (`validate :a, :b`) names its symbols'
    /// methods; the same verb through a receiver is an ordinary call.
    #[test]
    fn symbol_callback_dsls_name_methods() {
        let src = "class U\n  validate :check_a, :check_b\n  def go\n    form.validate(:not_one)\n  end\nend\n";
        let got = value_refs(&extract_with_refs(src, true));
        assert_eq!(
            got,
            vec![
                (String::new(), "check_a".to_string()),
                (String::new(), "check_b".to_string())
            ]
        );
    }
}
