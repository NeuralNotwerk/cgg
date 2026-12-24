//! Receiver bindings for `--externals`: every place a name is bound to a
//! value or given a declared type, so the externals pass can follow a
//! call's receiver back to the library call or type it holds
//! (`conn = psycopg2.connect(…)`, `self._c = httpx.AsyncClient()`,
//! `private val ok = OkHttpClient()`, a struct field `c *redis.Client`).
//!
//! Recorded only when the run asks for externals, into
//! `FileFacts::receiver_bindings`; no resolver reads it, so it cannot
//! change an in-tree edge. The walk records the bindings it understands
//! and, for a binding it does not (a destructuring, a compound
//! assignment, a loop variable), the names it binds with no value, so the
//! pass sees that the name is bound more than once and follows nothing.
//!
//! Targets are keyed one way for every language: a plain name as written
//! (PHP's `$` dropped), and `this.x` for a member of the enclosing type,
//! whether the source writes `self.x`, `this.x`, `@x`, `$this->x` or
//! declares the field in a class body, with the type's simple name in
//! `owner`.

use cgg_core::ReceiverBinding;
use tree_sitter::{Node, Tree};

/// The languages this walk records bindings for. Others have no method
/// receivers to follow (Elixir, Erlang, Haskell, OCaml, F#, Clojure,
/// Julia, R call a module's function by its name) or attribute through
/// headers and namespace paths rather than import bindings (C, C++).
pub const BINDING_LANGS: &[&str] = &[
    "python",
    "javascript",
    "typescript",
    "go",
    "java",
    "groovy",
    "csharp",
    "kotlin",
    "scala",
    "swift",
    "dart",
    "php",
    "ruby",
    "rust",
    "lua",
];

/// A value longer than this is not a receiver chain worth following.
const MAX_VALUE: usize = 240;

/// One binding statement, before normalization.
struct Raw<'t> {
    target: Node<'t>,
    value: Option<Node<'t>>,
    ty: Option<Node<'t>>,
    decl: bool,
    /// Always a member of the enclosing type (a field declaration, a
    /// promoted constructor parameter), whatever frame it sits in.
    member: bool,
    /// Rebinds the target without a value to follow (`+=`, `for x in`).
    opaque: bool,
    /// The type a forced member belongs to, when the frame does not say
    /// (a Go or Rust struct field).
    owner: Option<String>,
    /// A context manager's target (`with E as x`): the value is what
    /// `E.__enter__()` (`__aenter__` for `async with`) returns, written so.
    enter: Option<&'static str>,
    /// The operator of an augmented assignment (`/` of `p /= "x"`).
    augmented: Option<String>,
    /// What calling the member gives, not what it holds: keyed `this.m()`.
    result: bool,
}

impl<'t> Raw<'t> {
    fn new(target: Node<'t>) -> Self {
        Raw {
            target,
            value: None,
            ty: None,
            decl: false,
            member: false,
            opaque: false,
            owner: None,
            enter: None,
            augmented: None,
            result: false,
        }
    }
}

#[derive(Clone)]
enum Frame {
    Class(String),
    Function,
}

/// Collect the bindings of one parsed file.
pub fn collect(lang: &str, tree: &Tree, src: &[u8]) -> Vec<ReceiverBinding> {
    if !BINDING_LANGS.contains(&lang) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut frames: Vec<(Node<'_>, Frame)> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let mut raws: Vec<Raw<'_>> = Vec::new();
        statement(lang, node, src, &frames, &mut raws);
        for raw in raws {
            emit(lang, raw, node, src, &frames, &mut out);
        }
        if cursor.goto_first_child() {
            if let Some(f) = frame_of(lang, node, src) {
                if let Some(value) = this_scope(lang, node, src, &frames, &f) {
                    out.push(ReceiverBinding {
                        target: "this".to_string(),
                        value: value.to_string(),
                        line: node.start_position().row as u32 + 1,
                        byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        ..Default::default()
                    });
                }
                frames.push((node, f));
            }
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.sort_by_key(|b| (b.byte, b.end_byte));
                return out;
            }
            let parent = cursor.node();
            if frames.last().is_some_and(|(n, _)| *n == parent) {
                frames.pop();
            }
        }
    }
}

/// JS/TS: the frames inside a class whose `this` is not that class's
/// object: a plain function's (`function`, unless `.bind(this)` follows
/// it), an object literal's method's, and a class nested in one, which
/// has its own again (`class`).
fn this_scope(
    lang: &str,
    n: Node<'_>,
    src: &[u8],
    frames: &[(Node<'_>, Frame)],
    frame: &Frame,
) -> Option<&'static str> {
    if !matches!(lang, "javascript" | "typescript")
        || !frames.iter().any(|(_, f)| matches!(f, Frame::Class(_)))
    {
        return None;
    }
    if matches!(frame, Frame::Class(_)) {
        return Some("class");
    }
    rebinds_this(n, src).then_some("function")
}

/// JS/TS: whether `n` is a function whose `this` is not the one around it:
/// a plain function (unless `.bind(this)` follows it), or an object
/// literal's method.
pub(crate) fn rebinds_this(n: Node<'_>, src: &[u8]) -> bool {
    let Some(parent) = n.parent() else {
        return false;
    };
    match n.kind() {
        "function_declaration"
        | "function_expression"
        | "function"
        | "generator_function_declaration"
        | "generator_function" => {
            !(parent.kind() == "member_expression"
                && parent
                    .child_by_field_name("property")
                    .is_some_and(|p| text(p, src) == "bind"))
        }
        "method_definition" => parent.kind() == "object",
        _ => false,
    }
}

fn text<'s>(n: Node<'_>, src: &'s [u8]) -> &'s str {
    n.utf8_text(src).unwrap_or("")
}

/// The frame a node opens, if any.
fn frame_of(lang: &str, n: Node<'_>, src: &[u8]) -> Option<Frame> {
    let k = n.kind();
    // A top-level `object` the grammar read as an expression: its body is
    // the object's, not a lambda's.
    if lang == "kotlin" {
        let object = |n| crate::plugins::kotlin::misparsed_object(n, src);
        if let Some((name, _)) = object(n) {
            return Some(Frame::Class(name));
        }
        if k == "lambda_literal" && n.parent().and_then(object).is_some() {
            return None;
        }
    }
    let class = match lang {
        "python" => k == "class_definition",
        "javascript" | "typescript" => matches!(
            k,
            "class_declaration" | "class" | "abstract_class_declaration"
        ),
        "java" | "groovy" => matches!(
            k,
            "class_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "interface_declaration"
        ),
        "csharp" => matches!(
            k,
            "class_declaration"
                | "struct_declaration"
                | "record_declaration"
                | "interface_declaration"
        ),
        "kotlin" => matches!(k, "class_declaration" | "object_declaration"),
        "scala" => matches!(
            k,
            "class_definition" | "object_definition" | "trait_definition"
        ),
        "swift" => matches!(k, "class_declaration" | "protocol_declaration"),
        "dart" => matches!(
            k,
            "class_declaration" | "class_definition" | "mixin_declaration"
        ),
        "php" => matches!(
            k,
            "class_declaration" | "trait_declaration" | "interface_declaration"
        ),
        "ruby" => matches!(k, "class" | "module"),
        "rust" => k == "impl_item",
        _ => false,
    };
    if class {
        return Some(Frame::Class(class_name(lang, n, src)));
    }
    let function = match lang {
        "python" => matches!(k, "function_definition" | "lambda"),
        "javascript" | "typescript" => matches!(
            k,
            "function_declaration"
                | "function_expression"
                | "function"
                | "arrow_function"
                | "method_definition"
                | "generator_function_declaration"
                | "generator_function"
                | "class_static_block"
        ),
        "go" => matches!(
            k,
            "function_declaration" | "method_declaration" | "func_literal"
        ),
        "java" | "groovy" => matches!(
            k,
            "method_declaration"
                | "constructor_declaration"
                | "lambda_expression"
                | "closure"
                | "static_initializer"
                | "compact_constructor_declaration"
        ),
        "csharp" => matches!(
            k,
            "method_declaration"
                | "constructor_declaration"
                | "local_function_statement"
                | "lambda_expression"
                | "anonymous_method_expression"
                | "accessor_declaration"
                | "operator_declaration"
        ),
        "kotlin" => matches!(
            k,
            "function_declaration"
                | "lambda_literal"
                | "anonymous_function"
                | "secondary_constructor"
                | "getter"
                | "setter"
        ),
        "scala" => matches!(k, "function_definition" | "lambda_expression"),
        "swift" => matches!(
            k,
            "function_declaration"
                | "lambda_literal"
                | "init_declaration"
                | "deinit_declaration"
                | "computed_property"
                | "subscript_declaration"
        ),
        "dart" => matches!(
            k,
            "function_body" | "function_expression" | "function_expression_body"
        ),
        "php" => matches!(
            k,
            "function_definition"
                | "method_declaration"
                | "anonymous_function_creation_expression"
                | "anonymous_function"
                | "arrow_function"
        ),
        "ruby" => matches!(
            k,
            "method" | "singleton_method" | "block" | "do_block" | "lambda"
        ),
        "rust" => matches!(k, "function_item" | "closure_expression"),
        "lua" => matches!(k, "function_declaration" | "function_definition"),
        _ => false,
    };
    function.then_some(Frame::Function)
}

/// The simple name of a class-like node.
fn class_name(lang: &str, n: Node<'_>, src: &[u8]) -> String {
    let named = if lang == "rust" {
        n.child_by_field_name("type")
    } else {
        n.child_by_field_name("name")
    };
    let named = named.or_else(|| {
        let mut c = n.walk();
        n.named_children(&mut c).find(|ch| {
            matches!(
                ch.kind(),
                "type_identifier"
                    | "identifier"
                    | "simple_identifier"
                    | "constant"
                    | "name"
            )
        })
    });
    let t = named.map(|x| text(x, src)).unwrap_or("");
    simple_type_name(t)
}

/// `a::b::Foo<T>` → `Foo`; `Foo[T]` → `Foo`.
fn simple_type_name(t: &str) -> String {
    let t = t.split(['<', '[', '(']).next().unwrap_or("").trim();
    t.rsplit(['.', ':', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Kotlin: `E` of `by lazy { E }`, a lambda of that one expression.
fn lazy_value<'t>(delegate: Node<'t>, src: &[u8]) -> Option<Node<'t>> {
    let call = first_kind(delegate, "call_expression")?;
    if text(call.child(0)?, src) != "lazy" {
        return None;
    }
    let lambda = first_kind(first_kind(call, "call_suffix")?, "annotated_lambda")?;
    let body = first_kind(first_kind(lambda, "lambda_literal")?, "statements")?;
    let mut c = body.walk();
    let mut of = body
        .named_children(&mut c)
        .filter(|n| !n.kind().ends_with("comment"));
    let value = of.next()?;
    of.next().is_none().then_some(value)
}

/// The binding statements `n` makes, as raw parts.
fn statement<'t>(
    lang: &str,
    n: Node<'t>,
    src: &[u8],
    frames: &[(Node<'t>, Frame)],
    out: &mut Vec<Raw<'t>>,
) {
    let field = |name: &str| n.child_by_field_name(name);
    let k = n.kind();
    match (lang, k) {
        ("python", "assignment") => {
            let Some(left) = field("left") else { return };
            let mut r = Raw::new(left);
            r.value = field("right");
            r.ty = field("type");
            r.decl = r.ty.is_some();
            out.push(r);
        }
        ("python", "as_pattern") => {
            // `with E as x:` / `async with E as x:` binds `x` to what the
            // context manager's `__enter__`/`__aenter__` returns.
            let Some(item) = n.parent().filter(|p| p.kind() == "with_item") else {
                return;
            };
            let stmt = item
                .parent()
                .filter(|p| p.kind() == "with_clause")
                .and_then(|p| p.parent())
                .filter(|p| p.kind() == "with_statement");
            let Some(stmt) = stmt else { return };
            let is_async = stmt.child(0).is_some_and(|c| c.kind() == "async");
            let (Some(value), Some(alias)) = (n.named_child(0), field("alias")) else {
                return;
            };
            let target = alias.named_child(0).unwrap_or(alias);
            let mut r = Raw::new(target);
            if target.kind() == "identifier" {
                r.value = Some(value);
                r.enter = Some(if is_async { "__aenter__" } else { "__enter__" });
            } else {
                r.opaque = true;
            }
            out.push(r);
        }
        ("python", "augmented_assignment") => {
            // `p /= "x"` binds what `p / "x"` gives.
            let (Some(left), Some(op)) = (field("left"), field("operator")) else {
                return;
            };
            let mut r = Raw::new(left);
            r.value = field("right");
            r.augmented = Some(text(op, src).trim_end_matches('=').to_string());
            out.push(r);
        }
        ("javascript" | "typescript", "augmented_assignment_expression")
        | ("php", "augmented_assignment_expression")
        | ("rust", "compound_assignment_expr") => {
            if let Some(left) = field("left") {
                let mut r = Raw::new(left);
                r.opaque = true;
                out.push(r);
            }
        }
        ("javascript" | "typescript", "variable_declarator") => {
            let Some(name) = field("name") else { return };
            let mut r = Raw::new(name);
            r.value = field("value");
            r.ty = field("type");
            r.decl = true;
            out.push(r);
        }
        ("javascript" | "typescript", "assignment_expression")
        | ("rust", "assignment_expression")
        | ("scala", "assignment_expression") => {
            let Some(left) = field("left") else { return };
            let mut r = Raw::new(left);
            r.value = field("right");
            out.push(r);
        }
        ("javascript" | "typescript", "public_field_definition" | "field_definition") => {
            let Some(name) = field("name").or_else(|| field("property")) else {
                return;
            };
            let mut r = Raw::new(name);
            r.value = field("value");
            r.ty = field("type");
            r.decl = true;
            r.member = true;
            out.push(r);
            // `hub = (): Hub => …`: a method in all but form.
            if let Some(f) = field("value").filter(|v| v.kind() == "arrow_function") {
                out.extend(ts_result(name, f, src));
            }
        }
        ("typescript", "method_definition" | "abstract_method_signature") => {
            let Some(name) = field("name") else { return };
            if !matches!(frames.last(), Some((_, Frame::Class(_)))) {
                return;
            }
            let Some(mut r) = ts_result(name, n, src) else {
                return;
            };
            // A getter's type is what reading the member gives.
            let mut c = n.walk();
            if n.children(&mut c).any(|ch| ch.kind() == "get") {
                r.result = false;
            }
            out.push(r);
        }
        ("typescript", "required_parameter" | "optional_parameter") => {
            // A constructor parameter property (`constructor(private s:
            // Svc)`) is a field of the class.
            let mut c = n.walk();
            let property = n.children(&mut c).any(|ch| {
                ch.kind() == "accessibility_modifier"
                    || ch.kind() == "override_modifier"
                    || text(ch, src) == "readonly"
            });
            let in_constructor = n.parent().and_then(|p| p.parent()).is_some_and(|m| {
                m.kind() == "method_definition"
                    && m.child_by_field_name("name")
                        .is_some_and(|x| text(x, src) == "constructor")
            });
            if property
                && in_constructor
                && let Some(p) = field("pattern")
            {
                let mut r = Raw::new(p);
                r.ty = field("type");
                r.decl = true;
                r.member = true;
                out.push(r);
            }
        }
        ("go", "short_var_declaration") | ("go", "assignment_statement") => {
            let (Some(left), right) = (field("left"), field("right")) else {
                return;
            };
            let decl = k == "short_var_declaration";
            let op = between(n, left, right, src);
            let single = left.named_child_count() == 1
                && right.is_some_and(|r| r.named_child_count() == 1);
            if single && (decl || op == "=") {
                let mut r = Raw::new(left.named_child(0).unwrap_or(left));
                r.value = right.and_then(|x| x.named_child(0));
                r.decl = decl;
                out.push(r);
            } else {
                let mut c = left.walk();
                for t in left.named_children(&mut c) {
                    let mut r = Raw::new(t);
                    r.opaque = true;
                    r.decl = decl;
                    out.push(r);
                }
            }
        }
        ("go", "var_spec") => {
            let mut c = n.walk();
            let names: Vec<Node<'_>> = n.children_by_field_name("name", &mut c).collect();
            let value = field("value");
            let single =
                names.len() == 1 && value.is_none_or(|v| v.named_child_count() == 1);
            for name in names {
                let mut r = Raw::new(name);
                r.decl = true;
                r.ty = field("type");
                if single {
                    r.value = value.and_then(|v| v.named_child(0));
                } else if value.is_some() {
                    r.opaque = true;
                }
                out.push(r);
            }
        }
        ("go", "field_declaration") => {
            // A struct field: `c *redis.Client` in `type Store struct`.
            let owner = n
                .parent()
                .filter(|p| p.kind() == "field_declaration_list")
                .and_then(|p| p.parent())
                .filter(|p| p.kind() == "struct_type")
                .and_then(|p| p.parent())
                .filter(|p| p.kind() == "type_spec")
                .and_then(|p| p.child_by_field_name("name"))
                .map(|x| text(x, src).to_string());
            let Some(owner) = owner else { return };
            let mut c = n.walk();
            for name in n.children_by_field_name("name", &mut c) {
                let mut r = Raw::new(name);
                r.ty = field("type");
                r.decl = true;
                r.member = true;
                r.owner = Some(owner.clone());
                out.push(r);
            }
        }
        ("java", "local_variable_declaration" | "field_declaration")
        | ("groovy", "local_variable_declaration" | "field_declaration") => {
            let ty = field("type");
            let member = k == "field_declaration";
            if lang == "groovy"
                && let Some(name) = field("name")
            {
                let mut r = Raw::new(name);
                r.value = field("value");
                r.ty = ty;
                r.decl = true;
                r.member = member;
                out.push(r);
                return;
            }
            let mut c = n.walk();
            for d in n.named_children(&mut c) {
                if d.kind() != "variable_declarator" {
                    continue;
                }
                let Some(name) = d.child_by_field_name("name") else {
                    continue;
                };
                let mut r = Raw::new(name);
                r.value = d.child_by_field_name("value");
                r.ty = ty;
                r.decl = true;
                r.member = member;
                out.push(r);
            }
        }
        ("java", "resource") => {
            if let Some(name) = field("name") {
                let mut r = Raw::new(name);
                r.value = field("value");
                r.ty = field("type");
                r.decl = true;
                out.push(r);
            }
        }
        ("java" | "groovy", "enhanced_for_statement") => {
            if let Some(name) = field("name") {
                let mut r = Raw::new(name);
                r.opaque = true;
                r.decl = true;
                out.push(r);
            }
        }
        ("java" | "groovy" | "csharp" | "php" | "dart", "assignment_expression") => {
            let (Some(left), Some(right)) = (field("left"), field("right")) else {
                return;
            };
            let mut r = Raw::new(left);
            if between(n, left, Some(right), src) == "=" {
                r.value = Some(right);
            } else {
                r.opaque = true;
            }
            out.push(r);
        }
        ("csharp", "variable_declaration") => {
            let member = n.parent().is_some_and(|p| p.kind() == "field_declaration");
            let ty = field("type");
            let mut c = n.walk();
            for d in n.named_children(&mut c) {
                if d.kind() != "variable_declarator" {
                    continue;
                }
                let Some(name) = d.child_by_field_name("name") else {
                    continue;
                };
                let mut r = Raw::new(name);
                let mut dc = d.walk();
                r.value = d.named_children(&mut dc).find(|v| {
                    v.id() != name.id()
                        && !matches!(
                            v.kind(),
                            "bracketed_argument_list" | "tuple_pattern"
                        )
                });
                r.ty = ty.filter(|t| t.kind() != "implicit_type");
                r.decl = true;
                r.member = member;
                out.push(r);
            }
        }
        ("csharp", "property_declaration") => {
            if let Some(name) = field("name") {
                let mut r = Raw::new(name);
                r.ty = field("type");
                r.value = field("value");
                r.decl = true;
                r.member = true;
                out.push(r);
            }
        }
        ("csharp", "foreach_statement") => {
            if let Some(left) = field("left") {
                let mut r = Raw::new(left);
                r.opaque = true;
                r.decl = true;
                out.push(r);
            }
        }
        ("kotlin", "property_declaration") => {
            let mut c = n.walk();
            let kids: Vec<Node<'_>> = n.children(&mut c).collect();
            let Some(var) = kids.iter().find(|ch| ch.kind() == "variable_declaration")
            else {
                // `val (a, b) = …`
                if let Some(multi) = kids
                    .iter()
                    .find(|ch| ch.kind() == "multi_variable_declaration")
                {
                    let mut mc = multi.walk();
                    for v in multi.named_children(&mut mc) {
                        if let Some(id) = first_kind(v, "simple_identifier") {
                            let mut r = Raw::new(id);
                            r.opaque = true;
                            r.decl = true;
                            out.push(r);
                        }
                    }
                }
                return;
            };
            let Some(id) = first_kind(*var, "simple_identifier") else {
                return;
            };
            let mut r = Raw::new(id);
            let mut vc = var.walk();
            r.ty = var
                .named_children(&mut vc)
                .find(|t| t.kind() != "simple_identifier");
            r.decl = true;
            // The value follows `=`; a delegated property has none to
            // follow, but for `by lazy { E }`, which holds `E`.
            let eq = kids.iter().position(|ch| ch.kind() == "=");
            r.value =
                eq.and_then(|i| kids[i + 1..].iter().find(|ch| ch.is_named()).copied());
            if let Some(by) = kids.iter().find(|ch| ch.kind() == "property_delegate") {
                r.value = lazy_value(*by, src);
                r.opaque = r.value.is_none();
            }
            out.push(r);
        }
        ("kotlin", "class_parameter") => {
            // `class A(private val http: HttpClient)`: a property.
            let mut c = n.walk();
            let kids: Vec<Node<'_>> = n.children(&mut c).collect();
            if !kids.iter().any(|ch| ch.kind() == "binding_pattern_kind") {
                return;
            }
            let Some(id) = kids.iter().find(|ch| ch.kind() == "simple_identifier") else {
                return;
            };
            let mut r = Raw::new(*id);
            r.ty = kids
                .iter()
                .find(|ch| matches!(ch.kind(), "user_type" | "nullable_type"))
                .copied();
            r.decl = true;
            r.member = true;
            out.push(r);
        }
        ("kotlin", "assignment") | ("swift", "assignment") => {
            let mut c = n.walk();
            let kids: Vec<Node<'_>> = n.named_children(&mut c).collect();
            let target = if lang == "swift" {
                field("target")
            } else {
                kids.first().copied()
            };
            let Some(target) = target else { return };
            let target = if target.kind() == "directly_assignable_expression"
                && target.named_child_count() == 1
                && target
                    .named_child(0)
                    .is_some_and(|x| x.kind() == "simple_identifier")
            {
                target.named_child(0).unwrap_or(target)
            } else {
                target
            };
            let value = if lang == "swift" {
                field("result")
            } else {
                kids.last().copied().filter(|v| v.id() != target.id())
            };
            let mut r = Raw::new(target);
            if value.is_some_and(|v| between(n, target, Some(v), src) == "=") {
                r.value = value;
            } else {
                r.opaque = true;
            }
            out.push(r);
        }
        ("scala", "val_definition" | "var_definition") => {
            let Some(p) = field("pattern") else { return };
            let mut r = Raw::new(p);
            r.value = field("value");
            r.ty = field("type");
            r.decl = true;
            out.push(r);
        }
        ("scala", "class_parameter") => {
            if let Some(name) = field("name") {
                let mut r = Raw::new(name);
                r.ty = field("type");
                r.decl = true;
                r.member = true;
                // The class the parameters belong to: the frame is the
                // class already (parameters sit outside its body).
                out.push(r);
            }
        }
        ("swift", "property_declaration") => {
            let mut c = n.walk();
            let names: Vec<Node<'_>> = n.children_by_field_name("name", &mut c).collect();
            if names.len() != 1 {
                for p in names {
                    if let Some(id) = p.child_by_field_name("bound_identifier") {
                        let mut r = Raw::new(id);
                        r.opaque = true;
                        r.decl = true;
                        out.push(r);
                    }
                }
                return;
            }
            let Some(id) = names[0].child_by_field_name("bound_identifier") else {
                return;
            };
            let mut r = Raw::new(id);
            r.value = field("value");
            let mut tc = n.walk();
            r.ty = n
                .named_children(&mut tc)
                .find(|t| t.kind() == "type_annotation")
                .and_then(|t| t.child_by_field_name("name"));
            r.decl = true;
            out.push(r);
        }
        ("dart", "initialized_variable_definition") => {
            let Some(name) = field("name") else { return };
            let mut r = Raw::new(name);
            r.value = field("value");
            let mut c = n.walk();
            r.ty = n.named_children(&mut c).find(|t| t.kind() == "type");
            r.decl = true;
            out.push(r);
        }
        ("dart", "initialized_identifier") => {
            // A class-level `final Dio dio = Dio();`: the type is the
            // declaration's.
            let Some(name) = field("name") else { return };
            let decl_node = n.parent().and_then(|p| p.parent());
            let mut r = Raw::new(name);
            r.value = field("value");
            r.ty = decl_node.and_then(|d| {
                let mut c = d.walk();
                d.named_children(&mut c).find(|t| t.kind() == "type")
            });
            r.decl = true;
            out.push(r);
        }
        ("php", "property_declaration") => {
            let ty = field("type");
            let mut c = n.walk();
            for el in n.named_children(&mut c) {
                if el.kind() != "property_element" {
                    continue;
                }
                let Some(name) = el.child_by_field_name("name") else {
                    continue;
                };
                let mut r = Raw::new(name);
                r.ty = ty;
                r.value = el.child_by_field_name("default_value").or_else(|| {
                    let mut ec = el.walk();
                    el.named_children(&mut ec)
                        .find(|v| v.kind() == "property_initializer")
                        .and_then(|v| v.named_child(0))
                });
                r.decl = true;
                r.member = true;
                out.push(r);
            }
        }
        ("php", "property_promotion_parameter") => {
            if let Some(name) = field("name") {
                let mut r = Raw::new(name);
                r.ty = field("type");
                r.decl = true;
                r.member = true;
                out.push(r);
            }
        }
        ("ruby", "assignment") => {
            let Some(left) = field("left") else { return };
            let mut r = Raw::new(left);
            r.value = field("right");
            out.push(r);
        }
        ("ruby", "operator_assignment") => {
            // `@c ||= Faraday.new(…)` memoizes the value; any other
            // operator rebinds the name to something else.
            let Some(left) = field("left") else { return };
            let mut r = Raw::new(left);
            let right = field("right");
            if right.is_some_and(|v| between(n, left, Some(v), src) == "||=") {
                r.value = right;
            } else {
                r.opaque = true;
            }
            out.push(r);
        }
        ("rust", "let_declaration") => {
            let Some(p) = field("pattern") else { return };
            let mut r = Raw::new(p);
            r.value = field("value");
            r.ty = field("type");
            r.decl = true;
            out.push(r);
        }
        // A `static` (`static CLIENT: Lazy<Client> = Lazy::new(…)`): a
        // module's value another module imports with `use`.
        ("rust", "static_item") => {
            let Some(name) = field("name") else { return };
            let mut r = Raw::new(name);
            r.value = field("value");
            r.ty = field("type");
            r.decl = true;
            out.push(r);
        }
        ("rust", "field_declaration") => {
            let owner = n
                .parent()
                .filter(|p| p.kind() == "field_declaration_list")
                .and_then(|p| p.parent())
                .filter(|p| p.kind() == "struct_item")
                .and_then(|p| p.child_by_field_name("name"))
                .map(|x| text(x, src).to_string());
            let (Some(owner), Some(name)) = (owner, field("name")) else {
                return;
            };
            let mut r = Raw::new(name);
            r.ty = field("type");
            r.decl = true;
            r.member = true;
            r.owner = Some(owner);
            out.push(r);
        }
        ("lua", "assignment_statement") => {
            let local = n
                .parent()
                .is_some_and(|p| p.kind() == "variable_declaration");
            let mut c = n.walk();
            let kids: Vec<Node<'_>> = n.named_children(&mut c).collect();
            let (Some(vars), values) = (
                kids.iter().find(|x| x.kind() == "variable_list"),
                kids.iter().find(|x| x.kind() == "expression_list"),
            ) else {
                return;
            };
            let single = vars.named_child_count() == 1
                && values.is_some_and(|v| v.named_child_count() == 1);
            let mut vc = vars.walk();
            for t in vars.named_children(&mut vc) {
                let mut r = Raw::new(t);
                r.decl = local;
                if single {
                    r.value = values.and_then(|v| v.named_child(0));
                } else {
                    r.opaque = true;
                }
                out.push(r);
            }
        }
        ("lua", "variable_declaration") => {
            // `local x` with no value.
            let mut c = n.walk();
            if n.named_children(&mut c)
                .any(|ch| ch.kind() == "assignment_statement")
            {
                return;
            }
            let mut c = n.walk();
            for t in n.named_children(&mut c) {
                let mut names = Vec::new();
                if t.kind() == "variable_list" {
                    let mut vc = t.walk();
                    names.extend(t.named_children(&mut vc));
                } else if t.kind() == "identifier" {
                    names.push(t);
                }
                for id in names.into_iter().filter(|x| x.kind() == "identifier") {
                    let mut r = Raw::new(id);
                    r.decl = true;
                    out.push(r);
                }
            }
        }
        _ => {}
    }
    let _ = frames;
}

/// The source text between two siblings (an assignment's operator).
/// TypeScript: what calling the class member `name`, the function `f`,
/// gives: its return annotation, unless that names one of the function's
/// own type parameters.
fn ts_result<'t>(name: Node<'t>, f: Node<'t>, src: &[u8]) -> Option<Raw<'t>> {
    let ret = f.child_by_field_name("return_type")?;
    if let Some(params) = f.child_by_field_name("type_parameters") {
        let mut c = params.walk();
        let own: Vec<&str> = params
            .named_children(&mut c)
            .filter_map(|p| p.child_by_field_name("name"))
            .map(|n| text(n, src))
            .collect();
        if text(ret, src)
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .any(|w| own.contains(&w))
        {
            return None;
        }
    }
    let mut r = Raw::new(name);
    r.ty = Some(ret);
    r.decl = true;
    r.member = true;
    r.result = true;
    Some(r)
}

fn between(
    parent: Node<'_>,
    left: Node<'_>,
    right: Option<Node<'_>>,
    src: &[u8],
) -> String {
    let end = right.map_or(parent.end_byte(), |r| r.start_byte());
    let start = left.end_byte();
    if start > end || end > src.len() {
        return String::new();
    }
    String::from_utf8_lossy(&src[start..end]).trim().to_string()
}

fn first_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).find(|x| x.kind() == kind)
}

/// Turn one raw binding into records: a key for a simple target, a
/// valueless record for each name a pattern binds.
fn emit(
    lang: &str,
    raw: Raw<'_>,
    stmt: Node<'_>,
    src: &[u8],
    frames: &[(Node<'_>, Frame)],
    out: &mut Vec<ReceiverBinding>,
) {
    let class_frame = frames.iter().rev().find_map(|(_, f)| match f {
        Frame::Class(name) => Some(name.clone()),
        Frame::Function => None,
    });
    // Directly in a class body: no function between the class and here.
    let in_class_body = matches!(frames.last(), Some((_, Frame::Class(_))));
    let line = stmt.start_position().row as u32 + 1;
    let (byte, end_byte) = (stmt.start_byte() as u32, stmt.end_byte() as u32);
    let declared = raw
        .ty
        .map(|t| {
            collapse(text(t, src))
                .trim_start_matches(':')
                .trim()
                .to_string()
        })
        .filter(|t| {
            // A placeholder asks the compiler to infer the type.
            !matches!(
                t.as_str(),
                "var" | "val" | "let" | "auto" | "def" | "dynamic" | "final" | "const"
            )
        })
        .unwrap_or_default();
    let value = if raw.opaque {
        String::new()
    } else {
        let v = raw
            .value
            .map(|v| normalize_value(text(v, src)))
            .unwrap_or_default();
        match (raw.enter, &raw.augmented) {
            (Some(m), _) if !v.is_empty() => format!("{v}.{m}(…)"),
            (_, Some(op)) if !v.is_empty() => {
                format!("{} {op} {v}", normalize_value(text(raw.target, src)))
            }
            _ => v,
        }
    };
    match target_key(lang, text(raw.target, src)) {
        Some(key) => {
            let (target, owner) = if let Some(member) = key.strip_prefix("this.") {
                (
                    format!("this.{member}"),
                    raw.owner.clone().or(class_frame).unwrap_or_default(),
                )
            } else if raw.member || in_class_body {
                let call = if raw.result { "()" } else { "" };
                (
                    format!("this.{key}{call}"),
                    raw.owner.clone().or(class_frame).unwrap_or_default(),
                )
            } else {
                // A plain name: the class whose method writes it, which
                // is the field's owner when the name is an implicit
                // `this` field (Java `client = …` in a constructor).
                (key, class_frame.unwrap_or_default())
            };
            out.push(ReceiverBinding {
                target,
                value,
                declared,
                owner,
                decl: raw.decl,
                line,
                byte,
                end_byte,
            });
        }
        None => {
            // A pattern: each name it binds, with nothing to follow.
            if !is_pattern(raw.target.kind()) {
                return;
            }
            let mut names = Vec::new();
            pattern_names(raw.target, &mut names);
            for id in names {
                let Some(key) = target_key(lang, text(id, src)) else {
                    continue;
                };
                if key.starts_with("this.") {
                    continue;
                }
                out.push(ReceiverBinding {
                    target: key,
                    value: String::new(),
                    declared: String::new(),
                    owner: String::new(),
                    decl: raw.decl,
                    line,
                    byte,
                    end_byte,
                });
            }
        }
    }
}

fn is_pattern(kind: &str) -> bool {
    kind.contains("pattern")
        || kind.contains("tuple")
        || kind.ends_with("_list")
        || kind == "expression_list"
}

/// The identifiers a destructuring pattern binds: never one under a
/// member read or an index (`a.b`, `a[i]` rebind nothing).
fn pattern_names<'t>(n: Node<'t>, out: &mut Vec<Node<'t>>) {
    if matches!(
        n.kind(),
        "identifier" | "simple_identifier" | "shorthand_property_identifier_pattern"
    ) {
        out.push(n);
        return;
    }
    let k = n.kind();
    if k.contains("member")
        || k.contains("attribute")
        || k.contains("subscript")
        || k.contains("field")
        || k.contains("index")
        || k.contains("call")
    {
        return;
    }
    let mut c = n.walk();
    for ch in n.named_children(&mut c) {
        pattern_names(ch, out);
    }
}

/// A target's key: a plain name, or `this.x` for a member of the
/// enclosing type however the language writes it. `None` for anything
/// else (`a.b`, `a[i]`, a pattern).
fn target_key(lang: &str, t: &str) -> Option<String> {
    let t: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    let ident = |s: &str| {
        !s.is_empty()
            && s.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !s.starts_with(|c: char| c.is_ascii_digit())
    };
    let member = match lang {
        "python" => t.strip_prefix("self."),
        "ruby" => t.strip_prefix('@').filter(|r| !r.starts_with('@')),
        "php" => t.strip_prefix("$this->"),
        "swift" | "rust" => t.strip_prefix("self."),
        "lua" => None,
        _ => t.strip_prefix("this."),
    };
    if let Some(m) = member {
        return ident(m).then(|| format!("this.{m}"));
    }
    // A module's export written as a member (CommonJS `module.exports.x
    // = …` / `exports.x = …`, keyed `exports.x`; a Lua module table's
    // `M.x = …`, keyed `M.x`): what another file imports as `x`.
    if matches!(lang, "javascript" | "typescript")
        && let Some(m) = t
            .strip_prefix("module.exports.")
            .or_else(|| t.strip_prefix("exports."))
    {
        return ident(m).then(|| format!("exports.{m}"));
    }
    if lang == "lua"
        && let Some((table, m)) = t.split_once('.')
        && ident(table)
        && ident(m)
    {
        return Some(format!("{table}.{m}"));
    }
    let plain = if lang == "php" {
        t.strip_prefix('$')?
    } else {
        t.as_str()
    };
    // Ruby: a constant is not a local.
    if lang == "ruby" && plain.starts_with(char::is_uppercase) {
        return None;
    }
    (ident(plain) && plain != "this" && plain != "self").then(|| plain.to_string())
}

fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = true;
        } else {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    out
}

/// A value as a receiver chain: whitespace collapsed (dropped around
/// `.`, `->`, `::` and before `(`), each argument list `(…)`, each index
/// `[…]`, each block `{…}`, strings skipped. Empty when longer than
/// [`MAX_VALUE`] once normalized.
pub fn normalize_value(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
                if depth == 0 {
                    out.push(c);
                }
            } else if depth == 0 {
                out.push(c);
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => {
                quote = Some(c);
                if depth == 0 {
                    out.push(c);
                }
            }
            '(' | '[' | '{' => {
                if depth == 0 {
                    out.push(c);
                    out.push('…');
                }
                depth += 1;
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    out.push(c);
                }
            }
            _ if depth > 0 => {}
            c if c.is_whitespace() => {
                // Keep one space between words (`new X`, `await f`), none
                // around member operators or before an argument list.
                let next = chars.peek().copied();
                let prev = out.chars().last();
                let glue = |ch: Option<char>| {
                    ch.is_none_or(|ch| {
                        matches!(ch, '.' | ':' | '-' | '>' | '(' | '?' | '!')
                    })
                };
                if !glue(prev) && !glue(next) && !next.is_some_and(char::is_whitespace) {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
        if out.len() > MAX_VALUE * 4 {
            return String::new();
        }
    }
    if out.chars().count() > MAX_VALUE {
        return String::new();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(lang: &str, src: &str) -> Vec<ReceiverBinding> {
        let reg = crate::PluginRegistry::with_v1_plugins();
        let plugin = reg.all().iter().find(|p| p.id() == lang).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&plugin.ts_language()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        collect(lang, &tree, src.as_bytes())
    }

    fn keys(b: &[ReceiverBinding]) -> Vec<(String, String, String, String)> {
        b.iter()
            .map(|b| {
                (
                    b.target.clone(),
                    b.value.clone(),
                    b.declared.clone(),
                    b.owner.clone(),
                )
            })
            .collect()
    }

    fn k(t: &str, v: &str, d: &str, o: &str) -> (String, String, String, String) {
        (t.into(), v.into(), d.into(), o.into())
    }

    #[test]
    fn values_collapse_arguments_and_strings() {
        assert_eq!(
            normalize_value("psycopg2.connect(\"d\", x=1)"),
            "psycopg2.connect(…)"
        );
        assert_eq!(normalize_value("new fancyjs.Hub()"), "new fancyjs.Hub(…)");
        assert_eq!(normalize_value("a.b().await?"), "a.b(…).await?");
        assert_eq!(
            normalize_value("$this->client->get('u')"),
            "$this->client->get(…)"
        );
        assert_eq!(
            normalize_value("client\n  .newCall(req)\n  .execute()"),
            "client.newCall(…).execute(…)"
        );
        assert_eq!(normalize_value("await g.h()"), "await g.h(…)");
        assert_eq!(normalize_value("x[0].y"), "x[…].y");
        assert_eq!(normalize_value(&"a.".repeat(300)), "");
    }

    #[test]
    fn python_locals_fields_and_patterns() {
        let b = parse(
            "python",
            "conn = psycopg2.connect('d')\nclass S:\n    k = X()\n    def __init__(self):\n        self._c = httpx.AsyncClient()\n        a, b = f()\n        n += 1\n",
        );
        assert_eq!(
            keys(&b),
            vec![
                k("conn", "psycopg2.connect(…)", "", ""),
                k("this.k", "X(…)", "", "S"),
                k("this._c", "httpx.AsyncClient(…)", "", "S"),
                k("a", "", "", ""),
                k("b", "", "", ""),
                k("n", "n + 1", "", "S"),
            ]
        );
    }

    #[test]
    fn js_this_scopes_inside_a_class() {
        let src = "class A extends B {\n  m() {\n    f(function () { this.x(); });\n    f(function () { this.x(); }.bind(this));\n    f(() => this.x());\n    return { n() { this.x(); } };\n  }\n}\nfunction g() { this.x(); }\n";
        let got: Vec<(u32, String)> = parse("javascript", src)
            .into_iter()
            .filter(|b| b.target == "this")
            .map(|b| (b.line, b.value))
            .collect();
        assert_eq!(got, vec![(3, "function".into()), (6, "function".into())]);
    }

    #[test]
    fn python_with_targets_hold_what_the_context_manager_enters_as() {
        let b = parse(
            "python",
            "def f(p):\n    with sqlite3.connect(p) as conn, open(p) as fh:\n        pass\n\nasync def g(pool):\n    async with pool.acquire() as c:\n        pass\n    with x() as (a, b):\n        pass\n    with y():\n        pass\n",
        );
        assert_eq!(
            keys(&b),
            vec![
                k("conn", "sqlite3.connect(…).__enter__(…)", "", ""),
                k("fh", "open(…).__enter__(…)", "", ""),
                k("c", "pool.acquire(…).__aenter__(…)", "", ""),
                k("a", "", "", ""),
                k("b", "", "", ""),
            ]
        );
    }

    #[test]
    fn javascript_and_typescript_shapes() {
        let b = parse(
            "typescript",
            "const app: Express = express();\nclass K { private h: Hub = new Hub(); constructor(private readonly s: Svc, t: T) { this.c = new fancyjs.Hub(); } }\nlet x;\n",
        );
        assert_eq!(
            keys(&b),
            vec![
                k("app", "express(…)", "Express", ""),
                k("this.h", "new Hub(…)", "Hub", "K"),
                k("this.s", "", "Svc", "K"),
                k("this.c", "new fancyjs.Hub(…)", "", "K"),
                k("x", "", "", ""),
            ]
        );
    }

    #[test]
    fn go_declarations_assignments_and_struct_fields() {
        let b = parse(
            "go",
            "package p\ntype S struct { c *redis.Client; d, e int }\nfunc f() { r := gin.Default(); var g = r.Group(\"/api\"); a, err := x.Y(); h = gin.New(); h += 1 }\n",
        );
        assert_eq!(
            keys(&b),
            vec![
                k("this.c", "", "*redis.Client", "S"),
                k("this.d", "", "int", "S"),
                k("this.e", "", "int", "S"),
                k("r", "gin.Default(…)", "", ""),
                k("g", "r.Group(…)", "", ""),
                k("a", "", "", ""),
                k("err", "", "", ""),
                k("h", "gin.New(…)", "", ""),
                k("h", "", "", ""),
            ]
        );
    }

    #[test]
    fn jvm_fields_locals_and_class_parameters() {
        let java = parse(
            "java",
            "class A { private OkHttpClient client = new OkHttpClient(); void f() { var app = Javalin.create(); this.j = x.y(); j += 1; } }",
        );
        assert_eq!(
            keys(&java),
            vec![
                k("this.client", "new OkHttpClient(…)", "OkHttpClient", "A"),
                k("app", "Javalin.create(…)", "", "A"),
                k("this.j", "x.y(…)", "", "A"),
                k("j", "", "", "A"),
            ]
        );
        let kt = parse(
            "kotlin",
            "class App(private val http: HttpClient, x: Int) {\n  private val ok = OkHttpClient()\n  fun go() { val b = ok.newBuilder(); var c: Bar = b.build(); c = d.e() }\n}\n",
        );
        assert_eq!(
            keys(&kt),
            vec![
                k("this.http", "", "HttpClient", "App"),
                k("this.ok", "OkHttpClient(…)", "", "App"),
                k("b", "ok.newBuilder(…)", "", "App"),
                k("c", "b.build(…)", "Bar", "App"),
                k("c", "d.e(…)", "", "App"),
            ]
        );
        let scala = parse(
            "scala",
            "class App(sys: ActorSystem) {\n  private val backend = HttpClientSyncBackend()\n  def go(): Unit = { val d = sys.dispatcher }\n}\n",
        );
        assert_eq!(
            keys(&scala),
            vec![
                k("this.sys", "", "ActorSystem", "App"),
                k("this.backend", "HttpClientSyncBackend(…)", "", "App"),
                k("d", "sys.dispatcher", "", "App"),
            ]
        );
    }

    #[test]
    fn php_ruby_rust_swift_dart_csharp_lua() {
        let php = parse(
            "php",
            "<?php\nclass App { private Logger $log; function __construct() { $this->client = new Client(); $r = $this->client->get('u'); } }\n",
        );
        assert_eq!(
            keys(&php),
            vec![
                k("this.log", "", "Logger", "App"),
                k("this.client", "new Client(…)", "", "App"),
                k("r", "$this->client->get(…)", "", "App"),
            ]
        );
        let rb = parse(
            "ruby",
            "class App\n  def initialize\n    @c ||= Faraday.new(url: 'u')\n    conn = PG.connect(dbname: 'd')\n    X = 1\n  end\nend\n",
        );
        assert_eq!(
            keys(&rb),
            vec![
                k("this.c", "Faraday.new(…)", "", "App"),
                k("conn", "PG.connect(…)", "", "App"),
            ]
        );
        let rs = parse(
            "rust",
            "struct S { c: Client }\nimpl S { fn f(&mut self) { self.c = reqwest::Client::new(); let rb = other.get(\"y\"); let (a, b) = g(); } }\n",
        );
        assert_eq!(
            keys(&rs),
            vec![
                k("this.c", "", "Client", "S"),
                k("this.c", "reqwest::Client::new(…)", "", "S"),
                k("rb", "other.get(…)", "", "S"),
                k("a", "", "", ""),
                k("b", "", "", ""),
            ]
        );
        let sw = parse(
            "swift",
            "class App {\n  let session = Session()\n  func go(app: Application) { let r = app.grouped(\"api\") }\n}\n",
        );
        assert_eq!(
            keys(&sw),
            vec![
                k("this.session", "Session(…)", "", "App"),
                k("r", "app.grouped(…)", "", "App"),
            ]
        );
        let dart = parse(
            "dart",
            "class App {\n  final Dio dio = Dio();\n  void go() { final r = http.Client(); }\n}\n",
        );
        assert_eq!(
            keys(&dart),
            vec![
                k("this.dio", "Dio(…)", "Dio", "App"),
                k("r", "http.Client(…)", "", "App"),
            ]
        );
        let cs = parse(
            "csharp",
            "class App { private readonly RestClient _client = new RestClient(\"u\"); void Go() { var db2 = mux.GetDatabase(); _db = mux.GetDatabase(); } }",
        );
        assert_eq!(
            keys(&cs),
            vec![
                k("this._client", "new RestClient(…)", "RestClient", "App"),
                k("db2", "mux.GetDatabase(…)", "", "App"),
                k("_db", "mux.GetDatabase(…)", "", "App"),
            ]
        );
        let lua = parse(
            "lua",
            "local http = require(\"socket.http\")\nlocal c = http.request(\"u\")\nlocal z\n",
        );
        assert_eq!(
            keys(&lua),
            vec![
                k("http", "require(…)", "", ""),
                k("c", "http.request(…)", "", ""),
                k("z", "", "", ""),
            ]
        );
    }

    /// The module-level shapes another file imports: JS/TS `exports.x`,
    /// Lua `M.x`, Rust `static`.
    #[test]
    fn exported_module_values() {
        let js = parse(
            "javascript",
            "module.exports.client = new Hub();\nexports.other = make();\n",
        );
        let t: Vec<&str> = js.iter().map(|b| b.target.as_str()).collect();
        assert!(t.contains(&"exports.client"), "{t:?}");
        assert!(t.contains(&"exports.other"), "{t:?}");
        let lua = parse(
            "lua",
            "local M = {}\nM.client = redis.connect('h')\nreturn M\n",
        );
        assert!(
            lua.iter()
                .any(|b| b.target == "M.client" && b.value == "redis.connect(…)"),
            "{:?}",
            keys(&lua)
        );
        let rs = parse(
            "rust",
            "pub static CLIENT: Lazy<Client> = Lazy::new(|| Client::new());\n",
        );
        assert!(
            rs.iter()
                .any(|b| b.target == "CLIENT" && b.declared == "Lazy<Client>"),
            "{:?}",
            keys(&rs)
        );
    }
}
