//! Perl plugin — callable extraction for Perl.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct PerlPlugin;

impl LanguagePlugin for PerlPlugin {
    fn id(&self) -> &'static str {
        "perl"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".pl", ".pm", ".t"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["perl"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            value_refs: true,
            ..Default::default()
        }
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_perl::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "perl");
        let mut w = PerlWalker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            invocants: Vec::new(),
        };
        w.walk(tree.root_node());
        stamp_bases(&mut facts);
        facts
    }
}

/// Gives every sub the bases of its package (`use parent`, `use base`,
/// `use Mojo::Base 'B'`, `@ISA`, `extends`, `with`), as a method carries
/// its class's. A statement anywhere in the file counts: `@ISA` is often
/// set below the subs.
fn stamp_bases(facts: &mut FileFacts) {
    let mut bases: std::collections::HashMap<&str, Vec<String>> =
        std::collections::HashMap::new();
    for i in facts.imports.iter().filter(|i| i.kind == "perl-isa") {
        let slot = bases.entry(i.alias.as_str()).or_default();
        if !slot.contains(&i.path) {
            slot.push(i.path.clone());
        }
    }
    if bases.is_empty() {
        return;
    }
    for d in &mut facts.definitions {
        let package = d
            .qualified_name
            .rsplit_once("::")
            .map_or("main", |(p, _)| p);
        if let Some(b) = bases.get(package) {
            d.base_types.clone_from(b);
        }
    }
}

struct PerlWalker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// The invocant variable of each sub being walked, innermost last
    /// (`$self` after `my $self = shift;`); empty when it has none.
    invocants: Vec<String>,
}

impl<'a> PerlWalker<'a> {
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

    fn walk(&mut self, node: Node) {
        // A statement (the grammar has no statement node: an expression
        // directly in the file or a block).
        if node
            .parent()
            .is_some_and(|p| matches!(p.kind(), "source_file" | "block"))
        {
            self.record_exporter_list(node);
        }
        match node.kind() {
            "package_statement" => {
                // `package P { … }` sets the package for its block only:
                // the package around it resumes after the block.
                let has_block = {
                    let mut c = node.walk();
                    node.children(&mut c).any(|k| k.kind() == "block")
                };
                let outer = has_block.then(|| self.scope.clone());
                // package_statement has package_name as a child (not a field)
                let mut c = node.walk();
                if c.goto_first_child() {
                    loop {
                        let child = c.node();
                        if child.kind() == "package_name" {
                            let name = self.text(child).to_string();
                            if !name.is_empty() {
                                self.facts.imports.push(ImportRecord {
                                    scope: None,
                                    kind: "perl-package".into(),
                                    path: name.clone(),
                                    alias: String::new(),
                                    site_line: (node.start_position().row as u32) + 1,
                                    site_byte: node.start_byte() as u32,
                                });
                                self.scope.clear();
                                self.scope.push(name);
                            }
                            break;
                        }
                        if !c.goto_next_sibling() {
                            break;
                        }
                    }
                }
                self.walk_children(node);
                if let Some(outer) = outer {
                    self.scope = outer;
                }
                return;
            }
            "function_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_string();
                    if !name.is_empty() {
                        self.record_def(node, &name, DefVariant::FreeFunction);
                    }
                }
                let inv = self.invocant_of(node).unwrap_or_default();
                self.invocants.push(inv);
                self.walk_children(node);
                self.invocants.pop();
                return;
            }
            // `use parent -norequire, 'Base';` (its own node kind).
            "use_parent_statement" => {
                self.record_bases(node);
                self.walk_children(node);
                return;
            }
            // `our @ISA = ('Base');`
            "binary_expression"
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|o| self.text(o) == "=")
                    && node.child(0).is_some_and(|l| {
                        let t = self.text(l);
                        t.trim_start_matches("our").trim() == "@ISA"
                    }) =>
            {
                if let Some(rhs) = node.child(node.child_count().saturating_sub(1) as u32)
                {
                    self.record_bases(rhs);
                }
                self.walk_children(node);
                return;
            }
            // `use Foo;` parses as `use_no_statement` (the rule covers
            // `use` and `no`). Matching only `use_statement` — a kind
            // this grammar never produces — meant no Perl `use` was
            // ever captured, so the language's documented cross-file
            // resolution resolved nothing.
            "use_no_statement" | "use_statement" | "require_statement" => {
                self.record_import(node);
                // `use base qw(A B);`, `use Mojo::Base 'Base';`
                let module = node
                    .child_by_field_name("package_name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if cgg_core::stdlib::PERL_BASE_PRAGMAS.contains(&module.as_str()) {
                    self.record_bases(node);
                }
                self.walk_children(node);
                return;
            }
            "call_expression"
            | "call_expression_with_args_with_brackets"
            | "call_expression_with_bareword"
            | "call_expression_with_spaced_args" => {
                // `extends 'Base';`, `with 'Role';`
                if node.kind() == "call_expression_with_spaced_args"
                    && node
                        .child(0)
                        .and_then(|c| c.child_by_field_name("function_name"))
                        .is_some_and(|f| {
                            cgg_core::stdlib::PERL_BASE_KEYWORDS.contains(&self.text(f))
                        })
                    && let Some(args) = node.child_by_field_name("args")
                {
                    self.record_bases(args);
                }
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            "method_call" | "method_invocation" => {
                self.record_method_call(node);
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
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

    /// The sub's invocant: its signature's first parameter (`sub m ($self,
    /// …)`), else the variable its first statement takes from `@_`
    /// (`my $self = shift;`, `my ($class, %args) = @_;`, `my $self =
    /// $_[0];`).
    fn invocant_of(&self, def: Node) -> Option<String> {
        let mut c = def.walk();
        if let Some(sig) = def
            .children(&mut c)
            .find(|n| n.kind() == "function_signature")
        {
            let mut sc = sig.walk();
            return sig
                .named_children(&mut sc)
                .next()
                .filter(|n| n.kind() == "scalar_variable")
                .map(|n| self.text(n).to_string());
        }
        let body = def.child_by_field_name("body")?;
        let mut bc = body.walk();
        let first = body.named_children(&mut bc).next()?;
        if first.kind() != "binary_expression" {
            return None;
        }
        let lhs = first.child(0)?;
        let rhs = first.child(first.child_count().checked_sub(1)? as u32)?;
        if lhs.kind() != "variable_declaration" || !self.text(lhs).starts_with("my") {
            return None;
        }
        let mut lc = lhs.walk();
        let list = lhs.named_children(&mut lc).find(|n| n.kind() == "array");
        let var = match list {
            Some(a) => {
                let mut ac = a.walk();
                a.named_children(&mut ac)
                    .next()
                    .filter(|n| n.kind() == "scalar_variable")?
            }
            None => {
                let mut lc = lhs.walk();
                lhs.named_children(&mut lc)
                    .find(|n| n.kind() == "scalar_variable")?
            }
        };
        let rhs_text: String = self.text(rhs).split_whitespace().collect();
        let takes_first = match list {
            Some(_) => rhs_text == "@_",
            None => matches!(
                rhs_text.as_str(),
                "shift" | "shift()" | "shift@_" | "shift(@_)" | "$_[0]"
            ),
        };
        takes_first.then(|| self.text(var).to_string())
    }

    /// Record the package names `node` lists (quoted strings, `qw(…)`
    /// items; `-flag`s skipped) as bases of the current package.
    fn record_bases(&mut self, node: Node) {
        let pkg = if self.scope.is_empty() {
            "main".to_string()
        } else {
            self.scope.join("::")
        };
        let mut stack = vec![node];
        let mut found: Vec<(String, u32)> = Vec::new();
        while let Some(n) = stack.pop() {
            match n.kind() {
                k if k.starts_with("string") || k == "list_item" => {
                    let t = self
                        .text(n)
                        .trim()
                        .trim_matches(|c| c == '\'' || c == '"')
                        .trim();
                    if !t.is_empty()
                        && !t.starts_with('-')
                        && t.chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
                    {
                        found.push((t.to_string(), n.start_byte() as u32));
                    }
                }
                _ => {
                    let mut c = n.walk();
                    stack.extend(n.children(&mut c));
                }
            }
        }
        found.sort_by_key(|(_, b)| *b);
        // `use Mojo::Base 'Base'` names one base, its first argument.
        for (base, at) in found {
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "perl-isa".into(),
                path: base,
                alias: pkg.clone(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: at,
            });
        }
    }

    fn record_def(&mut self, node: Node, simple: &str, variant: DefVariant) {
        let qn = self.qn(simple);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: simple.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        let text = self.text(node);
        let is_use = text.starts_with("use");

        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                let child = c.node();
                // `package_name` is what the grammar actually produces
                // for `use Data::Dumper` / `require Exporter`; the other
                // two cover quoted and bareword spellings.
                if matches!(child.kind(), "package_name" | "bareword" | "string") {
                    let path = self
                        .text(child)
                        .trim_matches(|c| c == '\'' || c == '"')
                        .to_string();
                    if !path.is_empty()
                        && !path.starts_with("strict")
                        && !path.starts_with("warnings")
                    {
                        let alias = path.split("::").last().unwrap_or("").to_string();
                        // `use` imports into the package in force; a
                        // `require` only loads, globally.
                        let scopes = if is_use {
                            perl_use_scopes(node)
                        } else {
                            vec![None]
                        };
                        for scope in scopes {
                            self.facts.imports.push(ImportRecord {
                                scope,
                                kind: if is_use {
                                    "use".into()
                                } else {
                                    "require".into()
                                },
                                path: path.clone(),
                                alias: alias.clone(),
                                site_line: (node.start_position().row as u32) + 1,
                                site_byte: node.start_byte() as u32,
                            });
                        }
                    }
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        // `use M qw(f g);` / `use M ('f');` / `use M ();`: the names the
        // `use` asks `M` to export. Recorded only when every item is a
        // plain name or a `:tag`; a `use` with no list takes `M`'s
        // `@EXPORT`.
        if is_use
            && let Some(module) = node.child_by_field_name("package_name")
            && let Some(names) = self
                .source
                .get(module.end_byte()..node.end_byte())
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(perl_import_list)
        {
            self.facts.import_lists.push(cgg_core::ImportList {
                path: self.text(module).to_string(),
                site_byte: node.start_byte() as u32,
                hiding: false,
                names,
            });
        }
    }

    /// `our @EXPORT = qw(f g);`, `@EXPORT_OK = ('h');`, `push @EXPORT_OK,
    /// qw(k);`: the subs the package in force exports by default or on
    /// request, recorded as `perl-export` / `perl-export-ok` exports
    /// whose target is the package.
    fn record_exporter_list(&mut self, node: Node) {
        let text = self.text(node);
        let t = text.trim_start();
        let t = t.strip_prefix("our").map_or(t, str::trim_start);
        let t = t
            .strip_prefix("push")
            .map_or(t, |r| r.trim_start().trim_start_matches('(').trim_start());
        let (kind, rest) = if let Some(r) = t.strip_prefix("@EXPORT_OK") {
            (PERL_EXPORT_OK_KIND, r)
        } else if let Some(r) = t.strip_prefix("@EXPORT") {
            if r.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                return;
            }
            (PERL_EXPORT_KIND, r)
        } else {
            return;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(',')) else {
            return;
        };
        let package = self.scope.join("::");
        let package = if package.is_empty() {
            "main".to_string()
        } else {
            package
        };
        for name in perl_word_list(rest).unwrap_or_default() {
            if self
                .facts
                .exports
                .iter()
                .any(|e| e.kind == kind && e.name == name && e.target == package)
            {
                continue;
            }
            self.facts.exports.push(cgg_core::ExportRecord {
                name,
                kind: kind.to_string(),
                target: package.clone(),
            });
        }
    }

    fn record_call(&mut self, node: Node) {
        // The callee of a call with arguments is a call node of its own
        // (`POSIX::floor(1)`, `system "ls"`): one call, recorded at the
        // whole expression.
        if node.kind() == "call_expression_with_bareword"
            && node.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "call_expression_with_args_with_brackets"
                        | "call_expression_with_spaced_args"
                ) && p.child(0) == Some(node)
            })
        {
            return;
        }
        // `name => $v`: a bareword before a fat comma is an autoquoted
        // string (a hash key, a named argument), not a call (WS14).
        // The rule is lexical — the identifier right before `=>` — and the
        // grammar does not always make the `=>` the bareword's sibling:
        // after a list operator (`scalar @{ $x }, name => $v`) the bareword
        // ends the operator's argument list and the `=>` follows that.
        if node.kind() == "call_expression_with_bareword"
            && (node.next_sibling().is_some_and(|n| n.kind() == "fat_comma")
                || self
                    .source
                    .get(node.end_byte()..)
                    .is_some_and(|rest| rest.trim_ascii_start().starts_with(b"=>")))
        {
            return;
        }
        if let Some(func_node) = node.child(0) {
            let name = self.text(func_node).to_string();
            if !name.is_empty() {
                // `&log("x")` calls `log`. A qualified `&Foo::bar(1)` keeps
                // its sigil and so binds nothing.
                let called = match name.strip_prefix('&') {
                    Some(n) if !n.contains("::") => n.trim_start().to_string(),
                    _ => name.clone(),
                };
                self.facts.references.push(RefRecord {
                    property_read: false,
                    name: called,
                    receiver_hint: String::new(),
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                    ..Default::default()
                });
                // Dancer2 registers with a bare keyword — `get '/x' =>
                // sub { … }` — so the handler sits in argument position
                // of a receiver-less call.
                self.capture_registrar(node, &name);
                if name == "plugin" {
                    self.record_plugin_import(node);
                }
            }
        }
    }

    fn record_method_call(&mut self, node: Node) {
        // tree-sitter-perl names these fields `function_name` and
        // `object_return_value`; the old `method`/`object` lookups never
        // matched, so `$obj->run()` produced no reference at all.
        if let Some(method_node) = node
            .child_by_field_name("function_name")
            .or_else(|| node.child_by_field_name("method"))
        {
            let name = self.text(method_node).to_string();
            if !name.is_empty() {
                // `Pkg->m()` names its class in `package_name`; without it
                // a class-method call read as a bare `m()`.
                let receiver_hint = node
                    .child_by_field_name("object_return_value")
                    .or_else(|| node.child_by_field_name("object"))
                    .or_else(|| node.child_by_field_name("package_name"))
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // `$self->m()` with `my $self = shift;`, `shift->m()`.
                let invocant = receiver_hint == "shift"
                    || self
                        .invocants
                        .last()
                        .is_some_and(|v| !v.is_empty() && *v == receiver_hint);
                // `$self->SUPER::m()`: the bases' `m`.
                let is_super = invocant && {
                    let mut c = node.walk();
                    node.children(&mut c).any(|n| n.kind() == "super")
                };
                self.facts.references.push(RefRecord {
                    property_read: false,
                    name: name.clone(),
                    receiver_hint: if is_super {
                        "SUPER".to_string()
                    } else {
                        receiver_hint.clone()
                    },
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                    invocant,
                    ..Default::default()
                });
                // Mojolicious routes are method calls on a router
                // object: `$r->get('/x' => sub { … })`, `$r->get('/x')
                // ->to('users#list')`. The rule engine matches the last
                // dotted segment, so a receiver too complex to name —
                // the previous link of a `->` chain — is dropped rather
                // than pasted into the context verbatim.
                let is_plugin = name == "plugin";
                let context = match receiver_hint.as_str() {
                    r if r.is_empty() || !is_simple_receiver(r) => name,
                    r => format!("{r}.{name}"),
                };
                self.capture_registrar(node, &context);
                if is_plugin {
                    self.record_plugin_import(node);
                }
            }
        }
    }

    /// `$app->plugin(Minion => {…})`, `plugin 'Minion';`: Mojolicious
    /// loads the named plugin module, which no `use` line states. Recorded
    /// as a `perl-plugin` import of the name as written, so framework
    /// detection sees the plugin the app loads.
    fn record_plugin_import(&mut self, node: Node) {
        let Some(args) = Self::arg_list(node) else {
            return;
        };
        let mut c = args.walk();
        let Some(first) = args.named_children(&mut c).next() else {
            return;
        };
        let raw = match first.kind() {
            k if k.starts_with("string_") => super::registrar::unquote(self.text(first)),
            "call_expression_with_bareword"
            | "identifier"
            | "bareword"
            | "package_name" => self.text(first).trim().to_string(),
            _ => return,
        };
        let path = raw.trim_start_matches('+');
        if !path.starts_with(|c: char| c.is_ascii_uppercase())
            || !path
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
        {
            return;
        }
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "perl-plugin".into(),
            path: path.to_string(),
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// The argument list of a call, whichever spelling the grammar used.
    ///
    /// tree-sitter-perl hangs three different node kinds off the `args`
    /// field: `foo(…)` wraps the list in `parenthesized_argument`, the
    /// bracketed form uses `array`, and `foo 'a', $b` puts `arguments`
    /// there directly. None of the three is a kind the shared
    /// `registrar::arguments_of` recognises, which is why this plugin
    /// walks the slots itself the way `rust.rs` does.
    fn arg_list<'t>(node: Node<'t>) -> Option<Node<'t>> {
        let args = node.child_by_field_name("args")?;
        if args.kind() == "parenthesized_argument" {
            let mut c = args.walk();
            return args
                .named_children(&mut c)
                .find(|n| n.kind() == "arguments")
                .or(Some(args));
        }
        Some(args)
    }

    /// Text of `n` if it is a string literal, unquoted.
    fn string_literal(&self, n: Node) -> Option<String> {
        if !n.kind().starts_with("string_") {
            return None;
        }
        let v = super::registrar::unquote(self.text(n));
        (!v.is_empty()).then_some(v)
    }

    /// The route identity a registration call carries.
    ///
    /// Its own first string literal, or — for a Mojolicious chain like
    /// `$r->get('/x')->to('users#list')`, where the path is on the
    /// *receiver* rather than on this call — the nearest one upstream.
    /// Without the fallback the `->to` handler is registered at no path
    /// at all, and a list of anonymous routes is not a surface map.
    fn registrar_route(&self, node: Node, args: Node) -> String {
        if let Some(s) = self.first_string(args) {
            return s;
        }
        // `add_task(resize => sub { … })`: a bareword before a fat comma
        // is an autoquoted string, and the name the job (or route) is
        // registered under.
        if let Some(s) = self.bareword_key(args) {
            return s;
        }
        let mut recv = node.child_by_field_name("object_return_value");
        // Two links is enough for every router chain in the wild and
        // keeps an unrelated string further up from being claimed.
        for _ in 0..2 {
            let Some(r) = recv else { break };
            if r.kind() != "method_invocation" {
                break;
            }
            if let Some(inner) = Self::arg_list(r)
                && let Some(s) = self.first_string(inner)
            {
                return s;
            }
            recv = r.child_by_field_name("object_return_value");
        }
        String::new()
    }

    /// The leading `name =>` of an argument list, when the name is a
    /// bareword (autoquoted by the fat comma).
    fn bareword_key(&self, args: Node) -> Option<String> {
        let mut c = args.walk();
        let mut kids = args.children(&mut c).filter(|n| n.kind() != ",");
        let first = kids.next()?;
        if !matches!(
            first.kind(),
            "call_expression_with_bareword"
                | "identifier"
                | "bareword"
                | "autoquoted_bareword"
        ) {
            return None;
        }
        if kids.next()?.kind() != "fat_comma" {
            return None;
        }
        let t = self.text(first).trim();
        (!t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .then(|| t.to_string())
    }

    fn first_string(&self, args: Node) -> Option<String> {
        let mut c = args.walk();
        args.named_children(&mut c)
            .find_map(|n| self.string_literal(n))
    }

    /// Capture the argument slots of a registration-shaped call —
    /// shapes B, C and E of the framework design.
    ///
    /// Deliberately over-eager, like the shared helper it mirrors: the
    /// framework rule engine gates every record on detected imports, so
    /// an unmatched one is inert. The `is_registrar_verb` check keeps
    /// the whole pass off the hot path.
    fn capture_registrar(&mut self, node: Node, context: &str) {
        if !self
            .ctx
            .is_registrar_verb(super::registrar::last_segment(context))
        {
            return;
        }
        if self.receiver_is_foreign_object(context) {
            return;
        }
        let Some(args) = Self::arg_list(node) else {
            return;
        };
        let mut cursor = args.walk();
        let items: Vec<Node> = args.named_children(&mut cursor).collect();
        if items.is_empty() {
            return;
        }
        let route = self.registrar_route(node, args);
        let mut seen_route_string = false;
        let mut out: Vec<RefRecord> = Vec::new();

        for (i, arg) in items.iter().enumerate() {
            let line = (arg.start_position().row as u32) + 1;
            let byte = arg.start_byte() as u32;

            if let Some(s) = self.string_literal(*arg) {
                // The first string is the route itself, already
                // captured. Unless it is the only argument, where the
                // identity and the target are the same string —
                // `->to('users#list')`.
                if !seen_route_string && s == route && items.len() > 1 {
                    seen_route_string = true;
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
                    context: context.to_string(),
                    route: route.clone(),
                    kwargs: Vec::new(),
                    retyped_receiver: false,
                    receiver_module: None,
                    name_arg: String::new(),
                    slot: String::new(),
                    kotlin: None,
                });
                continue;
            }

            // A call written as the handler (`get '/x' => make_handler($db)`)
            // may build it: recorded for the framework pass, which enters
            // the callee only when it returns a sub written inside it
            // (`cgg_resolve::factories`).
            if !route.is_empty()
                && let Some(name) = self.factory_callee(*arg)
            {
                self.facts.handler_factories.push(cgg_core::HandlerFactory {
                    record: RefRecord {
                        name,
                        receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                        site_line: line,
                        site_byte: byte,
                        context: context.to_string(),
                        route: route.clone(),
                        ..Default::default()
                    },
                    end_byte: arg.end_byte() as u32,
                });
            }

            if let Some(name) = self.value_ref_name(*arg, i, &items) {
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
                    name,
                    receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                    site_line: line,
                    site_byte: byte,
                    context: context.to_string(),
                    route: route.clone(),
                    kwargs: Vec::new(),
                    retyped_receiver: false,
                    receiver_module: None,
                    name_arg: String::new(),
                    slot: String::new(),
                    kotlin: None,
                });
            }
        }
        self.facts.references.extend(out);
        self.extract_inline_handler(&items, &route, context);
    }

    /// The sub a call argument calls, named as `record_call` and
    /// `record_method_call` record it: `make_handler($db)`,
    /// `$self->handler`.
    fn factory_callee(&self, arg: Node) -> Option<String> {
        let name = match arg.kind() {
            "call_expression"
            | "call_expression_with_args_with_brackets"
            | "call_expression_with_spaced_args" => self.text(arg.child(0)?),
            "method_call_expression" => self.text(
                arg.child_by_field_name("function_name")
                    .or_else(|| arg.child_by_field_name("method"))?,
            ),
            _ => return None,
        };
        (!name.is_empty()).then(|| name.to_string())
    }

    /// The sub a single argument slot names, if it names one.
    fn value_ref_name(&self, arg: Node, idx: usize, items: &[Node]) -> Option<String> {
        let raw = match arg.kind() {
            // `\&handler` — a code reference to a named sub, the one
            // unambiguous way Perl passes a function as a value.
            "unary_expression" => {
                if arg.named_child(0)?.kind() != "to_reference" {
                    return None;
                }
                self.text(arg)
            }
            // `$handler` — a code ref held in a scalar. Its own name is
            // not a sub's, so it names one only through the `\&sub` the
            // file assigns it (one distinct sub, never a guess).
            "scalar_variable" => return self.scalar_code_ref(self.text(arg)),
            // A bareword sub name. `controller => 'Chat'` is a hash key,
            // not a handler, so a bareword followed by `=>` is skipped:
            // minting an entry for every option name would put the
            // framework's own vocabulary in the surface map.
            "call_expression_with_bareword" | "identifier" => {
                if items.get(idx + 1).is_some_and(|n| n.kind() == "fat_comma") {
                    return None;
                }
                self.text(arg)
            }
            _ => return None,
        };
        let name = super::registrar::last_segment(raw.trim())
            .trim_start_matches(['\\', '&', '$', '@', '*'])
            .trim();
        if name.len() < 2
            || !name.starts_with(|c: char| c.is_alphabetic() || c == '_')
            || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return None;
        }
        Some(name.to_string())
    }

    /// The sub a scalar holds when every assignment of it in the file
    /// (`$h = \&name`, `my $h = \&Pkg::name`) names the same one, and
    /// there is at least one. Anything else assigned to it (an anonymous
    /// sub, a call, another variable) refuses, because the scalar's own
    /// name says nothing of what it holds.
    /// Whether a registrar call goes through a `$var` the file builds
    /// as an object of a package no Perl rule with that verb detects
    /// (`my $http = HTTP::Tiny->new; $http->get('/x' => \&cb)` is an HTTP
    /// request, not a route).
    fn receiver_is_foreign_object(&self, context: &str) -> bool {
        let Some((var, verb)) = context.rsplit_once('.') else {
            return false;
        };
        if var.len() < 2 || !var.starts_with('$') {
            return false;
        }
        let Ok(text) = std::str::from_utf8(self.source) else {
            return false;
        };
        let mut packages: Vec<&str> = Vec::new();
        let mut from = 0;
        while let Some(at) = text[from..].find(var) {
            let start = from + at;
            from = start + var.len();
            let after = &text[from..];
            if after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':') {
                continue;
            }
            let Some(value) = after.trim_start().strip_prefix('=') else {
                continue;
            };
            if value.starts_with(['=', '~', '>']) {
                continue;
            }
            let value = value.trim_start();
            let end = value
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                .unwrap_or(value.len());
            let (pkg, rest) = value.split_at(end);
            if !pkg.is_empty() && rest.trim_start().starts_with("->new") {
                packages.push(pkg.trim_end_matches(':'));
            } else {
                // Assigned something else too: not known to be foreign.
                return false;
            }
        }
        if packages.is_empty() {
            return false;
        }
        let prefixes: Vec<&str> = cgg_core::frameworks::rules::SPECS
            .iter()
            .filter(|s| s.language == "perl")
            .filter(|s| {
                s.registrars.iter().any(|r| {
                    cgg_core::frameworks::split_registrar_slot(r)
                        .0
                        .eq_ignore_ascii_case(verb)
                })
            })
            .flat_map(|s| s.detect.iter().copied())
            .collect();
        !prefixes.is_empty()
            && packages.iter().all(|p| {
                !prefixes.iter().any(|d| {
                    p == d || p.strip_prefix(d).is_some_and(|r| r.starts_with("::"))
                })
            })
    }

    fn scalar_code_ref(&self, scalar: &str) -> Option<String> {
        let var = scalar.trim();
        if var.len() < 2 || !var.starts_with('$') {
            return None;
        }
        let text = std::str::from_utf8(self.source).ok()?;
        let mut found: Option<String> = None;
        let mut from = 0;
        while let Some(at) = text[from..].find(var) {
            let start = from + at;
            from = start + var.len();
            let after = &text[from..];
            // The whole variable, not a prefix of a longer one.
            if after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':') {
                continue;
            }
            if start > 0
                && text[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
            {
                continue;
            }
            let rest = after.trim_start();
            let Some(value) = rest.strip_prefix('=') else {
                continue;
            };
            if value.starts_with(['=', '~', '>']) {
                continue;
            }
            let value = value.trim_start();
            let sub = value.strip_prefix("\\&")?;
            let name: String = sub
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                .collect();
            let name = super::registrar::last_segment(&name).to_string();
            if name.len() < 2
                || !name.starts_with(|c: char| c.is_alphabetic() || c == '_')
            {
                return None;
            }
            match &found {
                Some(prev) if *prev != name => return None,
                _ => found = Some(name),
            }
        }
        found
    }

    /// Name the `sub { … }` of a route registration so it can be a
    /// handler.
    ///
    /// This is how both Mojolicious and Dancer2 are normally written —
    /// `get '/x' => sub { … }` — so without a callable to mark, the
    /// framework enumerates nothing. Gated on the registrar verb and on
    /// a leading route string, so `$app->hook(around_action => sub { …
    /// })` and every other bare callback mints nothing.
    fn extract_inline_handler(&mut self, items: &[Node], route: &str, context: &str) {
        if route.is_empty() {
            return;
        }
        for arg in items.iter().filter(|n| super::registrar::is_closure(**n)) {
            let line = (arg.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            let qn = self.qn(&simple);
            self.facts.definitions.push(DefRecord {
                simple_name: simple.clone(),
                qualified_name: qn,
                variant: DefVariant::NamedClosure,
                start_line: line,
                end_line: (arg.end_position().row as u32) + 1,
                start_byte: arg.start_byte() as u32,
                end_byte: arg.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(*arg)),
                visibility: String::new(),
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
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
                site_byte: arg.start_byte() as u32,
                context: context.to_string(),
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
}

/// Whether a receiver is a plain name worth putting in a registrar
/// context (`$r`, `$app`, `Mojo::IOLoop`) rather than a whole
/// sub-expression.
fn is_simple_receiver(recv: &str) -> bool {
    recv.len() <= 64
        && !recv.is_empty()
        && recv
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | ':'))
}

/// An `@EXPORT` name: exported by `use M;` with no list.
pub const PERL_EXPORT_KIND: &str = "perl-export";
/// An `@EXPORT_OK` name: exported when a `use M qw(…)` asks for it.
pub const PERL_EXPORT_OK_KIND: &str = "perl-export-ok";

/// The names a Perl list holds: `qw(a b)` (any delimiter), quoted
/// strings, a parenthesized list of those; `&f` is `f`. `None` when an
/// item is anything else (a variable, an expression), whose names cannot
/// be read.
fn perl_word_list(text: &str) -> Option<Vec<String>> {
    let t = text.trim().trim_end_matches(';').trim();
    let t = t
        .strip_prefix('(')
        .and_then(|r| r.strip_suffix(')'))
        .unwrap_or(t);
    let mut out = Vec::new();
    let mut rest = t.trim();
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("qw") {
            let r = r.trim_start();
            let open = r.chars().next()?;
            let close = match open {
                '(' => ')',
                '[' => ']',
                '{' => '}',
                '<' => '>',
                c if !c.is_alphanumeric() && !c.is_whitespace() => c,
                _ => return None,
            };
            let body = &r[open.len_utf8()..];
            let end = body.find(close)?;
            out.extend(body[..end].split_whitespace().map(str::to_string));
            rest = body[end + close.len_utf8()..].trim_start();
        } else if let Some(q) = rest.chars().next().filter(|c| *c == '\'' || *c == '"') {
            let body = &rest[1..];
            let end = body.find(q)?;
            out.push(body[..end].to_string());
            rest = body[end + 1..].trim_start();
        } else {
            return None;
        }
        rest = rest
            .strip_prefix(',')
            .or_else(|| rest.strip_prefix("=>"))
            .unwrap_or(rest)
            .trim_start();
    }
    let out: Vec<String> = out
        .into_iter()
        .map(|n| n.trim_start_matches('&').to_string())
        .collect();
    out.iter()
        .all(|n| {
            n.strip_prefix(':')
                .unwrap_or(n)
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_')
                && !n.is_empty()
        })
        .then_some(out)
}

/// The import list after a `use M`: `None` when there is none (or a
/// version only), else the names it asks for (empty for `use M ()`).
fn perl_import_list(after_module: &str) -> Option<Vec<String>> {
    let t = after_module.trim().trim_end_matches(';').trim();
    // A leading version (`use M 1.02 qw(f)`).
    let t = t
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '_')
        .trim_start();
    if t.is_empty() {
        return None;
    }
    if t == "()" {
        return Some(Vec::new());
    }
    perl_word_list(t)
}

/// A `use`'s stretch, and the block-package bodies inside it.
type UseStretch = (u32, u32, Vec<(u32, u32)>);

/// The span a `use` is in scope in, in a file declaring several packages:
/// the rest of the package it is written in (a `package P { … }` block,
/// or up to the next `package P;` statement of the same block), with the
/// bodies of the block packages inside it. `None` in a file with one
/// package or none, where it reaches the whole file.
fn perl_use_scope(node: Node) -> Option<UseStretch> {
    const PACKAGE: &str = "package_statement";
    fn count(n: Node, depth: u8) -> usize {
        if depth > 32 {
            return 0;
        }
        let mut c = n.walk();
        n.named_children(&mut c)
            .map(|k| usize::from(k.kind() == PACKAGE) + count(k, depth + 1))
            .sum()
    }
    let mut root = node;
    while let Some(p) = root.parent() {
        root = p;
    }
    if count(root, 0) < 2 {
        return None;
    }
    let start = node.start_byte() as u32;
    // Climb to the statement list holding the `use`: a `package P { … }`
    // body ends its package there. A block package does not end the
    // package around it, which resumes after the block.
    let is_block = |k: &Node| {
        let mut c = k.walk();
        k.named_children(&mut c).any(|b| b.kind() == "block")
    };
    let mut stmt = node;
    while let Some(container) = stmt.parent() {
        let mut c = container.walk();
        let next = container
            .named_children(&mut c)
            .filter(|k| {
                k.kind() == PACKAGE && k.start_byte() > stmt.start_byte() && !is_block(k)
            })
            .map(|k| k.start_byte() as u32)
            .next();
        // The bodies of block packages inside the stretch are theirs.
        let holes = |end: u32| {
            let mut c = container.walk();
            let v: Vec<(u32, u32)> = container
                .named_children(&mut c)
                .filter(|k| k.kind() == PACKAGE && is_block(k))
                .map(|k| (k.start_byte() as u32, k.end_byte() as u32))
                .filter(|&(s, e)| s > start && e <= end)
                .collect();
            v
        };
        if let Some(next) = next {
            return Some((start, next, holes(next)));
        }
        if container.parent().is_some_and(|p| p.kind() == PACKAGE)
            || container.kind() == "source_file"
        {
            let end = container.end_byte() as u32;
            return Some((start, end, holes(end)));
        }
        stmt = container;
    }
    None
}

/// [`perl_use_scope`] as the stretches a `use` holds in: one, or several
/// around the block packages it spans; `[None]` in a one-package file.
fn perl_use_scopes(node: Node) -> Vec<Option<(u32, u32)>> {
    let Some((start, end, holes)) = perl_use_scope(node) else {
        return vec![None];
    };
    let mut out = Vec::new();
    let mut at = start;
    for (s, e) in holes {
        if s > at {
            out.push(Some((at, s)));
        }
        at = e;
    }
    if end > at {
        out.push(Some((at, end)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_perl::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        PerlPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/X.pl"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn subroutine_captured() {
        let src = "sub greet {\n  my $name = shift;\n  print \"Hello, $name\\n\";\n}\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(|d| d.simple_name == "greet"));
    }

    /// `Pkg->m()` keeps its class as the receiver; it used to be lost and
    /// the call read as a bare `m()` (FINDINGS A6).
    #[test]
    fn a_class_method_call_keeps_its_package() {
        let f = extract(
            "sub f { my $u = Ravada::Auth::SQL->search_by_id($x); $obj->run(1); }\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(
            calls.contains(&("search_by_id", "Ravada::Auth::SQL")),
            "{calls:?}"
        );
        assert!(calls.contains(&("run", "$obj")), "{calls:?}");
    }

    #[test]
    fn a_sub_carries_the_bases_of_its_package() {
        let f = extract(
            "package A; use parent -norequire, 'Base'; sub a {}\n\
             package B; sub b {} our @ISA = ('X::Y', 'Z');\n\
             package C; sub c {}\npackage D; extends 'M'; with 'R'; sub d {}\n",
        );
        let bases = |n: &str| {
            let d = f.definitions.iter().find(|d| d.simple_name == n).unwrap();
            d.base_types.join(",")
        };
        assert_eq!(bases("a"), "Base");
        assert_eq!(bases("b"), "X::Y,Z");
        assert_eq!(bases("c"), "");
        assert_eq!(bases("d"), "M,R");
    }

    #[test]
    fn package_scope() {
        let src = "package MyModule;\nsub foo { }\n";
        let f = extract(src);
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name == "MyModule::foo")
        );
    }

    fn defs(f: &FileFacts) -> Vec<String> {
        f.definitions
            .iter()
            .map(|d| d.qualified_name.clone())
            .collect()
    }
    fn refs(f: &FileFacts) -> Vec<String> {
        f.references.iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn use_and_require_keep_their_own_kinds() {
        // The README's language table promises both forms for Perl.
        let f = extract("use Data::Dumper;\nrequire Exporter;\n");
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "use" && i.path == "Data::Dumper"),
            "imports: {:?}",
            f.imports
        );
        assert!(
            f.imports.iter().any(|i| i.path == "Exporter"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn pragmas_are_not_imports() {
        // `use strict`/`use warnings` are compiler pragmas, not modules;
        // recording them would invent cross-file edges to nothing.
        let f = extract("use strict;\nuse warnings;\nsub f { }\n");
        assert!(
            !f.imports
                .iter()
                .any(|i| i.path.starts_with("strict") || i.path.starts_with("warnings")),
            "pragmas must be skipped: {:?}",
            f.imports
        );
    }

    #[test]
    fn an_import_alias_is_the_last_path_segment() {
        let f = extract("use Data::Dumper;\n");
        let i = f.imports.iter().find(|i| i.path == "Data::Dumper").unwrap();
        assert_eq!(i.alias, "Dumper");
    }

    #[test]
    fn a_call_is_a_reference() {
        let f = extract("sub outer {\n  inner();\n}\n");
        assert!(
            refs(&f).iter().any(|r| r == "inner"),
            "refs: {:?}",
            refs(&f)
        );
    }

    #[test]
    fn a_method_call_records_its_receiver() {
        let f = extract("sub outer {\n  $obj->run();\n}\n");
        assert!(
            f.references.iter().any(|r| r.name == "run"),
            "refs: {:?}",
            refs(&f)
        );
    }

    /// `@EXPORT`/`@EXPORT_OK` are recorded per package, and a `use`'s
    /// import list is recorded when its names can be read.
    #[test]
    fn exporter_lists_and_import_lists_are_recorded() {
        let f = extract(
            "package Util;\nuse Exporter 'import';\nour @EXPORT = qw(a b);\nour @EXPORT_OK = ('c', '&d');\npush @EXPORT_OK, qw(e);\nsub a {}\npackage main;\nuse Util qw(c :all);\nuse Other;\nuse Third ();\nuse Fourth @list;\n",
        );
        let ex: Vec<(&str, &str, &str)> = f
            .exports
            .iter()
            .map(|e| (e.kind.as_str(), e.name.as_str(), e.target.as_str()))
            .collect();
        assert_eq!(
            ex,
            vec![
                (PERL_EXPORT_KIND, "a", "Util"),
                (PERL_EXPORT_KIND, "b", "Util"),
                (PERL_EXPORT_OK_KIND, "c", "Util"),
                (PERL_EXPORT_OK_KIND, "d", "Util"),
                (PERL_EXPORT_OK_KIND, "e", "Util"),
            ]
        );
        let lists: Vec<(&str, Vec<&str>)> = f
            .import_lists
            .iter()
            .map(|l| {
                (
                    l.path.as_str(),
                    l.names.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            lists,
            vec![
                ("Exporter", vec!["import"]),
                ("Util", vec!["c", ":all"]),
                ("Third", vec![])
            ]
        );
    }

    /// `package P { … }` names the subs of its block only; a sub after
    /// the block is the outer package's.
    #[test]
    fn a_block_package_ends_with_its_block() {
        let f = extract("package A;\npackage X { sub f { } }\nsub g { f(); }\n");
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, ["X::f", "A::g"]);
        let f = extract("package X { sub f { } }\nsub g { }\n");
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, ["X::f", "g"]);
    }

    #[test]
    fn a_second_package_rescopes_later_subs() {
        // Perl packages are a running scope, not a block, so a sub after
        // a second `package` belongs to the second one.
        let f = extract("package A;\nsub one { }\npackage B;\nsub two { }\n");
        let d = defs(&f);
        assert!(d.contains(&"A::one".to_string()), "defs: {d:?}");
        assert!(d.contains(&"B::two".to_string()), "defs: {d:?}");
    }

    /// `get`/`post` are built-in registrar verbs, so these exercise the
    /// real gate rather than a test-only one.
    #[test]
    fn a_mojolicious_route_captures_its_handler_and_path() {
        let f = extract(
            "sub startup {\n  my $r = $self->routes;\n  \
             $r->get('/users' => \\&list_users);\n}\nsub list_users { }\n",
        );
        let r = f
            .references
            .iter()
            .find(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .unwrap_or_else(|| panic!("no value ref: {:?}", f.references));
        assert_eq!(r.name, "list_users");
        assert_eq!(r.route, "/users");
        assert_eq!(r.context, "$r.get");
    }

    /// A scalar handler's own name is not a sub's: `$handler` names
    /// `sub list` only through the `\&list` assigned to it, and never
    /// the unrelated `sub handler`.
    #[test]
    fn a_scalar_handler_names_only_the_sub_assigned_to_it() {
        let values = |src: &str| -> Vec<String> {
            extract(src)
                .references
                .iter()
                .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
                .map(|r| r.name.clone())
                .collect()
        };
        let unassigned = "sub handler { }\nsub startup {\n  my $r = $self->routes;\n  \
                          $r->get('/x' => $handler);\n}\n";
        assert!(values(unassigned).is_empty(), "{:?}", values(unassigned));
        let assigned = "sub handler { }\nsub list { }\nsub startup {\n  my $handler = \\&list;\n  \
                        my $r = $self->routes;\n  $r->get('/x' => $handler);\n}\n";
        assert_eq!(values(assigned), ["list"]);
        let anon = "sub handler { }\nsub startup {\n  my $handler = sub { 1 };\n  \
                    my $r = $self->routes;\n  $r->get('/x' => $handler);\n}\n";
        assert!(values(anon).is_empty(), "{:?}", values(anon));
        let two = "sub a { }\nsub b { }\nsub startup {\n  my $h = \\&a;\n  $h = \\&b;\n  \
                   my $r = $self->routes;\n  $r->get('/x' => $h);\n}\n";
        assert!(values(two).is_empty(), "{:?}", values(two));
    }

    #[test]
    fn a_registrar_verb_on_another_librarys_object_captures_nothing() {
        let values = |src: &str| -> Vec<String> {
            extract(src)
                .references
                .iter()
                .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
                .map(|r| r.name.clone())
                .collect()
        };
        let client =
            "sub cb { 1 }\nmy $http = HTTP::Tiny->new;\n$http->get('/items' => \\&cb);\n";
        assert!(values(client).is_empty(), "{:?}", values(client));
        let router = "sub cb { 1 }\nmy $r = Mojolicious::Routes->new;\n$r->get('/items' => \\&cb);\n";
        assert_eq!(values(router), ["cb"]);
        let routes =
            "sub cb { 1 }\nmy $r = $self->routes;\n$r->get('/items' => \\&cb);\n";
        assert_eq!(values(routes), ["cb"]);
    }

    #[test]
    fn a_chained_to_string_is_captured_with_the_upstream_path() {
        let f = extract("$r->get('/logout')->to('login#logout');\n");
        let s = f
            .references
            .iter()
            .find(|r| r.receiver_hint == cgg_core::STRING_REF_HINT)
            .unwrap_or_else(|| panic!("no string ref: {:?}", f.references));
        assert_eq!(s.name, "login#logout");
        // The receiver is the previous link of the chain, not a name,
        // so the context is the bare verb.
        assert_eq!(s.context, "to");
    }

    #[test]
    fn an_inline_sub_handler_gets_a_name() {
        // Dancer2's whole routing surface is `get '/x' => sub { … }`.
        let f = extract("get '/res5' => sub { my $c = shift; };\n");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_")
                    && d.variant == DefVariant::NamedClosure),
            "defs: {:?}",
            defs(&f)
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name.starts_with("handler_at_")
                    && r.route == "/res5"
                    && r.context == "get"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn a_bareword_named_task_mints_its_inline_handler() {
        let f = extract("$app->minion->add_task(resize => sub { my $job = shift; });\n");
        assert!(
            f.references
                .iter()
                .any(|r| r.name.starts_with("handler_at_")
                    && r.route == "resize"
                    && r.context == "add_task"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn a_mojolicious_plugin_load_is_an_import() {
        let f = extract(
            "sub startup { my $self = shift; $self->plugin(Minion => {Pg => 1}); }\nplugin 'Config';\n",
        );
        let plugins: Vec<&str> = f
            .imports
            .iter()
            .filter(|i| i.kind == "perl-plugin")
            .map(|i| i.path.as_str())
            .collect();
        assert_eq!(plugins, vec!["Minion", "Config"], "{:?}", f.imports);
    }

    #[test]
    fn an_ordinary_callback_mints_no_handler() {
        // No route string, so nothing here is a registration — naming
        // this closure would invent an entry point.
        let f = extract("$app->hook(around_action => sub { 1 });\n");
        assert!(
            !f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_")),
            "defs: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn a_hash_key_is_not_a_handler() {
        let f = extract("$r->get('/echo')->to(controller => 'Chat');\n");
        assert!(
            !f.references
                .iter()
                .any(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT
                    && r.name == "controller"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn a_non_registrar_call_captures_nothing() {
        let f = extract("my $v = $cache->fetch('/users', \\&loader);\n");
        assert!(
            f.references
                .iter()
                .all(|r| r.receiver_hint != cgg_core::VALUE_REF_HINT),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn an_empty_file_yields_nothing_and_does_not_panic() {
        let f = extract("");
        assert!(f.definitions.is_empty());
        assert!(f.imports.is_empty());
    }

    #[test]
    fn malformed_source_does_not_panic() {
        let f = extract("sub broken {\n  my $x = ;\n");
        let _ = defs(&f);
    }

    /// WS14: `name => $v` is an autoquoted key, not a call to `name`.
    #[test]
    fn a_bareword_before_a_fat_comma_is_not_a_call() {
        let f = extract("sub run { my $u = Foo->new(name => $n); helper(1); }\n");
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(!names.contains(&"name"), "{names:?}");
        assert!(names.contains(&"helper"), "{names:?}");
    }

    /// WS16: the `=>` after a list operator's last argument is not that
    /// bareword's sibling in the tree; it still quotes it.
    #[test]
    fn a_bareword_ending_a_list_operator_before_a_fat_comma_is_not_a_call() {
        let f = extract(
            "sub run { $c->stash({ t => $r->{t} // scalar @{ $r->{k} },\n k => $r->{k}, }); go(1); }\n",
        );
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(!names.contains(&"k"), "{names:?}");
        assert!(names.contains(&"go"), "{names:?}");
        assert!(names.contains(&"scalar"), "{names:?}");
    }

    /// WS14b: a method call on the sub's invocant is marked (`my $self =
    /// shift;`, `my ($c, %a) = @_;`, a signature's first parameter,
    /// `shift->m`), `SUPER::` keeps that in the receiver, and a package's
    /// bases are recorded from `use parent`, `use base qw(…)`, `@ISA`
    /// and `extends`. Another variable is not the invocant.
    #[test]
    fn invocant_calls_and_bases_are_recorded() {
        let f = extract(
            "package A::B;\nuse parent -norequire, 'X::Y';\nuse base qw(P Q);\n\
             extends 'E::F';\nour @ISA = ('I::J');\n\
             sub m1 { my $self = shift; $self->x; shift->y; $self->SUPER::new(); $other->z; }\n\
             sub m2 { my ($c, %a) = @_; $c->w; }\nsub m3 ($s, $t) { $s->v; $t->u; }\n",
        );
        let inv: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.invocant)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(
            inv,
            vec![
                ("x", "$self"),
                ("y", "shift"),
                ("new", "SUPER"),
                ("w", "$c"),
                ("v", "$s")
            ],
            "{:?}",
            f.references
        );
        let bases: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "perl-isa")
            .map(|i| (i.alias.as_str(), i.path.as_str()))
            .collect();
        assert_eq!(
            bases,
            vec![
                ("A::B", "X::Y"),
                ("A::B", "P"),
                ("A::B", "Q"),
                ("A::B", "E::F"),
                ("A::B", "I::J")
            ]
        );
    }
}
