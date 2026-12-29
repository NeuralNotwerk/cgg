//! Value bindings: parameters and local variables, with the span they are
//! in scope over (FINDINGS A1/A4 generalisation, WS14).
//!
//! A bare call `cb()` where `cb` is a parameter, `debug("x")` after
//! `const debug = makeDebug()`, `f n` inside an OCaml function taking
//! `f`: the call goes through whatever value the name holds. Without a
//! record of the binding the cross-file resolver matched the name against
//! every same-named function in the tree. This pass records each binding
//! as [`LocalBinding`] so the resolver can refuse that match, and so a
//! receiver headed by a local (`c.json()` with a parameter `c`) is not
//! read as an import of the same name.
//!
//! One walk serves every language: a table per grammar names the node
//! kinds that bind names (and through which of their fields), and the
//! kinds that bound a binding's scope. Nothing here is a function name;
//! everything is a grammar node kind.

use cgg_core::LocalBinding;
use tree_sitter::{Node, Tree};

/// How a binder's scope is found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A parameter: the whole enclosing function (or closure).
    Param,
    /// A declaration: from the declaration to the end of the enclosing
    /// block or function.
    Decl,
    /// The binder node itself (a `for` loop, a `catch` clause, a match
    /// arm, a lambda whose parameters it holds directly).
    Own,
    /// The node holding the binder: a Python comprehension's `for`
    /// clause binds over the whole comprehension, its element included
    /// (`[f() for f in fs]`), and nowhere outside it.
    Enclosing,
}

/// One binding form: a node kind, the fields of it a bound name may sit
/// under (`""` for an unnamed child), and how its scope is found.
struct Binder {
    kind: &'static str,
    fields: &'static [&'static str],
    scope: Scope,
    /// Only the binder's first identifier child names the binding (its
    /// other unnamed children are a type or a value).
    first_only: bool,
    /// When set, the binder counts only under a parent of this kind, and
    /// that parent is what the binding's scope is measured from (a Dart
    /// local function's signature names it in the enclosing block).
    parent: &'static str,
    /// A declaration whose binder is only its name list (`val x`, `local
    /// x`) under one of these parents is in scope from the end of that
    /// parent — past its initializer, which still sees the outer name
    /// (`val body = body("…")`).
    after: &'static [&'static str],
    /// An `Own`-scoped binder whose bound name is in scope only from its
    /// first child of this kind (Swift `if let x = x() {`: the body, not
    /// the condition).
    from_child: &'static str,
    /// An `Own`-scoped binder whose bound name is in scope only after its
    /// child under this field (Rust `if let Some(k) = k(..)`, `for x in
    /// x()`: the scrutinee still sees the outer name).
    after_field: &'static str,
    /// With `after_field`: the conditional the binder is the condition of
    /// (`if_expression`, `while_expression`), whose body (field
    /// `consequence` or `body`) the binding is in scope over. One wrapper
    /// between the two (a `let_chain`) is climbed through.
    extends_to: &'static [&'static str],
    /// The binder counts only when the node this many levels above it is
    /// a callable (`spec.functions`): a Go `parameter_declaration` names a
    /// parameter in a function's own list, never in a `func(x int)` type
    /// written inside one.
    owner_up: usize,
}

const fn b(kind: &'static str, fields: &'static [&'static str], scope: Scope) -> Binder {
    Binder {
        kind,
        fields,
        scope,
        first_only: false,
        parent: "",
        after: &[],
        from_child: "",
        after_field: "",
        extends_to: &[],
        owner_up: 0,
    }
}

const fn b1(kind: &'static str, scope: Scope) -> Binder {
    Binder {
        kind,
        fields: &[""],
        scope,
        first_only: true,
        parent: "",
        after: &[],
        from_child: "",
        after_field: "",
        extends_to: &[],
        owner_up: 0,
    }
}

const fn bp(
    kind: &'static str,
    field: &'static [&'static str],
    parent: &'static str,
) -> Binder {
    Binder {
        kind,
        fields: field,
        scope: Scope::Decl,
        first_only: false,
        parent,
        after: &[],
        from_child: "",
        after_field: "",
        extends_to: &[],
        owner_up: 0,
    }
}

const fn from_child(mut b: Binder, kind: &'static str) -> Binder {
    b.from_child = kind;
    b
}

const fn after_value(
    mut b: Binder,
    field: &'static str,
    extends_to: &'static [&'static str],
) -> Binder {
    b.after_field = field;
    b.extends_to = extends_to;
    b
}

const fn after(mut b: Binder, parents: &'static [&'static str]) -> Binder {
    b.after = parents;
    b
}

const fn owned(mut b: Binder, up: usize) -> Binder {
    b.owner_up = up;
    b
}

/// A grammar's binding forms.
struct Spec {
    /// Leaf kinds that name a binding.
    idents: &'static [&'static str],
    binders: &'static [Binder],
    /// Node kinds that are callables: a binding is recorded only inside
    /// one, and a parameter's scope is the nearest one.
    functions: &'static [&'static str],
    /// Node kinds that bound a declaration's scope (besides functions).
    blocks: &'static [&'static str],
    /// Node kinds that are patterns: a name nested in one, under a
    /// binder's field, is bound too (`const [a, b] = …`).
    patterns: &'static [&'static str],
}

/// Fields of a pattern that never hold a bound name: a default value, a
/// type, an object key.
const STOP_FIELDS: &[&str] = &["right", "default", "default_value", "type", "key"];

const JS_SPEC: Spec = Spec {
    idents: &["identifier", "shorthand_property_identifier_pattern"],
    binders: &[
        b("formal_parameters", &[""], Scope::Param),
        b("required_parameter", &["pattern"], Scope::Param),
        b("optional_parameter", &["pattern"], Scope::Param),
        b("arrow_function", &["parameter"], Scope::Own),
        b("variable_declarator", &["name"], Scope::Decl),
        b("for_in_statement", &["left"], Scope::Own),
        b("catch_clause", &["parameter"], Scope::Own),
    ],
    functions: &[
        "function_declaration",
        "function_expression",
        "function",
        "arrow_function",
        "method_definition",
        "generator_function_declaration",
        "generator_function",
    ],
    blocks: &["statement_block", "for_statement", "for_in_statement"],
    patterns: &[
        "object_pattern",
        "array_pattern",
        "pair_pattern",
        "assignment_pattern",
        "rest_pattern",
        "object_assignment_pattern",
    ],
};

const PY_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        b("parameters", &[""], Scope::Param),
        b("lambda_parameters", &[""], Scope::Param),
        b("default_parameter", &["name"], Scope::Param),
        b("typed_parameter", &[""], Scope::Param),
        b("typed_default_parameter", &["name"], Scope::Param),
        b("assignment", &["left"], Scope::Decl),
        // A `for` target is a local of the function, from the loop on:
        // it keeps the last value after the loop (`for run in xs: pass`
        // then `run()` calls that value). The iterable still sees the
        // outer name.
        after_value(b("for_statement", &["left"], Scope::Decl), "right", &[]),
        // A comprehension's variables are its own (Python 3).
        b("for_in_clause", &["left"], Scope::Enclosing),
        b("as_pattern_target", &[""], Scope::Decl),
    ],
    functions: &["function_definition", "lambda"],
    blocks: &[],
    patterns: &[
        "pattern_list",
        "tuple_pattern",
        "list_pattern",
        "list_splat_pattern",
        "dictionary_splat_pattern",
    ],
};

const LUA_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        b("parameters", &["name"], Scope::Param),
        after(
            b("variable_list", &["name"], Scope::Decl),
            &["assignment_statement", "for_generic_clause"],
        ),
        b("for_numeric_clause", &["name"], Scope::Own),
    ],
    functions: &["function_declaration", "function_definition"],
    blocks: &["block", "for_statement"],
    patterns: &[],
};

const SCALA_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        b("parameter", &["name"], Scope::Param),
        b("class_parameter", &["name"], Scope::Param),
        b("lambda_expression", &["parameters"], Scope::Own),
        b("binding", &["name"], Scope::Param),
        b("val_definition", &["pattern"], Scope::Decl),
        b("var_definition", &["pattern"], Scope::Decl),
        b("case_clause", &["pattern"], Scope::Own),
        // `for (x <- xs)`, `for { x <- xs; y = x }`.
        b1("enumerator", Scope::Decl),
    ],
    // A class body's code is its constructor's; see `scala_member`.
    functions: &["function_definition", "lambda_expression", "template_body"],
    blocks: &["block", "case_clause", "for_expression"],
    patterns: &[
        "tuple_pattern",
        "case_class_pattern",
        "typed_pattern",
        "infix_pattern",
        "capture_pattern",
        "alternative_pattern",
    ],
};

const KOTLIN_SPEC: Spec = Spec {
    idents: &["simple_identifier"],
    binders: &[
        b1("parameter", Scope::Param),
        after(
            b1("variable_declaration", Scope::Decl),
            &["property_declaration"],
        ),
        b("lambda_parameters", &[""], Scope::Param),
    ],
    functions: &[
        "function_declaration",
        "lambda_literal",
        "anonymous_function",
        "secondary_constructor",
    ],
    blocks: &["statements", "for_statement", "control_structure_body"],
    patterns: &["multi_variable_declaration"],
};

const SWIFT_SPEC: Spec = Spec {
    idents: &["simple_identifier"],
    binders: &[
        b("parameter", &["name"], Scope::Param),
        b("lambda_parameter", &["name"], Scope::Param),
        after(
            b("pattern", &["bound_identifier", ""], Scope::Decl),
            &["property_declaration"],
        ),
        from_child(b("if_statement", &["bound_identifier"], Scope::Own), "{"),
        b("guard_statement", &["bound_identifier"], Scope::Decl),
    ],
    functions: &[
        "function_declaration",
        "lambda_literal",
        "init_declaration",
        "computed_property",
    ],
    blocks: &["statements", "for_statement"],
    patterns: &["pattern"],
};

const RUST_SPEC: Spec = Spec {
    idents: &["identifier", "shorthand_field_identifier"],
    binders: &[
        b("parameter", &["pattern"], Scope::Param),
        b("closure_parameters", &[""], Scope::Param),
        b("let_declaration", &["pattern"], Scope::Decl),
        after_value(b("for_expression", &["pattern"], Scope::Own), "value", &[]),
        after_value(
            b("let_condition", &["pattern"], Scope::Own),
            "value",
            &["if_expression", "while_expression"],
        ),
        b("match_arm", &["pattern"], Scope::Own),
    ],
    functions: &["function_item", "closure_expression"],
    blocks: &["block", "if_expression", "match_arm", "for_expression"],
    patterns: &[
        "tuple_pattern",
        "tuple_struct_pattern",
        "struct_pattern",
        "field_pattern",
        "slice_pattern",
        "ref_pattern",
        "mut_pattern",
        "reference_pattern",
        "captured_pattern",
        "or_pattern",
        "match_pattern",
    ],
};

const DART_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        b("formal_parameter", &["name"], Scope::Param),
        b1("formal_parameter", Scope::Param),
        b("initialized_variable_definition", &["name"], Scope::Decl),
        b("initialized_identifier", &["name"], Scope::Decl),
        b("for_loop_parts", &["name"], Scope::Own),
        b("for_statement", &["name"], Scope::Own),
        b("catch_parameters", &[""], Scope::Own),
        // A local function's name is in scope in its enclosing block.
        bp(
            "function_signature",
            &["name"],
            "local_function_declaration",
        ),
    ],
    functions: &[
        "function_declaration",
        "method_declaration",
        "local_function_declaration",
        "function_expression",
    ],
    blocks: &["block", "for_statement"],
    patterns: &[],
};

const OCAML_SPEC: Spec = Spec {
    // `field_name`: a punned record field (`{ handler; _ }`) binds the
    // field's name. (`{ a = x }` binds `a` too: over-shadowing refuses an
    // edge, never adds one.)
    idents: &["value_pattern", "field_name"],
    binders: &[
        b("parameter", &["pattern"], Scope::Param),
        b("match_case", &["pattern"], Scope::Own),
    ],
    functions: &["let_binding", "fun_expression", "function_expression"],
    blocks: &["match_case"],
    patterns: &[
        "tuple_pattern",
        "parenthesized_pattern",
        "constructor_pattern",
        "typed_pattern",
        "alias_pattern",
        "or_pattern",
        "cons_pattern",
        "list_pattern",
        "record_pattern",
        "field_pattern",
        "field_path",
        "labeled_argument",
        "label",
    ],
};

/// Go (WS27): parameters, receivers and named results of a function,
/// method or function literal; `:=` (each name on the left), `var` and
/// `const` in a body; `range` and `for` clause variables; `if`/`switch`
/// initializers; the type-switch binding (after its value: `switch v :=
/// v.(type)`); `select` `case v := <-ch`. Package-level declarations are
/// outside every function and are not recorded.
const GO_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        // `parameter_declaration` → `parameter_list` → the callable.
        owned(b("parameter_declaration", &["name"], Scope::Param), 2),
        owned(
            b("variadic_parameter_declaration", &["name"], Scope::Param),
            2,
        ),
        b("short_var_declaration", &["left"], Scope::Decl),
        b("var_spec", &["name"], Scope::Decl),
        b("const_spec", &["name"], Scope::Decl),
        b("range_clause", &["left"], Scope::Decl),
        b("receive_statement", &["left"], Scope::Decl),
        after_value(
            b("type_switch_statement", &["alias"], Scope::Own),
            "value",
            &[],
        ),
    ],
    functions: &["function_declaration", "method_declaration", "func_literal"],
    blocks: &[
        "block",
        "statement_list",
        "if_statement",
        "for_statement",
        "expression_switch_statement",
        "type_switch_statement",
        "communication_case",
    ],
    patterns: &["expression_list"],
};

/// C# (WS27): parameters of methods, constructors, operators, indexers,
/// local functions, lambdas (`x => …` too) and anonymous methods,
/// `params` arrays included; locals (`var x`, typed, `using var`,
/// deconstruction); `foreach`, `for`, `using (…)`, `fixed` and `catch`
/// variables; pattern variables (`is T t`, `case T t`, property and
/// positional designations, `var (a, b)`) and `out var x`; query range
/// variables (`from`, `let`, `join`, `into`). A pattern or `out`
/// variable follows C#'s rule: in an `if` condition or an expression
/// statement it is in scope to the end of the enclosing block (`if (!(o
/// is Foo f)) return; f.M();`); in a loop, `using`, switch section or
/// arm, the statement. A local function's name is a binding of its
/// block. Fields and primary-constructor parameters are members, not
/// locals.
const CSHARP_SPEC: Spec = Spec {
    idents: &["identifier", "implicit_parameter"],
    binders: &[
        b("parameter", &["name"], Scope::Param),
        // A `params T[] rest` names its parameter in the list itself.
        b("parameter_list", &["name"], Scope::Param),
        b("lambda_expression", &["parameters"], Scope::Param),
        b("variable_declarator", &["name"], Scope::Decl),
        after(
            b("tuple_pattern", &["name"], Scope::Decl),
            &["variable_declarator"],
        ),
        after_value(b("foreach_statement", &["left"], Scope::Own), "right", &[]),
        b("catch_declaration", &["name"], Scope::Decl),
        b("declaration_pattern", &["name", ""], Scope::Decl),
        b("recursive_pattern", &["name"], Scope::Decl),
        b("declaration_expression", &["name"], Scope::Decl),
        b("from_clause", &["name"], Scope::Decl),
        b1("let_clause", Scope::Decl),
        b1("join_clause", Scope::Decl),
        b1("join_into_clause", Scope::Decl),
        // `… into grp select grp`: the continuation's name.
        b("query_expression", &[""], Scope::Own),
        b("local_function_statement", &["name"], Scope::Decl),
    ],
    functions: &[
        "method_declaration",
        "constructor_declaration",
        "destructor_declaration",
        "operator_declaration",
        "conversion_operator_declaration",
        "indexer_declaration",
        "accessor_declaration",
        "local_function_statement",
        "lambda_expression",
        "anonymous_method_expression",
    ],
    blocks: &[
        "block",
        "switch_section",
        "switch_expression_arm",
        "for_statement",
        "foreach_statement",
        "while_statement",
        "do_statement",
        "using_statement",
        "fixed_statement",
        "lock_statement",
        "catch_clause",
        "query_expression",
    ],
    patterns: &["parenthesized_variable_designation", "tuple_pattern"],
};

/// Java: parameters of methods, constructors and lambdas (`x -> …`,
/// `(a, b) -> …`, typed or not, varargs too); locals (`T x`, `var x`, a
/// `for` initializer); the enhanced-`for` variable (after the value it
/// iterates); `catch` and try-with-resources variables; pattern variables
/// (`o instanceof Foo f`, `case Foo f`, record components), in scope to
/// the end of the enclosing block. Fields are members, not locals: a
/// `variable_declarator` binds only under a `local_variable_declaration`,
/// so an anonymous class's field binds nothing in the method around it.
const JAVA_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        b("formal_parameter", &["name"], Scope::Param),
        bp(
            "variable_declarator",
            &["name"],
            "local_variable_declaration",
        ),
        bp("variable_declarator", &["name"], "spread_parameter"),
        b("lambda_expression", &["parameters"], Scope::Own),
        after_value(
            b("enhanced_for_statement", &["name"], Scope::Own),
            "value",
            &[],
        ),
        b("catch_formal_parameter", &["name"], Scope::Decl),
        b("resource", &["name"], Scope::Decl),
        b("instanceof_expression", &["name"], Scope::Decl),
        b1("type_pattern", Scope::Decl),
        b1("record_pattern_component", Scope::Decl),
    ],
    functions: &[
        "method_declaration",
        "constructor_declaration",
        "compact_constructor_declaration",
        "lambda_expression",
    ],
    blocks: &[
        "block",
        "for_statement",
        "enhanced_for_statement",
        "catch_clause",
        "try_with_resources_statement",
        "switch_block_statement_group",
        "switch_rule",
    ],
    patterns: &["inferred_parameters"],
};

const ZIG_SPEC: Spec = Spec {
    idents: &["identifier"],
    binders: &[
        b("parameter", &["name"], Scope::Param),
        b1("variable_declaration", Scope::Decl),
        b("payload", &[""], Scope::Decl),
    ],
    functions: &["function_declaration"],
    blocks: &["block", "for_statement", "while_statement", "if_statement"],
    patterns: &[],
};

/// Whether a language's parameters and locals are read by its spec: a name
/// with no binding then has none.
pub(crate) fn reads(lang: &str) -> bool {
    spec(lang).is_some()
}

fn spec(lang: &str) -> Option<&'static Spec> {
    Some(match lang {
        "javascript" | "typescript" => &JS_SPEC,
        "python" => &PY_SPEC,
        "lua" => &LUA_SPEC,
        "scala" => &SCALA_SPEC,
        "kotlin" => &KOTLIN_SPEC,
        "swift" => &SWIFT_SPEC,
        "rust" => &RUST_SPEC,
        "dart" => &DART_SPEC,
        "ocaml" => &OCAML_SPEC,
        "zig" => &ZIG_SPEC,
        "go" => &GO_SPEC,
        "csharp" => &CSHARP_SPEC,
        "java" | "apex" => &JAVA_SPEC,
        _ => return None,
    })
}

/// Every value binding of the file, in source order. Empty for a
/// language with no table.
/// JavaScript/TypeScript: the test-harness globals
/// (`cgg_core::stdlib::JS_HARNESS_GLOBALS`) the file writes as a receiver
/// (`cy.` with no identifier character before it) and does not declare
/// at module level: a `const`/`let`/`var` declarator (destructuring
/// included, exported or not), a function or a class. An ambient
/// `declare const cy: …` declares the global itself and binds nothing.
/// Locals and parameters are the scope table's ([`collect`]); module
/// level is read here because that table records only bindings inside
/// functions.
pub fn js_harness_globals(tree: &Tree, source: &[u8]) -> Vec<String> {
    let used = receivers_written(source, cgg_core::stdlib::JS_HARNESS_GLOBALS);
    if used.is_empty() {
        return Vec::new();
    }
    let mut declared: Vec<String> = Vec::new();
    let root = tree.root_node();
    let mut cursor = root.walk();
    for stmt in root.named_children(&mut cursor) {
        let decl = if stmt.kind() == "export_statement" {
            match stmt.child_by_field_name("declaration") {
                Some(d) => d,
                None => continue,
            }
        } else {
            stmt
        };
        match decl.kind() {
            "lexical_declaration" | "variable_declaration" => {
                let mut c = decl.walk();
                for d in decl.named_children(&mut c) {
                    if d.kind() == "variable_declarator"
                        && let Some(name) = d.child_by_field_name("name")
                    {
                        pattern_names(name, source, &mut declared);
                    }
                }
            }
            "function_declaration"
            | "generator_function_declaration"
            | "class_declaration"
            | "abstract_class_declaration" => {
                if let Some(name) = decl.child_by_field_name("name")
                    && let Ok(t) = name.utf8_text(source)
                {
                    declared.push(t.to_string());
                }
            }
            _ => {}
        }
    }
    used.into_iter()
        .filter(|n| !declared.iter().any(|d| d == n))
        .map(str::to_string)
        .collect()
}

/// Those of `names` that `source` writes as `name.` with no identifier
/// character (or `.`, `$`) before the name: `cy.get(…)`, never `this.cy.` or
/// `fancy.`.
fn receivers_written<'n, T>(source: &[u8], names: &[(&'n str, T)]) -> Vec<&'n str> {
    let mut written = vec![false; names.len()];
    for at in (0..source.len()).filter(|at| source[*at] == b'.') {
        for ((name, _), written) in names.iter().zip(&mut written) {
            if let Some(before) = source[..at].strip_suffix(name.as_bytes()) {
                *written |= !before.last().is_some_and(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'.')
                });
            }
        }
    }
    let all = names.iter().zip(written);
    all.filter(|(_, w)| *w).map(|((n, _), _)| *n).collect()
}

/// Every identifier a declarator's name pattern binds (a default value's
/// identifiers too, which only ever keeps a receiver's ordinary reading).
fn pattern_names(node: Node<'_>, source: &[u8], out: &mut Vec<String>) {
    if matches!(
        node.kind(),
        "identifier" | "shorthand_property_identifier_pattern"
    ) {
        if let Ok(t) = node.utf8_text(source) {
            out.push(t.to_string());
        }
        return;
    }
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        pattern_names(child, source, out);
    }
}

pub fn collect(lang: &str, tree: &Tree, source: &[u8]) -> Vec<LocalBinding> {
    if lang == "c" || lang == "cpp" || lang == "objc" {
        return collect_c(tree, source, lang == "cpp", lang == "objc");
    }
    if lang == "groovy" {
        return collect_groovy(tree, source);
    }
    if lang == "r" {
        return collect_r(tree, source);
    }
    if lang == "julia" {
        return collect_julia(tree, source);
    }
    if lang == "haskell" {
        return collect_haskell(tree, source);
    }
    if lang == "fortran" {
        return collect_fortran(tree, source);
    }
    if lang == "fsharp" {
        return collect_fsharp(tree, source);
    }
    if lang == "solidity" {
        return collect_solidity(tree, source);
    }
    if lang == "starlark" {
        return collect_starlark(tree, source);
    }
    if lang == "nix" {
        return collect_nix(tree, source);
    }
    if lang == "clojure" {
        // One record of Clojure's bindings, shared with the plugin's WS26
        // value filter.
        return crate::plugins::clojure::binding_spans(tree, source);
    }
    let Some(spec) = spec(lang) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Depth-first with a cursor, keeping the ancestor chain (each node
    // with the field it hangs from its parent by): `Node::parent` and a
    // per-leaf search of the parent's children are both linear, and a
    // minified bundle has nodes with tens of thousands of children.
    let mut chain: Vec<(Node<'_>, &'static str)> = Vec::new();
    let mut functions = 0usize;
    // The spec's kinds by kind id: `Node::kind` measures and validates
    // the name's C string on every call, and this walk asks it of every
    // node of the file. A public kind id names exactly the kind `kind`
    // returns, so the tables answer what the name comparisons did.
    let language = tree.language();
    let (ident_ids, function_ids): (Vec<bool>, Vec<bool>) = (0..language
        .node_kind_count())
        .map(|id| {
            let name = language.node_kind_for_id(id as u16).unwrap_or("");
            (spec.idents.contains(&name), spec.functions.contains(&name))
        })
        .unzip();
    // `ERROR` and its repeat lie past the grammar's ids: asked by name.
    let in_table = |table: &[bool], names: &[&str], node: Node<'_>| match table
        .get(node.kind_id() as usize)
    {
        Some(&b) => b,
        None => names.contains(&node.kind()),
    };
    let is_ident_node = |node: Node<'_>| in_table(&ident_ids, spec.idents, node);
    let is_function_node = |node: Node<'_>| in_table(&function_ids, spec.functions, node);
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let is_ident = is_ident_node(node);
        // Only an identifier and a node the walk descends into use their
        // field. `TreeCursor::field_name` is slow on the children of a
        // node with a huge child count, and asking it of every leaf of a
        // generated byte-string literal cost 2.3 s on one 6.5 MB Qt
        // resource file (0.2 s without).
        let field = if is_ident || node.child_count() > 0 {
            cursor.field_name().unwrap_or("")
        } else {
            ""
        };
        if is_ident
            && functions > 0
            && !(lang == "scala" && scala_member(&chain))
            && let Some(b) = binding(spec, node, field, &chain, source, &out)
        {
            out.push(b);
        }
        // Descend (not into an identifier: OCaml's `value_pattern` has a
        // child of its own).
        if !is_ident && cursor.goto_first_child() {
            if is_function_node(node) {
                functions += 1;
            }
            chain.push((node, field));
            continue;
        }
        // Next sibling, else climb until one has a next sibling.
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                if lang == "lua" {
                    lua_chunk_locals(tree, source, &mut out);
                }
                if lang == "scala" {
                    for b in &mut out {
                        if b.name.starts_with('`') {
                            b.name = crate::plugins::scala::unquoted(&b.name);
                        }
                    }
                }
                out.sort_by_key(|b| (b.start_byte, b.end_byte));
                out.dedup();
                return out;
            }
            if let Some((n, _)) = chain.pop()
                && is_function_node(n)
            {
                functions -= 1;
            }
        }
    }
}

/// Whether a name under `chain` belongs to a type, not to a function: a
/// `val` written directly in a class body, or a class parameter. A block or
/// a lambda of the body (`test("x") { val db = … }`) holds locals.
fn scala_member(chain: &[(Node<'_>, &'static str)]) -> bool {
    let holder = |kinds: &[&[&str]]| {
        let at = |(n, _): &&(Node<'_>, _)| kinds.iter().any(|k| k.contains(&n.kind()));
        chain.iter().rev().find(at).map(|(n, _)| n.kind())
    };
    let body = Some("template_body");
    holder(&[SCALA_SPEC.functions, SCALA_SPEC.blocks]) == body
        || chain
            .last()
            .is_some_and(|(n, _)| n.kind() == "class_parameter")
            && holder(&[SCALA_SPEC.functions]) == body
}

/// What the C walk does at a node, by kind id.
#[derive(Clone, Copy, PartialEq)]
enum CRole {
    Other,
    Function,
    Declaration,
    Block,
    /// C++ `for (auto& x : xs)`: a block whose declarator binds after the
    /// range.
    ForRange,
    /// C++ `catch (const E& e)`: a block whose parameter binds over it.
    Catch,
    /// Objective-C `@catch (NSException *e)`: the same, its declarator
    /// read from the clause itself.
    ObjcCatch,
    /// Objective-C `for (id x in xs)`: a block whose variable binds after
    /// the collection.
    ForIn,
}

/// C (WS27): a function's parameters (a K&R identifier when a K&R
/// declaration types it),
/// in scope over the whole definition; each declarator of a declaration
/// in a function body (arrays, pointers, function-pointer variables,
/// `static` locals, `for` init declarations), in scope from the end of
/// that declarator, its initializer included, to the end of its block or
/// `for`. The parameter names of a function-pointer declarator (`int
/// (*cb)(int y)`) and a block-scope prototype (`int proto(int);`) bind
/// nothing; file-scope declarations are not locals.
///
/// C's declarators do not fit the table-driven walk (a
/// `function_declarator` holds a variable only around a parenthesized
/// declarator), so this is its own single cursor walk, by kind id.
///
/// Objective-C (`objc`) shares it: its C functions and declarations parse
/// as C's, and a method (`- (void)go:(void (^)(void))cb`) binds its
/// parameters over its definition as a function does, a block literal
/// (`^(int y) { … }`) its parameters over the block, `for (id x in xs)`
/// its variable after the collection, and `@catch (E *e)` its variable
/// over the clause. A block-pointer variable (`void (^blk)(int) = …`) is
/// a variable as a function pointer is.
fn collect_c(tree: &Tree, src: &[u8], cpp: bool, objc: bool) -> Vec<LocalBinding> {
    let lang = tree.language();
    let roles: Vec<CRole> = (0..lang.node_kind_count())
        .map(|id| match lang.node_kind_for_id(id as u16).unwrap_or("") {
            "function_definition" | "lambda_expression" => CRole::Function,
            "method_definition" | "block_literal" if objc => CRole::Function,
            // `for (id x in xs)`: no `initializer` field, the variable a
            // direct child.
            "for_statement" if objc => CRole::ForIn,
            "catch_clause" if objc => CRole::ObjcCatch,
            "declaration" | "condition_declaration" => CRole::Declaration,
            "compound_statement" | "for_statement" | "if_statement"
            | "switch_statement" | "while_statement" => CRole::Block,
            "for_range_loop" => CRole::ForRange,
            "catch_clause" => CRole::Catch,
            _ => CRole::Other,
        })
        .collect();
    let mut w = CWalk {
        roles,
        src,
        out: Vec::new(),
        blocks: Vec::new(),
        in_function: 0,
        cpp,
    };
    let mut cursor = tree.walk();
    w.visit(&mut cursor);
    let mut out = w.out;
    out.sort_by_key(|b| (b.start_byte, b.end_byte));
    out.dedup();
    out
}

/// `[x = x]` and `[x = std::move(x)]`: the enclosing `x`, as `[x]` is.
fn captures_itself(cap: Node<'_>, left: Node<'_>, src: &[u8]) -> bool {
    let text = |n: Node<'_>| n.utf8_text(src).unwrap_or("").trim().to_string();
    let Some(mut right) = cap.child_by_field_name("right") else {
        return false;
    };
    if right.kind() == "call_expression"
        && right
            .child_by_field_name("function")
            .is_some_and(|f| text(f) == "std::move")
        && let Some(args) = right.child_by_field_name("arguments")
        && args.named_child_count() == 1
        && let Some(moved) = args.named_child(0)
    {
        right = moved;
    }
    right.kind() == "identifier" && text(right) == text(left)
}

struct CWalk<'s> {
    roles: Vec<CRole>,
    src: &'s [u8],
    out: Vec<LocalBinding>,
    /// End bytes of the blocks (and `for`s) of the current function
    /// enclosing the node being walked, innermost last.
    blocks: Vec<u32>,
    in_function: u32,
    /// C++ (`cgg_lang` calls this walk for C and C++).
    cpp: bool,
}

impl CWalk<'_> {
    fn role(&self, n: Node<'_>) -> CRole {
        self.roles
            .get(n.kind_id() as usize)
            .copied()
            .unwrap_or(CRole::Other)
    }

    fn visit(&mut self, cursor: &mut tree_sitter::TreeCursor<'_>) {
        let node = cursor.node();
        let role = self.role(node);
        match role {
            CRole::Function => {
                self.parameters(node);
                self.in_function += 1;
            }
            CRole::Declaration if self.in_function > 0 => {
                if let Some(&end) = self.blocks.last() {
                    self.declaration(node, end);
                }
            }
            CRole::Block if self.in_function > 0 => {
                self.blocks.push(node.end_byte() as u32)
            }
            CRole::ForRange if self.in_function > 0 => {
                let end = node.end_byte() as u32;
                self.blocks.push(end);
                let from = node
                    .child_by_field_name("right")
                    .map_or(node.start_byte(), |r| r.end_byte())
                    as u32;
                if let Some(d) = node.child_by_field_name("declarator") {
                    for name in c_variables(d) {
                        self.push(name, from, end, node.start_byte() as u32, false);
                    }
                }
            }
            CRole::ForIn if self.in_function > 0 => {
                let end = node.end_byte() as u32;
                self.blocks.push(end);
                // `for (T x in xs)`: the variable is the declarator before
                // `in`, in scope after the collection. A C `for (;;)` has
                // no `in` and binds through its `initializer` declaration.
                let mut c = node.walk();
                let kids: Vec<Node<'_>> = node.children(&mut c).collect();
                if let Some(at) = kids.iter().position(|k| k.kind() == "in") {
                    let from =
                        kids.get(at + 1).map_or(node.start_byte(), |n| n.end_byte())
                            as u32;
                    if let Some(name) = kids[..at]
                        .iter()
                        .rev()
                        .find(|k| k.is_named())
                        .and_then(|d| c_variable(*d))
                    {
                        self.push(name, from, end, node.start_byte() as u32, false);
                    }
                }
            }
            CRole::ObjcCatch if self.in_function > 0 => {
                let end = node.end_byte() as u32;
                self.blocks.push(end);
                // `@catch (NSException *e)`: the declarator inside the
                // clause's `type_name`.
                let mut c = node.walk();
                let ty = node
                    .named_children(&mut c)
                    .find(|n| n.kind() == "type_name");
                if let Some(ty) = ty {
                    let mut tc = ty.walk();
                    let name = ty
                        .named_children(&mut tc)
                        .filter(|n| {
                            n.kind().ends_with("declarator") || n.kind() == "identifier"
                        })
                        .last()
                        .and_then(c_variable);
                    if let Some(name) = name {
                        self.push(
                            name,
                            ty.start_byte() as u32,
                            end,
                            ty.start_byte() as u32,
                            false,
                        );
                    }
                }
            }
            CRole::Catch if self.in_function > 0 => {
                let end = node.end_byte() as u32;
                self.blocks.push(end);
                if let Some(list) = node.child_by_field_name("parameters") {
                    let mut c = list.walk();
                    for p in list.named_children(&mut c) {
                        if let Some(name) =
                            p.child_by_field_name("declarator").and_then(c_variable)
                        {
                            self.push(
                                name,
                                list.start_byte() as u32,
                                end,
                                list.start_byte() as u32,
                                false,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            loop {
                self.visit(cursor);
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
            cursor.goto_parent();
        }
        match role {
            CRole::Function => self.in_function -= 1,
            CRole::Block
            | CRole::ForRange
            | CRole::Catch
            | CRole::ForIn
            | CRole::ObjcCatch
                if self.in_function > 0 =>
            {
                self.blocks.pop();
            }
            _ => {}
        }
    }

    fn push(&mut self, name: Node<'_>, start: u32, end: u32, decl: u32, param: bool) {
        let name = name.utf8_text(self.src).unwrap_or("").trim();
        if name.is_empty() || start >= end {
            return;
        }
        self.out.push(LocalBinding {
            name: name.to_string(),
            start_byte: start,
            end_byte: end,
            decl_byte: decl.min(start),
            param,
        });
    }

    /// The parameters of a function definition: its own declarator
    /// chain's `function_declarator` (through pointers and attributes, as
    /// in `int *f(int x)`), each `parameter_declaration`'s variable or a
    /// K&R identifier.
    fn parameters(&mut self, def: Node<'_>) {
        // An Objective-C method: each `method_parameter`'s name, the last
        // identifier written in it (`:(int)size`), over the definition.
        if def.kind() == "method_definition" {
            let (start, end) = (def.start_byte() as u32, def.end_byte() as u32);
            let mut c = def.walk();
            for p in def
                .named_children(&mut c)
                .filter(|n| n.kind() == "method_parameter")
            {
                let name = p
                    .child_by_field_name("declarator")
                    .and_then(c_variable)
                    .or_else(|| {
                        let mut pc = p.walk();
                        p.named_children(&mut pc)
                            .filter(|n| n.kind() == "identifier")
                            .last()
                    });
                if let Some(name) = name {
                    self.push(name, start, end, start, true);
                }
            }
            return;
        }
        let mut d = def.child_by_field_name("declarator");
        let mut list = None;
        // An Objective-C block literal: its own parameter list.
        if def.kind() == "block_literal" {
            let mut c = def.walk();
            list = def
                .named_children(&mut c)
                .find(|n| n.kind() == "parameter_list");
            d = None;
        }
        // A C++ lambda: its parameters, and its init-captures (`[x =
        // std::move(y)]`), which bind over its body; a plain capture names
        // the enclosing variable.
        if def.kind() == "lambda_expression" {
            let (start, end) = (def.start_byte() as u32, def.end_byte() as u32);
            if let Some(caps) = def.child_by_field_name("captures") {
                let mut c = caps.walk();
                for cap in caps.named_children(&mut c) {
                    if cap.kind() == "lambda_capture_initializer"
                        && let Some(left) = cap.child_by_field_name("left")
                        && left.kind() == "identifier"
                        && !captures_itself(cap, left, self.src)
                    {
                        self.push(left, start, end, start, true);
                    }
                }
            }
        }
        for _ in 0..8 {
            let Some(n) = d else { break };
            match n.kind() {
                "function_declarator" | "abstract_function_declarator" => {
                    list = n.child_by_field_name("parameters");
                    break;
                }
                "pointer_declarator"
                | "reference_declarator"
                | "attributed_declarator"
                | "parenthesized_declarator" => {
                    d = n.child_by_field_name("declarator").or_else(|| {
                        n.named_child(n.named_child_count().saturating_sub(1) as u32)
                    });
                }
                _ => break,
            }
        }
        let Some(list) = list else { return };
        let (start, end) = (def.start_byte() as u32, def.end_byte() as u32);
        // A K&R identifier is a parameter only when a declaration between
        // the declarator and the body types it (`int kr(a) int a; {…}`):
        // a macro header misparsed as a definition (`STDMETHOD_(HRESULT,
        // CreateBitmap)(…)`, which swallows the methods after it as
        // "declarations") names no parameters.
        let mut kr_declared: Vec<&str> = Vec::new();
        {
            let mut c = def.walk();
            for n in def.named_children(&mut c) {
                if self.role(n) != CRole::Declaration {
                    continue;
                }
                let mut dc = n.walk();
                for d in n.children_by_field_name("declarator", &mut dc) {
                    if let Some(id) = c_variable(d) {
                        kr_declared.push(id.utf8_text(self.src).unwrap_or(""));
                    }
                }
            }
        }
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let name = match p.kind() {
                "identifier"
                    if kr_declared.contains(&p.utf8_text(self.src).unwrap_or("")) =>
                {
                    Some(p)
                }
                // C++ `int n = 0` and `Args&&... args` too.
                "parameter_declaration"
                | "optional_parameter_declaration"
                | "variadic_parameter_declaration" => {
                    p.child_by_field_name("declarator").and_then(c_variable)
                }
                _ => None,
            };
            if let Some(name) = name {
                self.push(name, start, end, start, true);
            }
        }
    }

    /// Each variable a block-scope declaration declares, from the end of
    /// its declarator to `end`; none after a parse error in the declaration.
    fn declaration(&mut self, decl: Node<'_>, end: u32) {
        // A declarator after a parse error is not trusted: C++ read as C
        // (`STDMETHOD(F)(…) PURE; using Base::F;`) leaves `F` as one. An
        // error inside an initializer (`T *dep = va_arg(ap, struct T *);`)
        // comes after its declarator, which stands.
        let first_error = if decl.has_error() {
            let mut c = decl.walk();
            decl.children(&mut c)
                .find(|n| n.is_error() || n.is_missing())
                .map(|n| n.start_byte())
        } else {
            None
        };
        let at = decl.start_byte() as u32;
        let mut c = decl.walk();
        let declarators: Vec<Node<'_>> =
            decl.children_by_field_name("declarator", &mut c).collect();
        // C++: an object-like macro alone on the line before a statement
        // (`_LIBCPP_SUPPRESS_DEPRECATED_PUSH` then `install(new F(n));`)
        // parses as that statement's type, making the call a declaration
        // of a variable. An ALL-CAPS type name with the declarator on a
        // later line is that macro, not a declaration.
        if self.cpp
            && let (Some(ty), Some(first)) =
                (decl.child_by_field_name("type"), declarators.first())
            && ty.kind() == "type_identifier"
            && ty.end_position().row < first.start_position().row
            && ty.utf8_text(self.src).is_ok_and(|t| {
                t.chars()
                    .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
                    && t.chars().any(|ch| ch.is_ascii_uppercase())
            })
        {
            return;
        }
        for d in declarators {
            if first_error.is_some_and(|e| e < d.start_byte()) {
                continue;
            }
            let names = c_variables(d);
            // C++'s most vexing parse: `AXTree tree(state);` in a body reads
            // as a function declaration; a block-scope function declaration
            // is rare, a variable constructed with arguments is not.
            let names = if names.is_empty()
                && self.cpp
                && d.kind() == "function_declarator"
                && vexing_parse(decl, d)
            {
                d.child_by_field_name("declarator")
                    .filter(|n| n.kind() == "identifier")
                    .into_iter()
                    .collect()
            } else {
                names
            };
            for name in names {
                self.push(name, d.end_byte() as u32, end, at, false);
            }
        }
    }
}

/// The identifier a C declarator declares as a variable: through pointer,
/// array, init, parenthesized and attributed layers, and a function
/// declarator only around a parenthesized one (`(*cb)(int)` is a
/// variable, `proto(int)` a function).
fn c_variable(mut d: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..16 {
        match d.kind() {
            "identifier" => return Some(d),
            // A pointer to a function: `(*cb)(int)`. A parenthesized name
            // alone (`(f)(int)`, `STDMETHOD(Name)(…)`) declares a function.
            "function_declarator" => {
                d = d
                    .child_by_field_name("declarator")
                    .filter(|inner| inner.kind() == "parenthesized_declarator")?;
                let mut c = d.walk();
                if !d.named_children(&mut c).any(|n| {
                    matches!(n.kind(), "pointer_declarator" | "block_pointer_declarator")
                }) {
                    return None;
                }
            }
            // Objective-C `(^blk)(int)`: a block pointer is a variable as a
            // function pointer is.
            "pointer_declarator"
            | "block_pointer_declarator"
            | "array_declarator"
            | "init_declarator"
            | "parenthesized_declarator"
            | "attributed_declarator"
            | "reference_declarator"
            | "variadic_declarator" => {
                d = d.child_by_field_name("declarator").or_else(|| {
                    d.named_child(d.named_child_count().checked_sub(1)? as u32)
                })?;
            }
            _ => return None,
        }
    }
    None
}

/// C++'s most vexing parse in a function body: `AXTree tree(state);`
/// read as a function declaration. Only that shape: no `auto` return or
/// storage class (`static auto map(T) -> int;` is a declaration), and
/// every "parameter" a bare type name with no declarator, as an argument
/// expression would parse.
fn vexing_parse(decl: Node<'_>, d: Node<'_>) -> bool {
    let mut c = decl.walk();
    let plain_type = decl.children(&mut c).all(|n| {
        !matches!(
            n.kind(),
            "storage_class_specifier" | "placeholder_type_specifier" | "auto"
        )
    });
    let Some(params) = d.child_by_field_name("parameters") else {
        return false;
    };
    let mut pc = params.walk();
    let args: Vec<Node<'_>> = params.named_children(&mut pc).collect();
    plain_type
        && !args.is_empty()
        && args.iter().all(|p| {
            p.kind() == "parameter_declaration"
                && p.child_by_field_name("declarator").is_none()
                && p.child_by_field_name("type").is_some_and(|t| {
                    matches!(t.kind(), "type_identifier" | "qualified_identifier")
                })
                && p.named_child_count() == 1
        })
        && d.child_by_field_name("declarator")
            .is_some_and(|n| n.kind() == "identifier")
        && d.next_named_sibling()
            .is_none_or(|n| n.kind() != "trailing_return_type")
}

/// [`c_variable`], and each name of a C++ structured binding (`auto [a,
/// b] = …`).
fn c_variables(d: Node<'_>) -> Vec<Node<'_>> {
    let inner = if d.kind() == "init_declarator" {
        d.child_by_field_name("declarator").unwrap_or(d)
    } else {
        d
    };
    let inner = if inner.kind() == "reference_declarator" {
        inner.named_child(0).unwrap_or(inner)
    } else {
        inner
    };
    if inner.kind() == "structured_binding_declarator" {
        let mut c = inner.walk();
        return inner
            .named_children(&mut c)
            .filter(|n| n.kind() == "identifier")
            .collect();
    }
    c_variable(d).into_iter().collect()
}

/// Groovy callables: a binding is a local only inside one (or a closure).
const GROOVY_CALLABLES: &[&str] = &[
    "method_declaration",
    "constructor_declaration",
    "compact_constructor_declaration",
    "static_initializer",
    "lambda_expression",
    "closure",
];

/// Groovy bodies whose declarations are members (fields), not locals.
const GROOVY_TYPE_BODIES: &[&str] = &["class_body", "enum_body"];

/// Groovy nodes a declaration's scope ends with (callables and closures
/// too).
const GROOVY_BLOCKS: &[&str] = &[
    "block",
    "switch_case",
    "switch_arrow_case",
    "for_statement",
    "for_in_statement",
    "source_file",
];

/// Groovy declarations a script's own variables are not visible in: a
/// script's methods and types see only their own and their class's names.
const GROOVY_OPAQUE: &[&str] = &[
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "trait_declaration",
    "annotation_type_declaration",
    "record_declaration",
    "method_declaration",
    "constructor_declaration",
];

/// Groovy (WS27): parameters of methods, constructors and script
/// functions, in scope over the definition; closure parameters (`{ a, b
/// -> … }`, typed or not) and lambda parameters over the closure or
/// lambda, and the implicit `it` of a closure with no parameter list;
/// `def` and typed locals, from the end of their declaration (past the
/// lines that continue it) to the end of their block, closure or callable;
/// classic `for` initializers; `for (x in xs)` / `for (T x : xs)` after
/// the iterated value; `catch` parameters; try-with-resources; multiple
/// assignment `def (a, b) = …`. Fields and properties are members, not
/// locals, and a command expression (`noop thing`) declares nothing.
///
/// A script's own `def x = …` (outside every class and method) is in
/// scope in the script body and its closures, not in the script's
/// methods or classes. Where the file has a parse error, only in a file
/// that declares no type: there a top-level declaration may be a member
/// of a class the parser lost.
fn collect_groovy(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut w = GroovyWalk {
        src,
        out: Vec::new(),
        script: Vec::new(),
        opaque: Vec::new(),
        declares_type: false,
    };
    let mut chain: Vec<Node<'_>> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        w.visit(node, &chain);
        if cursor.goto_first_child() {
            chain.push(node);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                w.finish_script(tree.root_node().has_error());
                let mut out = w.out;
                out.sort_by_key(|b| (b.start_byte, b.end_byte));
                out.dedup();
                return out;
            }
            chain.pop();
        }
    }
}

/// Where a Groovy declaration lives.
enum GroovyCtx {
    /// A member of a type: not a local.
    Field,
    /// Inside a callable or closure, in scope to this byte.
    Local(u32),
    /// A script's own variable, in scope to this byte outside the
    /// script's methods and types.
    Script(u32),
}

struct GroovyWalk<'s> {
    src: &'s [u8],
    out: Vec<LocalBinding>,
    /// Script variables: name, declaration start, scope start and end.
    script: Vec<(String, u32, u32, u32)>,
    /// Outermost spans of the file's types and methods, in source order.
    opaque: Vec<(u32, u32)>,
    /// The file declares a type somewhere.
    declares_type: bool,
}

impl GroovyWalk<'_> {
    fn text(&self, n: Node<'_>) -> &str {
        n.utf8_text(self.src).unwrap_or("")
    }

    fn push(&mut self, name: &str, start: usize, end: usize, decl: usize, param: bool) {
        if !groovy_ident(name) || start >= end {
            return;
        }
        self.out.push(LocalBinding {
            name: name.to_string(),
            start_byte: start as u32,
            end_byte: end as u32,
            decl_byte: decl.min(start) as u32,
            param,
        });
    }

    /// Each parameter of `list` (`formal_parameters`, `closure_parameters`)
    /// is in scope over `owner`.
    fn params(&mut self, list: Node<'_>, owner: Node<'_>) {
        let mut c = list.walk();
        let names: Vec<String> = list
            .named_children(&mut c)
            .filter(|p| matches!(p.kind(), "formal_parameter" | "closure_parameter"))
            .filter_map(|p| p.child_by_field_name("name"))
            .map(|n| self.text(n).to_string())
            .collect();
        for name in names {
            self.push(
                &name,
                owner.start_byte(),
                owner.end_byte(),
                owner.start_byte(),
                true,
            );
        }
    }

    fn visit(&mut self, node: Node<'_>, chain: &[Node<'_>]) {
        let kind = node.kind();
        if GROOVY_OPAQUE.contains(&kind)
            && self
                .opaque
                .last()
                .is_none_or(|&(_, e)| (node.start_byte() as u32) >= e)
        {
            self.opaque
                .push((node.start_byte() as u32, node.end_byte() as u32));
        }
        if GROOVY_OPAQUE.contains(&kind)
            && !matches!(kind, "method_declaration" | "constructor_declaration")
        {
            self.declares_type = true;
        }
        match kind {
            // A method's, constructor's or script function's own list.
            "formal_parameters" => {
                let Some(owner) = chain.last().copied() else {
                    return;
                };
                if matches!(
                    owner.kind(),
                    "method_declaration" | "constructor_declaration"
                ) {
                    self.params(node, owner);
                }
            }
            "closure" => {
                let mut c = node.walk();
                match node
                    .named_children(&mut c)
                    .find(|n| n.kind() == "closure_parameters")
                {
                    Some(list) => self.params(list, node),
                    // `xs.each { it.go() }`.
                    None => self.out.push(LocalBinding {
                        name: "it".to_string(),
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        decl_byte: node.start_byte() as u32,
                        param: true,
                    }),
                }
            }
            "lambda_expression" => {
                let Some(params) = node.child_by_field_name("parameters") else {
                    return;
                };
                match params.kind() {
                    "identifier" => {
                        let name = self.text(params).to_string();
                        self.push(
                            &name,
                            node.start_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            true,
                        );
                    }
                    "formal_parameters" => self.params(params, node),
                    _ => {}
                }
            }
            "local_variable_declaration" | "multi_assignment_declaration" => {
                if groovy_declaration_has_error(node) {
                    return;
                }
                let mut names = Vec::new();
                if let Some(n) = node.child_by_field_name("name") {
                    names.push(self.text(n).to_string());
                }
                let mut c = node.walk();
                for d in node.named_children(&mut c) {
                    if matches!(d.kind(), "variable_declarator" | "rest_declarator")
                        && let Some(n) = d.child_by_field_name("name")
                    {
                        names.push(self.text(n).to_string());
                    }
                }
                self.declare(names, node.start_byte(), node.end_byte(), chain);
            }
            // `for (x in xs)` / `for (T x : xs)`: after the iterated value.
            "for_in_statement" => {
                if let Some(n) = node.child_by_field_name("variable") {
                    let from = node
                        .child_by_field_name("value")
                        .map_or(n.end_byte(), |v| v.end_byte());
                    let name = self.text(n).to_string();
                    self.push(&name, from, node.end_byte(), node.start_byte(), false);
                }
            }
            "catch_formal_parameter" => {
                if let (Some(n), Some(clause)) =
                    (node.child_by_field_name("name"), chain.last().copied())
                    && clause.kind() == "catch_clause"
                {
                    let name = self.text(n).to_string();
                    self.push(
                        &name,
                        n.end_byte(),
                        clause.end_byte(),
                        clause.start_byte(),
                        false,
                    );
                }
            }
            // `try (def r = open()) { … }`.
            "resource" => {
                if let Some(n) = node.child_by_field_name("name")
                    && let Some(t) =
                        chain.iter().rev().find(|p| p.kind() == "try_statement")
                {
                    let name = self.text(n).to_string();
                    self.push(
                        &name,
                        node.end_byte(),
                        t.end_byte(),
                        node.start_byte(),
                        false,
                    );
                }
            }
            _ => {}
        }
    }

    /// Record a declaration of `names` whose statement starts at `decl`
    /// and whose names are in scope from `start`.
    fn declare(
        &mut self,
        names: Vec<String>,
        decl: usize,
        start: usize,
        chain: &[Node<'_>],
    ) {
        match groovy_ctx(chain) {
            GroovyCtx::Field => {}
            GroovyCtx::Local(end) => {
                for n in names {
                    self.push(&n, start, end as usize, decl, false);
                }
            }
            GroovyCtx::Script(end) => {
                for n in names {
                    self.script.push((n, decl as u32, start as u32, end));
                }
            }
        }
    }

    /// A script variable is in scope over the rest of its block, except
    /// inside the script's methods and types.
    fn finish_script(&mut self, has_error: bool) {
        if has_error && self.declares_type {
            return;
        }
        let opaque = std::mem::take(&mut self.opaque);
        for (name, decl, start, end) in std::mem::take(&mut self.script) {
            let mut from = start;
            for &(s, e) in &opaque {
                if e <= from || s >= end {
                    continue;
                }
                if from < s {
                    self.push(&name, from as usize, s as usize, decl as usize, false);
                }
                from = from.max(e);
            }
            if from < end {
                self.push(&name, from as usize, end as usize, decl as usize, false);
            }
        }
    }
}

/// Whether a declaration under `chain` is a member, a local or a
/// script variable, and where its scope ends.
fn groovy_ctx(chain: &[Node<'_>]) -> GroovyCtx {
    let mut block_end: Option<u32> = None;
    for n in chain.iter().rev() {
        let k = n.kind();
        if GROOVY_CALLABLES.contains(&k) {
            return GroovyCtx::Local(block_end.unwrap_or(n.end_byte() as u32));
        }
        if GROOVY_TYPE_BODIES.contains(&k) {
            // A block directly in a class body is an initializer.
            return match block_end {
                Some(e) => GroovyCtx::Local(e),
                None => GroovyCtx::Field,
            };
        }
        if k == "source_file" {
            return GroovyCtx::Script(block_end.unwrap_or(n.end_byte() as u32));
        }
        if block_end.is_none() && GROOVY_BLOCKS.contains(&k) {
            block_end = Some(n.end_byte() as u32);
        }
    }
    GroovyCtx::Field
}

/// Whether an ERROR sits directly in a Groovy declaration or one of its
/// declarators. An error inside a value (`new X([:])`) is not one.
pub(crate) fn groovy_declaration_has_error(node: Node<'_>) -> bool {
    let mut c = node.walk();
    node.children(&mut c).any(|k| {
        k.is_error()
            || k.is_missing()
            || (k.kind() == "variable_declarator" && {
                let mut dc = k.walk();
                k.children(&mut dc).any(|d| d.is_error() || d.is_missing())
            })
    })
}

fn groovy_ident(s: &str) -> bool {
    let mut cs = s.chars();
    cs.next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && cs.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        && s != "_"
}

/// Whether an R local assigned a literal (`f <- 1`, `f <- "x"`) is
/// recorded: a call `f()` looks only for a function binding, so a local
/// holding a number or a string does not hide the function `f`.
const R_LITERAL_LOCALS_SHADOW: bool = false;

/// R (WS27): a function's parameters (`function(x, y = 1, ...)`, `\(x)`),
/// in scope over the function; inside a function body, a variable
/// assigned with `<-`, `=` or `->` or by `assign("x", …)` with a literal
/// name and no environment argument, and a `for` variable (after its
/// sequence), each in scope to the end of the function: R scopes a local
/// by function, not by block, and a nested function sees it. `<<-` and
/// `->>` assign an enclosing or global binding, never a local; a
/// top-level assignment is the file's, not a local. A call `f()` looks
/// only for a function, so a binding known to hold something else does
/// not shadow one: a local assigned a literal number or string
/// (`R_LITERAL_LOCALS_SHADOW`), a parameter whose default is a number,
/// string or logical, and a binding of a call of its own name (`x <-
/// x()`, `tz = tz()`), which holds that function's result. One assigned
/// a function or any other value (whose kind is unknown) does.
fn collect_r(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out = Vec::new();
    // The enclosing function definitions of the current node.
    let mut funcs: Vec<Node<'_>> = Vec::new();
    let mut chain: Vec<Node<'_>> = Vec::new();
    let mut cursor = tree.walk();
    let text = |n: Node<'_>| n.utf8_text(src).unwrap_or("");
    let push = |out: &mut Vec<LocalBinding>,
                name: &str,
                start: usize,
                end: usize,
                decl: usize,
                param: bool| {
        let name = name.trim_matches('`');
        if name.is_empty() || name == "..." || start >= end {
            return;
        }
        out.push(LocalBinding {
            name: name.to_string(),
            start_byte: start as u32,
            end_byte: end as u32,
            decl_byte: decl.min(start) as u32,
            param,
        });
    };
    loop {
        let node = cursor.node();
        match node.kind() {
            "function_definition" => {
                if let Some(ps) = node.child_by_field_name("parameters") {
                    let mut c = ps.walk();
                    for p in ps.children_by_field_name("parameter", &mut c) {
                        if let Some(n) = p.child_by_field_name("name")
                            && n.kind() == "identifier"
                            && !p.child_by_field_name("default").is_some_and(|d| {
                                r_holds_no_function(d, text(n), src, true)
                            })
                        {
                            push(
                                &mut out,
                                text(n),
                                node.start_byte(),
                                node.end_byte(),
                                node.start_byte(),
                                true,
                            );
                        }
                    }
                }
            }
            "binary_operator" if !funcs.is_empty() => {
                let op = node.child_by_field_name("operator").map(text).unwrap_or("");
                let (target, value) = match op {
                    "<-" | "=" => (
                        node.child_by_field_name("lhs"),
                        node.child_by_field_name("rhs"),
                    ),
                    "->" => (
                        node.child_by_field_name("rhs"),
                        node.child_by_field_name("lhs"),
                    ),
                    _ => (None, None),
                };
                if let (Some(t), Some(v)) = (target, value)
                    && matches!(t.kind(), "identifier" | "string")
                    && !r_holds_no_function(v, r_target_name(t, src), src, false)
                {
                    let name = if t.kind() == "string" {
                        t.child_by_field_name("content").map(text).unwrap_or("")
                    } else {
                        text(t)
                    };
                    let f = funcs[funcs.len() - 1];
                    push(
                        &mut out,
                        name,
                        node.end_byte(),
                        f.end_byte(),
                        node.start_byte(),
                        false,
                    );
                }
            }
            "call" if !funcs.is_empty() => {
                if let Some(f) = node.child_by_field_name("function")
                    && f.kind() == "identifier"
                    && cgg_core::stdlib::R_ASSIGN_FUNCTIONS.contains(&text(f))
                    && let Some(args) = node.child_by_field_name("arguments")
                {
                    let mut c = args.walk();
                    let args: Vec<Node<'_>> =
                        args.children_by_field_name("argument", &mut c).collect();
                    let elsewhere = args.iter().any(|a| {
                        a.child_by_field_name("name").is_some_and(|n| {
                            cgg_core::stdlib::R_ASSIGN_ELSEWHERE_ARGS.contains(&text(n))
                        })
                    });
                    let positional: Vec<&Node<'_>> = args
                        .iter()
                        .filter(|a| a.child_by_field_name("name").is_none())
                        .collect();
                    if !elsewhere
                        && positional.len() == 2
                        && let Some(name) = positional[0].child_by_field_name("value")
                        && name.kind() == "string"
                        && let Some(value) = positional[1].child_by_field_name("value")
                        && !r_holds_no_function(
                            value,
                            name.child_by_field_name("content").map(text).unwrap_or(""),
                            src,
                            false,
                        )
                    {
                        let n =
                            name.child_by_field_name("content").map(text).unwrap_or("");
                        let f = funcs[funcs.len() - 1];
                        push(
                            &mut out,
                            n,
                            node.end_byte(),
                            f.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            "for_statement" if !funcs.is_empty() => {
                if let Some(v) = node.child_by_field_name("variable")
                    && v.kind() == "identifier"
                {
                    let from = node
                        .child_by_field_name("sequence")
                        .map_or(v.end_byte(), |s| s.end_byte());
                    let f = funcs[funcs.len() - 1];
                    push(
                        &mut out,
                        text(v),
                        from,
                        f.end_byte(),
                        node.start_byte(),
                        false,
                    );
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            if node.kind() == "function_definition" {
                funcs.push(node);
            }
            chain.push(node);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.sort_by_key(|b| (b.start_byte, b.end_byte));
                out.dedup();
                return out;
            }
            if chain
                .pop()
                .is_some_and(|n| n.kind() == "function_definition")
            {
                funcs.pop();
            }
        }
    }
}

/// The name an R assignment target binds (`x`, `` `x` ``, `"x"`).
fn r_target_name<'s>(t: Node<'_>, src: &'s [u8]) -> &'s str {
    let n = if t.kind() == "string" {
        t.child_by_field_name("content")
    } else {
        Some(t)
    };
    n.and_then(|n| n.utf8_text(src).ok())
        .unwrap_or("")
        .trim_matches('`')
}

/// Whether the value an R binding of `name` holds is known not to be a
/// function, so a call `name()` (which R resolves to a function binding
/// only, skipping any other) passes it by: a literal (for a local, under
/// `R_LITERAL_LOCALS_SHADOW`; for a parameter's default, a number,
/// string or logical, since `NULL` is how an optional function is
/// written), or a call of the function of that very name (`x <- x()`,
/// `tz = tz()`), whose result the binding holds.
fn r_holds_no_function(v: Node<'_>, name: &str, src: &[u8], param: bool) -> bool {
    let own_call = v.kind() == "call"
        && v.child_by_field_name("function").is_some_and(|f| {
            f.kind() == "identifier"
                && f.utf8_text(src).unwrap_or("").trim_matches('`') == name
        });
    let literal = if param {
        r_literal(v) && !matches!(v.kind(), "null" | "na")
    } else {
        !R_LITERAL_LOCALS_SHADOW && r_literal(v)
    };
    own_call || literal
}

/// An R literal number, string or constant, negated or not: a value no
/// call can reach.
fn r_literal(v: Node<'_>) -> bool {
    match v.kind() {
        "float" | "integer" | "complex" | "string" | "na" | "true" | "false" | "null"
        | "inf" | "nan" => true,
        "unary_operator" => v.child_by_field_name("rhs").is_some_and(r_literal),
        "parenthesized_expression" => {
            v.child_by_field_name("body").is_some_and(r_literal)
        }
        _ => false,
    }
}

/// Whether a Julia local assigned a literal number or string is recorded.
/// Julia has no function-only lookup (unlike R): a call through such a
/// local is an error, never the global function of that name.
const JULIA_LITERAL_LOCALS_SHADOW: bool = true;

/// Julia nodes that open a new local scope for the assignments inside
/// them (`if` and `begin` do not).
const JULIA_SCOPES: &[&str] = &[
    "function_definition",
    "macro_definition",
    "arrow_function_expression",
    "do_clause",
    "for_statement",
    "while_statement",
    "let_statement",
    "try_statement",
    "catch_clause",
    "finally_clause",
    "comprehension_expression",
    "generator",
];

/// Julia (WS27): parameters of `function …`, macros, short-form methods
/// (`f(x) = …`), lambdas (`x -> …`, `(x, y) -> …`) and `do x … end`
/// blocks, in scope over the definition: positional, optional, keyword
/// (after `;`), varargs (`xs...`), typed (`x::T`) and destructured
/// (`(a, b)`), each from the end of its own declaration (its default
/// still sees the outer name: `params = params()`); never a `where T`
/// type parameter. Inside a function, a
/// variable assigned with `=` (a name, `x::T` or a tuple) or declared
/// `local`, and a local function (`f(x) = …`, `function f … end`), each
/// in scope from the end of its statement (a local function from its
/// start) to the end of the innermost scope block (`for`, `while`,
/// `let`, `try`, `catch`, a comprehension, a lambda or the function;
/// `if` and `begin` open none), unless the function declares the name
/// `global`. Anywhere, `for` variables (`for x in …`, `for (i, x) in …`,
/// `for i in a, j in b`) after their iterable, comprehension and
/// generator variables over the comprehension, `let` bindings over the
/// `let`, and a `catch e` variable over its clause. A module-level
/// assignment is a global, not a local.
fn collect_julia(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let text = |n: Node<'_>| n.utf8_text(src).unwrap_or("");
    let mut chain: Vec<Node<'_>> = Vec::new();
    // Per enclosing function: the names it declares `global`.
    let mut globals: Vec<(usize, Vec<String>)> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let kind = node.kind();
        let in_function = chain.iter().any(|n| julia_function(*n));
        let push = |out: &mut Vec<LocalBinding>,
                    name: Node<'_>,
                    start: usize,
                    end: usize,
                    decl: usize,
                    param: bool| {
            let t = text(name);
            if t.is_empty() || t == "_" || start >= end {
                return;
            }
            out.push(LocalBinding {
                name: t.to_string(),
                start_byte: start as u32,
                end_byte: end as u32,
                decl_byte: decl.min(start) as u32,
                param,
            });
        };
        // The scope block a statement under `chain` assigns in.
        let scope_end = |chain: &[Node<'_>]| {
            chain
                .iter()
                .rev()
                .find(|n| JULIA_SCOPES.contains(&n.kind()) || julia_short_function(**n))
                .map_or(0, |n| n.end_byte())
        };
        match kind {
            _ if julia_function(node) => {
                if let Some(params) = julia_params(node) {
                    // A parameter is bound from the end of its own
                    // declaration: its default (`params = params()`) still
                    // sees the module's function, a later default sees it.
                    for (n, from) in julia_param_names(params) {
                        push(&mut out, n, from, node.end_byte(), node.start_byte(), true);
                    }
                }
                // `(m::Model)(x) = …` binds `m`.
                if let Some(m) = julia_called_value(node) {
                    push(
                        &mut out,
                        m,
                        node.start_byte(),
                        node.end_byte(),
                        node.start_byte(),
                        true,
                    );
                }
                // A local function names a local of the enclosing scope.
                if in_function && let Some(name) = julia_function_name(node) {
                    let end = scope_end(&chain);
                    push(
                        &mut out,
                        name,
                        node.start_byte(),
                        end,
                        node.start_byte(),
                        false,
                    );
                }
            }
            "global_statement" => {
                if let Some(g) = globals.last_mut() {
                    let mut c = node.walk();
                    for ch in node.named_children(&mut c) {
                        let target = if ch.kind() == "assignment" {
                            ch.named_child(0)
                        } else {
                            Some(ch)
                        };
                        if let Some(t) = target {
                            for n in julia_targets(t) {
                                g.1.push(text(n).to_string());
                            }
                        }
                    }
                }
            }
            "assignment" if in_function => {
                let declared_global =
                    chain.last().is_some_and(|p| p.kind() == "global_statement");
                let op = node.child(1).map(text).unwrap_or("");
                if !declared_global
                    && op == "="
                    && let Some(lhs) = node.named_child(0)
                    && let Some(rhs) = node
                        .named_child(node.named_child_count().saturating_sub(1) as u32)
                    && (JULIA_LITERAL_LOCALS_SHADOW || !julia_literal(rhs))
                {
                    let end = scope_end(&chain);
                    let global = globals.last().map(|g| g.1.clone()).unwrap_or_default();
                    for n in julia_targets(lhs) {
                        if !global.iter().any(|g| g == text(n)) {
                            push(
                                &mut out,
                                n,
                                node.end_byte(),
                                end,
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            "local_statement" if in_function => {
                let end = scope_end(&chain);
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let target = if ch.kind() == "assignment" {
                        ch.named_child(0)
                    } else {
                        Some(ch)
                    };
                    if let Some(t) = target {
                        for n in julia_targets(t) {
                            push(
                                &mut out,
                                n,
                                node.end_byte(),
                                end,
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            "for_binding" => {
                if let Some(target) = node.named_child(0) {
                    // A comprehension's variables are in scope over the
                    // whole comprehension (its body comes first); a loop's
                    // after its iterable, over the loop.
                    let owner = chain.iter().rev().find(|n| {
                        matches!(
                            n.kind(),
                            "for_statement" | "comprehension_expression" | "generator"
                        )
                    });
                    if let Some(owner) = owner {
                        let start = if owner.kind() == "for_statement" {
                            node.end_byte()
                        } else {
                            owner.start_byte()
                        };
                        for n in julia_targets(target) {
                            push(
                                &mut out,
                                n,
                                start,
                                owner.end_byte(),
                                owner.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            "let_statement" => {
                let row = node.start_position().row;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let target = match ch.kind() {
                        "let_binding" => ch.named_child(0),
                        "identifier" if ch.start_position().row == row => Some(ch),
                        _ => None,
                    };
                    if let Some(t) = target {
                        for n in julia_targets(t) {
                            push(
                                &mut out,
                                n,
                                ch.end_byte(),
                                node.end_byte(),
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            "catch_clause" => {
                let row = node.start_position().row;
                if let Some(e) = node.named_child(0)
                    && e.kind() == "identifier"
                    && e.start_position().row == row
                {
                    push(
                        &mut out,
                        e,
                        e.end_byte(),
                        node.end_byte(),
                        node.start_byte(),
                        false,
                    );
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            if julia_function(node) {
                globals.push((node.id(), Vec::new()));
            }
            chain.push(node);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.sort_by_key(|b| (b.start_byte, b.end_byte));
                out.dedup();
                return out;
            }
            if let Some(n) = chain.pop()
                && globals.last().is_some_and(|g| g.0 == n.id())
            {
                globals.pop();
            }
        }
    }
}

/// A short-form method: `f(x) = …` (under `where` or a return type too).
fn julia_short_function(n: Node<'_>) -> bool {
    n.kind() == "assignment"
        && n.named_child(0)
            .map(crate::plugins::julia::short_form_head)
            .is_some_and(|h| h.kind() == "call_expression")
}

/// A Julia callable whose parameters are locals.
fn julia_function(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "function_definition"
            | "macro_definition"
            | "arrow_function_expression"
            | "do_clause"
    ) || julia_short_function(n)
}

/// The node holding a Julia callable's parameters.
pub(crate) fn julia_params(n: Node<'_>) -> Option<Node<'_>> {
    match n.kind() {
        "function_definition" | "macro_definition" => {
            let sig = n.child_by_field_name("signature").or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c).find(|k| k.kind() == "signature")
            })?;
            let head = crate::plugins::julia::short_form_head(sig.named_child(0)?);
            match head.kind() {
                "call_expression" | "macrocall_expression" => {
                    let mut c = head.walk();
                    head.named_children(&mut c)
                        .find(|k| k.kind() == "argument_list")
                }
                // `function (x) … end`, `function (x, y) … end`.
                "argument_list" | "tuple_expression" | "parenthesized_expression" => {
                    Some(head)
                }
                "identifier" if head.id() != sig.named_child(0)?.id() => None,
                _ => None,
            }
        }
        "assignment" => {
            let head = crate::plugins::julia::short_form_head(n.named_child(0)?);
            let mut c = head.walk();
            head.named_children(&mut c)
                .find(|k| k.kind() == "argument_list")
        }
        // `x -> …`, `(x, y) -> …`, `(x::T) -> …`.
        "arrow_function_expression" => n.named_child(0),
        // `do x … end`, `do (a, b) … end`.
        "do_clause" => n.named_child(0).filter(|k| {
            k.kind() == "argument_list"
                && k.start_position().row == n.start_position().row
        }),
        _ => None,
    }
}

/// `m` of `(m::Model)(x) = …`, a method that runs when `m` is called.
pub(crate) fn julia_called_value(n: Node<'_>) -> Option<Node<'_>> {
    let sig = match n.kind() {
        "function_definition" => {
            let mut c = n.walk();
            n.named_children(&mut c)
                .find(|k| k.kind() == "signature")?
                .named_child(0)?
        }
        "assignment" => n.named_child(0)?,
        _ => return None,
    };
    let head = crate::plugins::julia::short_form_head(sig);
    let called = head.named_child(0).filter(|c| {
        head.kind() == "call_expression" && c.kind() == "parenthesized_expression"
    })?;
    let typed = called
        .named_child(0)
        .filter(|t| t.kind() == "typed_expression")?;
    typed.named_child(0).filter(|m| m.kind() == "identifier")
}

/// The name a local function declares (`f(x) = …`, `function f … end`).
fn julia_function_name(n: Node<'_>) -> Option<Node<'_>> {
    let head = match n.kind() {
        "function_definition" => {
            let mut c = n.walk();
            let sig = n.named_children(&mut c).find(|k| k.kind() == "signature")?;
            crate::plugins::julia::short_form_head(sig.named_child(0)?)
        }
        "assignment" => crate::plugins::julia::short_form_head(n.named_child(0)?),
        _ => return None,
    };
    let name = if head.kind() == "call_expression" {
        head.named_child(0)?
    } else {
        head
    };
    (name.kind() == "identifier").then_some(name)
}

/// The names a parameter list binds, each with the end of its own
/// declaration.
pub(crate) fn julia_param_names(list: Node<'_>) -> Vec<(Node<'_>, usize)> {
    let mut out = Vec::new();
    let items: Vec<Node<'_>> = if matches!(
        list.kind(),
        "argument_list" | "tuple_expression" | "parenthesized_expression"
    ) {
        let mut c = list.walk();
        list.named_children(&mut c).collect()
    } else {
        vec![list]
    };
    for item in items {
        let target = match item.kind() {
            // `c = 1`, `k::Int = 3`.
            "named_argument" | "assignment" => item.named_child(0),
            // `xs...`.
            "splat_expression" => item.named_child(0),
            _ => Some(item),
        };
        if let Some(t) = target {
            out.extend(julia_targets(t).into_iter().map(|n| (n, item.end_byte())));
        }
    }
    out
}

/// The names an assignment target or a parameter binds: `x`, `x::T`,
/// `(a, b)`, `a, b`; nothing for an index, a field or a call.
pub(crate) fn julia_targets(t: Node<'_>) -> Vec<Node<'_>> {
    match t.kind() {
        "identifier" => vec![t],
        // `x::T`; an anonymous `::T` names nothing.
        "typed_expression" if t.named_child_count() > 1 => {
            t.named_child(0).map(julia_targets).unwrap_or_default()
        }
        "tuple_expression" | "parenthesized_expression" | "open_tuple" | "bare_tuple" => {
            let mut c = t.walk();
            t.named_children(&mut c).flat_map(julia_targets).collect()
        }
        "splat_expression" => t.named_child(0).map(julia_targets).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// A Julia literal number, string or constant.
fn julia_literal(v: Node<'_>) -> bool {
    matches!(
        v.kind(),
        "integer_literal"
            | "float_literal"
            | "string_literal"
            | "character_literal"
            | "boolean_literal"
    ) || (v.kind() == "unary_expression"
        && v.named_child(v.named_child_count().saturating_sub(1) as u32)
            .is_some_and(julia_literal))
}

/// Whether a Haskell `where`/`let` binding named by an operator
/// (`(<+>) p q = …`) is recorded. No call site carries an operator name
/// (cgg records only `f x` applications headed by a variable), so it can
/// shadow nothing.
const HASKELL_OPERATOR_LOCALS: bool = false;

/// Haskell (WS27): a function clause's argument patterns over the clause
/// (guards, body and its own `where`); `where` bindings over the whole
/// clause they hang off (a `where` function is a local function); an
/// expression `let … in e` over the whole `let` (it is recursive); a
/// `do`-`let` from the statement to the end of the `do`, a `p <- e` bind
/// from its end; a list comprehension's generators and `let`s over the
/// head expression and from the qualifier on; lambda patterns over the
/// lambda; `case`/`\case` alternative patterns over the alternative; a
/// pattern guard (`| Just y <- …`) from the guard to the end of its
/// right-hand side. Patterns bind their variables through as-patterns,
/// constructor applications, tuples, lists, records (`R{f = x}`, a pun
/// `R{f}`; a `{..}` wildcard names nothing the tree shows), bang, lazy and
/// infix patterns; never a constructor, a field name, a type or a view
/// pattern's function. Top-level declarations are the module's, never
/// locals.
pub(crate) fn collect_haskell(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let text = |n: Node<'_>| n.utf8_text(src).unwrap_or("");
    let mut push =
        |name: Node<'_>, start: usize, end: usize, decl: usize, param: bool| {
            let t = text(name);
            if t.is_empty() || t == "_" || start >= end {
                return;
            }
            out.push(LocalBinding {
                name: t.to_string(),
                start_byte: start as u32,
                end_byte: end as u32,
                decl_byte: decl.min(start) as u32,
                param,
            });
        };
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            // A clause's argument patterns; a lambda's.
            "function" | "lambda" => {
                // ``x `f` y = …``: both operands are patterns.
                let head = (node.kind() == "function")
                    .then(|| crate::plugins::haskell::infix_head(node))
                    .flatten();
                let operand = |f| head.and_then(|h| h.child_by_field_name(f));
                for ps in [
                    node.child_by_field_name("patterns"),
                    operand("left_operand"),
                    operand("right_operand"),
                ]
                .into_iter()
                .flatten()
                {
                    for v in haskell_pattern_vars(ps) {
                        push(
                            v,
                            node.start_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            true,
                        );
                    }
                }
                if node.kind() == "function" {
                    haskell_where(node, &mut push);
                }
            }
            // A pattern binding's `where` (`x = … where …`); a `do`
            // statement `p <- e`.
            "bind" => {
                let parent = node.parent();
                if parent.is_some_and(|p| p.kind() == "do" || p.kind() == "mdo") {
                    if let (Some(pat), Some(block)) =
                        (node.child_by_field_name("pattern"), parent)
                    {
                        for v in haskell_pattern_vars(pat) {
                            push(
                                v,
                                node.end_byte(),
                                block.end_byte(),
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                } else {
                    haskell_where(node, &mut push);
                }
            }
            "let_in" => {
                if let Some(binds) = node.child_by_field_name("binds") {
                    for v in haskell_bound_names(binds) {
                        push(
                            v,
                            node.start_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            // `let` as a `do` statement or a comprehension qualifier.
            "let" => {
                if let (Some(parent), Some(binds)) =
                    (node.parent(), node.child_by_field_name("binds"))
                {
                    let names = haskell_bound_names(binds);
                    match parent.kind() {
                        "do" | "mdo" => {
                            for v in names {
                                push(
                                    v,
                                    node.start_byte(),
                                    parent.end_byte(),
                                    node.start_byte(),
                                    false,
                                );
                            }
                        }
                        "qualifiers" => {
                            if let Some(comp) = parent.parent() {
                                let head = comp.child_by_field_name("expression");
                                for v in names {
                                    push(
                                        v,
                                        node.start_byte(),
                                        comp.end_byte(),
                                        node.start_byte(),
                                        false,
                                    );
                                    if let Some(h) = head {
                                        push(
                                            v,
                                            h.start_byte(),
                                            h.end_byte(),
                                            node.start_byte(),
                                            false,
                                        );
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            // `[e | x <- xs, …]`.
            "generator" => {
                if let (Some(pat), Some(comp)) = (
                    node.child_by_field_name("pattern"),
                    node.parent().and_then(|q| q.parent()),
                ) {
                    for v in haskell_pattern_vars(pat) {
                        push(
                            v,
                            node.end_byte(),
                            comp.end_byte(),
                            node.start_byte(),
                            false,
                        );
                        if let Some(head) = comp.child_by_field_name("expression") {
                            push(
                                v,
                                head.start_byte(),
                                head.end_byte(),
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            "alternative" => {
                if let Some(pat) = node.child_by_field_name("pattern") {
                    for v in haskell_pattern_vars(pat) {
                        push(
                            v,
                            node.start_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            true,
                        );
                    }
                }
            }
            // `| Just y <- e, … = rhs`: to the end of the `match`.
            "pattern_guard" => {
                let rhs = std::iter::successors(node.parent(), |n| n.parent())
                    .take(3)
                    .find(|n| n.kind() == "match");
                if let (Some(pat), Some(m)) = (node.child_by_field_name("pattern"), rhs) {
                    for v in haskell_pattern_vars(pat) {
                        push(v, node.end_byte(), m.end_byte(), node.start_byte(), false);
                    }
                }
            }
            _ => {}
        }
        if !haskell_advance(&mut cursor) {
            break;
        }
    }
    out.sort_by_key(|b| (b.start_byte, b.end_byte));
    out.dedup();
    out
}

/// Depth-first step: the first child, else the next sibling of the node
/// or of its nearest ancestor that has one; `false` at the end.
fn haskell_advance(c: &mut tree_sitter::TreeCursor<'_>) -> bool {
    if c.goto_first_child() {
        return true;
    }
    loop {
        if c.goto_next_sibling() {
            return true;
        }
        if !c.goto_parent() {
            return false;
        }
    }
}

/// The `where` bindings of a clause or pattern binding, over the whole
/// clause.
fn haskell_where(
    clause: Node<'_>,
    push: &mut impl FnMut(Node<'_>, usize, usize, usize, bool),
) {
    let mut c = clause.walk();
    let mut after_where = false;
    for ch in clause.children(&mut c) {
        if ch.kind() == "where" {
            after_where = true;
        } else if after_where && ch.kind() == "local_binds" {
            for v in haskell_bound_names(ch) {
                push(
                    v,
                    clause.start_byte(),
                    clause.end_byte(),
                    clause.start_byte(),
                    false,
                );
            }
        }
    }
}

/// The names a `local_binds` block declares: a function's or a binding's
/// name (an operator one under `HASKELL_OPERATOR_LOCALS`), and a pattern
/// binding's variables (`(a, b) = …`); never a type signature.
fn haskell_bound_names(binds: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    let mut c = binds.walk();
    for d in binds.named_children(&mut c) {
        if !matches!(d.kind(), "function" | "bind") {
            continue;
        }
        let infix_name = || {
            crate::plugins::haskell::infix_head(d)?
                .child_by_field_name("operator")
                .filter(|o| o.kind() == "infix_id")?
                .named_child(0)
        };
        if let Some(n) = d.child_by_field_name("name").or_else(infix_name) {
            match n.kind() {
                "variable" => out.push(n),
                "prefix_id" if HASKELL_OPERATOR_LOCALS => out.push(n),
                _ => {}
            }
        } else if let Some(p) = d.child_by_field_name("pattern") {
            out.extend(haskell_pattern_vars(p));
        }
    }
    out
}

/// The variables a pattern binds.
fn haskell_pattern_vars(p: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    let mut stack = vec![p];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "variable" => out.push(n),
            "constructor"
            | "operator"
            | "constructor_operator"
            | "literal"
            | "wildcard" => {}
            // `R{f = x}` binds `x`; a pun `R{f}` binds `f`.
            "field_pattern" => match n.child_by_field_name("pattern") {
                Some(inner) => stack.push(inner),
                None => {
                    if let Some(f) = n.child_by_field_name("field") {
                        let mut c = f.walk();
                        out.extend(
                            f.named_children(&mut c).filter(|k| k.kind() == "variable"),
                        );
                    }
                }
            },
            _ => {
                let mut c = n.walk();
                for (i, ch) in n.children(&mut c).enumerate() {
                    // A type annotation, a view pattern's function, a
                    // constructor applied: none binds.
                    let field = n.field_name_for_child(i as u32).unwrap_or("");
                    if !matches!(
                        field,
                        "type" | "expression" | "function" | "operator" | "kind"
                    ) {
                        stack.push(ch);
                    }
                }
            }
        }
    }
    out.sort_by_key(|n| n.start_byte());
    out
}

/// Whether a Nix `rec { … }` attrset's attributes are recorded as
/// bindings in scope inside the set.
const NIX_REC_LOCALS: bool = true;

/// Nix (WS27): a lambda's parameter (`x: body`), its formals (`{ a, b ?
/// d, ... }`) and `@` name (`args@{ … }`, `{ … }@args`), over the whole
/// lambda: the body and the formals' defaults, which see each other (a
/// file whose top level is a lambda binds `pkgs`, `lib` … over the file);
/// a `let … in e`'s bindings over the whole `let` (recursive), `inherit
/// x;` and `inherit (s) x;` included (not `inherit (import ./f.nix …) x;`,
/// another name for that file's `x`); a `rec { … }` set's attributes over
/// the set (`NIX_REC_LOCALS`). A binding `a.b = …` binds `a`. Never a
/// plain attrset's keys, a top-level binding, or a `with e;` scope, which
/// is dynamic and never shadows a lexical name.
fn collect_nix(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let mut push = |name: Node<'_>, scope: Node<'_>, param: bool| {
        let t = name.utf8_text(src).unwrap_or("");
        if t.is_empty() {
            return;
        }
        out.push(LocalBinding {
            name: t.to_string(),
            start_byte: scope.start_byte() as u32,
            end_byte: scope.end_byte() as u32,
            decl_byte: scope.start_byte() as u32,
            param,
        });
    };
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "function_expression" => {
                if let Some(u) = node.child_by_field_name("universal") {
                    push(u, node, true);
                }
                if let Some(formals) = node.child_by_field_name("formals") {
                    let mut c = formals.walk();
                    for f in formals.children_by_field_name("formal", &mut c) {
                        if let Some(n) = f.child_by_field_name("name") {
                            push(n, node, true);
                        }
                    }
                }
            }
            "let_expression" => {
                let mut c = node.walk();
                for set in node
                    .named_children(&mut c)
                    .filter(|n| n.kind() == "binding_set")
                {
                    for n in nix_bound_names(set, src) {
                        push(n, node, false);
                    }
                }
            }
            "rec_attrset_expression" if NIX_REC_LOCALS => {
                let mut c = node.walk();
                for set in node
                    .named_children(&mut c)
                    .filter(|n| n.kind() == "binding_set")
                {
                    for n in nix_bound_names(set, src) {
                        push(n, node, false);
                    }
                }
            }
            _ => {}
        }
        if !haskell_advance(&mut cursor) {
            break;
        }
    }
    out.sort_by_key(|b| (b.start_byte, b.end_byte));
    out.dedup();
    out
}

/// Whether an `inherit (e) …` takes its names from an `import` (`(import
/// ./lib.nix { inherit config; })`, through parentheses and curried
/// arguments).
fn nix_inherits_from_import(b: Node<'_>, src: &[u8]) -> bool {
    let mut e = b.child_by_field_name("expression");
    while let Some(n) = e {
        match n.kind() {
            "parenthesized_expression" => e = n.named_child(0),
            "apply_expression" => e = n.child_by_field_name("function"),
            "variable_expression" => {
                return n.utf8_text(src).ok()
                    == Some(cgg_core::stdlib::NIX_IMPORT_BUILTIN);
            }
            _ => return false,
        }
    }
    false
}

/// The names a Nix `binding_set` binds: each binding's first attribute
/// (`a.b = …` binds `a`; a quoted or interpolated one names nothing) and
/// each inherited attribute.
fn nix_bound_names<'n>(set: Node<'n>, src: &[u8]) -> Vec<Node<'n>> {
    let mut out = Vec::new();
    let mut c = set.walk();
    for b in set.children_by_field_name("binding", &mut c) {
        match b.kind() {
            "binding" => {
                if let Some(first) = b
                    .child_by_field_name("attrpath")
                    .and_then(|p| p.child_by_field_name("attr"))
                    .filter(|a| a.kind() == "identifier")
                {
                    out.push(first);
                }
            }
            // `inherit (import ./f.nix { … }) x;` names `f.nix`'s `x`: a
            // member alias, which the by-name reading finds; it shadows
            // nothing. `inherit (lib) x;` holds a value cgg cannot see.
            "inherit_from" if nix_inherits_from_import(b, src) => {}
            "inherit" | "inherit_from" => {
                if let Some(attrs) = b.child_by_field_name("attrs") {
                    let mut ac = attrs.walk();
                    out.extend(
                        attrs
                            .children_by_field_name("attr", &mut ac)
                            .filter(|a| a.kind() == "identifier"),
                    );
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a Starlark function's assigned names are in scope over the
/// whole body (the language rule: a name assigned anywhere in a function
/// is local throughout it, and a use before the assignment is an error,
/// never the global) rather than from the assignment on.
const STARLARK_WHOLE_BODY: bool = true;

/// Starlark (WS27): a `def`'s parameters (positional, defaulted,
/// keyword-only, `*args`, `**kwargs`) and a `lambda`'s, from the end of
/// the parameter list (a default is evaluated outside the function and
/// sees the outer name) to the end of the function; inside a `def`, the
/// names its own body assigns (`x = …`, unpacking, `x += …`), its `for`
/// targets and its nested `def`s, over the whole body
/// (`STARLARK_WHOLE_BODY`); a comprehension's variables over the
/// comprehension. Module-level assignments, `def` names and `load()`
/// names are the module's, and a keyword argument's name binds nothing.
fn collect_starlark(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "function_definition" | "lambda" => {
                if let Some(ps) = node.child_by_field_name("parameters") {
                    let mut c = ps.walk();
                    for p in ps.named_children(&mut c) {
                        let name = match p.kind() {
                            "identifier" => Some(p),
                            "default_parameter" | "typed_default_parameter" => {
                                p.child_by_field_name("name")
                            }
                            "typed_parameter"
                            | "list_splat_pattern"
                            | "dictionary_splat_pattern" => p.named_child(0),
                            _ => None,
                        };
                        if let Some(n) = name.filter(|n| n.kind() == "identifier") {
                            starlark_push(
                                &mut out,
                                n,
                                src,
                                ps.end_byte(),
                                node.end_byte(),
                                node.start_byte(),
                                true,
                            );
                        }
                    }
                }
                if node.kind() == "function_definition"
                    && let Some(body) = node.child_by_field_name("body")
                {
                    let mut names = Vec::new();
                    starlark_body_names(body, &mut names);
                    for (n, stmt_end) in names {
                        let from = if STARLARK_WHOLE_BODY {
                            body.start_byte()
                        } else {
                            stmt_end
                        };
                        starlark_push(
                            &mut out,
                            n,
                            src,
                            from,
                            node.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            "list_comprehension"
            | "dictionary_comprehension"
            | "set_comprehension"
            | "generator_expression" => {
                let mut c = node.walk();
                for clause in node
                    .named_children(&mut c)
                    .filter(|k| k.kind() == "for_in_clause")
                {
                    if let Some(left) = clause.child_by_field_name("left") {
                        let mut vars = Vec::new();
                        starlark_targets(left, &mut vars);
                        for v in vars {
                            starlark_push(
                                &mut out,
                                v,
                                src,
                                node.start_byte(),
                                node.end_byte(),
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
        if !haskell_advance(&mut cursor) {
            break;
        }
    }
    out.sort_by_key(|b| (b.start_byte, b.end_byte));
    out.dedup();
    out
}

fn starlark_push(
    out: &mut Vec<LocalBinding>,
    name: Node<'_>,
    src: &[u8],
    start: usize,
    end: usize,
    decl: usize,
    param: bool,
) {
    let t = name.utf8_text(src).unwrap_or("");
    if t.is_empty() || t == "_" || start >= end {
        return;
    }
    out.push(LocalBinding {
        name: t.to_string(),
        start_byte: start as u32,
        end_byte: end as u32,
        decl_byte: decl.min(start) as u32,
        param,
    });
}

/// The names a function body binds, each with the end of its statement:
/// assignment and `for` targets and nested `def` names, never inside a
/// nested `def`, `lambda` or comprehension (their own scopes).
fn starlark_body_names<'n>(n: Node<'n>, out: &mut Vec<(Node<'n>, usize)>) {
    let mut c = n.walk();
    for ch in n.named_children(&mut c) {
        match ch.kind() {
            "function_definition" => {
                if let Some(name) = ch.child_by_field_name("name") {
                    out.push((name, ch.start_byte()));
                }
            }
            "lambda"
            | "list_comprehension"
            | "dictionary_comprehension"
            | "set_comprehension"
            | "generator_expression" => {}
            "assignment" | "augmented_assignment" | "for_statement" => {
                if let Some(left) = ch.child_by_field_name("left") {
                    let mut vars = Vec::new();
                    starlark_targets(left, &mut vars);
                    out.extend(vars.into_iter().map(|v| (v, ch.end_byte())));
                }
                starlark_body_names(ch, out);
            }
            _ => starlark_body_names(ch, out),
        }
    }
}

/// The identifiers an assignment or `for` target binds (`x`, `a, b`,
/// `[a, (b, c)]`); never a subscript or attribute.
fn starlark_targets<'n>(t: Node<'n>, out: &mut Vec<Node<'n>>) {
    match t.kind() {
        "identifier" => out.push(t),
        "pattern_list"
        | "tuple_pattern"
        | "list_pattern"
        | "tuple"
        | "list"
        | "parenthesized_expression" => {
            let mut c = t.walk();
            for ch in t.named_children(&mut c) {
                starlark_targets(ch, out);
            }
        }
        _ => {}
    }
}

/// Solidity (WS27): the parameters and named return parameters of a
/// function, modifier, constructor, `fallback` or `receive`, over the
/// definition (a constructor's base arguments `Base(x)` see them); never
/// the parameters inside a function type (`function(uint x) external
/// cb`), nor an event's or error's. A block-scope declaration (`uint b =
/// …;`, `(uint a, , bool c) = …;`) from the end of its statement to the
/// end of its block (C99-style since 0.5), a `for` initializer over the
/// loop; `try … returns (T x)` names over the success block and a `catch
/// Error(string memory r)` / `catch (bytes memory d)` parameter over its
/// clause. Contract-level state variables are members, not locals; Yul
/// (`assembly`) is not read, since its calls are not recorded.
fn collect_solidity(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let mut chain: Vec<Node<'_>> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "function_definition"
            | "modifier_definition"
            | "constructor_definition"
            | "fallback_receive_definition" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    let params: Vec<Node<'_>> = match ch.kind() {
                        "parameter" => vec![ch],
                        "return_type_definition" => {
                            let mut rc = ch.walk();
                            ch.named_children(&mut rc)
                                .filter(|p| p.kind() == "parameter")
                                .collect()
                        }
                        _ => Vec::new(),
                    };
                    for p in params {
                        if let Some(n) = p.child_by_field_name("name") {
                            starlark_push(
                                &mut out,
                                n,
                                src,
                                node.start_byte(),
                                node.end_byte(),
                                node.start_byte(),
                                true,
                            );
                        }
                    }
                }
            }
            "variable_declaration_statement" => {
                let mut names = Vec::new();
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "variable_declaration" => {
                            names.extend(ch.child_by_field_name("name"))
                        }
                        "variable_declaration_tuple" => {
                            let mut tc = ch.walk();
                            for d in ch.named_children(&mut tc) {
                                match d.kind() {
                                    "variable_declaration" => {
                                        names.extend(d.child_by_field_name("name"))
                                    }
                                    "identifier" => names.push(d),
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                // A `for` initializer: over the loop; else to the end of
                // the enclosing block or body.
                let owner = chain.iter().rev().find(|n| {
                    matches!(
                        n.kind(),
                        "block_statement" | "function_body" | "for_statement"
                    )
                });
                if let Some(owner) = owner {
                    let start = if owner.kind() == "for_statement" {
                        node.start_byte()
                    } else {
                        node.end_byte()
                    };
                    for n in names {
                        starlark_push(
                            &mut out,
                            n,
                            src,
                            start,
                            owner.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            // `try … returns (T x) { … }`: over the success block.
            "try_statement" => {
                if let Some(body) = node.child_by_field_name("body") {
                    let mut c = node.walk();
                    for p in node
                        .named_children(&mut c)
                        .filter(|p| p.kind() == "parameter")
                    {
                        if let Some(n) = p.child_by_field_name("name") {
                            starlark_push(
                                &mut out,
                                n,
                                src,
                                body.start_byte(),
                                body.end_byte(),
                                node.start_byte(),
                                false,
                            );
                        }
                    }
                }
            }
            "catch_clause" => {
                let mut c = node.walk();
                for p in node
                    .named_children(&mut c)
                    .filter(|p| p.kind() == "parameter")
                {
                    if let Some(n) = p.child_by_field_name("name") {
                        starlark_push(
                            &mut out,
                            n,
                            src,
                            node.start_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            chain.push(node);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.sort_by_key(|b| (b.start_byte, b.end_byte));
                out.dedup();
                return out;
            }
            chain.pop();
        }
    }
}

/// F# (WS27): the parameters of a `let` function and of a member (curried
/// and tupled, typed, `?opt`, patterns) and a member's self identifier
/// (`member this.M`), over the definition; `fun` patterns over the
/// lambda; `match`/`function`/`try … with` rule patterns over their rule,
/// guard included; inside a function or expression, a `let` (`let!`,
/// `use`, `use!` too) binds its name or pattern from the end of the
/// binding to the end of its `in` body, a `let rec` from its own start;
/// `for x in …` and `for i = … to …` over the loop. A module's or a
/// class's own `let` value is bound to the end of the module or class; its
/// functions are callables, not bindings. In a pattern, a capitalized head is a union
/// case or active pattern, not a variable; field names, types and
/// constants bind nothing.
fn collect_fsharp(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let mut chain: Vec<Node<'_>> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "function_or_value_defn" => fsharp_defn(node, &chain, src, &mut out),
            "method_or_prop_defn" => {
                let member = chain.last().copied().unwrap_or(node);
                if let Some(this) = node
                    .child_by_field_name("name")
                    .and_then(|n| n.child_by_field_name("instance"))
                {
                    starlark_push(
                        &mut out,
                        this,
                        src,
                        node.start_byte(),
                        member.end_byte(),
                        member.start_byte(),
                        true,
                    );
                }
                let mut c = node.walk();
                for a in node.children_by_field_name("args", &mut c) {
                    for v in fsharp_pattern_vars(a, src) {
                        starlark_push(
                            &mut out,
                            v,
                            src,
                            a.end_byte(),
                            member.end_byte(),
                            member.start_byte(),
                            true,
                        );
                    }
                }
            }
            "fun_expression" => {
                let mut c = node.walk();
                if let Some(ps) = node
                    .named_children(&mut c)
                    .find(|k| k.kind() == "argument_patterns")
                {
                    for v in fsharp_pattern_vars(ps, src) {
                        starlark_push(
                            &mut out,
                            v,
                            src,
                            ps.end_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            true,
                        );
                    }
                }
            }
            "rule" => {
                if let Some(pat) = node.child_by_field_name("pattern") {
                    for v in fsharp_pattern_vars(pat, src) {
                        starlark_push(
                            &mut out,
                            v,
                            src,
                            pat.end_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            true,
                        );
                    }
                }
            }
            "for_expression" => {
                let mut c = node.walk();
                if let Some(target) = node.named_children(&mut c).next().filter(|k| {
                    matches!(
                        k.kind(),
                        "identifier_pattern"
                            | "identifier"
                            | "paren_pattern"
                            | "repeat_pattern"
                    )
                }) {
                    for v in fsharp_pattern_vars(target, src) {
                        starlark_push(
                            &mut out,
                            v,
                            src,
                            target.end_byte(),
                            node.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            // `use r = open ()` (and `use!`) as a declaration expression.
            "declaration_expression" => {
                let mut c = node.walk();
                let kids: Vec<Node<'_>> = node.children(&mut c).collect();
                if let Some(u) =
                    kids.iter().position(|k| matches!(k.kind(), "use" | "use!"))
                    && let Some(target) = kids.get(u + 1).filter(|k| k.is_named())
                {
                    let from = kids
                        .get(u + 2)
                        .filter(|k| k.is_named())
                        .map_or(target.end_byte(), |v| v.end_byte());
                    for v in fsharp_pattern_vars(*target, src) {
                        starlark_push(
                            &mut out,
                            v,
                            src,
                            from,
                            node.end_byte(),
                            node.start_byte(),
                            false,
                        );
                    }
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            chain.push(node);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.sort_by_key(|b| (b.start_byte, b.end_byte));
                out.dedup();
                return out;
            }
            chain.pop();
        }
    }
}

/// One binding of an F# `let` (`let rec f … and g …` holds several).
pub(crate) struct FsharpLet<'n> {
    /// From the `let` (the first binding) or the `and` (a later one) to
    /// the end of the binding's body.
    pub start: usize,
    pub end: usize,
    /// The 0-based rows of `start` and `end`.
    pub start_row: usize,
    pub end_row: usize,
    /// Where the parameters' scope starts: the end of the left side.
    pub left_end: usize,
    /// The function's name, when the binding is one (`let f x = …`,
    /// `let f (x: T) : R = …`).
    pub name: Option<Node<'n>>,
    /// The function's parameter patterns.
    pub args: Vec<Node<'n>>,
    /// A non-function binding's pattern (`let x = …`, `let (a, b) = …`).
    pub pattern: Option<Node<'n>>,
}

/// The bindings of one F# `function_or_value_defn`. A left side the
/// grammar reads as `function_declaration_left` is a function; so is a
/// `value_declaration_left` whose pattern is a lowercase name applied to
/// argument patterns, the shape a return-type annotation
/// (`let f (x: T) : R = …`) or an attribute on an `and` binding produces.
pub(crate) fn fsharp_let_bindings<'n>(node: Node<'n>, src: &[u8]) -> Vec<FsharpLet<'n>> {
    let lower = |n: Node<'_>| {
        n.utf8_text(src)
            .ok()
            .and_then(|t| t.chars().next())
            .is_some_and(|c| c.is_lowercase() || c == '_')
    };
    let mut c = node.walk();
    let kids: Vec<(Node<'n>, Option<&'static str>)> = {
        let mut v = Vec::new();
        if c.goto_first_child() {
            loop {
                v.push((c.node(), c.field_name()));
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        v
    };
    let mut out = Vec::new();
    let mut seg_start = node.start_byte();
    let mut seg_row = node.start_position().row;
    let mut i = 0;
    while i < kids.len() {
        let (k, _) = kids[i];
        if k.kind() == "and" {
            seg_start = k.start_byte();
            seg_row = k.start_position().row;
        }
        if !matches!(
            k.kind(),
            "function_declaration_left" | "value_declaration_left"
        ) {
            i += 1;
            continue;
        }
        let left = k;
        // The binding ends with its body, or before the next `and`.
        let mut end = left.end_byte();
        let mut end_row = left.end_position().row;
        let mut j = i + 1;
        while j < kids.len() && kids[j].0.kind() != "and" {
            end = kids[j].0.end_byte();
            end_row = kids[j].0.end_position().row;
            if kids[j].1 == Some("body") {
                j += 1;
                break;
            }
            j += 1;
        }
        if node.has_error()
            && let Some((e, row)) = fsharp_offside_end(node, seg_start, end, src)
        {
            (end, end_row) = (e, row);
        }
        let lambda = kids[i + 1..j].iter().any(|(k, field)| {
            *field == Some("body")
                && matches!(k.kind(), "fun_expression" | "function_expression")
        });
        let mut b = FsharpLet {
            start: seg_start,
            end,
            start_row: seg_row,
            end_row,
            left_end: left.end_byte(),
            name: None,
            args: Vec::new(),
            pattern: None,
        };
        let mut lc = left.walk();
        let lk: Vec<Node<'n>> = left.named_children(&mut lc).collect();
        if left.kind() == "function_declaration_left" {
            b.name = lk.iter().copied().find(|k| k.kind() == "identifier");
            b.args = lk
                .iter()
                .copied()
                .filter(|k| k.kind() == "argument_patterns")
                .collect();
        } else if let Some(mut pat) =
            lk.iter().copied().find(|k| k.kind().ends_with("_pattern"))
        {
            if pat.kind() == "attribute_pattern"
                && let Some(inner) = pat
                    .named_child(pat.named_child_count().saturating_sub(1) as u32)
                    .filter(|n| n.kind().ends_with("_pattern"))
            {
                pat = inner;
            }
            let mut pc = pat.walk();
            let pk: Vec<Node<'n>> = pat.named_children(&mut pc).collect();
            let head = pk
                .first()
                .copied()
                .filter(|h| h.kind() == "long_identifier_or_op")
                .and_then(fsharp_simple_ident)
                .filter(|h| lower(*h));
            match head {
                Some(h) if pat.kind() == "identifier_pattern" && pk.len() > 1 => {
                    b.name = Some(h);
                    b.args = pk[1..].to_vec();
                }
                // `let f = fun x -> …`, `let f = function …`: a function
                // whose parameters are the lambda's.
                Some(h) if pat.kind() == "identifier_pattern" && lambda => {
                    b.name = Some(h);
                }
                _ => b.pattern = Some(pat),
            }
        }
        out.push(b);
        seg_start = end;
        seg_row = end_row;
        i = j.max(i + 1);
    }
    out
}

/// Whether byte `at` is in a string or a comment.
pub(crate) fn fsharp_in_text(root: Node<'_>, at: usize) -> bool {
    std::iter::successors(root.descendant_for_byte_range(at, at + 1), |n| n.parent())
        .take(4)
        .any(|n| n.kind().contains("string") || n.kind().contains("comment"))
}

/// The path of `let f = A.B.f`, a value naming the function of its own
/// name in another module: another place for it, not another meaning.
pub(crate) fn fsharp_alias_target<'s>(
    b: &FsharpLet<'_>,
    src: &'s [u8],
) -> Option<&'s str> {
    let name = b.pattern?.utf8_text(src).ok()?.trim();
    let body = std::str::from_utf8(src.get(b.left_end..b.end)?).ok()?;
    let path = body.trim_start().strip_prefix('=')?.trim();
    let (_, last) = path.rsplit_once('.')?;
    let ident = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\''))
    };
    (last == name && path.split('.').all(ident)).then_some(path)
}

/// Where the declaration written at `start` ends by F#'s offside rule, as
/// `(byte, row)`, when that is before `end`: a syntax error makes the
/// grammar read the declarations after one as its body. The end is before
/// the first line that opens a declaration no deeper than its own.
fn fsharp_offside_end(
    node: Node<'_>,
    start: usize,
    end: usize,
    src: &[u8],
) -> Option<(usize, usize)> {
    let line = src[..start]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let indent_of = |at: usize| {
        src[at..]
            .iter()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count()
    };
    let own = indent_of(line);
    let mut last = start;
    let mut at = line;
    let next = |at: usize| {
        src[at..end]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| at + i + 1)
    };
    while let Some(l) = next(at) {
        at = l;
        let from = l + indent_of(l);
        let rest = &src[from.min(end)..end];
        let text = rest.split(|b| *b == b'\n').next().unwrap_or_default();
        if text.trim_ascii().is_empty() || text.starts_with(b"//") {
            continue;
        }
        let opens = [
            &b"let "[..],
            b"and ",
            b"type ",
            b"module ",
            b"open ",
            b"member ",
            b"static ",
            b"override ",
            b"[<",
        ]
        .iter()
        .any(|k| text.starts_with(k));
        if opens
            && indent_of(l) <= own
            // Attributes of the declaration itself.
            && !src[start..from].ends_with(b">]")
            && src[start..from].contains(&b'=')
            && !fsharp_in_text(node, from)
        {
            let row = node.start_position().row
                + src[node.start_byte()..last]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count();
            return Some((last, row));
        }
        last = from + text.trim_ascii_end().len();
    }
    None
}

/// One `let` (`let!`, `let rec`, each binding of `let rec … and …`): its
/// parameters over the binding, and its name or pattern over its `in`
/// body when it is local.
fn fsharp_defn(
    node: Node<'_>,
    chain: &[Node<'_>],
    src: &[u8],
    out: &mut Vec<LocalBinding>,
) {
    let rec = {
        let mut c = node.walk();
        node.children(&mut c).any(|k| k.kind() == "rec")
    };
    let bindings = fsharp_let_bindings(node, src);
    let mut names: Vec<Node<'_>> = Vec::new();
    for b in &bindings {
        for a in &b.args {
            for p in fsharp_pattern_vars(*a, src) {
                starlark_push(out, p, src, b.left_end, b.end, b.start, true);
            }
        }
        names.extend(b.name);
        if let Some(pat) = b.pattern {
            names.extend(fsharp_pattern_vars(pat, src));
        }
    }
    // Where the binding is: inside a function or expression (a local), in
    // a class body, or at module level (neither).
    let parent = chain.last().copied();
    let class_level = parent.is_some_and(|p| p.kind() == "type_extension_elements");
    let local = chain.iter().any(|a| {
        matches!(
            a.kind(),
            "function_or_value_defn"
                | "method_or_prop_defn"
                | "fun_expression"
                | "ce_expression"
        )
    });
    if local && !class_level {
        let Some(decl) = parent.filter(|p| p.kind() == "declaration_expression") else {
            return;
        };
        let from = if rec {
            node.start_byte()
        } else {
            node.end_byte()
        };
        for n in names {
            starlark_push(out, n, src, from, decl.end_byte(), node.start_byte(), false);
        }
        return;
    }
    // A value of a module or of a class hides a function an `open` brings:
    // from its own end to the end of what declares it.
    let holder = chain.iter().rev().find(|a| {
        matches!(
            a.kind(),
            "module_defn" | "named_module" | "namespace" | "file"
        ) || class_level && a.kind() == "anon_type_defn"
    });
    let Some(holder) = holder else { return };
    for b in bindings
        .iter()
        .filter(|b| b.name.is_none() && fsharp_alias_target(b, src).is_none())
    {
        for n in b.pattern.iter().flat_map(|p| fsharp_pattern_vars(*p, src)) {
            starlark_push(
                out,
                n,
                src,
                node.end_byte(),
                holder.end_byte(),
                node.start_byte(),
                false,
            );
        }
    }
}

/// The single identifier of a `long_identifier_or_op` / `long_identifier`
/// (`f`; not `A.f`), when it names a variable (lowercase or `_` first).
fn fsharp_simple_ident(n: Node<'_>) -> Option<Node<'_>> {
    let inner = if n.kind() == "long_identifier_or_op" {
        n.named_child(0)?
    } else {
        n
    };
    let ident = match inner.kind() {
        "identifier" => inner,
        "long_identifier" if inner.named_child_count() == 1 => inner.named_child(0)?,
        _ => return None,
    };
    (ident.kind() == "identifier").then_some(ident)
}

/// The variables an F# pattern binds. A pattern headed by a capitalized
/// name (`Some v`, `Error e`, `None`) is a union case or active pattern:
/// only its arguments bind. Types, constants and field names bind nothing.
fn fsharp_pattern_vars<'n>(p: Node<'n>, src: &[u8]) -> Vec<Node<'n>> {
    let lower = |n: Node<'_>| {
        n.utf8_text(src)
            .ok()
            .and_then(|t| t.chars().next())
            .is_some_and(|c| c.is_lowercase() || c == '_')
    };
    let mut out = Vec::new();
    let mut stack = vec![p];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "identifier" => {
                if lower(n) {
                    out.push(n);
                }
            }
            "long_identifier" | "long_identifier_or_op" => {
                if let Some(i) = fsharp_simple_ident(n).filter(|i| lower(*i)) {
                    out.push(i);
                }
            }
            "identifier_pattern" => {
                let mut c = n.walk();
                let kids: Vec<Node<'_>> = n.named_children(&mut c).collect();
                let head = kids.first().copied();
                let head_var = head.and_then(|h| {
                    if h.kind() == "long_identifier_or_op" {
                        fsharp_simple_ident(h)
                    } else {
                        None
                    }
                });
                match head_var {
                    // A lowercase head is a variable (and, with arguments,
                    // a curried parameter list read as one pattern).
                    Some(h) if lower(h) => {
                        out.push(h);
                        stack.extend(kids.into_iter().skip(1));
                    }
                    // A union case or active pattern: its arguments.
                    Some(_) => stack.extend(kids.into_iter().skip(1)),
                    None => stack.extend(kids),
                }
            }
            // A record pattern's field name is not bound, its value is.
            "field_pattern" => {
                if let Some(v) =
                    n.named_child(n.named_child_count().saturating_sub(1) as u32)
                    && n.named_child_count() > 1
                {
                    stack.push(v);
                }
            }
            k if k.ends_with("type") || k == "const" || k == "wildcard_pattern" => {}
            _ => {
                let mut c = n.walk();
                stack.extend(n.named_children(&mut c));
            }
        }
    }
    out.sort_by_key(|n| n.start_byte());
    out
}

/// Whether a Fortran module's own variables (`real :: tbl(10)` in a
/// module's specification part) are recorded as bindings over the module
/// and its `contains`.
const FORTRAN_MODULE_VARS: bool = false;

/// Fortran (WS27). Names are case-insensitive: each binding is recorded
/// lowercased, and `cgg_resolve::scope` folds a call's name to match. A
/// function reference `f(x)` and an array element `a(i)` read the same,
/// so what a procedure declares decides: over the whole program,
/// function or subroutine (its `contains` included, through host
/// association) — its dummy arguments, its result variable (`result(r)`,
/// or the function's own name when it has none), the variables its
/// specification part declares (type declarations, `dimension`/
/// `allocatable`/`pointer`/`target` statements, `common` members,
/// procedure pointers), and a name assigned through an argument list
/// (`a(i) = …`, `sf(y) = …`: an array or a statement function, never a
/// function); a `block`'s declarations over the block, an `associate`
/// name over the construct, a `do concurrent`/`forall` index over its
/// loop. A non-pointer `procedure(iface) :: p` or `external :: p` names an
/// external procedure and is not a local (unless a dummy); interface
/// bodies, derived-type components and module variables
/// (`FORTRAN_MODULE_VARS`) are not.
fn collect_fortran(tree: &Tree, src: &[u8]) -> Vec<LocalBinding> {
    let mut out: Vec<LocalBinding> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        match node.kind() {
            "program" | "function" | "subroutine" | "block_construct" => {
                fortran_unit(node, src, &mut out);
            }
            "module" | "submodule" if FORTRAN_MODULE_VARS => {
                fortran_unit(node, src, &mut out)
            }
            "associate_statement" => {
                let mut c = node.walk();
                for list in node
                    .named_children(&mut c)
                    .filter(|k| k.kind() == "association_list")
                {
                    let mut lc = list.walk();
                    for a in list.named_children(&mut lc) {
                        if let Some(n) = a.child_by_field_name("name") {
                            fortran_push(&mut out, n, src, node, false);
                        }
                    }
                }
            }
            "concurrent_control" | "triplet_spec" => {
                let owner = std::iter::successors(node.parent(), |n| n.parent())
                    .take(4)
                    .find(|n| {
                        matches!(n.kind(), "do_loop" | "forall_statement" | "forall")
                    });
                if let (Some(i), Some(owner)) = (
                    node.named_child(0).filter(|k| k.kind() == "identifier"),
                    owner,
                ) {
                    fortran_push(&mut out, i, src, owner, false);
                }
            }
            _ => {}
        }
        if !haskell_advance(&mut cursor) {
            break;
        }
    }
    out.sort_by_key(|b| (b.start_byte, b.end_byte));
    out.dedup();
    out
}

fn fortran_push(
    out: &mut Vec<LocalBinding>,
    name: Node<'_>,
    src: &[u8],
    scope: Node<'_>,
    param: bool,
) {
    let t = name
        .utf8_text(src)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if t.is_empty() {
        return;
    }
    out.push(LocalBinding {
        name: t,
        start_byte: scope.start_byte() as u32,
        end_byte: scope.end_byte() as u32,
        decl_byte: scope.start_byte() as u32,
        param,
    });
}

/// What one scoping unit (or `block`) declares, over the unit.
fn fortran_unit(unit: Node<'_>, src: &[u8], out: &mut Vec<LocalBinding>) {
    let mut c = unit.walk();
    let kids: Vec<Node<'_>> = unit.named_children(&mut c).collect();
    for k in &kids {
        match k.kind() {
            "function_statement" | "subroutine_statement" => {
                if let Some(ps) = k.child_by_field_name("parameters") {
                    let mut pc = ps.walk();
                    for p in ps
                        .named_children(&mut pc)
                        .filter(|p| p.kind() == "identifier")
                    {
                        fortran_push(out, p, src, unit, true);
                    }
                }
                if k.kind() == "function_statement" {
                    let mut kc = k.walk();
                    let result = k
                        .named_children(&mut kc)
                        .find(|r| r.kind() == "function_result")
                        .and_then(|r| {
                            let mut rc = r.walk();
                            r.named_children(&mut rc).find(|i| i.kind() == "identifier")
                        });
                    match result {
                        Some(r) => fortran_push(out, r, src, unit, false),
                        // No `result`: the function's name is its result
                        // variable inside its body.
                        None => {
                            if let Some(n) = k.child_by_field_name("name") {
                                fortran_push(out, n, src, unit, false);
                            }
                        }
                    }
                }
            }
            "variable_declaration" => {
                // `procedure(iface) :: p` without `pointer` declares an
                // external procedure, not a variable.
                let external_proc = k.child_by_field_name("type").is_some_and(|t| {
                    t.kind() == "procedure" && {
                        let mut tc = t.walk();
                        !t.named_children(&mut tc).any(|a| {
                            a.kind() == "procedure_attribute"
                                && a.utf8_text(src)
                                    .unwrap_or("")
                                    .eq_ignore_ascii_case("pointer")
                        })
                    }
                });
                if !external_proc {
                    let mut dc = k.walk();
                    for d in k.children_by_field_name("declarator", &mut dc) {
                        if let Some(n) = fortran_declared_name(d) {
                            fortran_push(out, n, src, unit, false);
                        }
                    }
                }
            }
            // `dimension :: a(10)`, `allocatable :: b`, `pointer :: p`.
            "variable_modification" => {
                let mut qc = k.walk();
                let declares = k.named_children(&mut qc).any(|q| {
                    q.kind() == "type_qualifier"
                        && matches!(
                            q.utf8_text(src)
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .split('(')
                                .next(),
                            Some("dimension" | "allocatable" | "pointer" | "target")
                        )
                });
                if declares {
                    let mut dc = k.walk();
                    for d in k.children_by_field_name("declarator", &mut dc) {
                        if let Some(n) = fortran_declared_name(d) {
                            fortran_push(out, n, src, unit, false);
                        }
                    }
                }
            }
            "common_statement" => {
                let mut gc = k.walk();
                for g in k
                    .named_children(&mut gc)
                    .filter(|g| g.kind() == "variable_group")
                {
                    let mut vc = g.walk();
                    for v in g.named_children(&mut vc) {
                        if v.kind() != "name"
                            && let Some(n) = fortran_declared_name(v)
                        {
                            fortran_push(out, n, src, unit, false);
                        }
                    }
                }
            }
            // `a(i) = …` / `sf(y) = …`: an array or a statement function.
            "assignment_statement" => {
                if let Some(l) = k
                    .child_by_field_name("left")
                    .filter(|l| l.kind() == "call_expression")
                    && let Some(n) = l.named_child(0).filter(|n| n.kind() == "identifier")
                {
                    fortran_push(out, n, src, unit, false);
                }
            }
            _ => {}
        }
    }
}

/// The name a declarator declares (`a`, `a(10)`, `a = 1`, `p => null()`).
fn fortran_declared_name(d: Node<'_>) -> Option<Node<'_>> {
    match d.kind() {
        "identifier" => Some(d),
        "sized_declarator" => d.named_child(0).filter(|n| n.kind() == "identifier"),
        "init_declarator" | "pointer_init_declarator" => {
            fortran_declared_name(d.child_by_field_name("left")?)
        }
        _ => None,
    }
}

/// Lua `local` declarations at file scope (WS19): in scope from the end of
/// the statement to the end of the file. `local log = ngx.log` is a value
/// the file holds, so a bare `log(…)` is never some required module's
/// `log`. A local that reads the same-named member of a call's result
/// (`local f = require(…).f`) or of an earlier file-scope local holding
/// one (`local t = require(…)` then `local eq = t.eq`) is another name for
/// that member, and is not recorded: the module reading of `eq(…)`
/// stands. Neither is a local declared without a value.
fn lua_chunk_locals(tree: &Tree, source: &[u8], out: &mut Vec<LocalBinding>) {
    let root = tree.root_node();
    let end = root.end_byte() as u32;
    // Names of earlier file-scope locals whose value is a call.
    let mut call_held: Vec<String> = Vec::new();
    let text = |n: Node<'_>| n.utf8_text(source).unwrap_or("").trim().to_string();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        if stmt.kind() != "variable_declaration" {
            continue;
        }
        let mut sc = stmt.walk();
        let inner = stmt.named_children(&mut sc).next();
        let (names, values) = match inner {
            Some(a) if a.kind() == "assignment_statement" => {
                let mut ac = a.walk();
                let kids: Vec<Node<'_>> = a.named_children(&mut ac).collect();
                let names = kids.iter().find(|k| k.kind() == "variable_list").copied();
                let values = kids.iter().find(|k| k.kind() == "expression_list").copied();
                (names, values)
            }
            Some(l) if l.kind() == "variable_list" => (Some(l), None),
            _ => continue,
        };
        let Some(names) = names else { continue };
        let mut nc = names.walk();
        let names: Vec<Node<'_>> = names
            .named_children(&mut nc)
            .filter(|n| n.kind() == "identifier")
            .collect();
        let values: Vec<Node<'_>> = values
            .map(|v| {
                let mut vc = v.walk();
                v.named_children(&mut vc).collect()
            })
            .unwrap_or_default();
        for (i, name) in names.iter().enumerate() {
            let name = text(*name);
            if name.is_empty() || name == "_" {
                continue;
            }
            // `local x` alone, assigned later (often inside a function):
            // what it will hold is not known here.
            let Some(value) = values.get(i).copied() else {
                continue;
            };
            // `local ngx = ngx`, `local kong = _G.kong`: the global itself,
            // cached. A call through the name is the global's.
            if is_global_identity(value, &name, source) {
                continue;
            }
            let value = Some(value);
            if let Some(v) = value
                && matches!(v.kind(), "dot_index_expression" | "method_index_expression")
            {
                let field = v
                    .child_by_field_name("field")
                    .or_else(|| v.child_by_field_name("method"))
                    .map(text);
                let table = v.child_by_field_name("table");
                let held = table.is_some_and(|t| {
                    t.kind() == "function_call" || call_held.contains(&text(t))
                });
                if field.as_deref() == Some(name.as_str()) && held {
                    continue;
                }
            }
            if value.is_some_and(|v| v.kind() == "function_call") {
                call_held.push(name.clone());
            }
            out.push(LocalBinding {
                name,
                start_byte: stmt.end_byte() as u32,
                end_byte: end,
                decl_byte: stmt.start_byte() as u32,
                param: false,
            });
        }
    }
}

/// A Lua value that is the global `name` itself: `name` or `_G.name`.
fn is_global_identity(value: Node<'_>, name: &str, source: &[u8]) -> bool {
    let text = |n: Node<'_>| n.utf8_text(source).unwrap_or("").trim();
    match value.kind() {
        "identifier" => text(value) == name,
        "dot_index_expression" => {
            value.child_by_field_name("table").is_some_and(|t| {
                t.kind() == "identifier" && text(t) == cgg_core::stdlib::LUA_GLOBAL_TABLE
            }) && value
                .child_by_field_name("field")
                .is_some_and(|f| text(f) == name)
        }
        _ => false,
    }
}

/// `leaf` names a binding when, climbing through pattern nodes, it
/// reaches a binder by one of the binder's name fields. `chain` holds the
/// leaf's ancestors, root first, each with the field it hangs from its
/// own parent by; `leaf_field` is the leaf's.
fn binding(
    spec: &Spec,
    leaf: Node<'_>,
    leaf_field: &'static str,
    chain: &[(Node<'_>, &'static str)],
    source: &[u8],
    prior: &[LocalBinding],
) -> Option<LocalBinding> {
    let name = leaf.utf8_text(source).ok()?.trim();
    if name.is_empty() || name == "_" {
        return None;
    }
    let mut cur = leaf;
    let mut field = leaf_field;
    let mut level = chain.len();
    for _ in 0..8 {
        let (parent, parent_field) = *chain.get(level.checked_sub(1)?)?;
        let grand = level
            .checked_sub(2)
            .and_then(|i| chain.get(i))
            .map(|(g, _)| *g);
        let binder = spec.binders.iter().find(|b| {
            b.kind == parent.kind()
                && b.fields.contains(&field)
                && (!b.first_only || first_ident_child(spec, parent) == Some(cur.id()))
                && (b.parent.is_empty() || grand.is_some_and(|g| g.kind() == b.parent))
                && (b.owner_up == 0
                    || level
                        .checked_sub(1 + b.owner_up)
                        .and_then(|i| chain.get(i))
                        .is_some_and(|(o, _)| spec.functions.contains(&o.kind())))
        });
        if let Some(binder) = binder {
            // `var pick = H.pick`, `const Range = require("./range").Range`,
            // `x = obj.x`: the local is another name for the member it
            // reads, which carries the same name; it shadows nothing.
            // `const a = this.a` is a value the object holds.
            if aliases_same_member(parent, name, source, prior) {
                return None;
            }
            // The binder's own ancestors (and itself) for the scope walk.
            let ancestors = if binder.parent.is_empty() {
                &chain[..level]
            } else {
                &chain[..level.checked_sub(1)?]
            };
            let (start, end) = scope_of(spec, ancestors, binder)?;
            // The declaration statement around the binder (`const` before
            // a JS declarator), unless the binder sits directly in a
            // block or function.
            let decl = match ancestors.len() {
                0 => start,
                n => {
                    let binder_node = ancestors[n - 1].0;
                    match n.checked_sub(2).map(|i| ancestors[i].0) {
                        Some(p)
                            if !spec.blocks.contains(&p.kind())
                                && !spec.functions.contains(&p.kind()) =>
                        {
                            p.start_byte().min(binder_node.start_byte()) as u32
                        }
                        _ => binder_node.start_byte() as u32,
                    }
                }
            };
            return Some(LocalBinding {
                name: name.to_string(),
                start_byte: start,
                end_byte: end,
                decl_byte: decl.min(start),
                // A parameter list, a lambda that holds its parameters
                // directly (JS `x => …`, a Scala lambda), or a declaration
                // inside a parameter list (a Kotlin lambda's `{ x: T -> }`
                // is a `variable_declaration` under `lambda_parameters`):
                // a parameter, whose scope is that callable.
                param: binder.scope == Scope::Param
                    || spec.functions.contains(&binder.kind)
                    || grand.is_some_and(|g| {
                        spec.binders
                            .iter()
                            .any(|b| b.kind == g.kind() && b.scope == Scope::Param)
                    }),
            });
        }
        if spec.binders.iter().any(|b| b.kind == parent.kind())
            || STOP_FIELDS.contains(&field)
            || !spec.patterns.contains(&parent.kind())
        {
            return None;
        }
        cur = parent;
        field = parent_field;
        level -= 1;
    }
    None
}

/// Whether `head`, what a member is read from, is the calling object of a
/// language where a bare name never reaches that object's members
/// (JS/TS `this`, Python and Rust `self`), or a member of it.
pub(crate) fn is_own_object(this: &str, head: &str) -> bool {
    head.strip_prefix(this)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Whether a declaration's value is a member access ending in the very
/// name it declares (`pick = H.pick`). A read of the calling object's own
/// member (`const a = this.a`, `e = self.e`) is a value, and the local a
/// binding, in the languages where the bare name could not mean the
/// member; elsewhere (Scala, Dart) both names reach the same member.
fn aliases_same_member(
    binder: Node<'_>,
    name: &str,
    source: &[u8],
    prior: &[LocalBinding],
) -> bool {
    // Zig's `const f = std.process.f;` names its value by no field: the
    // declaration's last named child.
    let Some(value) = binder
        .child_by_field_name("value")
        .or_else(|| binder.child_by_field_name("right"))
        .or_else(|| {
            (binder.kind() == "variable_declaration")
                .then(|| {
                    binder.named_child(binder.named_child_count().checked_sub(1)? as u32)
                })
                .flatten()
        })
    else {
        return false;
    };
    if !matches!(
        value.kind(),
        "member_expression" | "attribute" | "field_expression" | "navigation_expression"
    ) {
        return false;
    }
    let own = match binder.kind() {
        "variable_declarator" => Some("this"),
        "assignment" | "let_declaration" => Some("self"),
        _ => None,
    };
    if let Some(this) = own
        && value
            .child_by_field_name("object")
            .or_else(|| value.child_by_field_name("value"))
            .and_then(|o| o.utf8_text(source).ok())
            .is_some_and(|o| is_own_object(this, o))
    {
        return false;
    }
    let last = value
        .child_by_field_name("property")
        .or_else(|| value.child_by_field_name("attribute"))
        .or_else(|| value.child_by_field_name("field"))
        .or_else(|| {
            value.named_child(value.named_child_count().saturating_sub(1) as u32)
        });
    // Zig (WS14b): a read of a local value's member (`const surface =
    // core.rt_surface.surface;` with a local `core`) is that value, not
    // another name for a declaration of a module.
    let zig = binder.kind() == "variable_declaration";
    let head = value
        .utf8_text(source)
        .ok()
        .and_then(|t| t.split(['.', '[', '(']).next())
        .map(str::trim)
        .unwrap_or("");
    let at = value.start_byte() as u32;
    if zig
        && prior
            .iter()
            .any(|b| b.name == head && b.start_byte <= at && at < b.end_byte)
    {
        return false;
    }
    last.and_then(|n| n.utf8_text(source).ok())
        .is_some_and(|t| t.trim().trim_start_matches('.') == name)
}

/// The first child of `n` that is an identifier leaf.
fn first_ident_child(spec: &Spec, n: Node<'_>) -> Option<usize> {
    let mut c = n.walk();
    n.children(&mut c)
        .find(|ch| spec.idents.contains(&ch.kind()))
        .map(|ch| ch.id())
}

/// The span a binding is in scope over. `chain` ends with the binder
/// itself, preceded by its ancestors (root first).
fn scope_of(
    spec: &Spec,
    chain: &[(Node<'_>, &'static str)],
    form: &Binder,
) -> Option<(u32, u32)> {
    let scope = form.scope;
    let (binder, _) = *chain.last()?;
    // Only inside a callable: a module-level binding is the module's. A
    // binder that is itself a callable (a Dart local function) is in
    // scope in the block around it, so its search starts above it.
    let is_fn = |n: &Node<'_>| spec.functions.contains(&n.kind());
    let above = &chain[..chain.len() - 1];
    let func_at = if is_fn(&binder) {
        above.iter().rposition(|(n, _)| is_fn(n))?
    } else {
        chain.iter().rposition(|(n, _)| is_fn(n))?
    };
    let func = chain[func_at].0;
    let span = |n: Node<'_>| (n.start_byte() as u32, n.end_byte() as u32);
    match scope {
        Scope::Param => Some(span(func)),
        Scope::Own if !form.from_child.is_empty() => {
            let mut c = binder.walk();
            let from = binder
                .children(&mut c)
                .find(|ch| ch.kind() == form.from_child)?;
            Some((from.start_byte() as u32, binder.end_byte() as u32))
        }
        Scope::Own if !form.after_field.is_empty() => {
            let from = binder
                .child_by_field_name(form.after_field)
                .map_or(binder.start_byte(), |v| v.end_byte());
            // The conditional this binder is the condition of (directly,
            // or through one wrapper such as a `let_chain`): in scope over
            // its body, not its `else`.
            let cond = above
                .iter()
                .rev()
                .take(2)
                .map(|(n, _)| *n)
                .find(|n| form.extends_to.contains(&n.kind()));
            let end = cond
                .and_then(|c| {
                    c.child_by_field_name("consequence")
                        .or_else(|| c.child_by_field_name("body"))
                })
                .map_or(binder.end_byte(), |b| b.end_byte().max(binder.end_byte()));
            Some((from as u32, end as u32))
        }
        Scope::Own => Some(span(binder)),
        Scope::Enclosing => above.last().map(|(n, _)| span(*n)),
        Scope::Decl => {
            let at = above
                .iter()
                .rposition(|(n, _)| spec.blocks.contains(&n.kind()) || is_fn(n));
            let mut block = at.map_or(func, |i| above[i].0);
            // Swift: a statement the grammar does not read (`if try await
            // f() {`) ends the `statements` before it, not the block.
            if spec.blocks == SWIFT_SPEC.blocks
                && block.kind() == "statements"
                && let Some((body, _)) =
                    at.and_then(|i| i.checked_sub(1)).map(|i| above[i])
                && body.has_error()
                && let Some(last) =
                    body.named_child((body.named_child_count() as u32).saturating_sub(1))
                && last.is_error()
            {
                block = body;
            }
            // In scope after the declaration, not in its own initializer
            // (`let now = now();` calls the outer `now`); a local function
            // from its own start (it may recurse).
            let start = if is_fn(&binder) {
                binder.start_byte()
            } else if !form.after_field.is_empty() {
                // A loop's target: in scope from the end of the value it
                // iterates, past the loop.
                binder
                    .child_by_field_name(form.after_field)
                    .map_or(binder.start_byte(), |v| v.end_byte())
            } else {
                match above.last() {
                    Some((p, _)) if form.after.contains(&p.kind()) => p.end_byte(),
                    _ => binder.end_byte(),
                }
            };
            Some((start as u32, block.end_byte() as u32))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_harness_globals_are_those_written_and_not_declared() {
        let parse = |src: &str| {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
                .unwrap();
            let t = p.parse(src, None).unwrap();
            js_harness_globals(&t, src.as_bytes())
        };
        assert_eq!(
            parse("beforeEach(() => { cy.get('a'); Cypress.env('x'); jest.fn(); });"),
            vec!["cy", "Cypress", "jest"]
        );
        // Declared at module level (destructured, exported, a function),
        // or not written as a receiver: none.
        assert!(parse("const cy = make(); cy.get('a');").is_empty());
        assert!(parse("export const { vi } = lib; vi.fn();").is_empty());
        assert!(parse("function jest() {} jest.fn();").is_empty());
        assert!(parse("this.cy.get('a'); fancy.go(); x.vi.fn();").is_empty());
        // An ambient declaration declares the global itself.
        assert_eq!(parse("declare const cy: any;\ncy.get('a');"), vec!["cy"]);
    }

    fn names(lang: &str, ts: tree_sitter::Language, src: &str) -> Vec<String> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&ts).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect(lang, &tree, src.as_bytes())
            .into_iter()
            .map(|b| b.name)
            .collect()
    }

    #[test]
    fn javascript_params_locals_and_closure_params() {
        let got = names(
            "javascript",
            tree_sitter_javascript::LANGUAGE.into(),
            "const top = 1;\nfunction f(a, {b, c: d}, ...rest) { const k = 1, [m, n] = x; \
             for (const it of xs) {} xs.map((e) => e); xs.map(z => z); try {} catch (err) {} }",
        );
        for want in ["a", "b", "d", "rest", "k", "m", "n", "it", "e", "z", "err"] {
            assert!(got.contains(&want.to_string()), "{want} in {got:?}");
        }
        // Module level, a value, an object key: not bindings here.
        for not in ["top", "x", "xs", "c", "f"] {
            assert!(!got.contains(&not.to_string()), "{not} in {got:?}");
        }
    }

    /// `let now = now();`: the initializer still sees the outer `now`.
    #[test]
    fn a_declaration_is_not_in_scope_in_its_own_initializer() {
        let cases: Vec<(&str, tree_sitter::Language, &str)> = vec![
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f() { let now = now(); now; }",
            ),
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f() { if let Some(now) = now(1) { now; } }",
            ),
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f() { while let Some(now) = now(1) { now; } }",
            ),
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f() { if a && let Some(now) = now(1) { now; } }",
            ),
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f() { for now in now() { now; } }",
            ),
            (
                "javascript",
                tree_sitter_javascript::LANGUAGE.into(),
                "function f() { const now = now(); now; }",
            ),
            (
                "python",
                tree_sitter_python::LANGUAGE.into(),
                "def f():\n    now = now()\n    now\n",
            ),
            (
                "kotlin",
                tree_sitter_kotlin_sg::LANGUAGE.into(),
                "fun f() { val now = now(); now }",
            ),
            (
                "lua",
                tree_sitter_lua::LANGUAGE.into(),
                "local function f() local now = now(); return now end",
            ),
        ];
        for (lang, ts, src) in cases {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&ts).unwrap();
            let tree = p.parse(src, None).unwrap();
            let got = collect(lang, &tree, src.as_bytes());
            let b = got
                .iter()
                .find(|b| b.name == "now")
                .unwrap_or_else(|| panic!("{lang}"));
            let call = src.find("now(").unwrap() as u32;
            assert!(b.start_byte > call, "{lang}: {b:?} covers the initializer");
            let after = src.rfind("now").unwrap() as u32;
            assert!(b.start_byte <= after && after < b.end_byte, "{lang}: {b:?}");
        }
    }

    /// Python: a `for` target is a local of the function from the end of
    /// the iterable on (it keeps its last value after the loop); a
    /// comprehension's variable is in scope over the comprehension only.
    #[test]
    fn python_loop_targets_outlive_the_loop_and_comprehension_variables_do_not() {
        let src = "def f(xs):\n    g()\n    for run in run_all():\n        run()\n    run()\n    \
                   ys = [g() for g in xs]\n    g()\n    \
                   {k: 1 for k, v in xs.items()}\n    k()\n";
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let got = collect("python", &tree, src.as_bytes());
        let covers = |name: &str, at: usize| {
            got.iter().any(|b| {
                b.name == name && b.start_byte as usize <= at && at < b.end_byte as usize
            })
        };
        // The iterable still calls the outer `run_all`, not a binding.
        assert!(!covers("run_all", src.find("run_all(").unwrap()));
        let iter = src.find("run in ").unwrap();
        assert!(!covers("run", src[iter..].find("run_all").unwrap() + iter));
        // In the loop and after it.
        assert!(covers("run", src.find("run()").unwrap()));
        assert!(covers("run", src.rfind("run()").unwrap()));
        // The comprehension's element sees its variable; the calls of `g`
        // before and after it do not.
        assert!(covers("g", src.find("g() for").unwrap()));
        assert!(!covers("g", src.find("g()").unwrap()));
        assert!(!covers("g", src.rfind("g()").unwrap()));
        assert!(covers("k", src.find("k: 1").unwrap()));
        assert!(!covers("k", src.rfind("k()").unwrap()));
        // Never a parameter.
        assert!(got.iter().filter(|b| b.name == "g").all(|b| !b.param));
    }

    /// `if let Some(k) = k(..) { .. } else { k() }`: the `else` branch
    /// does not see the pattern's binding.
    #[test]
    fn an_if_let_binding_is_not_in_scope_in_its_else() {
        let src = "fn f() { if let Some(k) = k(1) { k; } else { k(2); } }";
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_rust::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let got = collect("rust", &tree, src.as_bytes());
        let b = got.iter().find(|b| b.name == "k").expect("k bound");
        let body = src.find("k;").unwrap() as u32;
        let other = src.find("k(2)").unwrap() as u32;
        assert!(b.start_byte <= body && body < b.end_byte, "{b:?}");
        assert!(other >= b.end_byte, "{b:?} covers the else branch");
    }

    /// `let Diff { limit, max: m, .. } = d;` binds `limit` (a shorthand
    /// field pattern) and `m`, never the field name `max`.
    #[test]
    fn a_rust_shorthand_field_pattern_binds_its_name() {
        let src = "fn f(d: Diff) { let Diff { limit, max: m, .. } = d; limit.or(m); }";
        let got = names("rust", tree_sitter_rust::LANGUAGE.into(), src);
        assert!(got.contains(&"limit".to_string()), "{got:?}");
        assert!(got.contains(&"m".to_string()), "{got:?}");
        assert!(!got.contains(&"max".to_string()), "{got:?}");
    }

    /// Zig `const fatal = std.process.fatal;` in a function names the
    /// same function: no shadow; `const op = pick();` is a value.
    #[test]
    fn a_zig_same_named_member_alias_is_not_a_binding() {
        let src = "fn f(core: *C) void { const fatal = std.process.fatal; const op = pick(); \
                   const surface = core.rt.surface; }";
        let got = names("zig", tree_sitter_zig::LANGUAGE.into(), src);
        assert!(!got.contains(&"fatal".to_string()), "{got:?}");
        assert!(got.contains(&"op".to_string()), "{got:?}");
        // A member of a local value is a value.
        assert!(got.contains(&"surface".to_string()), "{got:?}");
    }

    /// `var pick = H.pick` names the same function under its own name:
    /// no shadow. `var pick = choose()` is a value: a shadow.
    #[test]
    fn a_same_named_member_alias_is_not_a_binding() {
        let src = "function f(H) { var pick = H.pick; var other = H.thing; }";
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let got: Vec<String> = collect("javascript", &tree, src.as_bytes())
            .into_iter()
            .map(|b| b.name)
            .collect();
        assert!(!got.contains(&"pick".to_string()), "{got:?}");
        assert!(got.contains(&"other".to_string()), "{got:?}");
    }

    #[test]
    fn scope_spans_are_the_block_or_function() {
        let src = "function f(a) { { const k = 1; } k(); }";
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let got = collect("javascript", &tree, src.as_bytes());
        let k = got.iter().find(|b| b.name == "k").unwrap();
        let call = src.find("k()").unwrap() as u32;
        assert!(k.end_byte <= call, "the inner block ends before the call");
        let a = got.iter().find(|b| b.name == "a").unwrap();
        assert!(a.start_byte <= call && call < a.end_byte);
    }

    #[test]
    fn dart_ocaml_lua_python_rust_kotlin_swift_scala_zig() {
        type Case<'a> = (
            &'a str,
            tree_sitter::Language,
            &'a str,
            &'a [&'a str],
            &'a [&'a str],
        );
        let cases: Vec<Case<'_>> = vec![
            (
                "dart",
                tree_sitter_dart::LANGUAGE.into(),
                "void main(List<String> args) { final cb = make(); void inner() {} \
                 test('x', (tester) async { tester.pump(); }); }",
                &["args", "cb", "tester", "inner"],
                &["main", "make", "test"],
            ),
            (
                "ocaml",
                tree_sitter_ocaml::LANGUAGE_OCAML.into(),
                "let iter f s = List.iter (fun e -> f e) s\n\
                 let h x = match x with E { loop; _ } -> run loop",
                &["f", "s", "e", "x", "loop"],
                &["iter", "h", "run"],
            ),
            (
                "lua",
                tree_sitter_lua::LANGUAGE.into(),
                "local function f(a, b) local k = g(); for i, v in ipairs(t) do end end",
                &["a", "b", "k", "i", "v"],
                &["f", "g", "t"],
            ),
            (
                "python",
                tree_sitter_python::LANGUAGE.into(),
                "def f(a, b=1, *args, c: int = 2, **kw):\n    k = 1\n    p, q = t\n",
                &["a", "b", "args", "c", "kw", "k", "p", "q"],
                &["f", "t", "int"],
            ),
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f(a: i32) { let cb = |x: i32| x; let (p, q) = t; }",
                &["a", "cb", "x", "p", "q"],
                &["f", "t"],
            ),
            (
                "kotlin",
                tree_sitter_kotlin_sg::LANGUAGE.into(),
                "fun f(a: Int) { val k = 1; xs.map { e -> e } }",
                &["a", "k", "e"],
                &["f", "xs"],
            ),
            (
                "swift",
                tree_sitter_swift::LANGUAGE.into(),
                "func f(_ a: Int) { let k = 1; for it in xs {} }",
                &["a", "k", "it"],
                &["f", "xs"],
            ),
            (
                "scala",
                tree_sitter_scala::LANGUAGE.into(),
                "object O { def f(a: Int) = { val k = 1; xs.map(e => e) } }",
                &["a", "k", "e"],
                &["f", "xs", "O"],
            ),
            (
                "zig",
                tree_sitter_zig::LANGUAGE.into(),
                "fn f(a: u32) void { const k = 1; for (xs) |it| {} }",
                &["a", "k", "it"],
                &["f", "xs"],
            ),
        ];
        for (lang, ts, src, want, not) in cases {
            let got = names(lang, ts, src);
            for w in want {
                assert!(got.contains(&w.to_string()), "{lang}: {w} in {got:?}");
            }
            for n in not {
                assert!(!got.contains(&n.to_string()), "{lang}: {n} not in {got:?}");
            }
        }
    }

    /// WS19 gap 3: a lambda's or closure's parameter is marked a
    /// parameter, like a named function's; a local bound by assignment
    /// is not.
    #[test]
    fn closure_parameters_are_marked_parameters() {
        let cases: Vec<(&str, tree_sitter::Language, &str)> = vec![
            (
                "javascript",
                tree_sitter_javascript::LANGUAGE.into(),
                "function f(p) { const loc = 1; xs.map((go) => go()); xs.map(z => z()); }",
            ),
            (
                "python",
                tree_sitter_python::LANGUAGE.into(),
                "def f(p):\n    loc = 1\n    g = lambda go: go()\n",
            ),
            (
                "rust",
                tree_sitter_rust::LANGUAGE.into(),
                "fn f(p: u8) { let loc = 1; let g = |go: fn()| go(); }",
            ),
            (
                "ocaml",
                tree_sitter_ocaml::LANGUAGE_OCAML.into(),
                "let f p = let loc = 1 in let g = fun go -> go () in g",
            ),
            (
                "kotlin",
                tree_sitter_kotlin_sg::LANGUAGE.into(),
                "fun f(p: Int) { val loc = 1; val g = { go: () -> Unit -> go() } }",
            ),
            (
                "scala",
                tree_sitter_scala::LANGUAGE.into(),
                "object O { def f(p: Int): Unit = { val loc = 1; val g = (go: () => Unit) => go() } }",
            ),
        ];
        for (lang, ts, src) in cases {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&ts).unwrap();
            let tree = p.parse(src, None).unwrap();
            let got = collect(lang, &tree, src.as_bytes());
            let param = |n: &str| {
                got.iter()
                    .filter(|b| b.name == n)
                    .map(|b| b.param)
                    .collect::<Vec<_>>()
            };
            assert_eq!(param("p"), vec![true], "{lang}: {got:?}");
            assert_eq!(param("go"), vec![true], "{lang}: {got:?}");
            if lang != "ocaml" {
                assert_eq!(param("loc"), vec![false], "{lang}: {got:?}");
            }
            if lang == "javascript" {
                assert_eq!(param("z"), vec![true], "{lang}: {got:?}");
            }
        }
    }

    /// WS19: Lua file-scope `local`s are bindings from the end of their
    /// statement to the end of the file; a same-named member read of an
    /// earlier local holding a call's result is an alias, not a binding.
    #[test]
    fn lua_file_scope_locals() {
        let src = "local t = require('m')\nlocal log = ngx.log\nlocal eq = t.eq\nlocal g = require('m').g\nlocal n = 1\nlocal later\nlocal ngx = ngx\nlocal kong = _G.kong\nlocal pairs2 = pairs\nfunction f() log(1) end\n";
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_lua::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let got = collect("lua", &tree, src.as_bytes());
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in ["t", "log", "n", "pairs2"] {
            assert!(names.contains(&want), "{want} in {got:?}");
        }
        // A cached global (`local ngx = ngx`, `local kong = _G.kong`) is
        // the global itself, no binding of its own.
        for not in ["eq", "g", "later", "ngx", "kong"] {
            assert!(!names.contains(&not), "{not} in {got:?}");
        }
        let log = got.iter().find(|b| b.name == "log").unwrap();
        assert_eq!(log.start_byte as usize, src.find("\nlocal eq").unwrap());
        assert_eq!(log.end_byte as usize, src.len());
        assert!(!log.param);
    }

    fn go(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_go::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("go", &tree, src.as_bytes())
    }

    /// The binding of `name` whose scope holds the `nth` occurrence of
    /// `at` in `src`.
    fn go_bound_at(
        got: &[LocalBinding],
        src: &str,
        name: &str,
        at: &str,
        nth: usize,
    ) -> bool {
        let site = src.match_indices(at).nth(nth).expect(at).0 as u32;
        got.iter()
            .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
    }

    /// WS27: every Go binding form inside a function is a local; the
    /// package's own `var`/`const`, function names and a `func(x T)`
    /// type's parameter names are not.
    #[test]
    fn go_binding_forms() {
        let src = "package p\n\
                   var top = 1\n\
                   const k0 = 2\n\
                   func (r *R) m(a, b int, rest ...string) (n int, err error) {\n\
                     var cb func(typeParam int)\n\
                     s := 1\n\
                     x, y := f()\n\
                     var v1, v2 = 1, 2\n\
                     const c1 = 3\n\
                     for i := 0; i < 3; i++ {}\n\
                     for key, val := range xs {}\n\
                     if e := g(); e != nil {}\n\
                     switch w := h(); w {}\n\
                     switch t := q.(type) { case int: _ = t }\n\
                     select { case got := <-ch: _ = got }\n\
                     fn := func(lp int) {}\n\
                   }\n\
                   func run(fn2 func(ctx int) error) {}\n";
        let got = go(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "r", "a", "b", "rest", "n", "err", "cb", "s", "x", "y", "v1", "v2", "c1",
            "i", "key", "val", "e", "w", "t", "got", "fn", "lp", "fn2",
        ] {
            assert!(names.contains(&want), "{want} in {got:?}");
        }
        for not in [
            "top",
            "k0",
            "m",
            "run",
            "typeParam",
            "ctx",
            "f",
            "g",
            "xs",
            "q",
            "ch",
        ] {
            assert!(!names.contains(&not), "{not} in {got:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in ["r", "a", "rest", "n", "lp", "fn2"] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["s", "x", "key", "e", "t", "got", "fn"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// A Go declaration is in scope after its own statement and to the
    /// end of its block, clause or `if`/`for`/`switch`: `x := x()` calls
    /// the outer `x`, a type switch's value still sees the outer name, and
    /// a sibling block or a later function does not see the local.
    #[test]
    fn go_scopes() {
        let src = "package p\n\
                   func f() {\n\
                     now := now()\n\
                     now()\n\
                     { inner := 1; _ = inner }\n\
                     inner()\n\
                     for v := range v() { v() }\n\
                     v()\n\
                     switch q := q.(type) { case int: q() }\n\
                     if e := e(); e != nil { e() } else { e() }\n\
                     e()\n\
                     select { case r := <-ch: r() }\n\
                     r()\n\
                   }\n\
                   func later() { now() }\n";
        let got = go(src);
        assert!(!go_bound_at(&got, src, "now", "now(", 0), "{got:?}");
        assert!(go_bound_at(&got, src, "now", "now(", 1));
        assert!(
            !go_bound_at(&got, src, "now", "now(", 2),
            "later() sees no local"
        );
        assert!(!go_bound_at(&got, src, "inner", "inner()", 0));
        assert!(
            !go_bound_at(&got, src, "v", "v()", 0),
            "the range expression"
        );
        assert!(go_bound_at(&got, src, "v", "v()", 1));
        assert!(!go_bound_at(&got, src, "v", "v()", 2));
        assert!(!go_bound_at(&got, src, "q", "q.(type)", 0));
        assert!(go_bound_at(&got, src, "q", "q()", 0));
        assert!(!go_bound_at(&got, src, "e", "e()", 0), "the initializer");
        assert!(go_bound_at(&got, src, "e", "e()", 1));
        assert!(go_bound_at(&got, src, "e", "e()", 2), "else sees it in Go");
        assert!(!go_bound_at(&got, src, "e", "e()", 3));
        assert!(go_bound_at(&got, src, "r", ": r()", 0));
        assert!(!go_bound_at(&got, src, "r", "\nr()", 0));
    }

    fn cs(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("csharp", &tree, src.as_bytes())
    }

    /// WS27: every C# binding form inside a member is a local; fields,
    /// the method's own name, types and a discard are not.
    #[test]
    fn csharp_binding_forms() {
        let src = "class C { int field; C(int ctor) { }
          void M(int a, ref int b, out int c, in int d, params int[] rest, int _) {
            var x = 1; int y = 2, z; using var u = Open();
            using (var w = Open()) { }
            foreach (var it in xs) { } foreach (var (k, v) in dict) { }
            for (int i = 0; i < 3; i++) { }
            try { } catch (Exception e) { }
            if (o is Foo foo) { } if (o is Foo { P: var pp } rec) { }
            if (o is (int q1, var (pa, pb))) { }
            switch (o) { case Bar bar: break; }
            var r = o switch { Baz baz => 1, _ => 0 };
            Parse(s, out var parsed);
            var (t1, t2) = Tup();
            var q = from a1 in xs let l1 = a1 join j1 in ys on a1 equals j1 into g1 select l1;
            int Local(int lp) => lp;
            Func<int, int> lam = n => n; Func<int, int, int> lam2 = (m1, m2) => m1;
            Action del = delegate (int dp) { };
          } }";
        let got = cs(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "ctor", "a", "b", "c", "d", "rest", "x", "y", "z", "u", "w", "it", "k", "v",
            "i", "e", "foo", "pp", "rec", "q1", "pa", "pb", "bar", "baz", "parsed", "t1",
            "t2", "a1", "l1", "j1", "g1", "Local", "lp", "n", "m1", "m2", "dp", "lam",
            "del",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "field", "M", "C", "Foo", "Bar", "Open", "xs", "Tup", "P", "_", "o",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in ["a", "rest", "lp", "n", "m1", "dp", "ctor"] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["x", "it", "e", "foo", "parsed", "a1"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// C# scopes: a declaration is in scope after its declarator (`var
    /// now = now();` calls the method); a pattern variable in an `if`
    /// condition is in scope in the enclosing block after the `if`, one
    /// in a `while` condition only in the loop; a `foreach` variable not
    /// in its collection expression; a `catch` variable in its clause.
    #[test]
    fn csharp_scopes() {
        let src = "class C { void M() {
            var now = now(); now();
            if (!(o is Foo f)) return; f();
            while (o is Foo w) { w(); } w();
            foreach (var it in it()) { it(); } it();
            try { } catch (Exception e) { e(); } e();
          }
          void Other() { now(); } }";
        let got = cs(src);
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("now", "now()", 0), "initializer: {got:?}");
        assert!(at("now", "now()", 1));
        assert!(!at("now", "now()", 2), "another method");
        assert!(at("f", "f()", 0), "after the if, in the block");
        assert!(at("w", "{ w()", 0));
        assert!(!at("w", " w();\n", 0), "after the loop");
        assert!(!at("it", "it()", 0), "the collection");
        assert!(at("it", "it()", 1));
        assert!(!at("it", "it()", 2));
        assert!(at("e", "e()", 0));
        assert!(!at("e", "e()", 1));
    }

    fn java_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("java", &tree, src.as_bytes())
    }

    /// Java's binding forms and their scopes: parameters, locals,
    /// lambda, `for`, `catch`, resource and pattern variables; a field
    /// (an anonymous class's too) is a member, never a local.
    #[test]
    fn java_binding_forms_and_scopes() {
        let src = "class C { Repo repo; void m(Other a, String... rest) {
            var now = now(); now();
            { Other blk = null; blk.x(); } blk.y();
            xs.forEach(it -> it.go()); xs.forEach((Other t, Other u) -> t.go()); ys.forEach((v, w) -> w.go());
            for (Other e : e.all()) { e.go(); } e.after();
            try (Res r = open()) { r.go(); } catch (Ex ex) { ex.go(); }
            if (o instanceof Foo f) { f.go(); }
            new Runnable() { Repo inner; public void run() { inner.go(); } };
            int k = 0; inner.after(); repo.go();
          } }";
        let got = java_locals(src);
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(at("a", "now()", 0) && at("rest", "now()", 0), "{got:?}");
        assert!(!at("now", "now()", 0), "initializer");
        assert!(at("now", "now()", 1));
        assert!(at("blk", "blk.x", 0));
        assert!(!at("blk", "blk.y", 0), "after its block");
        assert!(at("it", "it.go", 0), "{got:?}");
        assert!(at("t", " t.go", 0) && at("u", " t.go", 0));
        assert!(at("v", "w.go", 0) && at("w", "w.go", 0));
        assert!(!at("e", "e.all", 0), "the iterated value");
        assert!(at("e", "e.go", 0));
        assert!(!at("e", "e.after", 0));
        assert!(at("r", "r.go", 0) && at("ex", "ex.go", 0) && at("f", "f.go", 0));
        assert!(!at("inner", "inner.go", 0) && !at("inner", "inner.after", 0));
        assert!(!at("repo", "repo.go", 0), "a field");
    }

    fn c_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_c::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("c", &tree, src.as_bytes())
    }

    /// WS27: C parameters (K&R too) and block-scope declarators bind;
    /// file-scope variables, a function-pointer declarator's parameter
    /// names and a block-scope prototype do not.
    #[test]
    fn c_binding_forms() {
        let src = "int g;\nint kr(a, b) int a; char *b; { return a; }\n\
                   int *f(int x, int (*cb)(int y), int arr[], ...) {\n\
                   int i = 0, *p, a2[3]; static int s; void (*fp)(int z) = 0;\n\
                   for (int k = 0; k < 3; k++) { }\n\
                   int proto(int q);\n return 0; }\n";
        let got = c_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in ["a", "b", "x", "cb", "arr", "i", "p", "a2", "s", "fp", "k"] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in ["g", "kr", "f", "y", "z", "proto", "q"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        // A parenthesized name with no `*` declares a function.
        let paren = c_locals("void f(void) { int (g)(int); STDMETHOD(Name)(int a); }\n");
        assert!(paren.is_empty(), "{paren:?}");
        let broken =
            c_locals("void f(void) { STDMETHOD(N)(int a) PURE; using B::N; N(1); }\n");
        assert!(!broken.iter().any(|b| b.name == "N"), "{broken:?}");
        let va = c_locals(
            "void f(void) { struct T *dep = va_arg(ap, struct T *); g(dep); }\n",
        );
        assert!(va.iter().any(|b| b.name == "dep"), "{va:?}");
        // A macro header misparsed as a K&R definition names nothing.
        let misparsed = c_locals(
            "STDMETHOD_(HRESULT, CreateBitmap)(int w) { return CreateBitmap(w); }\n",
        );
        assert!(
            !misparsed.iter().any(|b| b.name == "CreateBitmap"),
            "{misparsed:?}"
        );
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        assert!(param("a") && param("cb") && param("x"));
        assert!(!param("i") && !param("fp") && !param("k"));
    }

    /// A C local is in scope after its declarator, to the end of its
    /// block or `for`; a parameter over its function only.
    #[test]
    fn c_scopes() {
        let src = "void f(void (*cb)(void)) {\n cb();\n { int now = now(); now(); }\n now();\n\
                   for (int k = k(); ; ) { k(); }\n k();\n}\nvoid g(void) { cb(); }\n";
        let got = c_locals(src);
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(at("cb", "cb()", 0));
        assert!(!at("cb", "cb()", 1), "another function");
        assert!(!at("now", "now()", 0), "the initializer");
        assert!(at("now", "now()", 1));
        assert!(!at("now", "now()", 2), "after the block");
        assert!(!at("k", "k()", 0), "the for initializer");
        assert!(at("k", "k()", 1));
        assert!(!at("k", "k()", 2), "after the for");
    }

    fn objc_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_objc::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("objc", &tree, src.as_bytes())
    }

    /// Objective-C shares the C walk: function and method parameters
    /// (a function pointer or a block), block literal parameters, block
    /// pointer and ordinary locals, `for … in` and `@catch` variables bind,
    /// each over its own span; a method's selector keywords, a block
    /// pointer's own parameter names and file-scope variables do not.
    #[test]
    fn objc_binding_forms() {
        let src = "int g;\nvoid cb(void) {}\n\
                   void run(void (*cb)(void)) { cb(); }\n\
                   void loc(NSArray *arr) { void (*fp)(void) = 0; fp();\n\
                   void (^blk)(int z) = ^(int y) { y(); }; blk(1);\n\
                   for (id s in arr) { s(); } s();\n\
                   @try { } @catch (NSException *e) { e(); } e(); }\n\
                   @implementation Foo\n\
                   - (void)go:(void (^)(void))cb with:(int)n { cb(); }\n\
                   - (void)plain { cb(); }\n\
                   @end\n";
        let got = objc_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in ["cb", "arr", "fp", "blk", "y", "s", "e", "n"] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in ["g", "z", "go", "with", "plain", "run", "loc"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(at("cb", "cb()", 0), "a function-pointer parameter");
        assert!(at("cb", "cb()", 1), "a block parameter of a method");
        assert!(!at("cb", "cb()", 2), "another method");
        assert!(at("fp", "fp()", 0));
        assert!(at("y", "y()", 0), "a block literal's parameter");
        assert!(at("s", "s()", 0));
        assert!(!at("s", "s()", 1), "after the loop");
        assert!(at("e", "e()", 0));
        assert!(!at("e", "e()", 1), "after the clause");
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        assert!(param("cb") && param("n") && param("y"));
        assert!(!param("fp") && !param("s"));
    }

    fn cpp_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_cpp::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("cpp", &tree, src.as_bytes())
    }

    /// WS27: C++ parameters (references, lambdas, init-captures),
    /// structured bindings, range-for, `if`/`switch` initializers and
    /// `catch` bind; template parameters, a `std::function<void(int y)>`
    /// type's names, plain captures and class fields do not.
    #[test]
    fn cpp_binding_forms() {
        let src = "template <typename T, int N>\n\
                   int A::f(const T& a, std::function<void(int y)> cb, int* p) {\n\
                   auto [k, v] = pair();\n for (auto& it : xs) { }\n\
                   if (auto r = g(); r) { }\n switch (int s = h(); s) { }\n\
                   try { } catch (const std::exception& e) { }\n\
                   auto lam = [x = std::move(z), &w, n = 1](int lp) { int inner = lp; return inner; };\n\
                   static int st; int arr[3], *q; int& ref = st;\n}\n\
                   struct S { int field; void m(int mp) { int ml = mp; } };\n";
        let got = cpp_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "a", "cb", "p", "k", "v", "it", "r", "s", "e", "lam", "x", "n", "lp",
            "inner", "st", "arr", "q", "ref", "mp", "ml",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        let more = cpp_locals(
            "void g(int n = 0, Args&&... rest) { AXTree tree(state); use(tree, n);\n\
             static auto map(T) -> int; int proto(int); auto make(T) -> int; }\n",
        );
        for want in ["n", "rest", "tree"] {
            assert!(more.iter().any(|b| b.name == want), "{want}: {more:?}");
        }
        for not in ["map", "proto", "make"] {
            assert!(!more.iter().any(|b| b.name == not), "{not}: {more:?}");
        }
        // An object-like macro alone on the line before a call statement.
        let macro_line = cpp_locals(
            "void g() {\n  _LIBCPP_SUPPRESS_DEPRECATED_PUSH\n  install(new F(name_));\n\
             Widget w(1); HANDLE h = open();\n}\n",
        );
        assert!(
            !macro_line.iter().any(|b| b.name == "install"),
            "{macro_line:?}"
        );
        for want in ["w", "h"] {
            assert!(
                macro_line.iter().any(|b| b.name == want),
                "{want}: {macro_line:?}"
            );
        }
        for not in ["T", "N", "y", "w", "z", "field", "f", "pair", "xs"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in ["a", "cb", "x", "lp", "mp"] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["k", "it", "r", "e", "inner"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// C++ scopes: a range-for variable is not in scope in its range; an
    /// `if` initializer is in scope over the whole `if`; a `catch`
    /// variable over its clause; a lambda parameter over its lambda only.
    #[test]
    fn cpp_scopes() {
        let src = "void f() {\n for (auto it : it()) { it(); }\n it();\n\
                   if (auto r = r(); r) { r(); } else { r(); }\n r();\n\
                   try { } catch (E e) { e(); }\n e();\n\
                   auto l = [](int cb) { cb(); };\n cb();\n}\n";
        let got = cpp_locals(src);
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("it", "it()", 0), "the range");
        assert!(at("it", "it()", 1));
        assert!(!at("it", "it()", 2));
        assert!(!at("r", "r()", 0), "the initializer");
        assert!(at("r", "r()", 1));
        assert!(at("r", "r()", 2), "else sees it");
        assert!(!at("r", "r()", 3));
        assert!(at("e", "e()", 0));
        assert!(!at("e", "e()", 1));
        assert!(at("cb", "cb()", 0));
        assert!(!at("cb", "cb()", 1));
    }

    fn groovy_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&crate::plugins::groovy::language()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("groovy", &tree, src.as_bytes())
    }

    /// Whether `name` is bound at the `nth` occurrence of `needle`.
    fn bound_at(
        got: &[LocalBinding],
        src: &str,
        name: &str,
        needle: &str,
        nth: usize,
    ) -> bool {
        let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
        got.iter()
            .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
    }

    /// Groovy (WS27): method, constructor and script-function parameters
    /// (untyped ones too, which the parser reads as a type with no name),
    /// closure parameters in every shape the parser gives them, Groovy 3
    /// lambdas, `def` and typed locals, `for` variables, `catch` and
    /// multiple assignment; never a field or a property.
    #[test]
    fn groovy_binding_forms() {
        let src = "class Svc {\n\
                   def field = 1\n\
                   String prop\n\
                   Svc(Closure init) { init() }\n\
                   def run(cb, x = 1, def y, Object... rest) {\n\
                   def c1 = { String a, int b -> a(b) }\n\
                   def c2 = { k1, k2 -> k1(k2) }\n\
                   items.each { Map<String, Integer> m, n2 ->\n m()\n }\n\
                   items.each { item -> item() }\n\
                   String typed = 't'\n\
                   def (p, q) = pair()\n\
                   for (e1 in xs) { e1() }\n\
                   for (int i = 0; i < 3; i++) { }\n\
                   for (String e2 : xs) { e2() }\n\
                   try { go() } catch (IOException ex) { ex() }\n\
                   def lam = (l1, l2) -> l1(l2)\n\
                   }\n\
                   }\n\
                   def top(fn, int n) { fn(n) }\n";
        let got = groovy_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "init", "cb", "x", "y", "rest", "a", "b", "c1", "k1", "k2", "c2", "m", "n2",
            "item", "typed", "p", "q", "e1", "i", "e2", "ex", "lam", "l1", "l2", "fn",
            "n",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "field", "prop", "Svc", "run", "top", "String", "int", "Map", "xs",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in [
            "init", "cb", "x", "rest", "a", "k1", "m", "item", "l1", "fn",
        ] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["c1", "typed", "p", "e1", "i", "ex", "lam"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// Groovy scopes: a closure parameter only inside its closure; `it`
    /// only in a closure with no parameter list that stands as a value;
    /// a local after its declaration (not in its own initializer) to the
    /// end of its block; a `for` variable after its iterated value.
    #[test]
    fn groovy_scopes() {
        let src = "class C {\n\
                   def run() {\n\
                   xs.each { it() }\n\
                   xs.each { -> it() }\n\
                   xs.each { v -> v() }\n\
                   v()\n\
                   def h = h()\n\
                   h()\n\
                   if (ok) { def blk = 1; blk() }\n\
                   blk()\n\
                   for (z in z()) { z() }\n\
                   def runner = ok\n  ? other()\n  : runner()\n\
                   runner()\n\
                   }\n\
                   }\n";
        let got = groovy_locals(src);
        assert!(
            !bound_at(&got, src, "runner", "runner()", 0),
            "a continued initializer"
        );
        assert!(bound_at(&got, src, "runner", "runner()", 1));
        assert!(bound_at(&got, src, "it", "it()", 0), "{got:?}");
        assert!(
            !bound_at(&got, src, "it", "it()", 1),
            "an explicit empty list"
        );
        assert!(bound_at(&got, src, "v", "v()", 0));
        assert!(!bound_at(&got, src, "v", "v()", 1));
        assert!(!bound_at(&got, src, "h", "h()", 0), "its own initializer");
        assert!(bound_at(&got, src, "h", "h()", 1));
        assert!(bound_at(&got, src, "blk", "blk()", 0));
        assert!(!bound_at(&got, src, "blk", "blk()", 1));
        assert!(!bound_at(&got, src, "z", "z()", 0), "the iterated value");
        assert!(bound_at(&got, src, "z", "z()", 1));
    }

    /// A script's own variables are in scope in the script body and its
    /// closures, never in the script's methods or classes; a closure the
    /// parser misreads as a loop or `try` body binds no `it`.
    #[test]
    fn groovy_script_variables() {
        let src = "def run = { -> 1 }\n\
                   run()\n\
                   task t { doLast { run() } }\n\
                   def helper() { run() }\n\
                   println(String.class)\n\
                   run()\n";
        let got = groovy_locals(src);
        assert!(bound_at(&got, src, "run", "run()", 0));
        assert!(bound_at(&got, src, "run", "run()", 1), "a closure");
        assert!(!bound_at(&got, src, "run", "run()", 2), "a script method");
        assert!(bound_at(&got, src, "run", "run()", 3), "after it");
        // A file that also declares a class: the script's variables are
        // still in scope in its body, never in the class.
        let with_class = format!("{src}class K {{ def m() {{ run() }} }}\n");
        let got = groovy_locals(&with_class);
        assert!(bound_at(&got, &with_class, "run", "run()", 3));
        assert!(!bound_at(&got, &with_class, "run", "run()", 4), "a class");
        // Where the parse has an error, a top-level declaration may be a
        // member of a class the parser lost.
        let broken = format!("{with_class}class L {{ def n( {{ }}\n");
        assert!(
            !groovy_locals(&broken).iter().any(|b| b.name == "run"),
            "{broken}"
        );
        let blocks = groovy_locals("class C { def f() { try { it() } finally { } } }\n");
        assert!(!blocks.iter().any(|b| b.name == "it"), "{blocks:?}");
    }

    /// A command expression binds nothing (`succeeds tasks(':app')`,
    /// `a.extendsFrom provider(b)`, `noop thing`), nor does a bare word; a
    /// field is a member. Real declarations beside
    /// them still bind.
    #[test]
    fn groovy_misread_declarations_bind_nothing() {
        let src = "class C {\n\
                   def f() {\n\
                   succeeds tasks(':app').release.assemble\n\
                   master.extendsFrom provider(one), provider(two)\n\
                   noop thing\n\
                   bare\n\
                   def kept = 1\n\
                   List<String> names = []\n\
                   int count = 0\n\
                   No value\n\
                   def later\n\
                   }\n\
                   }\n\
                   protected abstract C lost(Collection<String> values)\n";
        let got = groovy_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for not in ["tasks", "provider", "thing", "lost", "bare"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        // `No value` is a declaration of `value`, typed `No`, as Groovy
        // reads it: a multi-line string's text is no longer read as code.
        for want in ["kept", "names", "count", "later", "value"] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
    }

    fn r_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_r::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("r", &tree, src.as_bytes())
    }

    /// R (WS27): parameters (`\(x)` lambdas too), `<-`, `=`, `->` and
    /// `assign("x", …)` locals and `for` variables inside a function;
    /// never `<<-`/`->>`, an `assign` into another environment, a
    /// top-level assignment, a replacement (`names(x) <- …`), or a local
    /// holding a literal number or string.
    #[test]
    fn r_binding_forms() {
        let src = "top <- function() 1\n\
                   glob <- 2\n\
                   g <- function(p1, p2 = 1, ...) {\n\
                   fun <- function(a) a\n\
                   un = p1()\n\
                   (function(x) x) -> arrow\n\
                   assign(\"named\", p1)\n\
                   assign(\"away\", p1, envir = e)\n\
                   for (i in p1) i\n\
                   l <- \\(k) k\n\
                   up <<- function() 1\n\
                   p1 ->> up2\n\
                   names(p1) <- 'n'\n\
                   lit <- 1; lit2 <- \"s\"; lit3 <- -2L; lit4 <- NULL\n\
                   }\n";
        let got = r_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in ["p1", "fun", "a", "un", "arrow", "named", "i", "l", "k"] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "top", "glob", "g", "p2", "away", "up", "up2", "names", "lit", "lit2",
            "lit3", "lit4", "...",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in ["p1", "a", "k"] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["fun", "un", "i"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// R resolves a call to a function binding only: a parameter whose
    /// default is a number, string or logical, or a binding of a call of
    /// its own name, holds no function and shadows nothing; a `NULL`
    /// default (an optional function) or a call of another name does.
    #[test]
    fn r_bindings_that_hold_no_function() {
        let src = "g <- function(flag = TRUE, n = 3, s = 'x', tz = tz(), fun = NULL, h = make()) {\n\
                   own <- own(1)\n\
                   other <- make(1)\n\
                   }\n";
        let names: Vec<String> = r_locals(src).into_iter().map(|b| b.name).collect();
        for not in ["flag", "n", "s", "tz", "own"] {
            assert!(!names.iter().any(|n| n == not), "{not} in {names:?}");
        }
        for want in ["fun", "h", "other"] {
            assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
        }
    }

    /// R scopes a local by function: in scope after its assignment (not
    /// in its own value), across blocks to the end of the function, and
    /// in nested functions; never in a sibling function.
    #[test]
    fn r_scopes() {
        let src = "f <- function() {\n\
                   h()\n\
                   h <- k(h())\n\
                   if (TRUE) { b <- g() }\n\
                   h(); b()\n\
                   inner <- function() h()\n\
                   for (v in v()) v()\n\
                   }\n\
                   other <- function() { h(); b(); v() }\n";
        let got = r_locals(src);
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("h", "h()", 0), "before the assignment");
        assert!(!at("h", "h()", 1), "its own value");
        assert!(at("h", "h()", 2));
        assert!(at("b", "b()", 0), "a block's local is the function's");
        assert!(at("h", "h()", 3), "a nested function");
        assert!(!at("v", "v()", 0), "the sequence");
        assert!(at("v", "v()", 1));
        assert!(!at("h", "h()", 4), "a sibling function");
        assert!(!at("b", "b()", 1));
        assert!(!at("v", "v()", 2));
    }

    fn julia_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_julia::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("julia", &tree, src.as_bytes())
    }

    /// Julia (WS27): every parameter form (positional, typed, optional,
    /// varargs, keyword, destructured; short-form methods, lambdas, `do`
    /// blocks), function-body assignments and `local`, `for`,
    /// comprehension, `let` and `catch` variables; never a `where` type
    /// parameter, a module-level assignment, a `global`, an index or a
    /// field assignment.
    #[test]
    fn julia_binding_forms() {
        let src = "top = 1\n\
                   function g(a, b::Int, c=1, xs...; k=2, kw::Int=3) where T\n\
                   local loc\n\
                   x = a()\n\
                   y::Int = 2\n\
                   (p, q) = pair()\n\
                   v[1] = 3; o.f = 4\n\
                   for i in 1:3, j in 1:2 end\n\
                   for (u, w) in zs end\n\
                   [cv for cv in fs]\n\
                   let lt = 1\n lt end\n\
                   try\n go()\n catch e\n e\n end\n\
                   map(fs) do h\n h end\n\
                   f1 = z -> z\n\
                   f2 = (m, n) -> m\n\
                   inner(r) = r\n\
                   global gl = 3\n\
                   global gd\n\
                   gd = 4\n\
                   end\n\
                   short(s, (d1, d2)) = s\n";
        let got = julia_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "a", "b", "c", "xs", "k", "kw", "loc", "x", "y", "p", "q", "i", "j", "u",
            "w", "cv", "lt", "e", "h", "z", "f1", "m", "n", "f2", "inner", "r", "s",
            "d1", "d2",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "top", "T", "Int", "v", "o", "gl", "gd", "g", "short", "pair",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in ["a", "kw", "xs", "h", "z", "m", "r", "d1"] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["x", "i", "lt", "e", "f1", "inner"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// A Julia parameter's own default is evaluated before it is bound:
    /// `params = params()` calls the module's `params`; a later
    /// parameter's default and the body see the parameter.
    #[test]
    fn julia_parameter_defaults_see_the_outer_name() {
        let src = "function f(params = params(), b = params())\n params()\nend\n";
        let got = julia_locals(src);
        let at = |nth: usize| {
            let site = src.match_indices("params()").nth(nth).unwrap().0 as u32;
            got.iter()
                .any(|b| b.name == "params" && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at(0), "its own default");
        assert!(at(1), "a later default");
        assert!(at(2), "the body");
    }

    /// Julia scopes: a body local after its assignment to the end of its
    /// scope block (`if` opens none); a loop variable over its loop,
    /// not its iterable; a comprehension variable over the comprehension.
    #[test]
    fn julia_scopes() {
        let src = "function f()\n\
                   h()\n\
                   h = h()\n\
                   if true\n b = g()\n end\n\
                   h(); b()\n\
                   for v in v()\n w = 1\n v(); w()\n end\n\
                   v(); w()\n\
                   [c() for c in c()]\n\
                   end\n\
                   other() = h()\n";
        let got = julia_locals(src);
        let at = |name: &str, needle: &str, nth: usize| {
            let site = src.match_indices(needle).nth(nth).expect(needle).0 as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("h", "h()", 0), "before the assignment");
        assert!(!at("h", "h()", 1), "its own value");
        assert!(at("h", "h()", 2));
        assert!(at("b", "b()", 0), "`if` opens no scope");
        assert!(!at("v", "v()", 0), "the iterable");
        assert!(at("v", "v()", 1));
        assert!(at("w", "w()", 0));
        assert!(!at("v", "v()", 2), "after the loop");
        assert!(!at("w", "w()", 1), "a loop body's local");
        assert!(at("c", "c()", 0));
        assert!(!at("h", "h()", 3), "another function");
    }

    fn haskell_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_haskell::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("haskell", &tree, src.as_bytes())
    }

    /// Haskell (WS27): argument patterns of every shape, `where` and `let`
    /// bindings, `do` binds and lets, comprehension generators and lets,
    /// lambda, `case`/`\case` and pattern-guard patterns; never a
    /// top-level declaration, a constructor, a record field name, a type
    /// variable or an operator-named binding.
    #[test]
    fn haskell_binding_forms() {
        let src = "module P where\n\
                   top = 1\n\
                   f :: a -> a\n\
                   f x (Just y) all@(a, b) [c] R{field = d} !e ~g (h : hs)\n\
                   \x20 | Just pg <- lookup x tbl = pg x\n\
                   \x20 where\n\
                   \x20   go z = z\n\
                   \x20   (<+>) p q = p\n\
                   \x20   (w1, w2) = pair\n\
                   k = \\u v -> u v\n\
                   m = do\n  r <- act\n  let s = r\n  s r\n\
                   n x2 = let t = t x2 in t 1\n\
                   o = case zz of\n  Just q -> q 2\n\
                   l = [i j | i <- xs, let j = i]\n\
                   cs = \\case\n  Just cq -> cq 1\n";
        let got = haskell_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "x", "y", "all", "a", "b", "c", "d", "e", "g", "h", "hs", "pg", "go", "z",
            "p", "q", "w1", "w2", "u", "v", "r", "s", "x2", "t", "i", "j", "cq",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "top", "f", "k", "m", "n", "o", "l", "cs", "Just", "R", "field", "(<+>)",
            "<+>", "tbl", "lookup", "act", "xs", "zz",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        for p in ["x", "all", "u", "q", "cq"] {
            assert!(param(p), "{p} is a parameter");
        }
        for l in ["go", "w1", "r", "s", "t", "i", "pg"] {
            assert!(!param(l), "{l} is a local");
        }
    }

    /// Haskell scopes: a `where` binding over its whole clause (guards
    /// included), never another clause; a `do` bind from the next
    /// statement; a comprehension generator over the head expression but
    /// not its own source list; a pattern guard over its right-hand side
    /// but not the next guard.
    #[test]
    fn haskell_scopes() {
        let src = "f m\n\
                   \x20 | w0 m = w0 1\n\
                   \x20 | Just g <- m = g 2\n\
                   \x20 | otherwise = g 3\n\
                   \x20 where\n\
                   \x20   w0 = id\n\
                   h = w0 4\n\
                   d = do\n  b <- b 5\n  b 6\n\
                   l = [e 7 | e <- e 8]\n";
        let got = haskell_locals(src);
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(at("w0", "w0 m"), "a guard");
        assert!(at("w0", "w0 1"));
        assert!(!at("w0", "w0 4"), "another clause");
        assert!(at("g", "g 2"));
        assert!(!at("g", "g 3"), "the next guard");
        assert!(!at("b", "b 5"), "its own source");
        assert!(at("b", "b 6"));
        assert!(at("e", "e 7"), "the head expression");
        assert!(!at("e", "e 8"), "its own source list");
    }

    fn clojure_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_clojure_orchard::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("clojure", &tree, src.as_bytes())
    }

    /// Clojure (WS27): parameters (arities, `&`, destructuring), `let`/
    /// `for` (`:let`) bindings, `letfn` names, `catch`, the `fn`
    /// self-name, method parameters and type fields; never a `:or`
    /// default, an init's symbols, a `binding`/`with-redefs` var, a
    /// namespace-level `def` or a `defn` name.
    #[test]
    fn clojure_binding_forms() {
        let src = "(ns p)\n(def top 1)\n\
                   (defn f [x {:keys [a] :or {a (dflt)} :as m} & more]\n\
                   (let [y (x 1) [p q] y]\n\
                   (for [i xs :let [j i] :when (j)] (i j))\n\
                   (binding [rb 1] (rb))\n\
                   (with-redefs [wr stub] (wr))\n\
                   (with-open [r (open-it fl)] (r))\n\
                   (try (go) (catch Exception e (e)))\n\
                   (letfn [(h1 [z] (h2 z)) (h2 [w] w)] (h1 1))\n\
                   (fn self [k] (self k))))\n\
                   (defn g ([u] (u)) ([u v] (v u)))\n\
                   (deftype T [fld] P (meth [this arg] (fld arg)))\n";
        let got = clojure_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "x", "a", "m", "more", "y", "p", "q", "i", "j", "r", "e", "h1", "h2", "z",
            "w", "self", "k", "u", "v", "fld", "this", "arg",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "top", "f", "g", "dflt", "rb", "wr", "stub", "open-it", "fl", "xs", "T", "P",
            "meth", "&",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        // `::keys` and `:ns/keys`; a schema after `:-`; a `…-redefs`
        // macro rebinds vars; a `let` directly in `#(…)`.
        let more = clojure_locals(
            "(defn h [{::keys [nk] :x/keys [xk]} c :- [:fn pred?]]\n\
             (t/with-fn-redefs [rd stub2] (rd))\n\
             (map #(let [an %] (an)) []))\n",
        );
        let more: Vec<&str> = more.iter().map(|b| b.name.as_str()).collect();
        for want in ["nk", "xk", "c", "an"] {
            assert!(more.contains(&want), "{want} in {more:?}");
        }
        for not in ["pred?", "rd", "stub2"] {
            assert!(!more.contains(&not), "{not} in {more:?}");
        }
    }

    /// Clojure scopes: a `let` binding from the end of its init; each
    /// arity's parameters over that arity only; a macro's parameter not
    /// in the code its syntax-quote generates, except under `~`.
    #[test]
    fn clojure_scopes() {
        let src = "(defn f [] (let [h (h 1) k (h 2)] (h 3)) (h 4))\n\
                   (defn g ([u] (u 5)) ([v] (u 6)))\n\
                   (defmacro mac [mp] `(do (mp 7) (~mp 8)))\n";
        let got = clojure_locals(src);
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("h", "(h 1)"), "its own init");
        assert!(at("h", "(h 2)"), "a later init");
        assert!(at("h", "(h 3)"));
        assert!(!at("h", "(h 4)"), "after the let");
        assert!(at("u", "(u 5)"));
        assert!(!at("u", "(u 6)"), "another arity");
        assert!(!at("mp", "(mp 7)"), "generated code");
        assert!(at("mp", "mp 8)"), "under an unquote");
    }

    fn nix_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_nix::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("nix", &tree, src.as_bytes())
    }

    /// Nix (WS27): lambda parameters, formals and `@` names (a top-level
    /// lambda's too), `let` bindings with `inherit`, and `rec`
    /// attributes; never a plain attrset's keys, a `with` scope or a
    /// select's attribute.
    #[test]
    fn nix_binding_forms_and_scopes() {
        let src = "{ pkgs, lib ? pkgs.lib, ... }@args:\n\
                   let\n  f = x: x;\n  inherit (lib) mkIf;\n  a.b = 1;\n\
                   in rec {\n  r = f 1;\n  s = { c, d ? c, ... }: d;\n  \
                   t = with lib; mkOption {};\n  plain = { key = 1; };\n}\n\
                   ";
        let got = nix_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "pkgs", "lib", "args", "f", "mkIf", "a", "x", "r", "s", "t", "c", "d",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in ["key", "mkOption", "b"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(
            at("pkgs", "pkgs.lib"),
            "a formal's default sees the formals"
        );
        assert!(at("c", "c, ..."), "formals see each other");
        assert!(at("f", "f 1"), "`let` is recursive into its body");
        assert!(!at("x", "f 1"), "a parameter only in its lambda");
        let param = |n: &str| got.iter().find(|b| b.name == n).unwrap().param;
        assert!(param("pkgs") && param("args") && param("x"));
        assert!(!param("f") && !param("r"));
        // `inherit (import ./f.nix …) x;` is another name for f.nix's `x`.
        let imp =
            nix_locals("let inherit (import ./f.nix { }) a; inherit (lib) b; in a b\n");
        let imp: Vec<&str> = imp.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(imp, vec!["b"]);
    }

    fn starlark_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_starlark::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("starlark", &tree, src.as_bytes())
    }

    /// Starlark (WS27): every parameter form, a function's assigned
    /// names, `for` targets and nested `def`s over its whole body,
    /// `lambda` and comprehension variables; never a module-level name, a
    /// `load()` name or a keyword argument's name; a default sees the
    /// outer name.
    #[test]
    fn starlark_binding_forms_and_scopes() {
        let src = "load(\"//x:y.bzl\", \"imp\", alias = \"name\")\n\
                   top = 1\n\
                   def f(a, b = top(), *args, c, d = 2, **kwargs):\n\
                   \x20   early()\n\
                   \x20   x = a()\n\
                   \x20   y, [z, w] = pair()\n\
                   \x20   for i in items:\n\
                   \x20       early = i\n\
                   \x20   def inner(p):\n\
                   \x20       return p\n\
                   \x20   g(kw = 1)\n\
                   \x20   return [k() for k in ks] + [(lambda q: q)(1)]\n\
                   def other():\n\
                   \x20   return x()\n";
        let got = starlark_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "a", "b", "args", "c", "d", "kwargs", "x", "y", "z", "w", "i", "early",
            "inner", "p", "k", "q",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in ["top", "imp", "alias", "name", "f", "other", "kw", "g"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("b", "top()"), "a default sees the outer name");
        assert!(at("early", "early()"), "assigned later in the body");
        assert!(!at("x", "x()"), "another function");
        assert!(at("k", "k()"), "a comprehension variable");
    }

    fn solidity_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_solidity::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("solidity", &tree, src.as_bytes())
    }

    /// Solidity (WS27): parameters and named returns of functions,
    /// modifiers and constructors, block-scope and tuple declarations,
    /// `for` initializers, `try … returns` and `catch` parameters; never a
    /// function type's parameter, a state variable or an event parameter;
    /// a declaration from the end of its statement to the end of its
    /// block.
    #[test]
    fn solidity_binding_forms_and_scopes() {
        let src = "contract C {\n\
                   \x20 function(uint) external stateFn;\n\
                   \x20 event E(uint ev);\n\
                   \x20 function f(uint a, function(uint x) external cb) public returns (uint r) {\n\
                   \x20   uint b = b2();\n\
                   \x20   (uint t, , bool u) = g();\n\
                   \x20   { uint inner = 1; inner; }\n\
                   \x20   inner2();\n\
                   \x20   for (uint i = 0; i < 3; i++) { cb(i); }\n\
                   \x20   try this.h() returns (uint got) { got; } catch Error(string memory why) { why; }\n\
                   \x20 }\n\
                   \x20 modifier m(uint mp) { _; }\n\
                   \x20 constructor(uint cp) Base(cp) {}\n\
                   }\n";
        let got = solidity_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "a", "cb", "r", "b", "t", "u", "inner", "i", "got", "why", "mp", "cp",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in ["x", "stateFn", "ev", "f", "m", "C", "E"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("b", "b2()"), "its own initializer");
        assert!(at("inner", "inner; }"));
        assert!(!at("inner", "inner2()"), "after its block");
        assert!(at("cb", "cb(i)"));
        assert!(at("cp", "cp) {}"), "a base argument sees the parameter");
    }

    fn fsharp_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_fsharp::LANGUAGE_FSHARP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("fsharp", &tree, src.as_bytes())
    }

    /// F# (WS27): parameters (typed, tupled, `?opt`), `let`/`let rec`/
    /// `let!`/`use` locals, `fun`, `match` and `try … with` patterns, `for`
    /// targets and a member's self and parameters; never a module-level or
    /// class `let`, a union case or a type.
    #[test]
    fn fsharp_binding_forms_and_scopes() {
        let src = "module P\n\
                   let top = 1\n\
                   let f (a: int) b (c, d) ?opt =\n\
                   \x20   let x = x0 a\n\
                   \x20   let rec loop n = loop n\n\
                   \x20   use r = openIt ()\n\
                   \x20   for i in xs do i ()\n\
                   \x20   let g = fun p q -> p q\n\
                   \x20   match b with\n\
                   \x20   | Some v when v > 0 -> v ()\n\
                   \x20   | _ -> ()\n\
                   let h () = async {\n\
                   \x20   let! res = get ()\n\
                   \x20   return res ()\n\
                   }\n\
                   type T() =\n\
                   \x20   let priv x = x\n\
                   \x20   member this.M(y) = priv y\n";
        let got = fsharp_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "a", "b", "c", "d", "opt", "x", "loop", "n", "r", "i", "g", "p", "q", "v",
            "res", "this", "y", "top",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in ["f", "h", "priv", "Some", "int", "T", "M"] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(!at("x", "x0 a"), "a non-rec value's own right-hand side");
        assert!(at("loop", "loop n\n"), "a `let rec` covers itself");
        assert!(at("v", "v > 0"), "a `when` guard");
        assert!(at("res", "res ()"));
    }

    fn fortran_locals(src: &str) -> Vec<LocalBinding> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_fortran::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        collect("fortran", &tree, src.as_bytes())
    }

    /// Fortran (WS27): dummies, the result variable, every declaration
    /// form of the specification part (lowercased), assigned-through
    /// names, `block`, `associate` and `do concurrent`/`forall` names;
    /// never an external procedure, an interface body's name, a derived
    /// type's component or a module variable; a declaration covers the
    /// unit's internal procedures.
    #[test]
    fn fortran_binding_forms_and_scopes() {
        let src = "module m\n\
                   \x20 real :: modarr(10)\n\
                   contains\n\
                   \x20 function f(x, cb) result(r)\n\
                   \x20   real :: x, r, A(10)\n\
                   \x20   procedure(iface) :: cb\n\
                   \x20   procedure(iface) :: extp\n\
                   \x20   procedure(iface), pointer :: pp => null()\n\
                   \x20   external :: ext\n\
                   \x20   integer, dimension(:), allocatable :: b\n\
                   \x20   dimension :: d(4)\n\
                   \x20   common /blk/ cm, cn(2)\n\
                   \x20   type :: t\n\
                   \x20     real :: comp\n\
                   \x20   end type\n\
                   \x20   sf(y) = y * 2\n\
                   \x20   r = a(1)\n\
                   \x20 contains\n\
                   \x20   subroutine inner()\n\
                   \x20     r = a(2)\n\
                   \x20   end subroutine\n\
                   \x20 end function\n\
                   \x20 function g(k)\n\
                   \x20   integer :: k\n\
                   \x20   g = k\n\
                   \x20 end function\n\
                   end module\n";
        let got = fortran_locals(src);
        let names: Vec<&str> = got.iter().map(|b| b.name.as_str()).collect();
        for want in [
            "x", "cb", "r", "a", "pp", "b", "d", "cm", "cn", "sf", "k", "g",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        for not in [
            "modarr", "extp", "ext", "comp", "t", "f", "inner", "iface", "A",
        ] {
            assert!(!names.contains(&not), "{not} in {names:?}");
        }
        let at = |name: &str, needle: &str| {
            let site = src.find(needle).expect(needle) as u32;
            got.iter()
                .any(|b| b.name == name && b.start_byte <= site && site < b.end_byte)
        };
        assert!(at("a", "a(2)"), "host association into `contains`");
        assert!(!at("a", "g = k"), "another function");
    }
}
