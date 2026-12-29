//! PHP plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct PhpPlugin;

impl LanguagePlugin for PhpPlugin {
    fn id(&self) -> &'static str {
        "php"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".php", ".phtml"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["php"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            dyn_uses: true,
            attributes: true,
            impls: true,
            value_refs: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_php::LANGUAGE_PHP.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "php");
        let mut w = PhpWalker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            class_attrs: Vec::new(),
            namespace: String::new(),
            constructs_by_name: std::str::from_utf8(source)
                .is_ok_and(|s| s.contains("new $") || s.contains("new ($")),
        };
        w.walk(tree.root_node());
        crate::constructed_locals::record("php", tree.root_node(), source, &mut facts);
        if ctx.deadcode_signals {
            facts.dyn_uses = super::dynuse::extract(tree, source, "php");
        }
        facts
    }
}

struct PhpWalker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// `extends`/`implements` of the enclosing class, innermost last.
    bases: Vec<Vec<String>>,
    /// Per enclosing class: its own attributes, each with the method it
    /// hands to the framework (see [`class_attribute_target`]).
    class_attrs: Vec<Vec<(String, String)>>,
    /// The namespace the walk is in (`namespace App\Http;`).
    namespace: String,
    /// The file constructs a class named by a value (`new $class`), so a
    /// string holding a class name may be that value.
    constructs_by_name: bool,
}

impl<'a> PhpWalker<'a> {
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

    /// `private Svc $realm;` and a promoted constructor parameter
    /// (`__construct(private Svc $realm)`) in the body of the class
    /// `node`: each typed property, as a `$this-><name>` local type of
    /// each of the class's own methods (see `super::record_member_fields`),
    /// so `$this->realm->m()` is typed by the property's declaration.
    fn record_member_fields(&mut self, node: Node, first_def: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let typed = |n: Node| {
            n.child_by_field_name("type")
                .and_then(|t| super::field_type("php", self.text(t), &[]))
        };
        let prop_name = |n: Node| {
            let t = self.text(n);
            t.strip_prefix('$').unwrap_or(t).to_string()
        };
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut c = body.walk();
        for member in body.named_children(&mut c) {
            match member.kind() {
                "property_declaration" => {
                    let Some(ty) = typed(member) else {
                        continue;
                    };
                    let mut mc = member.walk();
                    for el in member
                        .named_children(&mut mc)
                        .filter(|n| n.kind() == "property_element")
                    {
                        if let Some(n) = el.child_by_field_name("name") {
                            fields.push((prop_name(n), ty.clone()));
                        }
                    }
                }
                "method_declaration" => {
                    let Some(params) = member.child_by_field_name("parameters") else {
                        continue;
                    };
                    let mut pc = params.walk();
                    for p in params
                        .named_children(&mut pc)
                        .filter(|n| n.kind() == "property_promotion_parameter")
                    {
                        if let (Some(ty), Some(n)) =
                            (typed(p), p.child_by_field_name("name"))
                        {
                            fields.push((prop_name(n), ty));
                        }
                    }
                }
                _ => {}
            }
        }
        let owner = self.scope.join("::");
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            "::",
            "$this->",
            &fields,
        );
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "namespace_use_declaration" | "namespace_definition" => {
                // PHP's only import record. Without it every Symfony,
                // Laravel and CodeIgniter rule is ungated and therefore
                // inert — detection is the premise the matchers rest on.
                self.record_use(node);
                self.walk_children(node);
                return;
            }
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // Every type the file declares, by its fully qualified
                // name, so a `use` of it can be told from a `use` of a
                // dependency's (WS14). Bases stay on the methods.
                let class_decl = (!name.is_empty() && self.scope.is_empty()).then(|| {
                    let fqn = if self.namespace.is_empty() {
                        name.clone()
                    } else {
                        format!("{}\\{name}", self.namespace)
                    };
                    if node.kind() == "trait_declaration" {
                        self.facts.php_traits.push(fqn.clone());
                    }
                    self.facts.classes.push(cgg_core::ClassDecl {
                        class_qn: fqn,
                        base_types: Vec::new(),
                        line: (node.start_position().row as u32) + 1,
                    });
                    self.facts.classes.len() - 1
                });
                // `use T1, T2;` in the body mixes the traits' methods in:
                // `$this->m()` reaches them as it reaches a base's.
                let mut bases = super::attrs::base_types(node, self.source);
                let mut mixes: Vec<String> = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    let mut c = body.walk();
                    for u in body
                        .named_children(&mut c)
                        .filter(|n| n.kind() == "use_declaration")
                    {
                        let mut uc = u.walk();
                        for n in u
                            .named_children(&mut uc)
                            .filter(|n| matches!(n.kind(), "name" | "qualified_name"))
                        {
                            let t = self.text(n).to_string();
                            if !bases.contains(&t) {
                                bases.push(t.clone());
                            }
                            mixes.push(t);
                        }
                    }
                }
                // The class record carries them too, so a class with no
                // method of its own (`abstract class AppTool extends Tool
                // {}`, `class Job { use Runs; }`) still links the chain.
                if let Some(i) = class_decl {
                    self.facts.classes[i].base_types.clone_from(&bases);
                    if !mixes.is_empty() {
                        let class = self.facts.classes[i].class_qn.clone();
                        self.facts.php_mixes.push((class, mixes));
                    }
                }
                // `#[AsTool('name', method: 'run')]` on the class registers
                // the class's `run` (`__invoke` when no method is named):
                // the attribute is handed to that method.
                let attrs = super::attrs::collect(node, self.source);
                let mut marks: Vec<String> =
                    attrs.iter().flat_map(|a| self.attribute_names(a)).collect();
                marks.extend(self.docblock_annotations(node));
                let attrs = attrs
                    .into_iter()
                    .map(|a| {
                        let target = class_attribute_target(&a);
                        (a, target)
                    })
                    .collect();
                self.class_attrs.push(attrs);
                self.bases.push(bases);
                if !name.is_empty() {
                    self.scope.push(name);
                    let first_def = self.facts.definitions.len();
                    self.walk_children(node);
                    self.record_member_fields(node, first_def);
                    self.record_class_marks(node, class_decl, &marks, first_def);
                    self.scope.pop();
                } else {
                    self.walk_children(node);
                }
                self.bases.pop();
                self.class_attrs.pop();
                return;
            }
            // `new class extends Base implements Job { … }`.
            "anonymous_class" => {
                if let Some(body) = node.child_by_field_name("body") {
                    let bases = super::attrs::base_types(node, self.source);
                    super::record_anonymous_body(self.facts, body, bases);
                }
            }
            "function_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.record_def(&name, node, DefVariant::FreeFunction);
                    if is_conditional(node)
                        && let Some(d) = self.facts.definitions.last_mut()
                    {
                        d.conditional = true;
                    }
                }
                self.walk_children(node);
                return;
            }
            "method_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    let from = self.facts.definitions.len();
                    self.record_def(&name, node, DefVariant::InherentMethod);
                    let annotations = self.docblock_annotations(node);
                    if let Some(d) = self.facts.definitions.last_mut() {
                        d.attributes.extend(annotations);
                    }
                    let handed: Vec<String> = self
                        .class_attrs
                        .last()
                        .map(|list| {
                            list.iter()
                                .filter(|(_, m)| m.eq_ignore_ascii_case(&name))
                                .map(|(a, _)| a.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(d) = self.facts.definitions.last_mut() {
                        for a in handed {
                            if !d.attributes.contains(&a) {
                                d.attributes.push(a);
                            }
                        }
                    }
                    // An interface or `abstract` method: a declaration.
                    super::attrs::mark_abstract_from(
                        &mut self.facts.definitions,
                        from,
                        node.child_by_field_name("body").is_none(),
                    );
                }
                self.walk_children(node);
                return;
            }
            // `require_once __DIR__ . '/x.php';`: the file a statement
            // loads (WS14), so copies of one function in several files can
            // be told apart by what the caller loads.
            "require_expression"
            | "require_once_expression"
            | "include_expression"
            | "include_once_expression" => {
                if let Some(arg) = node.named_child(0) {
                    let path = self.text(arg).trim().to_string();
                    if !path.is_empty() && path.len() <= 400 {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "php-require".into(),
                            path,
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                self.walk_children(node);
                return;
            }
            "function_call_expression"
            | "member_call_expression"
            // `$x?->m()` is `$x->m()` when `$x` is not null.
            | "nullsafe_member_call_expression"
            | "scoped_call_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            // `new Foo(…)` calls `Foo::__construct`, looked up on the class
            // as a construction receiver is; `new self` / `new static` /
            // `new parent` as `self::__construct()` and the like are.
            "object_creation_expression" => {
                // The class as written (`\App\Foo`, `Foo`, `self`), as the
                // scope of a static call is: its namespace decides which
                // class it is.
                let class = node
                    .named_children(&mut node.walk())
                    .find(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_scope"))
                    .map(|c| self.text(c).trim().to_string())
                    .filter(|c| !c.is_empty());
                if let Some(class) = class {
                    self.facts.references.push(RefRecord {
                        name: "__construct".to_string(),
                        receiver_hint: class,
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                }
                self.walk_children(node);
                return;
            }
            // `Foo::class`: a container or `new $class` may construct it.
            "class_constant_access_expression" => {
                let class = self
                    .text(node)
                    .strip_suffix("::class")
                    .map(|c| c.trim().to_string());
                if let Some(class) = class
                    && !matches!(
                        class.to_ascii_lowercase().as_str(),
                        "self" | "static" | "parent"
                    )
                {
                    self.mention_class(&class, node);
                }
            }
            "string" | "encapsed_string" if self.constructs_by_name => {
                let t = self.text(node).trim_matches(['\'', '"']).to_string();
                self.mention_class(&t.replace("\\\\", "\\"), node);
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Records that the source names `class` where it may be constructed by
    /// name, for the dead-code report (never an edge).
    fn mention_class(&mut self, class: &str, node: Node) {
        let last = class.rsplit('\\').next().unwrap_or(class);
        if !self.ctx.deadcode_signals
            || !last.starts_with(|c: char| c.is_uppercase())
            || !last.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return;
        }
        self.facts.name_mentions.push(cgg_core::NameMention {
            name: format!("{last}::__construct"),
            via: "class-name".to_string(),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
        });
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

    fn record_def(&mut self, name: &str, node: Node, variant: DefVariant) {
        let qn = self.qn(name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            // Symfony puts its whole routing surface in `#[Route(...)]`.
            attributes: super::attrs::collect(node, self.source),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// The annotations of the docblock directly above a method: PHPUnit's
    /// and Behat's tags as written (`@test`, `@Given`), and annotations
    /// that are classes (`@Route("/x")`, `@ORM\PrePersist`) by the full
    /// name the file's `use` gives them. One that no `use` names is some
    /// class of the file's own namespace, or prose, and is left out. A tag
    /// counts only where a docblock line starts with it.
    fn docblock_annotations(&self, method: Node) -> Vec<String> {
        use cgg_core::frameworks::rules;
        let mut out: Vec<String> = Vec::new();
        let Some(doc) = method.prev_sibling().filter(|n| n.kind() == "comment") else {
            return out;
        };
        let text = self.text(doc);
        let Some(body) = text.strip_prefix("/**") else {
            return out;
        };
        let body = body.strip_suffix("*/").unwrap_or(body);
        let lines: Vec<&str> = body
            .lines()
            .map(|l| l.trim().trim_start_matches('*').trim_start())
            .collect();
        let has_base = self.bases.last().is_some_and(|b| !b.is_empty());
        for (i, line) in lines.iter().enumerate() {
            let Some(rest) = line.strip_prefix('@') else {
                continue;
            };
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\\'))
                .unwrap_or(rest.len());
            let (tag, args) = rest.split_at(end);
            let known = if has_base && rules::PHPUNIT_DOCBLOCK_TAGS.contains(&tag) {
                Some(tag)
            } else {
                rules::BEHAT_DOCBLOCK_TAGS
                    .iter()
                    .find(|t| t.eq_ignore_ascii_case(tag))
                    .copied()
            };
            let attr = if let Some(tag) = known {
                format!("@{tag}")
            } else if let Some(class) = self.annotation_class(tag) {
                let args = if args.starts_with('(') {
                    annotation_arguments(args, &lines[i + 1..])
                } else {
                    String::new()
                };
                format!("@{class}{args}")
            } else {
                continue;
            };
            if !out.contains(&attr) {
                out.push(attr);
            }
        }
        out
    }

    /// The attributes of an attribute group (`#[Route('/x'), Cache]`) as
    /// docblock annotations read: `@` and the full name, with the
    /// arguments. One no `use` names, and one of PHP's own, is left out.
    fn attribute_names(&self, group: &str) -> Vec<String> {
        let Some(inner) = group
            .trim()
            .strip_prefix("#[")
            .and_then(|g| g.trim_end().strip_suffix(']'))
        else {
            return Vec::new();
        };
        cgg_core::stdlib::split_top_level_commas(inner)
            .into_iter()
            .filter_map(|a| {
                let a = a.trim();
                let (name, args) = a.split_at(a.find('(').unwrap_or(a.len()));
                Some(format!("@{}{args}", self.annotation_class(name.trim())?))
            })
            .collect()
    }

    /// What a class's own annotations say of it: the path its route
    /// annotation puts before its methods' routes, and under
    /// `--dead-code` the classes it names (`FileFacts::php_contracts`).
    /// `marks` are the class's, as [`Self::attribute_names`] gives them.
    fn record_class_marks(
        &mut self,
        node: Node,
        class_decl: Option<usize>,
        marks: &[String],
        first_def: usize,
    ) {
        let split = |m: &str| -> Option<(String, String)> {
            let m = m.strip_prefix('@')?;
            let (name, args) = m.split_at(m.find('(').unwrap_or(m.len()));
            name.contains('\\')
                .then(|| (name.to_string(), args.to_string()))
        };
        let route = marks
            .iter()
            .filter_map(|m| split(m))
            .find_map(|(name, args)| {
                let (library, last) = name.rsplit_once('\\')?;
                let args = args.strip_prefix('(')?.strip_suffix(')')?;
                cgg_core::frameworks::rules::HTTP_PREFIX_ANNOTATIONS
                    .contains(&last)
                    .then(|| crate::http::annotation_path_with(args, true))
                    .flatten()
                    .filter(|p| !p.is_empty())
                    .map(|p| (library.to_string(), p))
            });
        if route.is_none() && !self.ctx.deadcode_signals {
            return;
        }
        // The members' own (an attribute of the class handed to a method
        // is the method's route already, never a prefix of itself).
        let class_attrs: Vec<&String> = self
            .class_attrs
            .last()
            .into_iter()
            .flatten()
            .map(|(a, _)| a)
            .collect();
        let members: Vec<String> = self.facts.definitions[first_def..]
            .iter()
            .flat_map(|d| &d.attributes)
            .filter(|a| !class_attrs.contains(a))
            .flat_map(|a| match a.starts_with('@') {
                true => vec![a.clone()],
                false => self.attribute_names(a),
            })
            .filter_map(|m| split(&m).map(|(name, _)| name))
            .collect();
        if let Some((library, path)) = route
            && members.iter().any(|m| {
                m.rsplit_once('\\').is_some_and(|(l, last)| {
                    l == library
                        && cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
                            .contains(&last.to_ascii_lowercase().as_str())
                })
            })
        {
            let class = self.scope.last().cloned().unwrap_or_default();
            let at = node.child_by_field_name("name").unwrap_or(node);
            self.facts.view_refs.push(cgg_core::ViewRef {
                kind: crate::http::PREFIX_KIND.into(),
                name: path,
                site_line: at.start_position().row as u32 + 1,
                site_byte: at.start_byte() as u32,
                detail: format!("class={class}"),
            });
        }
        let Some(decl) = class_decl.filter(|_| self.ctx.deadcode_signals) else {
            return;
        };
        let decl = &self.facts.classes[decl];
        let mut names: Vec<String> = decl
            .base_types
            .iter()
            .filter_map(|b| self.annotation_class(b))
            .chain(marks.iter().filter_map(|m| split(m)).map(|(name, _)| name))
            .chain(members)
            .collect();
        names.sort();
        names.dedup();
        if !names.is_empty() {
            let class = decl.class_qn.clone();
            self.facts.php_contracts.push((class, names));
        }
    }

    /// The class a docblock annotation names: absolute, or through a `use`.
    fn annotation_class(&self, tag: &str) -> Option<String> {
        if let Some(abs) = tag.strip_prefix('\\') {
            return abs.contains('\\').then(|| abs.to_string());
        }
        let (head, rest) = match tag.split_once('\\') {
            Some((h, r)) => (h, Some(r)),
            None => (tag, None),
        };
        if !head.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let path = self
            .facts
            .imports
            .iter()
            .rev()
            .filter(|i| i.kind == "use")
            .find(|i| {
                let local = match i.alias.as_str() {
                    "" => i.path.rsplit('\\').next().unwrap_or(&i.path),
                    a => a,
                };
                local.eq_ignore_ascii_case(head)
            })?
            .path
            .trim_start_matches('\\');
        Some(match rest {
            Some(rest) => format!("{path}\\{rest}"),
            None => path.to_string(),
        })
    }

    /// `use App\Http\Controllers\C;` / `use function ns\f;` /
    /// `namespace App;` / `namespace App { … }`
    fn record_use(&mut self, node: Node) {
        // A namespace is read from its name, never from the text: the text
        // of a braced `namespace A { … }` is its whole body. One without a
        // name (`namespace { … }`) is the global namespace.
        if node.kind() == "namespace_definition" {
            let path = node
                .child_by_field_name("name")
                .map(|n| self.text(n).trim().trim_start_matches('\\').to_string())
                .unwrap_or_default();
            self.namespace.clone_from(&path);
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "package".into(),
                path,
                alias: String::new(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
            return;
        }
        let raw = self.text(node).trim().to_string();
        let word = |t: &str, w: &str| -> Option<String> {
            t.strip_prefix(w)
                .filter(|r| r.starts_with(char::is_whitespace))
                .map(|r| r.trim_start().to_string())
        };
        let kindless = |t: &str| {
            word(t, "function")
                .or_else(|| word(t, "const"))
                .unwrap_or_else(|| t.to_string())
        };
        let body = raw.strip_prefix("use").unwrap_or(&raw).trim();
        let body = kindless(body.trim_end_matches(';').trim());
        let body = body.as_str();
        if body.is_empty() || body.len() > 4000 {
            return;
        }
        // `use A\{B, C as D};`: each item under the group's prefix.
        let expanded: Vec<String> = match (body.find('{'), body.rfind('}')) {
            (Some(open), Some(close)) if open < close => {
                let prefix = body[..open].trim();
                body[open + 1..close]
                    .split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(|p| format!("{prefix}{}", kindless(p)))
                    .collect()
            }
            _ => body.split(',').map(|p| p.trim().to_string()).collect(),
        };
        for part in &expanded {
            let part = kindless(part.trim());
            let part = part.as_str();
            if part.is_empty() {
                continue;
            }
            let (path, alias) = match part.split_once(" as ") {
                Some((p, a)) => (p.trim().to_string(), a.trim().to_string()),
                None => (part.to_string(), String::new()),
            };
            if path.is_empty() {
                continue;
            }
            self.facts.imports.push(ImportRecord {
                scope: php_use_scope(node),
                kind: "use".into(),
                path,
                alias,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    fn record_call(&mut self, node: Node) {
        // `f()` and `$o->m()` name the callee under `function`;
        // `C::m()` names it under `name`, with the class under `scope`.
        // Reading only `function` silently dropped every static call,
        // which is the entire Laravel routing vocabulary.
        let func = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("name"))
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if func.is_empty() {
            return;
        }

        // require_once/include as import
        if func == "require_once"
            || func == "include"
            || func == "include_once"
            || func == "require"
        {
            let args = node.child_by_field_name("arguments");
            if let Some(a) = args.and_then(|a| a.child(0)) {
                let path = self
                    .text(a)
                    .trim_matches('\'')
                    .trim_matches('"')
                    .to_string();
                if !path.is_empty() {
                    self.facts.imports.push(ImportRecord {
                        scope: None,
                        kind: func.clone(),
                        path,
                        alias: String::new(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                    });
                    return;
                }
            }
        }

        // `($f)->m()`, `(new Foo())->m()`: the value or the class the
        // receiver's shape stands for (`crate::receiver`).
        let mut typed_receiver = false;
        let recv = node
            .child_by_field_name("object")
            .map(|n| {
                let p = crate::receiver::peel("php", n, self.source);
                match p.type_name() {
                    Some(t) => {
                        typed_receiver = true;
                        t
                    }
                    None => self.text(p.node).to_string(),
                }
            })
            .or_else(|| {
                node.child_by_field_name("scope")
                    .map(|n| self.text(n).to_string())
            })
            .unwrap_or_default();
        // `$this->m()` is a call on the enclosing class's instance: spelled
        // `this` the way every other language spells it, so the resolver's
        // own-class reading applies (the written `$this` matched nothing).
        let recv = if recv == "$this" {
            "this".to_string()
        } else {
            recv
        };
        let context = if recv.is_empty() {
            func.clone()
        } else {
            format!("{recv}::{func}")
        };
        if self.ctx.reference_sites {
            self.record_callable_arg(node, &func, &recv);
        }
        // `$x()`, `($this->f)()`, `(new Foo())()`: calling an object runs
        // its class's `__invoke` (see `FileFacts::php_value_calls`).
        let (name, recv) = match self.called_value(node) {
            Some((value, typed)) => {
                typed_receiver = typed;
                self.facts
                    .php_value_calls
                    .push((node.start_byte() as u32, func));
                ("__invoke".to_string(), value)
            }
            None => (func, recv),
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            ..Default::default()
        });
        // Laravel needs BOTH `'Controller@method'` strings (<= L7) and
        // `[Controller::class, 'method']` arrays (>= L8); WordPress
        // needs `add_action('hook', 'fn')`. All three arrive here.
        let extra = super::registrar::capture(&self.ctx, node, self.source, &context);
        extra.into_facts(self.facts);
        self.extract_inline_handlers(node, &context);
    }
}

impl PhpWalker<'_> {
    /// The value a call of a value calls, or the class it constructs
    /// (`true`): a variable, or one of the object's own properties.
    fn called_value(&self, call: Node) -> Option<(String, bool)> {
        let f = call.child_by_field_name("function").filter(|f| {
            matches!(f.kind(), "variable_name" | "parenthesized_expression")
        })?;
        let p = crate::receiver::peel("php", f, self.source);
        if let Some(class) = p.type_name() {
            return Some((class, true));
        }
        let text = self.text(p.node);
        let named =
            |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        let value = match text.strip_prefix("$this->") {
            Some(property) => named(property),
            None => text != "$this" && text.strip_prefix('$').is_some_and(named),
        };
        value.then(|| (text.to_string(), false))
    }

    /// Name the closures a registrar call hands off — Pest's
    /// `it('works', function () { … })`, `beforeEach(fn () => …)` — so a
    /// rule has a callable to enter: `handler_at_<line>`, routed by the
    /// call's leading string. Gated on the registrar verb (a harness verb
    /// only in a test file), exactly as Ruby's blocks and JavaScript's
    /// callbacks are, so `array_map(fn …)` mints nothing.
    fn extract_inline_handlers(&mut self, call: Node, context: &str) {
        if !super::registrar::admits(&self.ctx, context) {
            return;
        }
        let slots = cgg_core::frameworks::rules::callback_slots(
            "php",
            context.rsplit([':', '\\']).next().unwrap_or(context),
        );
        if slots.is_some() && call.kind() != "function_call_expression" {
            return;
        }
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut c = args.walk();
        let values: Vec<Node> = args
            .named_children(&mut c)
            .filter(|a| a.kind() == "argument")
            .filter_map(|a| a.named_child(a.named_child_count().saturating_sub(1) as u32))
            .collect();
        let route = slots
            .map_or(Some(0), |s| s.route)
            .and_then(|i| values.get(i))
            .filter(|v| matches!(v.kind(), "string" | "encapsed_string"))
            .map(|v| super::registrar::unquote(self.text(*v)))
            .unwrap_or_default();
        for closure in values.into_iter().filter(|v| {
            matches!(
                v.kind(),
                "anonymous_function"
                    | "anonymous_function_creation_expression"
                    | "arrow_function"
            )
        }) {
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
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.to_string(),
                route: route.clone(),
                ..Default::default()
            });
        }
    }
}

impl PhpWalker<'_> {
    /// A callable handed to a core callable-taking function
    /// (`cgg_core::stdlib::PHP_CALLABLE_ARG_FUNCS`): `'f'`, `'Foo::m'`,
    /// `[$this, 'm']`, `[self::class, 'm']`, `[Foo::class, 'm']`,
    /// `['Foo', 'm']`, recorded as the call it names through that
    /// receiver, marked `value_ref`. A first-class callable (`f(...)`) is
    /// already recorded as the call it names.
    fn record_callable_arg(&mut self, call: Node, func: &str, recv: &str) {
        let strip = |s: &str| s.trim_start_matches('\\').to_string();
        let key = if recv.is_empty() || call.kind() != "scoped_call_expression" {
            strip(func)
        } else {
            format!("{}::{func}", strip(recv))
        };
        let Some(&(_, pos)) = cgg_core::stdlib::PHP_CALLABLE_ARG_FUNCS
            .iter()
            .find(|(f, _)| *f == key)
        else {
            return;
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut c = args.walk();
        let Some(arg) = args
            .named_children(&mut c)
            .filter(|a| a.kind() == "argument")
            .nth(pos)
            .and_then(|a| a.named_child(0))
        else {
            return;
        };
        match arg.kind() {
            "string" | "encapsed_string" => {
                let Some(text) = self.literal(arg) else {
                    return;
                };
                match text.rsplit_once("::") {
                    Some((class, m)) => self.push_callable(arg, m, &strip(class)),
                    None => {
                        let name = text.rsplit('\\').next().unwrap_or(&text).to_string();
                        self.push_callable(arg, &name, "");
                    }
                }
            }
            "array_creation_expression" => {
                let mut ac = arg.walk();
                let elems: Vec<Node> = arg
                    .named_children(&mut ac)
                    .filter(|e| e.kind() == "array_element_initializer")
                    .filter_map(|e| e.named_child(0))
                    .collect();
                let [target, method] = elems.as_slice() else {
                    return;
                };
                let Some(name) = matches!(method.kind(), "string" | "encapsed_string")
                    .then(|| self.literal(*method))
                    .flatten()
                else {
                    return;
                };
                let owner = match target.kind() {
                    "variable_name" if self.text(*target) == "$this" => {
                        "this".to_string()
                    }
                    "variable_name" => self.text(*target).to_string(),
                    // `Foo::class`, `self::class`, `static::class`.
                    "class_constant_access_expression" => {
                        let t = self.text(*target);
                        match t.strip_suffix("::class") {
                            Some(cls) => strip(cls.trim()),
                            None => return,
                        }
                    }
                    "string" | "encapsed_string" => match self.literal(*target) {
                        Some(cls) => strip(&cls),
                        None => return,
                    },
                    _ => return,
                };
                self.push_callable(*method, &name, &owner);
            }
            _ => {}
        }
    }

    /// A plain string literal's text, or `None` when it interpolates.
    fn literal(&self, n: Node) -> Option<String> {
        let raw = self.text(n);
        if n.kind() == "encapsed_string" && raw.contains('$') {
            return None;
        }
        let s = super::registrar::unquote(raw);
        let ident = !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\\' | ':'));
        ident.then_some(s)
    }

    fn push_callable(&mut self, site: Node, name: &str, recv: &str) {
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: recv.to_string(),
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }
}

/// Whether a function declaration sits in a conditional statement of
/// the code around it (`if (!function_exists('f')) { function f() … }`),
/// rather than unconditionally at the top of its file or namespace.
fn is_conditional(def: Node) -> bool {
    let mut cur = def.parent();
    while let Some(n) = cur {
        match n.kind() {
            "if_statement" | "else_clause" | "else_if_clause" => return true,
            "function_definition"
            | "method_declaration"
            | "class_declaration"
            | "program" => return false,
            _ => cur = n.parent(),
        }
    }
    false
}

/// A docblock annotation's argument list, joined across lines up to its
/// closing parenthesis; empty when it never closes.
fn annotation_arguments(first: &str, following: &[&str]) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    for line in std::iter::once(first).chain(following.iter().copied()) {
        for c in line.chars() {
            out.push(c);
            match c {
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => {
                    depth -= 1;
                    if depth == 0 {
                        return out;
                    }
                }
                _ => {}
            }
        }
        out.push(' ');
    }
    String::new()
}

/// The method a class-level attribute hands to its framework: the
/// `method:` argument when the attribute names one (`#[AsTool('x',
/// method: 'run')]`, `#[AsEventListener(method: 'onX')]`), else
/// `__invoke` (an invokable tool, handler or command).
fn class_attribute_target(attr: &str) -> String {
    let Some(i) = attr.find("method:") else {
        return "__invoke".to_string();
    };
    let rest = attr[i + "method:".len()..].trim_start();
    let quote = rest.chars().next().filter(|c| *c == '\'' || *c == '"');
    match quote {
        Some(q) => rest[1..]
            .split(q)
            .next()
            .filter(|m| !m.is_empty())
            .unwrap_or("__invoke")
            .to_string(),
        None => "__invoke".to_string(),
    }
}

/// The span a namespace `use` is in scope in, in a file declaring several
/// namespaces: from the `use` to the end of its namespace (a braced
/// `namespace A { … }`'s body, or up to the next `namespace B;`). `None`
/// in a file with one namespace or none, where it reaches the rest of the
/// file.
fn php_use_scope(node: Node) -> Option<(u32, u32)> {
    let mut cur = node.parent();
    let mut program = None;
    let mut braced = None;
    while let Some(n) = cur {
        match n.kind() {
            "namespace_definition" if braced.is_none() => braced = Some(n),
            "program" => program = Some(n),
            _ => {}
        }
        cur = n.parent();
    }
    let program = program?;
    let mut c = program.walk();
    let spaces: Vec<Node> = program
        .named_children(&mut c)
        .filter(|k| k.kind() == "namespace_definition")
        .collect();
    if spaces.len() < 2 {
        return None;
    }
    let start = node.start_byte() as u32;
    let end = match braced {
        Some(ns) => ns.end_byte() as u32,
        None => spaces
            .iter()
            .map(|k| k.start_byte() as u32)
            .find(|&b| b > start)
            .unwrap_or(program.end_byte() as u32),
    };
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        PhpPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.php"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn a_class_attribute_is_handed_to_the_method_it_names() {
        let src = "<?php\n#[AsTool('company', 'desc')]\nfinal class CompanyName {\n  public function __invoke(): string { return 'x'; }\n  public function other(): void {}\n}\n\
                   #[AsTool(name: 'now', method: 'current')]\n#[AsTool(name: 'later', method: \"forecast\")]\nclass Meteo {\n  public function current() {}\n  public function forecast() {}\n  public function helper() {}\n}\n";
        let f = extract(src);
        let attrs = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .map(|d| d.attributes.clone())
                .unwrap_or_default()
        };
        assert!(
            attrs("CompanyName::__invoke")
                .iter()
                .any(|a| a.contains("AsTool"))
        );
        assert!(attrs("CompanyName::other").is_empty());
        assert!(attrs("Meteo::current").iter().any(|a| a.contains("'now'")));
        assert!(
            attrs("Meteo::forecast")
                .iter()
                .any(|a| a.contains("'later'"))
        );
        assert!(attrs("Meteo::helper").is_empty());
    }

    #[test]
    fn a_class_record_carries_its_bases() {
        let f = extract(
            "<?php\nnamespace App;\nuse Laravel\\Mcp\\Server\\Tool;\nabstract class AppTool extends Tool implements Countable {}\n",
        );
        let c = f
            .classes
            .iter()
            .find(|c| c.class_qn == "App\\AppTool")
            .unwrap();
        assert_eq!(
            c.base_types,
            vec!["Tool".to_string(), "Countable".to_string()]
        );
    }

    // WS18: stacked attribute groups are separate attributes, so
    // `#[Test]` under `#[Group('x')]` is still seen.
    #[test]
    fn stacked_attribute_groups_are_separate_attributes() {
        let f = extract(
            "<?php\nclass T { #[Group('dav')]\n #[Test]\n public function it_adds() {} #[Test] public function b() {} }\n",
        );
        assert_eq!(
            f.definitions[0].attributes,
            vec!["#[Group('dav')]", "#[Test]"]
        );
        assert_eq!(f.definitions[1].attributes, vec!["#[Test]"]);
    }

    #[test]
    fn used_traits_are_bases() {
        let f =
            extract("<?php\nclass A extends B { use T1, \\N\\T2; function m() {} }\n");
        assert_eq!(f.definitions[0].base_types, vec!["B", "T1", "\\N\\T2"]);
    }

    #[test]
    fn this_receiver_is_spelled_this() {
        let f = extract(
            "<?php\nclass A { function r() { $this->h(); $o->h(); } function h() {} }\n",
        );
        let recv: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.name == "h")
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(recv, vec!["this", "$o"]);
    }

    #[test]
    fn plugin_loads() {
        let plugin = PhpPlugin;
        assert_eq!(plugin.id(), "php");
        assert!(plugin.extensions().contains(&".php"));
        assert!(plugin.shebangs().contains(&"php"));
    }

    #[test]
    fn extracts_definitions() {
        let src = "<?php\nclass Service {\n  public function run() {}\n}\n";
        let f = extract(src);
        assert!(!f.definitions.is_empty(), "should extract definitions");
    }

    #[test]
    fn extracts_references() {
        let src = "<?php\nfunction main() { greet(); }\n";
        let f = extract(src);
        assert!(!f.references.is_empty(), "should extract references");
    }

    /// WS14: a grouped `use` names each class under its prefix, and every
    /// class is recorded by its fully qualified name.
    #[test]
    fn namespaces_and_uses_are_read_by_name() {
        let f = extract(
            "<?php\nnamespace A\\B { use function X\\f; use constants\\C; }\n\
             namespace { use P\\{function g, const H, Q}; }\n",
        );
        let got: Vec<(&str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("package", "A\\B"),
                ("use", "X\\f"),
                ("use", "constants\\C"),
                ("package", ""),
                ("use", "P\\g"),
                ("use", "P\\H"),
                ("use", "P\\Q"),
            ]
        );
    }

    #[test]
    fn grouped_use_and_class_fqns() {
        let f = extract(
            "<?php\nnamespace App\\Http;\nuse Foo\\{Bar, Baz as Q};\nclass C { function m() {} }\n",
        );
        let uses: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "use")
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(uses, vec![("Foo\\Bar", ""), ("Foo\\Baz", "Q")]);
        assert_eq!(f.classes.len(), 1);
        assert_eq!(f.classes[0].class_qn, "App\\Http\\C");
    }

    /// WS14b: a function declared inside an `if` (a `function_exists`
    /// fallback, either block syntax) is marked conditional; one at file
    /// level or in a namespace is not.
    #[test]
    fn a_guarded_function_is_conditional() {
        let f = extract(
            "<?php\nfunction a() {}\nif (!function_exists('b')) :\n  function b() {}\nendif;\n\
             if (!function_exists('c')) { function c() {} }\n",
        );
        let cond: Vec<(&str, bool)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.conditional))
            .collect();
        assert_eq!(
            cond,
            vec![("a", false), ("b", true), ("c", true)],
            "{cond:?}"
        );
    }

    #[test]
    fn new_calls_the_constructor_of_the_class_as_written() {
        let f = extract(
            "<?php function f() { $a = new Foo(1); $b = new \\App\\Bar(); $c = new self(); $d = new $cls(); }",
        );
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.name == "__construct")
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(
            refs,
            vec![
                ("__construct", "Foo"),
                ("__construct", "\\App\\Bar"),
                ("__construct", "self"),
            ]
        );
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: an interface or `abstract` method is a declaration.
    #[test]
    fn bodiless_interface_and_abstract_methods_are_tagged_abstract() {
        let f = extract(
            "<?php\ninterface I { public function a(); }\nabstract class K { abstract public function b(); public function c() {} }\n",
        );
        assert_eq!(abstract_tags(&f, "I::a"), vec![true]);
        assert_eq!(abstract_tags(&f, "K::b"), vec![true]);
        assert_eq!(abstract_tags(&f, "K::c"), vec![false]);
    }

    /// WS24 near miss: C#'s `member_access_expression` is a method group,
    /// PHP's same-named node (`$this->h`) a property read, never a handler.
    #[test]
    fn a_property_read_in_a_registrar_is_no_handler() {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let src = "<?php\nRoute::get('/x', $this->h);\n";
        let tree = p.parse(src, None).unwrap();
        let f = PhpPlugin.extract(
            &crate::ExtractCtx::plain().for_language("php"),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.php"),
            &tree,
            src.as_bytes(),
        );
        assert!(
            !f.references
                .iter()
                .any(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT && r.name == "h"),
            "{:?}",
            f.references
        );
    }

    fn handlers(src: &str, test_file: bool) -> Vec<(String, String)> {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let f = PhpPlugin.extract(
            &crate::ExtractCtx::plain()
                .for_language("php")
                .for_test_file(test_file),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/tests/XTest.php"),
            &tree,
            src.as_bytes(),
        );
        f.references
            .iter()
            .filter(|r| r.name.starts_with("handler_at_"))
            .map(|r| (r.name.clone(), r.route.clone()))
            .collect()
    }

    #[test]
    fn a_pest_closure_in_a_test_file_is_a_named_handler() {
        let src = "<?php
it('lists users', function () { listUsers(); });
                   beforeEach(fn () => seed());
array_map(function ($x) { return $x; }, []);
";
        assert_eq!(
            handlers(src, true),
            vec![
                ("handler_at_2".to_string(), "lists users".to_string()),
                ("handler_at_3".to_string(), String::new()),
            ]
        );
        // Outside a test file `it`/`test` are no registrar verbs.
        assert!(handlers(src, false).is_empty());
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        PhpPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.php"),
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

    /// WS26 (gap 25): a callable handed to a core callable-taking
    /// function — a string, `'Foo::m'` or a `[target, 'm']` array — is a
    /// reference site, only when the run asks for them; `is_callable` and
    /// `call_user_func` are not read here, and an interpolated string or a
    /// non-callable argument position is not one.
    #[test]
    fn callable_arguments_are_reference_sites() {
        let src = "<?php\nclass A {\n  function go($xs, $o) {\n\
                     array_map('fmt', $xs);\n\
                     usort($xs, [$this, 'cmp']);\n\
                     spl_autoload_register([self::class, 'load']);\n\
                     array_filter($xs, [Helper::class, 'keep']);\n\
                     set_error_handler('Err::handle');\n\
                     $c = \\Closure::fromCallable([$o, 'later']);\n\
                     array_walk($xs, ['Util', 'each']);\n\
                     is_callable('asked');\n\
                     call_user_func('dyn');\n\
                     array_map(\"pre_$x\", $xs);\n\
                     usort('notcallable', $xs);\n\
                   }\n}\n";
        let got = value_refs(&extract_with_refs(src, true));
        let want = [
            ("", "fmt"),
            ("this", "cmp"),
            ("self", "load"),
            ("Helper", "keep"),
            ("Err", "handle"),
            ("$o", "later"),
            ("Util", "each"),
            // `call_user_func` calls its callable argument (by name).
            ("", "dyn"),
        ];
        for (recv, name) in want {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}::{name} in {got:?}"
            );
        }
        assert_eq!(got.len(), want.len(), "{got:?}");
        assert!(value_refs(&extract_with_refs(src, false)).is_empty());
    }
}
