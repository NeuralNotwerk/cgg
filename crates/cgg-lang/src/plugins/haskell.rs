//! Haskell plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, HaskellClass, HaskellExport, HaskellFacts,
    HaskellImport, HaskellTypeItem, ImportRecord, RefRecord, ids::FileId,
};
use std::collections::HashSet;
use std::path::Path;
use tree_sitter::{Node, Parser, Point, Range, Tree};

#[derive(Debug)]
pub struct HaskellPlugin;

impl LanguagePlugin for HaskellPlugin {
    fn id(&self) -> &'static str {
        "haskell"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".hs", ".lhs"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["runhaskell", "runghc"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_haskell::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "haskell");
        let mut w = HaskellWalker {
            source,
            facts: &mut facts,
            module: String::new(),
            reference_sites: ctx.reference_sites,
            class: None,
            called: HashSet::new(),
            splices: None,
            haskell: HaskellFacts::default(),
        };
        w.walk(tree.root_node(), false);
        let mut haskell = std::mem::take(&mut w.haskell);
        haskell.module = std::mem::take(&mut w.module);
        facts.haskell = Some(Box::new(haskell));
        facts
    }
}

struct HaskellWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    module: String,
    /// Record functions used as values (`value_ref`):
    /// `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    /// The class whose `instance` or `class` body is being read, where its
    /// methods are written; `None` inside a method.
    class: Option<String>,
    /// Start bytes of the names recorded as called.
    called: HashSet<u32>,
    /// The parser of the expressions in quasi-quotes, once one is met.
    splices: Option<Parser>,
    haskell: HaskellFacts,
}

impl<'a> HaskellWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        // Haskell qualifies with `.` — `Data.Thing.work`, matching how
        // the module is written and imported. (The `::` this used to
        // produce was never observable: `self.module` was always empty,
        // see `extract_module`.)
        if self.module.is_empty() {
            simple.to_string()
        } else {
            format!("{}.{simple}", self.module)
        }
    }

    /// `in_infix`: `node` is an operand of an operator expression that was
    /// read whole at its outermost node.
    fn walk(&mut self, node: Node, in_infix: bool) {
        match node.kind() {
            // The module declaration is a `header` node wrapping a
            // `module` node; dispatching on `module` reached the inner
            // one, whose children are `module_id` parts rather than
            // another `module`.
            "header" => {
                self.extract_module(node);
                self.walk_children(node);
            }
            "import" => {
                self.extract_import(node);
                self.walk_children(node);
            }
            "instance" | "class" => {
                let class = node
                    .child_by_field_name("name")
                    .map(|n| last_segment(self.text(n)).to_string());
                if node.kind() == "class"
                    && let Some(name) = &class
                {
                    let methods = self.class_methods(node);
                    self.haskell.classes.push(HaskellClass {
                        name: name.clone(),
                        methods,
                    });
                }
                let around = std::mem::replace(&mut self.class, class);
                self.walk_children(node);
                self.class = around;
            }
            "function" | "bind" => self.walk_function(node),
            // A statement of a `do` block runs the action it names.
            "exp" => {
                if let Some(e) = node.named_child(0) {
                    self.run(e);
                }
                self.walk_children(node);
            }
            "infix" => {
                if !in_infix {
                    self.operator_expression(node);
                }
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.walk(ch, true);
                }
            }
            "infix_id" => {
                if let Some(f) = node.named_child(0) {
                    self.push_call(f, f);
                }
            }
            "apply" => {
                self.record_call(node);
                self.walk_children(node);
            }
            "quasiquote" => self.quasi_quote(node),
            "variable" | "qualified" if self.reference_sites => self.value_ref(node),
            "field_update" if self.reference_sites => {
                self.record_fields(node);
                self.walk_children(node);
            }
            _ => self.walk_children(node),
        }
    }

    /// The children of `node`. A function's equations stand side by side
    /// and are one callable: each after the first extends it (those of an
    /// `#if` branch beside it too).
    fn walk_children(&mut self, node: Node) {
        let mut open: Option<(String, usize)> = None;
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                let child = c.node();
                match child.kind() {
                    "function" | "bind" => {
                        let name = self.defined_name(child);
                        match &open {
                            Some((n, i)) if name.as_ref() == Some(n) => {
                                let d = &mut self.facts.definitions[*i];
                                d.end_line = (child.end_position().row as u32) + 1;
                                d.end_byte = child.end_byte() as u32;
                                self.walk_function_body(child);
                            }
                            _ => {
                                let i = self.facts.definitions.len();
                                self.walk(child, false);
                                open = name.map(|n| (n, i));
                            }
                        }
                    }
                    "comment" | "haddock" | "pragma" | "cpp" => {}
                    _ => {
                        if child.is_named() {
                            open = None;
                        }
                        self.walk(child, false);
                    }
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn walk_function(&mut self, node: Node) {
        self.extract_function(node);
        self.walk_function_body(node);
    }

    /// What an equation or binding holds beside its name, read as the body
    /// of its function: a `where` function is no method of the class around
    /// it, and the operator an infix head defines is no call.
    fn walk_function_body(&mut self, node: Node) {
        let around = self.class.take();
        let mut c = node.walk();
        // `x <- readIt` runs `readIt`.
        if let Some(e) = node.child_by_field_name("expression") {
            self.run(e);
        }
        if node.kind() == "bind" {
            let main = node
                .child_by_field_name("name")
                .is_some_and(|n| self.text(n) == "main");
            for m in node.children_by_field_name("match", &mut c) {
                let Some(e) = m.child_by_field_name("expression") else {
                    continue;
                };
                // `f = g . h`: a call of `f` calls both.
                if e.kind() == "infix" {
                    self.call_function(e);
                } else if main {
                    self.run(e);
                }
            }
        }
        if node.kind() == "function" && node.child_by_field_name("name").is_none() {
            for ch in node.named_children(&mut c) {
                if !matches!(ch.kind(), "infix" | "function_head_parens") {
                    self.walk(ch, false);
                }
            }
        } else {
            self.walk_children(node);
        }
        self.class = around;
    }

    /// The function name an equation or binding defines: `f x = …`, `x = …`,
    /// ``x `f` y = …``. `None` for an operator or a pattern.
    fn defined_name(&self, node: Node) -> Option<String> {
        let name = match node.child_by_field_name("name") {
            Some(n) => n,
            None if node.kind() == "function" => infix_head(node)?
                .child_by_field_name("operator")
                .filter(|o| o.kind() == "infix_id")?
                .named_child(0)?,
            None => return None,
        };
        (name.kind() == "variable")
            .then(|| self.text(name).to_string())
            .filter(|n| !n.is_empty())
    }

    /// The methods a class declares, in signatures or default bodies.
    fn class_methods(&self, class: Node) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let Some(body) = class.child_by_field_name("declarations") else {
            return out;
        };
        let mut push = |n: Option<Node>| {
            if let Some(n) = n.filter(|n| n.kind() == "variable") {
                let t = self.text(n).to_string();
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        };
        let mut c = body.walk();
        for d in body.named_children(&mut c) {
            push(d.child_by_field_name("name"));
            if let Some(names) = d.child_by_field_name("names") {
                let mut c = names.walk();
                for n in names.children_by_field_name("name", &mut c) {
                    push(Some(n));
                }
            }
        }
        out
    }

    fn extract_module(&mut self, node: Node) {
        // module Name where
        //
        // The node kind is `module`, not `module_name` — the same kind
        // `extract_import` below already reads. Looking for
        // `module_name` matched nothing in tree-sitter-haskell 0.23, so
        // `self.module` stayed empty and every Haskell callable came out
        // unqualified: `work` instead of `Data.Thing.work`. Silent,
        // because an unqualified name is still a perfectly good name —
        // it just cannot be told apart from the `work` in every other
        // module.
        // Named children only: the `module` *keyword* is an anonymous
        // token of the same kind, and it comes first.
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "module" {
                self.module = self.text(child).to_string();
                break;
            }
        }
        let Some(list) = node.child_by_field_name("exports") else {
            return;
        };
        let mut out: Vec<HaskellExport> = Vec::new();
        let mut cursor = list.walk();
        for item in list.named_children(&mut cursor) {
            match item.kind() {
                "module_export" => {
                    if let Some(m) = item.child_by_field_name("module") {
                        out.push(HaskellExport::Module(self.text(m).to_string()));
                    }
                }
                "export" => {
                    if let Some(v) = item.child_by_field_name("variable") {
                        let (module, name) = self.name_path(v).unwrap_or_default();
                        if !name.is_empty() {
                            out.push(HaskellExport::Name { module, name });
                        }
                    } else if let Some(t) = self.type_item(item) {
                        out.push(HaskellExport::Type(t));
                    }
                }
                _ => {}
            }
        }
        self.haskell.exports = Some(out);
    }

    /// `T(..)` or `T(f, g)` of an import or export list.
    fn type_item(&self, item: Node) -> Option<HaskellTypeItem> {
        let name = item.child_by_field_name("type")?;
        let mut out = HaskellTypeItem {
            name: last_segment(self.text(name)).to_string(),
            all: false,
            members: Vec::new(),
        };
        if let Some(children) = item.child_by_field_name("children") {
            let mut c = children.walk();
            for e in children.children_by_field_name("element", &mut c) {
                match e.kind() {
                    "all_names" => out.all = true,
                    "variable" => out.members.push(self.text(e).to_string()),
                    _ => {}
                }
            }
        }
        Some(out)
    }

    /// The module qualifier (`""` for none) and name of a `variable` or a
    /// `qualified` one.
    fn name_path(&self, n: Node) -> Option<(String, String)> {
        match n.kind() {
            "variable" => Some((String::new(), self.text(n).to_string())),
            "qualified" => {
                let id = n
                    .child_by_field_name("id")
                    .filter(|i| i.kind() == "variable")?;
                let module = n.child_by_field_name("module")?;
                // The grammar's `module` node keeps the separating `.`.
                let module = self.text(module).trim_end_matches('.').to_string();
                Some((module, self.text(id).to_string()))
            }
            _ => None,
        }
        .filter(|(_, name)| !name.is_empty())
    }

    fn extract_import(&mut self, node: Node) {
        // import [qualified] Module [as Alias] [(item, ...)]
        // tree-sitter-haskell layout:
        //   import     -> [import] [qualified?] [module] [as module]? [import_list]?
        let mut modules: Vec<String> = Vec::new();
        let mut alias = String::new();
        let mut qualified = false;
        let mut saw_as = false;
        let mut hiding = false;
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32) {
                match child.kind() {
                    "qualified" => qualified = true,
                    "hiding" => hiding = true,
                    "as" => saw_as = true,
                    "module" => {
                        let text = self.text(child).to_string();
                        if saw_as {
                            alias = text;
                        } else {
                            modules.push(text);
                        }
                    }
                    _ => {}
                }
            }
        }
        let module_name = modules.into_iter().next().unwrap_or_default();

        // `import M (f, g)` admits only the names listed, `import M hiding
        // (h)` all but those. A listed type or class (`T(..)`) is no
        // function name; its members are not read, so the list is kept
        // only when it names no type with children.
        if !module_name.is_empty()
            && let Some(list) = node.child_by_field_name("names")
        {
            let mut names: Vec<String> = Vec::new();
            let mut types: Vec<HaskellTypeItem> = Vec::new();
            let mut exact = true;
            let mut c = list.walk();
            for item in list.children_by_field_name("name", &mut c) {
                if item.child_by_field_name("children").is_some() {
                    exact = false;
                }
                if let Some(v) = item
                    .child_by_field_name("variable")
                    .filter(|v| v.kind() == "variable")
                {
                    names.push(self.text(v).to_string());
                } else {
                    types.extend(self.type_item(item));
                }
            }
            self.haskell.imports.push(HaskellImport {
                site_byte: node.start_byte() as u32,
                hiding,
                names: names.clone(),
                types,
            });
            // A hiding list only ever narrows; an admitting list naming a
            // type's members (`T(..)`) may admit functions not written.
            if hiding || exact {
                self.facts.import_lists.push(cgg_core::ImportList {
                    path: module_name.clone(),
                    site_byte: node.start_byte() as u32,
                    hiding,
                    names,
                });
            }
        }

        if !module_name.is_empty() {
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: if qualified {
                    "import qualified"
                } else {
                    "import"
                }
                .to_string(),
                path: module_name,
                alias,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    fn extract_function(&mut self, node: Node) {
        // `f x = …` (`function`) and `x = …` (`bind`) name what they
        // define in their `name` field. A `bind` without one binds a
        // pattern: a `do` statement's `x <- e` or `(a, b) <- e` (WS32),
        // or a pattern binding `(a, b) = …`; its variables are locals
        // (`locals::collect_haskell`), never callables.
        let Some(name) = self.defined_name(node) else {
            return;
        };

        // An argument-less binding whose value is not a lambda is data
        // (`limit = 10`, `defaultConfig = …`): a value naming it reads it,
        // never passes a function (`value_refs::prune`).
        if node.kind() == "bind" {
            let lambda = node
                .child_by_field_name("match")
                .and_then(|m| m.child_by_field_name("expression"))
                .is_some_and(|e| matches!(e.kind(), "lambda" | "lambda_case"));
            if !lambda {
                self.facts.data_members.push(name.clone());
            }
        }
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: match &self.class {
                Some(class) => vec![
                    cgg_core::HASKELL_TYPECLASS_MEMBER_ATTR.to_string(),
                    format!("{}{class}", cgg_core::CLOJURE_PROTOCOL_ATTR),
                ],
                None => Vec::new(),
            },
            ..Default::default()
        });
    }

    /// `f x`, `U.helper x`, `(f . g) x`: the head of an application.
    fn record_call(&mut self, node: Node) {
        match node.child(0) {
            Some(f) if f.kind() == "parens" => self.call_function(f),
            Some(f) => self.push_call(f, node),
            None => {}
        }
    }

    /// Record a call of the function `f` names (a `variable`, or one through
    /// a module name or an `as` alias, with the module as written) at
    /// `site`; nothing for any other expression.
    fn push_call(&mut self, f: Node, site: Node) {
        let Some((module, name)) = self.name_path(f) else {
            return;
        };
        if !self.called.insert(f.start_byte() as u32) {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            path_receiver: !module.is_empty(),
            receiver_hint: module,
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            ..Default::default()
        });
    }

    /// Calls of the function `e` is, where it is applied: a name, or every
    /// function of a composition (`f . g`).
    fn call_function(&mut self, e: Node) {
        match e.kind() {
            "parens" => {
                if let Some(e) = e.named_child(0) {
                    self.call_function(e);
                }
            }
            "infix" => {
                let (operands, operators) = self.flatten(e);
                if operators.iter().all(|o| o == ".") {
                    for o in operands {
                        self.call_function(o);
                    }
                }
            }
            _ => self.push_call(e, e),
        }
    }

    /// Calls of the action `e` names, where it is run: a statement of a `do`
    /// block, an operand of `>>`. The branches of a conditional are run in
    /// its place.
    fn run(&mut self, e: Node) {
        let mut c = e.walk();
        match e.kind() {
            "parens" => {
                if let Some(e) = e.named_child(0) {
                    self.run(e);
                }
            }
            "conditional" => {
                for branch in ["then", "else"] {
                    if let Some(e) = e.child_by_field_name(branch) {
                        self.run(e);
                    }
                }
            }
            "let_in" => {
                if let Some(e) = e.child_by_field_name("expression") {
                    self.run(e);
                }
            }
            "case" => {
                let Some(alts) = e.child_by_field_name("alternatives") else {
                    return;
                };
                for alt in alts.children_by_field_name("alternative", &mut c) {
                    let mut c = alt.walk();
                    for m in alt.children_by_field_name("match", &mut c) {
                        if let Some(e) = m.child_by_field_name("expression") {
                            self.run(e);
                        }
                    }
                }
            }
            _ => self.push_call(e, e),
        }
    }

    /// An operator expression's operands and the operators between them, in
    /// source order: the grammar knows no fixities and nests every operator
    /// to the right.
    fn flatten<'t>(&self, infix: Node<'t>) -> (Vec<Node<'t>>, Vec<String>) {
        let (mut operands, mut operators) = (Vec::new(), Vec::new());
        let mut stack = vec![infix];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "infix" => {
                    stack.extend(n.child_by_field_name("right_operand"));
                    stack.extend(n.child_by_field_name("operator"));
                    stack.extend(n.child_by_field_name("left_operand"));
                }
                _ if operators.len() < operands.len() => {
                    operators.push(self.text(n).to_string());
                }
                _ => operands.push(n),
            }
        }
        (operands, operators)
    }

    /// The functions an operator expression applies (`f $ x`, `x & f`,
    /// `m >>= f`, `f =<< m`; each of a composition `f . g $ x`) and the bare
    /// actions it runs (`setup >> go`, `spaces *> item`). What `<$>`, `<*>`
    /// or any other operator is given stays a value.
    fn operator_expression(&mut self, node: Node) {
        let (operands, operators) = self.flatten(node);
        if operators.len() + 1 != operands.len() {
            return;
        }
        let op = |i: usize| operators.get(i).map_or("", String::as_str);
        let before = |i: usize| if i == 0 { "" } else { op(i - 1) };
        let mut i = 0;
        while i < operands.len() {
            // The operands `i..=j` a composition joins.
            let mut j = i;
            while op(j) == "." {
                j += 1;
            }
            let (left, right) = (before(i), op(j));
            let applied = (matches!(right, "$" | "$!" | "$!!")
                && matches!(left, "" | "$" | "$!" | "$!!"))
                || (matches!(left, "&" | ">>=")
                    && matches!(right, "" | "&" | ">>=" | ">>"))
                || (right == "=<<" && matches!(left, "" | "$" | "$!" | "=<<"));
            if applied {
                for &o in &operands[i..=j] {
                    self.call_function(o);
                }
            } else if i == j
                && (matches!(left, ">>" | "=<<" | "*>" | "<*")
                    || matches!(right, ">>" | ">>=" | "*>" | "<*"))
                && matches!(
                    left,
                    "" | ">>"
                        | "=<<"
                        | "*>"
                        | "<*"
                        | "<|>"
                        | "$"
                        | "$!"
                        | "<$>"
                        | "<$"
                        | "<*>"
                )
                && matches!(
                    right,
                    "" | ">>" | ">>=" | "*>" | "<*" | "<|>" | "<*>" | "<&>"
                )
            {
                self.run(operands[i]);
            }
            i = j + 1;
        }
    }

    /// A function or binding read as a value, when the run records reference
    /// sites: any name an expression holds that is not called there (`map f
    /// xs`, `f <$> x`, `Cfg { run = f }`, `if c then f else g`, `where handler
    /// = f`). Never a pattern's or a type's variable. Names a parameter or
    /// local binds are dropped through the Haskell locals
    /// (`value_refs::prune`).
    fn value_ref(&mut self, v: Node) {
        if self.called.contains(&(v.start_byte() as u32)) {
            return;
        }
        let Some(parent) = v.parent() else { return };
        let shared = match parent.kind() {
            // Expressions, types and patterns alike.
            "apply" | "infix" | "list" | "tuple" | "parens" => true,
            "match"
            | "exp"
            | "conditional"
            | "case"
            | "let_in"
            | "lambda"
            | "boolean"
            | "left_section"
            | "right_section"
            | "field_update"
            | "negation"
            | "generator"
            | "list_comprehension"
            | "arithmetic_sequence"
            | "multi_way_if"
            | "projection"
            | "record"
            | "th_quoted_name"
            | "top_splice" => false,
            // `x <- action`, never `name = …`.
            "bind"
                if parent
                    .child_by_field_name("expression")
                    .is_some_and(|e| e.id() == v.id()) =>
            {
                false
            }
            // `(f :: T)`, `| Just x <- f`, `(f -> x)`.
            "signature" | "pattern_guard" | "view_pattern"
                if parent
                    .child_by_field_name("expression")
                    .is_some_and(|e| e.id() == v.id()) =>
            {
                false
            }
            // `foreign export ccall start :: IO ()`: C calls it.
            "signature"
                if parent
                    .parent()
                    .is_some_and(|p| p.kind() == "foreign_export") =>
            {
                false
            }
            _ => return,
        };
        if parent
            .child_by_field_name("pattern")
            .is_some_and(|p| p.id() == v.id())
            || shared && in_type_or_pattern(v)
        {
            return;
        }
        if let Some((module, name)) = self.name_path(v) {
            self.push_value(module, name, v);
        }
    }

    fn push_value(&mut self, module: String, name: String, site: Node) {
        self.facts.references.push(RefRecord {
            name,
            path_receiver: !module.is_empty(),
            receiver_hint: module,
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }

    /// The expressions a template quasi-quote holds (`[hsx|<b>{f x}</b>|]`),
    /// each parsed where it stands in the file.
    fn quasi_quote(&mut self, node: Node) {
        let (Some(quoter), Some(body)) = (
            node.child_by_field_name("quoter"),
            node.child_by_field_name("body"),
        ) else {
            return;
        };
        let quoter = last_segment(self.text(quoter));
        let Some((_, opens)) = cgg_core::stdlib::HASKELL_SPLICE_QUOTERS
            .iter()
            .find(|(q, _)| *q == quoter)
        else {
            return;
        };
        let source = self.source;
        let from = body.start_byte();
        let mut at = Range {
            start_byte: from,
            end_byte: from,
            start_point: body.start_position(),
            end_point: body.start_position(),
        };
        for (start, end) in splices(&source[from..body.end_byte()], opens) {
            at.start_point = advance(at.end_point, &source[at.end_byte..from + start]);
            at.start_byte = from + start;
            at.end_point = advance(at.start_point, &source[at.start_byte..from + end]);
            at.end_byte = from + end;
            let mut parser = self.splices.take().unwrap_or_else(|| {
                let mut p = Parser::new();
                // The language the file itself was parsed with.
                let _ = p.set_language(&tree_sitter_haskell::LANGUAGE.into());
                p
            });
            let tree = parser
                .set_included_ranges(&[at])
                .ok()
                .and_then(|()| parser.parse(source, None));
            self.splices = Some(parser);
            if let Some(tree) = tree.filter(|t| !t.root_node().has_error()) {
                self.facts
                    .locals
                    .extend(crate::locals::collect_haskell(&tree, source));
                self.walk(tree.root_node(), false);
            }
        }
    }

    /// The bindings a record is built from without naming them as values:
    /// `C { run }` reads `run`, and `C {..}` every `let` and `where`
    /// binding around it (which of them are fields is the type's to say).
    fn record_fields(&mut self, field: Node) {
        let Some(name) = field.named_child(0) else {
            return;
        };
        if name.kind() != "wildcard" {
            if field.child_by_field_name("expression").is_none()
                && let Some(v) = name.named_child(0)
                && let Some((module, name)) = self.name_path(v)
            {
                self.push_value(module, name, v);
            }
            return;
        }
        let mut names: Vec<String> = Vec::new();
        // A binding is no field of a record its own body builds.
        let mut inside: Vec<String> = Vec::new();
        let mut around = field.parent();
        while let Some(n) = around {
            if matches!(n.kind(), "function" | "bind") {
                inside.extend(self.defined_name(n));
            }
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                let binds = match ch.kind() {
                    "local_binds" => Some(ch),
                    "let" => ch.child_by_field_name("binds"),
                    _ => None,
                };
                let Some(binds) = binds else { continue };
                let mut c = binds.walk();
                for d in binds.named_children(&mut c) {
                    names.extend(
                        self.defined_name(d)
                            .filter(|_| matches!(d.kind(), "function" | "bind")),
                    );
                }
            }
            around = n.parent();
        }
        names.retain(|n| !inside.contains(n));
        names.sort_unstable();
        names.dedup();
        for n in names {
            self.push_value(String::new(), n, field);
        }
    }
}

/// The spans of the expressions in a quasi-quote's text, opened by one of
/// `opens` and closed by the matching `}`. The text of a `<script>` or
/// `<style>` element holds none that `{` alone opens.
fn splices(text: &[u8], opens: &[&str]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if opens.contains(&"{")
            && let Some(close) = [("<script", "</script"), ("<style", "</style")]
                .iter()
                .find(|(tag, _)| rest.starts_with(tag.as_bytes()))
                .map(|(_, close)| close.as_bytes())
        {
            i += rest
                .windows(close.len())
                .position(|w| w == close)
                .unwrap_or(rest.len());
            continue;
        }
        let Some(open) = opens.iter().find(|o| rest.starts_with(o.as_bytes())) else {
            i += 1;
            continue;
        };
        let start = i + open.len();
        let (mut depth, mut quoted, mut j) = (1usize, false, start);
        while j < text.len() {
            match text[j] {
                b'\\' if quoted => j += 1,
                b'"' => quoted = !quoted,
                b'{' if !quoted => depth += 1,
                b'}' if !quoted => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        if depth > 0 {
            break;
        }
        out.push((start, j));
        i = j + 1;
    }
    out
}

/// Where the text after `at` ends.
fn advance(at: Point, text: &[u8]) -> Point {
    match text.iter().rposition(|&b| b == b'\n') {
        Some(last) => Point {
            row: at.row + text.iter().filter(|&&b| b == b'\n').count(),
            column: text.len() - last - 1,
        },
        None => Point {
            row: at.row,
            column: at.column + text.len(),
        },
    }
}

/// The last segment of a dotted name.
fn last_segment(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

/// The head of a function written infix (``x `f` y = …``, ``(x `f` y) z =
/// …``).
pub(crate) fn infix_head(function: Node<'_>) -> Option<Node<'_>> {
    let mut c = function.walk();
    let mut head = function
        .named_children(&mut c)
        .find(|n| matches!(n.kind(), "infix" | "function_head_parens"))?;
    while head.kind() == "function_head_parens" {
        head = head.named_child(0)?;
    }
    (head.kind() == "infix").then_some(head)
}

/// Whether `n` is part of a type (a signature, a data, newtype or type
/// declaration, an instance or class head) or of a pattern (`Just f ->`,
/// `(a, b) <- m`): type variables and pattern variables are `variable`s,
/// and type and constructor applications `apply`s, there too.
fn in_type_or_pattern(n: Node) -> bool {
    let mut cur = n;
    while let Some(p) = cur.parent() {
        let is_field =
            |f: &str| p.child_by_field_name(f).is_some_and(|t| t.id() == cur.id());
        if is_field("type") || is_field("pattern") || is_field("patterns") {
            return true;
        }
        match p.kind() {
            "view_pattern" if is_field("expression") => return false,
            "data_type" | "newtype" | "type_synomym" | "type_family"
            | "type_instance" | "data_family" | "data_instance" | "deriving"
            | "deriving_instance" | "instance" | "class" | "context"
            | "kind_signature" | "patterns" => return true,
            "match"
            | "declarations"
            | "instance_declarations"
            | "class_declarations"
            | "local_binds"
            | "haskell"
            | "exp"
            | "guards" => return false,
            _ => cur = p,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_haskell::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        HaskellPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.hs"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn definitions_are_qualified_by_their_module() {
        // `extract_module` looked for a `module_name` node that
        // tree-sitter-haskell 0.23 does not have, so every Haskell name
        // came out unqualified and two modules' `work` collided.
        let f = extract(
            "module Data.Thing (work) where\n\nwork x = helper x\n\nhelper x = x\n",
        );
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"Data.Thing.work"), "got: {qns:?}");
        assert!(qns.contains(&"Data.Thing.helper"), "got: {qns:?}");
    }

    #[test]
    fn plugin_loads() {
        let plugin = HaskellPlugin;
        assert_eq!(plugin.id(), "haskell");
        assert!(plugin.extensions().contains(&".hs"));
        assert!(plugin.extensions().contains(&".lhs"));
    }

    #[test]
    fn free_functions_and_call() {
        // No `module ... where` header, so `HaskellWalker::module` stays
        // empty and qualified names are the bare simple names.
        let src = "foo :: Int -> Int\nfoo x = bar x\n\nbar :: Int -> Int\nbar x = x\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"foo"), "got: {names:?}");
        assert!(names.contains(&"bar"), "got: {names:?}");
        let refs: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(refs.contains(&"bar"), "got: {refs:?}");
    }

    #[test]
    fn import_is_recorded() {
        let f = extract("import qualified Data.Map as M\n\nmain = pure ()\n");
        let paths: Vec<&str> = f.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"Data.Map"), "got: {paths:?}");
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_haskell::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        HaskellPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.hs"),
            &tree,
            src.as_bytes(),
        )
    }

    /// WS26b: a function used as a value is a reference site only when the
    /// run asks for them; an application's head is a call, never a value.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "module M where\nh = map g1 [1]\nk = g2 <$> Just 1\nc = g3 . g4\nb = Just 1 >>= g5\nr = Cfg { handler = g6 }\nl = [g7, (g8)]\nt = (g9, 1)\nw = q\n  where q = g10\nap = head 1\n";
        let f = extract_with_refs(src, true);
        let got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        for (recv, name) in [
            ("", "g1"),
            ("", "g2"),
            ("", "g6"),
            ("", "g7"),
            ("", "g8"),
            ("", "g9"),
            ("", "g10"),
            ("", "q"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        // A composition and a bind call what they name.
        for n in ["g3", "g4", "g5"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
            assert!(
                f.references.iter().any(|r| r.name == n && !r.value_ref),
                "{n} is no call"
            );
        }
        for n in ["head", "map", "Just", "Cfg", "handler"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
        }
        assert!(
            !extract_with_refs(src, false)
                .references
                .iter()
                .any(|r| r.value_ref)
        );
    }

    /// WS26b near misses: pattern variables (`(r, s) <- m`, `Just g ->`)
    /// and type variables in a signature are not values.
    #[test]
    fn patterns_and_types_are_not_values() {
        let f = extract_with_refs(
            "module M where\nf :: forall pv. C pv => S pv -> m a\nf = do\n  (rv, sv) <- mk\n  case m of\n    Just gv -> gv\n",
            true,
        );
        let values: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| r.name.as_str())
            .collect();
        for n in ["pv", "rv", "sv", "gv"] {
            assert!(!values.contains(&n), "{n}: {values:?}");
        }
    }

    /// WS32: a `do` statement's bind (`x <- e`, `(a, b) <- e`) and a
    /// pattern binding define no callable; a `let` in `do` still does.
    #[test]
    fn do_binds_are_not_definitions() {
        let f = extract(
            "module M where\nf = do\n  x <- g\n  (a, b) <- h\n  let k y = y\n      v = 1\n  pure x\n(p, q) = (1, 2)\nr R{..} = 1\n",
        );
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        for n in ["f", "k", "v", "r"] {
            assert!(names.contains(&n), "{n}: {names:?}");
        }
        for n in ["x", "a", "b", "p", "q"] {
            assert!(!names.contains(&n), "{n}: {names:?}");
        }
    }
}
