//! What a Ruby file says of its classes and of the values its names hold
//! ([`cgg_core::RubyFacts`]), read as the walker passes.

use cgg_core::stdlib::RUBY_OWNER_BLOCKS;
use cgg_core::{RubyFacts, RubyIvar, RubyLevel, RubyMethod, RubyMixin, RubyType};
use tree_sitter::Node;

/// Longest chain of names followed, in bytes and in names.
const MAX_CHAIN: usize = 160;
const MAX_LINKS: usize = 8;

/// `node` as the chain of names that yields its value, without arguments:
/// `Foo.new`, `@store.log`, `make`, `%x` for the local `x`. `None` for any
/// other expression.
pub(crate) fn chain(
    node: Node,
    src: &[u8],
    is_local: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let mut links: Vec<&str> = Vec::new();
    let mut n = node;
    let head = loop {
        if links.len() > MAX_LINKS {
            return None;
        }
        match n.kind() {
            "parenthesized_statements" if n.named_child_count() == 1 => {
                n = n.named_child(0)?;
            }
            "assignment" => n = n.child_by_field_name("right")?,
            "call" => {
                let m = n.child_by_field_name("method")?;
                if !matches!(m.kind(), "identifier" | "constant") {
                    return None;
                }
                let m = m.utf8_text(src).ok()?;
                match n.child_by_field_name("receiver") {
                    Some(r) => {
                        links.push(m);
                        n = r;
                    }
                    // `Foo(…)` is a method named like a class.
                    None if m.starts_with(char::is_uppercase) => return None,
                    None => break m.to_string(),
                }
            }
            "identifier" => {
                let name = n.utf8_text(src).ok()?;
                break if is_local(name) {
                    format!("%{name}")
                } else {
                    name.to_string()
                };
            }
            "self" | "instance_variable" | "class_variable" | "constant" => {
                break n.utf8_text(src).ok()?.to_string();
            }
            "scope_resolution" => break constant_path(n, src)?,
            _ => return None,
        }
    };
    let mut out = head;
    for l in links.iter().rev() {
        out.push('.');
        out.push_str(l);
    }
    (out.len() <= MAX_CHAIN).then_some(out)
}

/// `A::B`, where every part is a constant.
fn constant_path(node: Node, src: &[u8]) -> Option<String> {
    let text = node.utf8_text(src).ok()?;
    let path = text.strip_prefix("::").unwrap_or(text);
    path.split("::")
        .all(|s| {
            s.starts_with(char::is_uppercase)
                && s.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
        .then(|| text.to_string())
}

/// Where the walker stands: the type around it and whose method a `def`
/// there is.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Place {
    ty: Option<u32>,
    level: RubyLevel,
    /// The `def` around it, by its index in [`RubyFacts::methods`].
    method: Option<usize>,
    in_method: bool,
}

/// What the ways out of one `def` yield; `None` once one is unknown.
type Returned = Option<Vec<String>>;

#[derive(Default)]
pub(super) struct Collector {
    pub(super) facts: RubyFacts,
    place: Place,
    returned: Vec<Returned>,
    /// `module_function :a` after the fact: (type, name).
    both: Vec<(u32, String)>,
}

impl Collector {
    /// Whether some chain read so far starts at a local.
    fn reads_locals(&self) -> bool {
        let f = &self.facts;
        let local = |c: &str| c.starts_with('%');
        f.receivers.iter().any(|(_, _, c)| local(c))
            || f.built.iter().any(|(_, _, c)| local(c))
            || f.methods.iter().flat_map(|m| &m.returns).any(|c| local(c))
            || f.ivars.iter().filter_map(|v| v.value.as_deref()).any(local)
            || f.consts.iter().filter_map(|c| c.2.as_deref()).any(local)
    }

    /// The facts, and whether the file's locals matter to them.
    pub(super) fn finish(mut self) -> (Option<Box<RubyFacts>>, bool) {
        let locals = self.reads_locals();
        for (ty, name) in &self.both {
            for m in &mut self.facts.methods {
                if m.owner == *ty && m.name == *name {
                    m.level = RubyLevel::Both;
                }
            }
        }
        let f = &self.facts;
        let any = !f.types.is_empty() || !f.receivers.is_empty() || !f.consts.is_empty();
        (any.then(|| Box::new(self.facts)), locals)
    }
}

impl super::RubyWalker<'_> {
    fn chain(&self, n: Node) -> Option<String> {
        chain(n, self.source, &|name| self.is_local(name))
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.last().is_some_and(|l| l.contains(name))
    }

    /// Enter a class or module body; the returned place is the one to
    /// restore.
    pub(super) fn enter_type(
        &mut self,
        node: Node,
        name: &str,
        module: bool,
        superclass: Option<String>,
    ) -> Place {
        let outer = self.ruby.place;
        let types = &mut self.ruby.facts.types;
        let qn = match (name.strip_prefix("::"), outer.ty) {
            (Some(top), _) => top.to_string(),
            (None, Some(p)) => format!("{}::{name}", types[p as usize].qn),
            (None, None) => name.to_string(),
        };
        types.push(RubyType {
            qn,
            parent: outer.ty,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            module,
            superclass,
            ..Default::default()
        });
        self.ruby.place = Place {
            ty: Some(types.len() as u32 - 1),
            ..Place::default()
        };
        outer
    }

    /// The type declared at `node`, entered before.
    pub(super) fn ruby_type_at(&self, node: Node) -> Option<u32> {
        let at = node.start_byte() as u32;
        let types = &self.ruby.facts.types;
        types
            .iter()
            .rposition(|t| t.start_byte == at)
            .map(|i| i as u32)
    }

    pub(super) fn reenter_type(&mut self, ty: Option<u32>) -> Place {
        let outer = self.ruby.place;
        self.ruby.place = Place {
            ty,
            ..Place::default()
        };
        outer
    }

    /// Enter `class << self` (or `class << other`).
    pub(super) fn enter_singleton(&mut self, node: Node) -> Place {
        let outer = self.ruby.place;
        let own = !outer.in_method
            && node
                .child_by_field_name("value")
                .is_some_and(|v| v.kind() == "self");
        self.ruby.place.level = if own {
            RubyLevel::Singleton
        } else {
            RubyLevel::Unowned
        };
        outer
    }

    /// Enter a block, whose `def`s may be another type's.
    pub(super) fn enter_block(&mut self, node: Node) -> Place {
        let outer = self.ruby.place;
        if outer.in_method || outer.ty.is_none() {
            return outer;
        }
        let call = node.parent().filter(|p| p.kind() == "call");
        let level = call
            .filter(|c| {
                c.child_by_field_name("receiver")
                    .is_none_or(|r| r.kind() == "self")
            })
            .and_then(|c| c.child_by_field_name("method"))
            .and_then(|m| {
                let name = self.text(m);
                RUBY_OWNER_BLOCKS.iter().find(|(n, _)| *n == name)
            })
            .map_or(RubyLevel::Unowned, |(_, l)| *l);
        // `class_eval do` of a class object's body stays there.
        if level != RubyLevel::Instance {
            self.ruby.place.level = level;
        }
        outer
    }

    pub(super) fn leave(&mut self, outer: Place) {
        self.ruby.place = outer;
    }

    pub(super) fn enter_method(&mut self, node: Node, name: &str) -> Place {
        let outer = self.ruby.place;
        self.ruby.returned.push(Some(Vec::new()));
        self.ruby.place.in_method = true;
        self.ruby.place.method = None;
        let Some(owner) = outer.ty.filter(|_| !name.is_empty()) else {
            return outer;
        };
        let level = if outer.in_method {
            RubyLevel::Unowned
        } else if node.kind() == "singleton_method" {
            let own = node.child_by_field_name("object").is_some_and(|o| {
                let qn = &self.ruby.facts.types[owner as usize].qn;
                let written = self.text(o);
                written == "self"
                    || qn == written
                    || qn.ends_with(&format!("::{written}"))
            });
            match (own, outer.level) {
                (true, RubyLevel::Instance | RubyLevel::Both) => RubyLevel::Singleton,
                _ => RubyLevel::Unowned,
            }
        } else if self.vis_argument_of(node, "module_function") {
            RubyLevel::Both
        } else {
            outer.level
        };
        self.ruby.place.method = Some(self.ruby.facts.methods.len());
        self.ruby.facts.methods.push(RubyMethod {
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            owner,
            name: name.to_string(),
            level,
            returns: Vec::new(),
        });
        outer
    }

    /// Whether `node` is written as the argument of a bare `verb`.
    fn vis_argument_of(&self, node: Node, verb: &str) -> bool {
        node.parent()
            .filter(|p| p.kind() == "argument_list")
            .and_then(|p| p.parent())
            .filter(|c| c.child_by_field_name("receiver").is_none())
            .and_then(|c| c.child_by_field_name("method"))
            .is_some_and(|m| self.text(m) == verb)
    }

    pub(super) fn leave_method(&mut self, node: Node, outer: Place) {
        let mut out = self.ruby.returned.pop().unwrap_or_default();
        if let (Some(i), Some(body)) =
            (self.ruby.place.method, node.child_by_field_name("body"))
        {
            self.yields(body, &mut out, 0);
            let mut returns = out.unwrap_or_default();
            returns.sort();
            returns.dedup();
            self.ruby.facts.methods[i].returns = returns;
        }
        self.leave(outer);
    }

    /// `return x`.
    pub(super) fn record_return(&mut self, node: Node) {
        let Some(mut out) = self.ruby.returned.pop() else {
            return;
        };
        if let Some(args) = node.named_child(0) {
            match args.named_child_count() {
                1 => {
                    let v = args.named_child(0);
                    if let Some(v) = v {
                        self.yields(v, &mut out, 0);
                    }
                }
                _ => out = None,
            }
        }
        self.ruby.returned.push(out);
    }

    /// Add to `out` what evaluating `node` may yield. `nil` answers no
    /// call, so it adds nothing.
    fn yields(&self, node: Node, out: &mut Returned, depth: usize) {
        let Some(known) = out else { return };
        if depth > 8 || known.len() > 8 {
            *out = None;
            return;
        }
        let last = |n: Node| {
            let mut c = n.walk();
            n.named_children(&mut c)
                .filter(|k| !matches!(k.kind(), "comment" | "rescue" | "ensure" | "else"))
                .last()
                .map(|k| k.id())
        };
        match node.kind() {
            "nil" | "return" | "comment" => {}
            "body_statement"
            | "then"
            | "else"
            | "begin"
            | "block_body"
            | "parenthesized_statements" => {
                let want = last(node);
                let mut c = node.walk();
                for k in node.named_children(&mut c) {
                    if Some(k.id()) == want {
                        self.yields(k, out, depth + 1);
                    } else if k.kind() == "rescue" {
                        if let Some(b) = k.child_by_field_name("body") {
                            self.yields(b, out, depth + 1);
                        }
                    } else if k.kind() == "else" {
                        self.yields(k, out, depth + 1);
                    }
                }
            }
            "if" | "unless" | "elsif" | "conditional" => {
                for field in ["consequence", "alternative"] {
                    if let Some(b) = node.child_by_field_name(field) {
                        self.yields(b, out, depth + 1);
                    }
                }
            }
            "if_modifier" | "unless_modifier" => {
                if let Some(b) = node.child_by_field_name("body") {
                    self.yields(b, out, depth + 1);
                }
            }
            "binary"
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|o| matches!(self.text(o), "||" | "or")) =>
            {
                for field in ["left", "right"] {
                    if let Some(b) = node.child_by_field_name(field) {
                        self.yields(b, out, depth + 1);
                    }
                }
            }
            // `@x ||= Foo.new` is `@x`, whose assignments say what it holds.
            "operator_assignment"
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|o| self.text(o) == "||=")
                    && node.child_by_field_name("left").is_some_and(|l| {
                        matches!(l.kind(), "instance_variable" | "class_variable")
                    }) =>
            {
                let left = node.child_by_field_name("left").map(|l| self.text(l));
                known.extend(left.map(str::to_string));
            }
            _ => match self.chain(node) {
                Some(c) if matches!(c.as_str(), "raise" | "fail") => {}
                Some(c) => known.push(c),
                None => *out = None,
            },
        }
    }

    /// Whether `self` is the class object here.
    fn at_singleton(&self) -> (bool, bool) {
        let p = &self.ruby.place;
        if !p.in_method {
            return (true, false);
        }
        match p.method.map(|m| self.ruby.facts.methods[m].level) {
            Some(RubyLevel::Singleton | RubyLevel::IncluderSingleton) => (true, false),
            Some(RubyLevel::Both) => (true, true),
            _ => (false, true),
        }
    }

    /// An assignment (`x = v`, `x ||= v`, `a, b = v`).
    pub(super) fn record_value(&mut self, node: Node) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let right = node.child_by_field_name("right");
        let plain = node.kind() == "assignment";
        let keeps = plain
            || node
                .child_by_field_name("operator")
                .is_some_and(|o| self.text(o) == "||=");
        let value = right.filter(|_| keeps).and_then(|r| self.chain(r));
        let nil = plain && right.is_some_and(|r| r.kind() == "nil");
        match left.kind() {
            "constant" if !self.ruby.place.in_method => {
                let name = self.text(left).to_string();
                self.ruby
                    .facts
                    .consts
                    .push((self.ruby.place.ty, name, value));
            }
            _ if nil => {}
            "left_assignment_list" => {
                let mut c = left.walk();
                let kids: Vec<Node> = left.named_children(&mut c).collect();
                for k in kids {
                    self.record_field(k, None);
                }
            }
            _ => self.record_field(left, value),
        }
    }

    fn record_field(&mut self, left: Node, value: Option<String>) {
        let name = match left.kind() {
            "instance_variable" | "class_variable" => self.text(left).to_string(),
            "call" => {
                let (Some(r), Some(m)) = (
                    left.child_by_field_name("receiver"),
                    left.child_by_field_name("method"),
                ) else {
                    return;
                };
                let m = self.text(m).to_string();
                if r.kind() != "self" {
                    self.ruby.facts.sets.push(m);
                    return;
                }
                format!("@{m}")
            }
            _ => return,
        };
        let Some(owner) = self.ruby.place.ty else {
            return;
        };
        let (singleton, instance) = self.at_singleton();
        for (on, is_singleton) in [(singleton, true), (instance, false)] {
            if on {
                self.ruby.facts.ivars.push(RubyIvar {
                    owner,
                    singleton: is_singleton,
                    name: name.clone(),
                    at: left.start_byte() as u32,
                    value: value.clone(),
                });
            }
        }
    }

    /// The receiver of a call recorded as `hint`.
    pub(super) fn record_receiver(&mut self, call: Node, receiver: Node, hint: &str) {
        // A constant's name says as much, and `self` needs no record.
        if hint == "self"
            || hint.starts_with(|c: char| c.is_uppercase() || c == ':')
                && !hint.contains('.')
        {
            return;
        }
        if let Some(c) = self.chain(receiver) {
            self.ruby.facts.receivers.push((
                call.start_byte() as u32,
                hint.len() as u32,
                c,
            ));
        }
    }

    /// `new(…)`, `self.class.new(…)`, `x.new(…)`.
    pub(super) fn record_built(&mut self, call: Node) {
        if let Some(c) = self.chain(call) {
            let line = call.start_position().row as u32 + 1;
            self.ruby
                .facts
                .built
                .push((call.start_byte() as u32, line, c));
        }
    }

    /// What a call in a class or module body says of the type.
    pub(super) fn record_type_call(&mut self, node: Node, method: &str) {
        let place = self.ruby.place;
        let Some(ty) = place.ty else { return };
        if !matches!(
            method,
            "include"
                | "prepend"
                | "extend"
                | "send"
                | "delegate"
                | "alias_method"
                | "module_function"
                | "attr"
                | "attr_reader"
                | "attr_writer"
                | "attr_accessor"
        ) {
            return;
        }
        let receiver = node.child_by_field_name("receiver");
        let args = node.child_by_field_name("arguments");
        if place.in_method {
            // `def self.included(base) = base.extend(ClassMethods)`.
            let hook = place.method.is_some_and(|m| {
                let m = &self.ruby.facts.methods[m];
                m.level == RubyLevel::Singleton
                    && matches!(m.name.as_str(), "included" | "prepended")
            });
            if !hook || receiver.is_none_or(|r| r.kind() != "identifier") {
                return;
            }
            let mut names = self.constants(args);
            let verb = match method {
                "send" => args
                    .and_then(|a| a.named_child(0))
                    .map_or("", |a| self.text(a).trim_start_matches(':')),
                m => m,
            };
            let kind = match verb {
                "extend" => RubyMixin::ExtendIncluder,
                "include" => RubyMixin::Include,
                _ => return,
            };
            let ty = &mut self.ruby.facts.types[ty as usize];
            ty.mixins.extend(names.drain(..).map(|n| (kind, n)));
            return;
        }
        if receiver.is_some_and(|r| r.kind() != "self") {
            return;
        }
        let singleton = place.level == RubyLevel::Singleton;
        match method {
            "include" | "prepend" | "extend" => {
                let kind = match (method, place.level) {
                    ("extend", RubyLevel::Instance) => RubyMixin::Extend,
                    ("include", RubyLevel::Singleton) => RubyMixin::Extend,
                    ("include", RubyLevel::Instance) => RubyMixin::Include,
                    ("prepend", RubyLevel::Instance) => RubyMixin::Prepend,
                    _ => return,
                };
                let names = self.constants(args);
                let ty = &mut self.ruby.facts.types[ty as usize];
                // `include A, B` puts A before B, as two calls written in
                // the other order do.
                ty.mixins.extend(names.into_iter().rev().map(|n| (kind, n)));
            }
            "attr_reader" | "attr" | "attr_accessor" | "attr_writer" => {
                if !matches!(place.level, RubyLevel::Instance | RubyLevel::Singleton) {
                    return;
                }
                let (r, w) = (
                    method != "attr_writer",
                    method.ends_with("or") || method.ends_with("writer"),
                );
                let names = self.symbols(args);
                let ty = &mut self.ruby.facts.types[ty as usize];
                ty.attrs
                    .extend(names.into_iter().map(|n| (n, singleton, r, w)));
            }
            "alias_method" if place.level == RubyLevel::Instance => {
                if let [new, old] = self.symbols(args).as_slice() {
                    self.ruby.facts.types[ty as usize]
                        .aliases
                        .push((new.clone(), old.clone()));
                }
            }
            "module_function" => {
                let names = self.symbols(args);
                self.ruby.both.extend(names.into_iter().map(|n| (ty, n)));
            }
            "delegate" if place.level == RubyLevel::Instance => {
                self.record_delegate(ty, args);
            }
            _ => {}
        }
    }

    /// A bare `module_function` line: the `def`s after it are both.
    pub(super) fn record_module_function(&mut self) {
        let p = &mut self.ruby.place;
        if !p.in_method && p.level == RubyLevel::Instance {
            p.level = RubyLevel::Both;
        }
    }

    /// `alias new old`.
    pub(super) fn record_alias_names(&mut self, node: Node) {
        let p = self.ruby.place;
        let (Some(ty), Some(new), Some(old)) = (
            p.ty.filter(|_| !p.in_method && p.level == RubyLevel::Instance),
            node.child_by_field_name("name"),
            node.child_by_field_name("alias"),
        ) else {
            return;
        };
        let read = |n: Node| self.text(n).trim_start_matches(':').to_string();
        let pair = (read(new), read(old));
        self.ruby.facts.types[ty as usize].aliases.push(pair);
    }

    /// `delegate :a, :b, to: :target` with no prefix.
    fn record_delegate(&mut self, ty: u32, args: Option<Node>) {
        let Some(args) = args else { return };
        let mut to = None;
        let mut c = args.walk();
        for p in args.named_children(&mut c).filter(|a| a.kind() == "pair") {
            let key = p.child_by_field_name("key").map_or("", |k| self.text(k));
            let value = p.child_by_field_name("value").map_or("", |v| self.text(v));
            match key.trim_matches(':') {
                "to" => to = Some(value.trim_start_matches(':').to_string()),
                "prefix" if value != "false" => return,
                _ => {}
            }
        }
        let Some(to) = to.filter(|t| {
            t.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '@'))
        }) else {
            return;
        };
        // `to: :class` is no keyword there.
        let to = if to == "class" {
            "self.class".to_string()
        } else {
            to
        };
        let names = self.symbols(Some(args));
        self.ruby.facts.types[ty as usize]
            .forwards
            .extend(names.into_iter().map(|n| (n, to.clone())));
    }

    fn constants(&self, args: Option<Node>) -> Vec<String> {
        let Some(args) = args else { return Vec::new() };
        let mut c = args.walk();
        args.named_children(&mut c)
            .filter_map(|a| match a.kind() {
                "constant" | "self" => Some(self.text(a).to_string()),
                "scope_resolution" => constant_path(a, self.source),
                // `include Mod.new(x)`: a module no name says.
                "simple_symbol" => None,
                _ => Some("?".to_string()),
            })
            .collect()
    }

    fn symbols(&self, args: Option<Node>) -> Vec<String> {
        let Some(args) = args else { return Vec::new() };
        let mut c = args.walk();
        args.named_children(&mut c)
            .filter_map(|a| match a.kind() {
                "simple_symbol" => Some(self.text(a).trim_start_matches(':').to_string()),
                "string" => Some(self.text(a).trim_matches(['"', '\'']).to_string()),
                _ => None,
            })
            .collect()
    }

    /// `X = Class.new(Base) do … end`, `X = Struct.new(:a) do … end`: the
    /// class's name, its superclass and the call.
    pub(super) fn built_type<'t>(
        &self,
        node: Node<'t>,
    ) -> Option<(String, Option<String>, bool, Node<'t>)> {
        let left = node.child_by_field_name("left")?;
        let call = node.child_by_field_name("right")?;
        if left.kind() != "constant" || call.kind() != "call" || self.ruby.place.in_method
        {
            return None;
        }
        let of = self.text(call.child_by_field_name("receiver")?);
        let verb = self.text(call.child_by_field_name("method")?);
        let base = match (of.trim_start_matches("::"), verb) {
            ("Class", "new") => {
                let first = call
                    .child_by_field_name("arguments")
                    .and_then(|a| a.named_child(0));
                first.map(|a| match a.kind() {
                    "constant" => self.text(a).to_string(),
                    "scope_resolution" => {
                        constant_path(a, self.source).unwrap_or("?".to_string())
                    }
                    _ => "?".to_string(),
                })
            }
            ("Module", "new") => None,
            ("Struct", "new") | ("Data", "define") => Some(format!("::{of}")),
            _ => return None,
        };
        let name = self.text(left).to_string();
        Some((name, base, of.ends_with("Module"), call))
    }
}

/// The names bound anywhere in a function decide which heads are locals.
pub(crate) fn mark_local(chain: &str, bound: &dyn Fn(&str) -> bool) -> String {
    let head = chain.split('.').next().unwrap_or(chain);
    if bound(head) {
        format!("%{chain}")
    } else {
        chain.to_string()
    }
}
