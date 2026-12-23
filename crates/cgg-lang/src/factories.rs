//! Whether a function's body returns a function written inside it: the
//! test that makes a handler factory (`app.get("/x", makeHandler(db))`)
//! the route's entry (`cgg_resolve::factories`).
//!
//! The question is narrower than "returns something callable". A route
//! registered through a factory call is served by the code the factory
//! returns, and only when that code is written inside the factory does
//! entering the factory describe the route: under cgg's closure model a
//! closure's calls belong to the function holding it. So a body counts
//! when every value it returns is
//!
//! - a function literal (an arrow, lambda, closure, block or anonymous
//!   function),
//! - a name bound to one, or to a function nested in the body, or
//! - a call handed one (`http.HandlerFunc(func(…) {…})`,
//!   `Box::new(move |r| …)`, `asyncHandler(async (req, res) => …)`),
//!
//! - or a call of another function ([`Served::Delegate`]:
//!   `return actionHandlerFactory("x", fn)`), which counts only when the
//!   driver binds that call to one in-tree function that itself counts;
//!   a library call (`binding.BindIgnErr(o)`, run once at setup and
//!   returning the library's handler) binds to none,
//!
//! - or a method of the factory's own receiver taken as a value
//!   ([`Served::OwnMember`]: `return ctrl.handleX` in a Go method on
//!   `ctrl`, `this.handle`, `self.handle`, `this::handle`,
//!   `Self::handle`, `[$this, 'handle']`, `method(:handle)`,
//!   `&handle/2`), which counts only when the driver finds that one
//!   method beside the factory: the route is served by the method's
//!   code, not the factory's,
//!
//! and nothing else: a bare `return`, a method of another value
//! (`return other.handle`), an object or a value of unknown shape makes
//! the answer `false`. Can't tell is no. Lua (`self.m` is a table field,
//! data as often as a function), C++ (a member function pointer is not
//! callable on its own), Perl and Julia (no receiver-bound methods) read
//! no own members.

use std::collections::HashMap;

use tree_sitter::Node;

/// Languages whose registrations record handler factories and whose
/// function bodies this module reads.
pub const FACTORY_LANGS: &[&str] = &[
    "javascript",
    "typescript",
    "python",
    "go",
    "rust",
    "ruby",
    "php",
    "java",
    "csharp",
    "swift",
    "lua",
    "elixir",
    "cpp",
    "perl",
    "julia",
];

/// What a factory's returned function is, for the entry to target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Served {
    /// A function literal written in the factory's own body (or wrapped
    /// there): its code is the factory's under the closure model, so the
    /// factory is the target.
    Inline,
    /// A function the body defines or binds by this name (`def view`
    /// returned as `view`, `h := func(…) {…}` returned as `h`). When the
    /// plugin gave it a callable of its own, that callable is the target;
    /// otherwise its code is the factory's.
    Named(String),
    /// The result of a call of the function `name` spanning
    /// `start..end` of the source: a function only when that call binds
    /// to one in-tree function that returns one. The factory stays the
    /// target; its call of the other reaches the returned code. `bare`
    /// is a call written as the name alone, which an import may have
    /// given a function named otherwise.
    Delegate {
        name: String,
        start: u32,
        end: u32,
        bare: bool,
    },
    /// A method of the factory's own receiver or type, by name, taken
    /// as a value (`return ctrl.handleX`, `this.handle`): a function
    /// only when the driver finds exactly one such method beside the
    /// factory, which is then the code serving the route.
    OwnMember(String),
}

impl Served {
    /// Whether the reader alone knows this is a function.
    pub fn is_function(&self) -> bool {
        !matches!(self, Served::Delegate { .. } | Served::OwnMember(_))
    }
}

/// What the definition spanning `start..end` of `root` returns, when
/// every value it returns is a function written inside it (see the
/// module docs); `None` otherwise, for a language this module does not
/// read, or a span holding no function.
pub fn returned_functions(
    language: &str,
    root: Node,
    source: &[u8],
    start: u32,
    end: u32,
) -> Option<Vec<Served>> {
    if !FACTORY_LANGS.contains(&language) {
        return None;
    }
    let mut reader = Reader {
        language,
        source,
        receiver: None,
    };
    let def = reader.definition_node(root, start as usize, end as usize)?;
    reader.receiver = reader.receiver_name(def);
    reader.returned_functions(def)
}

/// Whether [`returned_functions`] finds the definition returns one,
/// with no call left for the driver to settle.
pub fn returns_function(
    language: &str,
    root: Node,
    source: &[u8],
    start: u32,
    end: u32,
) -> bool {
    returned_functions(language, root, source, start, end)
        .is_some_and(|s| s.iter().all(Served::is_function))
}

/// Named definitions (functions, methods, local functions).
fn def_kinds(language: &str) -> &'static [&'static str] {
    match language {
        "javascript" | "typescript" => &[
            "function_declaration",
            "generator_function_declaration",
            "method_definition",
        ],
        "python" => &["function_definition"],
        "go" => &["function_declaration", "method_declaration"],
        "rust" => &["function_item"],
        "ruby" => &["method", "singleton_method"],
        "php" => &["function_definition", "method_declaration"],
        "java" => &["method_declaration"],
        "csharp" => &["method_declaration", "local_function_statement"],
        "swift" => &["function_declaration"],
        "lua" => &["function_declaration"],
        "cpp" => &["function_definition"],
        "perl" => &["function_definition", "subroutine_declaration_statement"],
        // Named or anonymous (`function (req) … end`); short forms
        // (`f(x) = …`) are `Reader::julia_short_def`.
        "julia" => &["function_definition"],
        _ => &[],
    }
}

/// Function literals: closures, lambdas, blocks, anonymous functions.
fn literal_kinds(language: &str) -> &'static [&'static str] {
    match language {
        "javascript" | "typescript" => &[
            "arrow_function",
            "function_expression",
            "function",
            "generator_function",
        ],
        "python" => &["lambda"],
        "go" => &["func_literal"],
        "rust" => &["closure_expression"],
        "ruby" => &["lambda"],
        "php" => &[
            "anonymous_function",
            "arrow_function",
            "anonymous_function_creation_expression",
        ],
        "java" => &["lambda_expression"],
        "csharp" => &["lambda_expression", "anonymous_method_expression"],
        "swift" => &["lambda_literal"],
        "lua" => &["function_definition"],
        "elixir" => &["anonymous_function"],
        "cpp" => &["lambda_expression"],
        "perl" => &["anonymous_function", "anonymous_subroutine_expression"],
        "julia" => &["arrow_function_expression"],
        _ => &[],
    }
}

/// Type bodies the walk never enters: their code is not the function's.
const TYPE_KINDS: &[&str] = &[
    "class_declaration",
    "class_definition",
    "class_body",
    "class",
    "module",
    "impl_item",
    "struct_item",
    "trait_item",
    "interface_declaration",
    "object_creation_expression",
];

struct Reader<'s> {
    language: &'s str,
    source: &'s [u8],
    /// The name the definition's own receiver goes by, where the
    /// language names it per method: a Go receiver (`ctrl` of
    /// `func (ctrl *C) m()`), a Python method's first parameter.
    receiver: Option<String>,
}

/// What a body's walk found.
#[derive(Default)]
struct Found<'t> {
    /// Every value returned, explicitly or as the body's last expression.
    values: Vec<Node<'t>>,
    /// A `return` with no value, or with several.
    unknown: bool,
    /// Functions defined in the body, and locals bound to a function
    /// literal or to one of those, with what each serves.
    functions: HashMap<String, Vec<Served>>,
}

impl<'s> Reader<'s> {
    fn text(&self, n: Node) -> &'s str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// The function node the definition's span covers: the node spanning
    /// it, one of its same-span ancestors, or the outermost function
    /// inside it (`const f = () => …`, `export function f`, a decorated
    /// `def`).
    fn definition_node<'t>(
        &self,
        root: Node<'t>,
        start: usize,
        end: usize,
    ) -> Option<Node<'t>> {
        let mut n = root.descendant_for_byte_range(start, end.max(start))?;
        // Widen to the outermost node of exactly this span.
        while let Some(p) = n.parent() {
            if p.start_byte() == n.start_byte() && p.end_byte() == n.end_byte() {
                n = p;
            } else {
                break;
            }
        }
        if self.is_function(n) {
            return Some(n);
        }
        let mut stack = vec![n];
        let mut cursor = n.walk();
        while let Some(x) = stack.pop() {
            if self.is_function(x) && x.start_byte() >= start && x.end_byte() <= end {
                return Some(x);
            }
            crate::push_named_children(&mut stack, x, &mut cursor);
        }
        None
    }

    /// A definition or function literal.
    fn is_function(&self, n: Node) -> bool {
        def_kinds(self.language).contains(&n.kind())
            || literal_kinds(self.language).contains(&n.kind())
            || self.elixir_def(n)
            || self.julia_short_def(n)
    }

    /// A Julia short-form definition, `f(x) = …`.
    fn julia_short_def(&self, n: Node) -> bool {
        self.language == "julia"
            && n.kind() == "assignment"
            && n.named_child(0)
                .is_some_and(|l| l.kind() == "call_expression")
    }

    /// The name a Julia definition binds: `function f(x) … end`,
    /// `f(x) = …`; `None` for `function (x) … end`.
    fn julia_def_name(&self, n: Node) -> Option<String> {
        let call = if n.kind() == "function_definition" {
            let sig = n.named_child(0).filter(|s| s.kind() == "signature")?;
            sig.named_child(0)
                .filter(|c| c.kind() == "call_expression")?
        } else {
            n.named_child(0).filter(|c| c.kind() == "call_expression")?
        };
        let head = call.named_child(0).filter(|h| h.kind() == "identifier")?;
        Some(self.text(head).to_string())
    }

    /// An Elixir `def`/`defp` call.
    fn elixir_def(&self, n: Node) -> bool {
        self.language == "elixir"
            && n.kind() == "call"
            && n.child_by_field_name("target")
                .is_some_and(|t| matches!(self.text(t), "def" | "defp"))
    }

    /// The body of an Elixir `def name(…) do … end` or `def name(…), do: …`.
    fn elixir_body<'t>(&self, def: Node<'t>) -> Option<Node<'t>> {
        let mut c = def.walk();
        let kids: Vec<Node> = def.named_children(&mut c).collect();
        for k in kids {
            if k.kind() == "do_block" {
                return Some(k);
            }
            if k.kind() != "arguments" {
                continue;
            }
            let mut c2 = k.walk();
            let args: Vec<Node> = k.named_children(&mut c2).collect();
            for a in args.into_iter().filter(|a| a.kind() == "keywords") {
                let mut c3 = a.walk();
                let pairs: Vec<Node> = a.named_children(&mut c3).collect();
                for p in pairs {
                    let is_do = p.child_by_field_name("key").is_some_and(|key| {
                        self.text(key).trim().trim_end_matches(':') == "do"
                    });
                    if is_do && let Some(v) = p.child_by_field_name("value") {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    /// Code the walk never enters: another function (its returns are its
    /// own), a type, a Ruby block.
    fn opaque_node(&self, n: Node) -> bool {
        self.is_function(n)
            || TYPE_KINDS.contains(&n.kind())
            || self.language == "ruby" && matches!(n.kind(), "block" | "do_block")
    }

    fn returned_functions(&self, def: Node) -> Option<Vec<Served>> {
        let body = self.body_of(def)?;
        let mut found = Found::default();
        // A Julia `function … end` holds its statements itself.
        let expression = if body.id() == def.id() {
            None
        } else {
            self.expression_body(body)
        };
        if let Some(value) = expression {
            found.values.push(value);
        } else {
            self.walk(body, &mut found);
            if let Some(last) = self.implicit_value(body) {
                found.values.push(last);
            }
        }
        if found.unknown || found.values.is_empty() {
            return None;
        }
        let mut out: Vec<Served> = Vec::new();
        for v in &found.values {
            for s in self.served(*v, &found.functions, 0)? {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        Some(out)
    }

    /// The node holding a definition's statements or expression.
    fn body_of<'t>(&self, def: Node<'t>) -> Option<Node<'t>> {
        if self.elixir_def(def) {
            return self.elixir_body(def);
        }
        if self.language == "julia" {
            return if self.julia_short_def(def) {
                def.named_child(def.named_child_count().saturating_sub(1) as u32)
            } else {
                (def.kind() == "function_definition").then_some(def)
            };
        }
        if let Some(b) = def.child_by_field_name("body") {
            return Some(b);
        }
        // Ruby `def m = expr`, C++ lambdas and a few grammars without a
        // `body` field: the last named child holding statements.
        let mut c = def.walk();
        def.named_children(&mut c)
            .filter(|k| {
                matches!(
                    k.kind(),
                    "block"
                        | "body_statement"
                        | "compound_statement"
                        | "function_body"
                        | "statement_block"
                )
            })
            .last()
    }

    /// An expression body (`(db) => (req, res) => …`, `=> ctx => …`,
    /// Kotlin/Swift `= …`): the value it returns.
    fn expression_body<'t>(&self, body: Node<'t>) -> Option<Node<'t>> {
        match body.kind() {
            // C# `=> expr`, PHP/Dart arrow bodies.
            "arrow_expression_clause" => body.named_child(0),
            "statement_block" | "block" | "compound_statement" | "body_statement"
            | "function_body" | "do_block" | "block_body" | "statements" => {
                // Swift: a body that is one expression returns it
                // (implicit return); any other body says so itself.
                if self.language == "swift" && body.kind() == "function_body" {
                    let stmts = body.named_child(0)?;
                    if stmts.kind() == "statements" && stmts.named_child_count() == 1 {
                        let only = stmts.named_child(0)?;
                        if only.kind() == "lambda_literal" {
                            return Some(only);
                        }
                    }
                }
                None
            }
            // Anything else is the body's one expression: an arrow's or
            // lambda's, Ruby's `def m = expr`, Elixir's `do: expr`.
            _ => Some(body),
        }
    }

    /// Collect returns and function-bound names, never entering another
    /// function or a type.
    fn walk<'t>(&self, body: Node<'t>, found: &mut Found<'t>) {
        let mut stack = vec![body];
        let mut cursor = body.walk();
        while let Some(n) = stack.pop() {
            if n.id() != body.id() && self.opaque_node(n) {
                if let Some(name) = self.defined_name(n) {
                    found
                        .functions
                        .insert(name.clone(), vec![Served::Named(name)]);
                }
                continue;
            }
            if self.is_return(n) {
                match self.returned(n) {
                    Some(v) => found.values.push(v),
                    None => found.unknown = true,
                }
                // A return's value may itself hold a closure: never
                // searched for nested returns.
                continue;
            }
            if let Some((name, value)) = self.binding(n)
                && let Some(served) = self.served(value, &found.functions, 0)
            {
                // A literal bound to a local may be a callable of its own
                // under the local's name (`const h = (req, res) => …`);
                // a wrapped nested function stays what it was.
                let served = if served == [Served::Inline] {
                    vec![Served::Named(name.clone())]
                } else {
                    served
                };
                found.functions.insert(name, served);
            }
            crate::push_named_children(&mut stack, n, &mut cursor);
        }
    }

    /// The name a nested definition binds (`def view`, `function h`,
    /// a C# local function); a literal binds none.
    fn defined_name(&self, n: Node) -> Option<String> {
        if self.language == "julia" {
            return self.julia_def_name(n);
        }
        if !def_kinds(self.language).contains(&n.kind()) {
            return None;
        }
        // Named functions nested in a body are values of the enclosing
        // scope only in some languages: Ruby's nested `def` defines a
        // method, PHP's and Perl's a global.
        if matches!(self.language, "ruby" | "php" | "perl") {
            return None;
        }
        let name = n.child_by_field_name("name")?;
        Some(strip_sigil(self.text(name)).to_string())
    }

    fn is_return(&self, n: Node) -> bool {
        match n.kind() {
            "return_statement" | "return_expression" => true,
            // Ruby's `return x` node.
            "return" => self.language == "ruby",
            // Swift `return x`.
            "control_transfer_statement" => {
                self.text(n).trim_start().starts_with("return")
            }
            _ => false,
        }
    }

    /// The single value a `return` hands back; `None` for a bare return
    /// or several values.
    fn returned<'t>(&self, n: Node<'t>) -> Option<Node<'t>> {
        if let Some(r) = n.child_by_field_name("result") {
            return Some(r);
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n
            .named_children(&mut c)
            .filter(|k| !is_comment(*k))
            .collect();
        let [only] = kids.as_slice() else {
            return None;
        };
        // Go / Lua: `return a` is an expression list; Ruby: argument list.
        if matches!(only.kind(), "expression_list" | "argument_list") {
            let mut c = only.walk();
            let vals: Vec<Node> = only
                .named_children(&mut c)
                .filter(|k| !is_comment(*k))
                .collect();
            return match vals.as_slice() {
                [v] => Some(*v),
                _ => None,
            };
        }
        Some(*only)
    }

    /// The value a body yields without `return`: its last expression,
    /// in the languages where that is the function's value.
    fn implicit_value<'t>(&self, body: Node<'t>) -> Option<Node<'t>> {
        if !matches!(self.language, "rust" | "ruby" | "elixir" | "perl" | "julia") {
            return None;
        }
        let mut c = body.walk();
        let last = body
            .named_children(&mut c)
            .filter(|k| !is_comment(*k) && k.kind() != "signature")
            .last()?;
        match self.language {
            // A trailing expression is a direct child; a statement ends
            // in `;` (`expression_statement`) and yields `()`.
            "rust" => (!last.kind().ends_with("_statement")
                && !last.kind().ends_with("_declaration")
                && !last.kind().ends_with("_item")
                && last.kind() != "return_expression")
                .then_some(last),
            "perl" => {
                let last = if last.kind() == "expression_statement" {
                    last.named_child(0)?
                } else {
                    last
                };
                (last.kind() != "return_expression").then_some(last)
            }
            _ => (!self.is_return(last)).then_some(last),
        }
    }

    /// A local bound to a value: `const h = …`, `h := …`, `h = …`,
    /// `let h = …`, `local h = …`, `my $h = …`.
    fn binding<'t>(&self, n: Node<'t>) -> Option<(String, Node<'t>)> {
        // Julia `h = req -> …`: an assignment with no fields.
        if self.language == "julia" {
            if n.kind() != "assignment" || self.julia_short_def(n) {
                return None;
            }
            let left = n.named_child(0).filter(|l| l.kind() == "identifier")?;
            let right = n.named_child(n.named_child_count().saturating_sub(1) as u32)?;
            return (left.id() != right.id())
                .then(|| (self.text(left).to_string(), right));
        }
        let left = ["name", "left", "pattern", "declarator", "variable"]
            .iter()
            .find_map(|f| n.child_by_field_name(f))?;
        let right = ["value", "right"]
            .iter()
            .find_map(|f| n.child_by_field_name(f))
            .or_else(|| {
                // Perl `my $h = sub {…}`: both sides are `variable`.
                let mut c = n.walk();
                n.children_by_field_name("variable", &mut c).nth(1)
            })
            .or_else(|| {
                // C# `T h = …`: the value is an unnamed child.
                (n.kind() == "variable_declarator")
                    .then(|| {
                        n.named_child(n.named_child_count().saturating_sub(1) as u32)
                    })
                    .flatten()
            })?;
        if left.id() == right.id() {
            return None;
        }
        let name = single_name(self, left)?;
        let value = single_value(right)?;
        Some((name, value))
    }

    /// What `v` serves when it is a function written in the body: a
    /// literal, a name bound to one or to a nested function, a call
    /// handed one, or a conditional choosing between two. `None` when it
    /// is anything else.
    fn served(
        &self,
        v: Node,
        functions: &HashMap<String, Vec<Served>>,
        depth: u8,
    ) -> Option<Vec<Served>> {
        if depth > 4 {
            return None;
        }
        if literal_kinds(self.language).contains(&v.kind()) {
            return Some(vec![Served::Inline]);
        }
        // Julia `function (req) … end` written as the value.
        if self.language == "julia" && v.kind() == "function_definition" {
            return Some(vec![match self.julia_def_name(v) {
                Some(name) => Served::Named(name),
                None => Served::Inline,
            }]);
        }
        if let Some(name) = self.own_member(v) {
            return Some(vec![Served::OwnMember(name)]);
        }
        match v.kind() {
            "parenthesized_expression" | "expression_statement" | "await_expression" => {
                self.served(v.named_child(0)?, functions, depth + 1)
            }
            // A type written over the value: TS `f as F`, `f satisfies
            // F`, `f!`; Swift `f as F`; Rust `f as fn()`.
            "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "type_cast_expression" => {
                self.served(v.named_child(0)?, functions, depth + 1)
            }
            // The type first: TS `<F>f`, C# `(F)f`.
            "type_assertion" | "cast_expression" => {
                let last = v.named_child_count().checked_sub(1)?;
                self.served(v.named_child(last as _)?, functions, depth + 1)
            }
            "identifier" | "variable_name" | "scalar_variable" | "simple_identifier" => {
                functions.get(strip_sigil(self.text(v))).cloned()
            }
            "ternary_expression" | "conditional_expression" => {
                let mut c = v.walk();
                let kids: Vec<Node> = v.named_children(&mut c).collect();
                if kids.len() != 3 {
                    return None;
                }
                let mut out = self.served(kids[1], functions, depth + 1)?;
                out.extend(self.served(kids[2], functions, depth + 1)?);
                Some(out)
            }
            // Ruby `lambda { … }`, `proc do … end`, `Proc.new { … }`.
            "call" if self.language == "ruby" && self.ruby_block_function(v) => {
                Some(vec![Served::Inline])
            }
            "call_expression"
            | "call"
            | "invocation_expression"
            | "function_call_expression"
            | "method_invocation"
            | "function_call" => self
                .call_hands_function(v, functions, depth)
                .or_else(|| self.delegate(v)),
            _ => None,
        }
    }

    /// The receiver name of a Go method or a Python method (a `def`
    /// directly in a class body): what an own-member value is read
    /// through.
    fn receiver_name(&self, def: Node) -> Option<String> {
        match self.language {
            "go" if def.kind() == "method_declaration" => {
                let list = def.child_by_field_name("receiver")?;
                let mut c = list.walk();
                let param = list
                    .named_children(&mut c)
                    .find(|k| k.kind() == "parameter_declaration")?;
                let name = param.child_by_field_name("name")?;
                Some(self.text(name).to_string())
            }
            "python" if def.kind() == "function_definition" => {
                // A decorated method sits in a `decorated_definition`.
                let mut up = def.parent()?;
                if up.kind() == "decorated_definition" {
                    // A static method's first parameter is no receiver.
                    let mut c = up.walk();
                    let is_static = up
                        .named_children(&mut c)
                        .filter(|d| d.kind() == "decorator")
                        .any(|d| self.text(d).trim() == "@staticmethod");
                    if is_static {
                        return None;
                    }
                    up = up.parent()?;
                }
                if up.kind() != "block" || up.parent()?.kind() != "class_definition" {
                    return None;
                }
                let params = def.child_by_field_name("parameters")?;
                let first = params.named_child(0)?;
                (first.kind() == "identifier").then(|| self.text(first).to_string())
            }
            _ => None,
        }
    }

    /// The method a value names on the factory's own receiver or type:
    /// `this.m`, `self.m`, `ctrl.m` (the Go receiver), `this::m`,
    /// `Self::m`, `[$this, 'm']`, `method(:m)`, `&m/2`, or one of those
    /// bound (`this.m.bind(this)`).
    fn own_member(&self, v: Node) -> Option<String> {
        let text: String = self
            .text(v)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let ident = |s: &str| -> Option<String> {
            let ok = !s.is_empty()
                && !s.starts_with(|c: char| c.is_ascii_digit())
                && s.chars().all(|c| c.is_alphanumeric() || c == '_');
            ok.then(|| s.to_string())
        };
        let prefixed = |kinds: &[&str], prefix: &str| -> Option<String> {
            if !kinds.contains(&v.kind()) {
                return None;
            }
            ident(text.strip_prefix(prefix)?)
        };
        match self.language {
            "javascript" | "typescript" => {
                if v.kind() == "call_expression"
                    && let Some(f) = v.child_by_field_name("function")
                    && f.kind() == "member_expression"
                    && f.child_by_field_name("property")
                        .is_some_and(|p| self.text(p) == "bind")
                {
                    return self.own_member(f.child_by_field_name("object")?);
                }
                prefixed(&["member_expression"], "this.")
            }
            "python" | "go" => {
                let receiver = self.receiver.as_deref()?;
                let kinds: &[&str] = if self.language == "go" {
                    &["selector_expression"]
                } else {
                    &["attribute"]
                };
                prefixed(kinds, &format!("{receiver}."))
            }
            "java" => prefixed(&["method_reference"], "this::"),
            "csharp" => prefixed(&["member_access_expression"], "this."),
            "swift" => prefixed(&["navigation_expression"], "self."),
            "rust" => prefixed(&["scoped_identifier"], "Self::"),
            "php" => {
                if v.kind() != "array_creation_expression" {
                    return None;
                }
                let inner = text
                    .strip_prefix('[')
                    .and_then(|t| t.strip_suffix(']'))
                    .or_else(|| {
                        text.strip_prefix("array(")
                            .and_then(|t| t.strip_suffix(')'))
                    })?;
                let rest = inner.strip_prefix("$this,")?;
                let name = rest
                    .strip_prefix('\'')
                    .and_then(|r| r.strip_suffix('\''))
                    .or_else(|| {
                        rest.strip_prefix('"').and_then(|r| r.strip_suffix('"'))
                    })?;
                ident(name)
            }
            "ruby" => {
                if v.kind() != "call" {
                    return None;
                }
                let rest = text
                    .strip_prefix("method(:")
                    .or_else(|| text.strip_prefix("self.method(:"))?;
                ident(rest.strip_suffix(')')?)
            }
            "elixir" => {
                if v.kind() != "unary_operator" {
                    return None;
                }
                let rest = text.strip_prefix('&')?;
                let rest = rest.strip_prefix("__MODULE__.").unwrap_or(rest);
                let (name, arity) = rest.rsplit_once('/')?;
                if arity.is_empty() || !arity.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let name = name.trim_end_matches(['?', '!']);
                ident(name).map(|_| rest.rsplit_once('/').unwrap().0.to_string())
            }
            _ => None,
        }
    }

    /// A call handing no function: the function it calls, by its last
    /// name segment (`single(…)`, `this.make(…)`, `pkg.New(…)`).
    fn delegate(&self, call: Node) -> Option<Vec<Served>> {
        let callee = ["function", "method", "name", "target"]
            .iter()
            .find_map(|f| call.child_by_field_name(f))
            .or_else(|| call.named_child(0))?;
        let text = self.text(callee);
        let text = text.split(['<', '[', '(']).next().unwrap_or("");
        let name = text
            .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '!' || c == '?'))
            .next()
            .unwrap_or("");
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        Some(vec![Served::Delegate {
            name: name.to_string(),
            start: call.start_byte() as u32,
            end: call.end_byte() as u32,
            bare: self.text(callee) == name,
        }])
    }

    /// Ruby's block-taking function constructors.
    fn ruby_block_function(&self, call: Node) -> bool {
        let method = call.child_by_field_name("method").map(|m| self.text(m));
        call.child_by_field_name("block").is_some()
            && match method {
                Some("lambda" | "proc") => call.child_by_field_name("receiver").is_none(),
                Some("new") => call
                    .child_by_field_name("receiver")
                    .is_some_and(|r| self.text(r) == "Proc"),
                _ => false,
            }
    }

    /// A call wrapping a function of the body (`http.HandlerFunc(h)`,
    /// `Box::new(move || …)`, `wraps(f)(inner)`): what its function
    /// arguments serve, when it has any.
    fn call_hands_function(
        &self,
        call: Node,
        functions: &HashMap<String, Vec<Served>>,
        depth: u8,
    ) -> Option<Vec<Served>> {
        let args = call.child_by_field_name("arguments").or_else(|| {
            let mut c = call.walk();
            call.named_children(&mut c)
                .find(|k| matches!(k.kind(), "argument_list" | "arguments"))
        })?;
        let mut c = args.walk();
        let kids: Vec<Node> = args.named_children(&mut c).collect();
        let mut out: Vec<Served> = Vec::new();
        for a in kids {
            let a = if matches!(a.kind(), "argument" | "value_argument") {
                a.named_child(0).unwrap_or(a)
            } else {
                a
            };
            if let Some(s) = self.served(a, functions, depth + 1) {
                out.extend(s);
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

fn is_comment(n: Node) -> bool {
    n.kind().contains("comment")
}

/// `$h`, `@h` → `h`.
fn strip_sigil(s: &str) -> &str {
    s.trim().trim_start_matches(['$', '@', '&', '*'])
}

/// The one name a binding's left side names: `h`, `$h`, `my $h`,
/// `local h`, `h` inside an expression list of one.
fn single_name(reader: &Reader, left: Node) -> Option<String> {
    let mut n = left;
    loop {
        match n.kind() {
            "identifier" | "simple_identifier" | "variable_name" | "scalar_variable"
            | "name" => {
                let s = strip_sigil(reader.text(n));
                return (!s.is_empty()).then(|| s.to_string());
            }
            _ => {
                let mut c = n.walk();
                let kids: Vec<Node> = n
                    .named_children(&mut c)
                    .filter(|k| !is_comment(*k))
                    .collect();
                // `my $h`: the scope keyword is a named child of its own.
                let kids: Vec<Node> =
                    kids.into_iter().filter(|k| k.kind() != "scope").collect();
                let [only] = kids.as_slice() else {
                    return None;
                };
                n = *only;
            }
        }
    }
}

/// The one value a binding's right side holds.
fn single_value(right: Node) -> Option<Node> {
    if matches!(right.kind(), "expression_list") {
        let mut c = right.walk();
        let kids: Vec<Node> = right.named_children(&mut c).collect();
        return match kids.as_slice() {
            [v] => Some(*v),
            _ => None,
        };
    }
    Some(right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PluginRegistry;
    use crate::parser::ParserPool;

    /// Whether the definition named `name` in `src` returns a function.
    fn check(lang: &'static str, path: &str, src: &str, name: &str) -> bool {
        served(lang, path, src, name).is_some_and(|s| s.iter().all(Served::is_function))
    }

    /// What the definition named `name` in `src` returns.
    fn served(
        lang: &'static str,
        path: &str,
        src: &str,
        name: &str,
    ) -> Option<Vec<Served>> {
        let reg = PluginRegistry::with_v1_plugins();
        let pool = ParserPool::new(&reg);
        let path = std::path::Path::new(path);
        let tree = pool
            .parse_file(lang, Some(path), src.as_bytes())
            .unwrap()
            .tree;
        let facts = reg.by_id(lang).unwrap().extract(
            &crate::ExtractCtx::plain(),
            cgg_core::FileId::new(0),
            path,
            &tree,
            src.as_bytes(),
        );
        let def = facts
            .definitions
            .iter()
            .find(|d| d.simple_name == name)
            .unwrap_or_else(|| panic!("no definition {name}"));
        returned_functions(
            lang,
            tree.root_node(),
            src.as_bytes(),
            def.start_byte,
            def.end_byte,
        )
    }

    #[test]
    fn julia_factories() {
        let src = "function mk(db)\n    return req -> lookup(db)\nend\n\
                   mk2(db) = function (req) lookup(db) end\n\
                   function mk3(db)\n    h(req) = lookup(db)\n    h\nend\n\
                   function mk4(db)\n    h = req -> lookup(db)\n    return h\nend\n\
                   function plain(req)\n    lookup(req)\nend\n\
                   function lib()\n    return Genie.Router.params()\nend\n\
                   lookup(x) = x\n";
        for name in ["mk", "mk2", "mk3", "mk4"] {
            assert!(
                check("julia", "a.jl", src, name),
                "{name} returns a function"
            );
        }
        for name in ["plain", "lib", "lookup"] {
            assert!(!check("julia", "a.jl", src, name), "{name} does not");
        }
        assert_eq!(
            served("julia", "a.jl", src, "mk3"),
            Some(vec![Served::Named("h".into())])
        );
    }

    #[test]
    fn served_names_the_returned_function() {
        let js = "function run() { return (req, res) => {}; }\n\
                  function mk() { const h = (req, res) => {}; return h; }\n\
                  function inner() { function h(req, res) {} return wrap(h); }\n\
                  function cond(a) { function x() {} return a ? x : (r) => 1; }\n";
        assert_eq!(
            served("javascript", "a.js", js, "run"),
            Some(vec![Served::Inline])
        );
        assert_eq!(
            served("javascript", "a.js", js, "mk"),
            Some(vec![Served::Named("h".into())])
        );
        assert_eq!(
            served("javascript", "a.js", js, "inner"),
            Some(vec![Served::Named("h".into())])
        );
        assert_eq!(
            served("javascript", "a.js", js, "cond"),
            Some(vec![Served::Named("x".into()), Served::Inline])
        );
        let ts = "function traced<F>(name: string, h: F): F {\n\
                  \x20 return trace({ name })(function inner(this: any) { return 1; } as F);\n}\n\
                  function sat() { const h = ((r: R) => 1) satisfies H; return h!; }\n\
                  function cast<F>(f: F): F { return f as F; }\n";
        assert_eq!(
            served("typescript", "a.ts", ts, "traced"),
            Some(vec![Served::Inline])
        );
        assert_eq!(
            served("typescript", "a.ts", ts, "sat"),
            Some(vec![Served::Named("h".into())])
        );
        assert_eq!(served("typescript", "a.ts", ts, "cast"), None);
        let go = "package main\n\nfunc mk(ref string) H {\n\treturn func(w W, r *R) error { return nil }\n}\n\n\
                  func (c *C) Handle() H {\n\treturn mk(\"x\")\n}\n\n\
                  func lib() H {\n\treturn binding.Bind(F{})\n}\n";
        let at = go.find("mk(\"x\")").unwrap() as u32;
        assert_eq!(
            served("go", "a.go", go, "Handle"),
            Some(vec![Served::Delegate {
                name: "mk".into(),
                start: at,
                end: at + 7,
                bare: true,
            }])
        );
        assert!(matches!(
            served("go", "a.go", go, "lib").as_deref(),
            Some([Served::Delegate { name, .. }]) if name == "Bind"
        ));
        assert!(!check("go", "a.go", go, "lib"));
        let py = "def make():\n    def view():\n        return 1\n    return view\n";
        assert_eq!(
            served("python", "a.py", py, "make"),
            Some(vec![Served::Named("view".into())])
        );
    }

    /// A method of the factory's own receiver taken as a value is an
    /// `OwnMember` for the driver to find; a method of any other value,
    /// or a field read through another name, is not.
    #[test]
    fn own_members_are_named_for_the_driver() {
        let own = |s: &str| Some(vec![Served::OwnMember(s.into())]);
        let go = "package v1\n\nfunc (ctrl *C) HandleGet() H {\n\treturn ctrl.handleX\n}\n\n\
                  func (ctrl *C) Other(o *O) H {\n\treturn o.handleX\n}\n\n\
                  func Free(ctrl *C) H {\n\treturn ctrl.handleX\n}\n";
        assert_eq!(served("go", "a.go", go, "HandleGet"), own("handleX"));
        assert_eq!(served("go", "a.go", go, "Other"), None);
        assert_eq!(served("go", "a.go", go, "Free"), None);
        let js = "class C {\n  a() { return this.handle; }\n  b() { return this.handle.bind(this); }\n  \
                  c() { return other.handle; }\n  d() { return this.handlers[0]; }\n}\n";
        assert_eq!(served("javascript", "a.js", js, "a"), own("handle"));
        assert_eq!(served("javascript", "a.js", js, "b"), own("handle"));
        assert_eq!(served("javascript", "a.js", js, "c"), None);
        assert_eq!(served("javascript", "a.js", js, "d"), None);
        let ts = "class C { a(): H { return this.handle; } }\n";
        assert_eq!(served("typescript", "a.ts", ts, "a"), own("handle"));
        let py = "class V:\n    def as_view(this):\n        return this.dispatch\n\
                  \x20   @staticmethod\n    def st(other):\n        return other.dispatch\n\
                  def free(self):\n    return self.dispatch\n";
        assert_eq!(served("python", "a.py", py, "as_view"), own("dispatch"));
        assert_eq!(served("python", "a.py", py, "st"), None);
        assert_eq!(served("python", "a.py", py, "free"), None);
        let java = "class A { Handler m2() { return this::handle; } Handler m3() { return o::handle; } }\n";
        assert_eq!(served("java", "A.java", java, "m2"), own("handle"));
        assert_eq!(served("java", "A.java", java, "m3"), None);
        let cs = "class A { RequestDelegate M() { return this.Handle; } }\n";
        assert_eq!(served("csharp", "a.cs", cs, "M"), own("Handle"));
        let swift = "class A { func make() -> (R) -> S { return self.handle } }\n";
        assert_eq!(served("swift", "a.swift", swift, "make"), own("handle"));
        let rust = "impl S { fn make() -> fn(R) -> T { Self::handle } }\n";
        assert_eq!(served("rust", "a.rs", rust, "make"), own("handle"));
        let php = "<?php\nclass A { function make() { return [$this, 'handle']; } }\n";
        assert_eq!(served("php", "a.php", php, "make"), own("handle"));
        let rb = "class A\n  def make\n    method(:handle)\n  end\nend\n";
        assert_eq!(served("ruby", "a.rb", rb, "make"), own("handle"));
        let ex = "defmodule A do\n  def make(x), do: &handle/2\nend\n";
        assert_eq!(served("elixir", "a.ex", ex, "make"), own("handle"));
        let lua = "local M = {}\nfunction M:make() return self.handle end\n";
        assert_eq!(served("lua", "a.lua", lua, "make"), None);
    }

    #[test]
    fn javascript_factories() {
        let src = "function run() { return (req, res) => { res.send(1); }; }\n\
                   const mk = (db) => (req, res) => res.send(db);\n\
                   const mk2 = (db) => { const h = function (req, res) {}; return h; };\n\
                   function w() { return asyncHandler(async (req, res) => {}); }\n\
                   function inner() { function h(req, res) {} return h; }\n\
                   function cond(a) { return a ? (r) => 1 : function (r) {}; }\n\
                   function plain(req, res) { res.send(1); }\n\
                   function lib() { return passport.authenticate('x'); }\n\
                   function ref() { return plain; }\n\
                   function mixed(a) { if (a) return; return (r) => 1; }\n\
                   function nested() { const f = () => { return 1; }; return 2; }\n";
        for name in ["run", "mk", "mk2", "w", "inner", "cond"] {
            assert!(
                check("javascript", "a.js", src, name),
                "{name} returns a function"
            );
        }
        for name in ["plain", "lib", "ref", "mixed", "nested"] {
            assert!(!check("javascript", "a.js", src, name), "{name} does not");
        }
    }

    #[test]
    fn typescript_method_factory() {
        let src = "class C { handler(): Handler { return async (req, res) => {}; }\n\
                   other(): number { return 1; } }\n";
        assert!(check("typescript", "a.ts", src, "handler"));
        assert!(!check("typescript", "a.ts", src, "other"));
    }

    #[test]
    fn python_factories() {
        let src = "def make_view(x):\n    def view(request):\n        return x\n    return view\n\
                   def mk2():\n    return lambda r: r\n\
                   def wrapped(f):\n    def inner(r):\n        return f(r)\n    return wraps(f)(inner)\n\
                   def partial_view():\n    return functools.partial(view_func, 1)\n\
                   def plain(request):\n    return render(request)\n\
                   def bare():\n    return\n";
        for name in ["make_view", "mk2", "wrapped"] {
            assert!(
                check("python", "a.py", src, name),
                "{name} returns a function"
            );
        }
        for name in ["partial_view", "plain", "bare"] {
            assert!(!check("python", "a.py", src, name), "{name} does not");
        }
    }

    #[test]
    fn go_factories() {
        let src = "package main\n\
                   func makeHandler(db *DB) http.HandlerFunc { return func(w http.ResponseWriter, r *http.Request) {} }\n\
                   func (s *server) handleX() http.Handler { h := func(w W, r R) {}; return http.HandlerFunc(h) }\n\
                   func bind(o interface{}) macaron.Handler { return binding.BindIgnErr(o) }\n\
                   func newHandler(s *S) *handler { return &handler{s: s} }\n\
                   func two() (http.HandlerFunc, error) { return func(w W, r R) {}, nil }\n";
        assert!(check("go", "a.go", src, "makeHandler"));
        assert!(check("go", "a.go", src, "handleX"));
        for name in ["bind", "newHandler", "two"] {
            assert!(!check("go", "a.go", src, name), "{name} does not");
        }
    }

    #[test]
    fn rust_factories() {
        let src = "fn make(s: S) -> impl Fn(R) -> T { move |r| { s.go(r) } }\n\
                   fn make2(s: S) -> Box<dyn Fn()> { return Box::new(move || s.go()); }\n\
                   fn make3() -> fn(R) -> T { fn inner(r: R) -> T { todo!() } inner }\n\
                   fn plain(r: R) -> T { handle(r) }\n\
                   fn unit() { let f = || 1; }\n";
        for name in ["make", "make2", "make3"] {
            assert!(
                check("rust", "a.rs", src, name),
                "{name} returns a function"
            );
        }
        for name in ["plain", "unit"] {
            assert!(!check("rust", "a.rs", src, name), "{name} does not");
        }
    }

    #[test]
    fn ruby_factories() {
        let src = "def make_handler(db)\n  ->(env) { [200, {}, [db]] }\nend\n\
                   def mk2\n  lambda { |env| env }\nend\n\
                   def mk3\n  proc do |env| env end\nend\n\
                   def mk4\n  h = lambda { |env| env }\n  h\nend\n\
                   def plain\n  render :index\nend\n\
                   def each_ret\n  items.each { |i| return i }\n  nil\nend\n";
        for name in ["make_handler", "mk2", "mk3", "mk4"] {
            assert!(
                check("ruby", "a.rb", src, name),
                "{name} returns a function"
            );
        }
        for name in ["plain", "each_ret"] {
            assert!(!check("ruby", "a.rb", src, name), "{name} does not");
        }
    }

    #[test]
    fn php_factories() {
        let src = "<?php\nfunction makeHandler($db) { return function ($req, $res) use ($db) { return $res; }; }\n\
                   function mk2() { return fn($r) => $r; }\n\
                   function mk3() { $h = function ($r) { return $r; }; return $h; }\n\
                   function plain($r) { return $r; }\n";
        for name in ["makeHandler", "mk2", "mk3"] {
            assert!(
                check("php", "a.php", src, name),
                "{name} returns a function"
            );
        }
        assert!(!check("php", "a.php", src, "plain"));
    }

    #[test]
    fn java_factories() {
        let src = "class A { static Handler make(Db db) { return ctx -> { ctx.result(\"x\"); }; }\n\
                   Handler m2() { return this::handle; }\n\
                   Route m3() { return new Route() { public Object handle(Request q, Response r) { return null; } }; }\n\
                   void handle(Context c) {} }\n";
        assert!(check("java", "A.java", src, "make"));
        assert!(!check("java", "A.java", src, "m2"));
        assert!(!check("java", "A.java", src, "m3"));
    }

    #[test]
    fn csharp_factories() {
        let src = "class A { static Func<int,int> Make(Db db) => (int x) => x;\n\
                   static RequestDelegate M2() { return async ctx => { }; }\n\
                   static Delegate M3() { return delegate (int x) { return x; }; }\n\
                   static RequestDelegate M4() { RequestDelegate h = ctx => Task.CompletedTask; return h; }\n\
                   static int Plain() { return 1; } }\n";
        for name in ["Make", "M2", "M3", "M4"] {
            assert!(
                check("csharp", "a.cs", src, name),
                "{name} returns a function"
            );
        }
        assert!(!check("csharp", "a.cs", src, "Plain"));
    }

    #[test]
    fn swift_lua_elixir_cpp_perl_factories() {
        let swift = "func makeHandler() -> (Request) -> Response { return { req in Response() } }\n\
                     func plain(req: Request) -> Response { return Response() }\n";
        assert!(check("swift", "a.swift", swift, "makeHandler"));
        assert!(!check("swift", "a.swift", swift, "plain"));

        let lua = "local function make(db) return function(self) return db end end\n\
                   local function plain(x) return x end\n";
        assert!(check("lua", "a.lua", lua, "make"));
        assert!(!check("lua", "a.lua", lua, "plain"));

        let ex = "defmodule A do\n  def make(x), do: fn conn -> conn end\n  def mk2(x) do\n    fn conn -> conn end\n  end\n  def plain(conn), do: conn\nend\n";
        assert!(check("elixir", "a.ex", ex, "make"));
        assert!(check("elixir", "a.ex", ex, "mk2"));
        assert!(!check("elixir", "a.ex", ex, "plain"));

        let cpp = "auto make(Db& db) { return [&db](const Req& q, Res& r) { r.set(db); }; }\n\
                   std::function<void()> mk2() { auto h = [](){}; return h; }\n\
                   int plain() { return 1; }\n";
        assert!(check("cpp", "a.cpp", cpp, "make"));
        assert!(check("cpp", "a.cpp", cpp, "mk2"));
        assert!(!check("cpp", "a.cpp", cpp, "plain"));

        let pl = "sub make_handler { my $db = shift; return sub { my $c = shift; }; }\n\
                  sub mk2 { sub { 1 } }\n\
                  sub mk3 { my $h = sub { 1 }; return $h; }\n\
                  sub plain { my $c = shift; return $c->render; }\n";
        for name in ["make_handler", "mk2", "mk3"] {
            assert!(check("perl", "a.pl", pl, name), "{name} returns a function");
        }
        assert!(!check("perl", "a.pl", pl, "plain"));
    }
}
