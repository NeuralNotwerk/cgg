//! JavaScript and TypeScript syntax lowering into the shared flow vocabulary.

use tree_sitter::Node;

use super::{Decorator, FunctionNode, ParamKind, ParamSpec, flow::Kind};

/// Classifies one JavaScript or TypeScript syntax node as a shared flow
/// operation. `Ignored` carries no value; anything unmodelled falls to
/// `Other`, which the disclosure scan reports.
#[inline]
pub(super) fn lower(node: Node<'_>) -> Kind {
    if support(node.kind()) == Support::Ignored {
        return Kind::Ignored;
    }
    match node.kind() {
        "class_declaration" | "class" | "abstract_class_declaration" => {
            Kind::ClassDefinition
        }
        "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "abstract_method_signature"
        | "method_signature" => Kind::FunctionDefinition,
        "program"
        | "statement_block"
        | "expression_statement"
        | "variable_declaration"
        | "lexical_declaration"
        | "export_statement" => Kind::Sequence,
        "variable_declarator" | "assignment_expression" => Kind::Assign,
        "augmented_assignment_expression" => Kind::Augment,
        "return_statement" => Kind::Return,
        "throw_statement" => Kind::Raise,
        "break_statement" => Kind::Break,
        "continue_statement" => Kind::Continue,
        "for_statement" | "for_in_statement" => Kind::For,
        "while_statement" | "do_statement" => Kind::While,
        "if_statement" => Kind::If,
        "try_statement" => Kind::Try,
        "switch_statement" => Kind::Match,
        "empty_statement" | "import_statement" | "debugger_statement" => Kind::Noop,
        "identifier" | "shorthand_property_identifier" | "this" => Kind::Name,
        "member_expression" => Kind::Field,
        "subscript_expression" => Kind::Index,
        "call_expression" | "new_expression" => Kind::Call,
        "string" | "template_string" => Kind::String,
        "binary_expression" => Kind::Binary,
        "ternary_expression" => Kind::Conditional,
        "arrow_function" | "function_expression" | "function" | "generator_function" => {
            Kind::Closure
        }
        "array" | "array_pattern" => Kind::List,
        "object" => Kind::Map,
        "object_pattern" => Kind::DictPattern,
        "rest_pattern" | "spread_element" => Kind::Spread,
        "yield_expression" => Kind::Yield,
        "await_expression" => Kind::Await,
        "unary_expression"
        | "parenthesized_expression"
        | "required_parameter"
        | "optional_parameter"
        | "type_assertion"
        | "as_expression"
        | "satisfies_expression"
        | "non_null_expression" => Kind::Transparent,
        "number" | "true" | "false" | "null" | "undefined" | "regex" => Kind::Literal,
        _ => Kind::Other,
    }
}

/// How the engine treats a syntax kind.
///
/// `Modeled` executes; `Ignored` is deliberately without runtime value and
/// skipped without loss; `Unsupported` is best-effort but disclosed. The
/// modelled arm is the closed set above plus the structural containers the
/// engine walks, so a runtime node nobody classified cannot pass as
/// modelled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Support {
    Modeled,
    Ignored,
    Unsupported,
}

/// Type-only roots: their whole subtree carries no value, so the scan does
/// not descend into them.
fn type_only(kind: &str) -> bool {
    matches!(
        kind,
        "type_annotation"
            | "type_alias_declaration"
            | "interface_declaration"
            | "implements_clause"
            | "extends_type_clause"
            | "type_arguments"
            | "type_parameters"
            | "generic_type"
            | "mapped_type_clause"
            | "index_type_query"
            | "nested_type_identifier"
            | "object_type"
            | "function_type"
            | "tuple_type"
            | "union_type"
            | "intersection_type"
            | "conditional_type"
            | "literal_type"
            | "lookup_type"
            | "array_type"
            | "type_query"
            | "type_predicate"
            | "asserts_annotation"
            | "optional_type"
            | "rest_type"
            | "constructor_type"
    )
}

/// Classifies one syntax kind three ways.
pub(super) fn support(kind: &str) -> Support {
    if type_only(kind) {
        return if kind == "interface_declaration" {
            Support::Unsupported
        } else {
            Support::Ignored
        };
    }
    match kind {
        "comment" | "else_clause" | "formal_parameters" | "arguments"
        | "type_identifier" | "predefined_type" | "this_type" => Support::Ignored,
        "class_body"
        | "class_heritage"
        | "class_static_block"
        | "abstract_method_signature"
        | "method_signature"
        | "property_signature"
        | "method_definition"
        | "field_definition"
        | "public_field_definition"
        | "accessibility_modifier"
        | "override_modifier"
        | "decorator"
        | "this"
        | "super"
        | "new_expression"
        | "import_statement"
        | "import_clause"
        | "named_imports"
        | "namespace_import"
        | "import_specifier"
        | "spread_element"
        | "subscript_expression"
        | "for_statement"
        | "for_in_statement"
        | "while_statement"
        | "do_statement"
        | "await_expression"
        | "generator_function_declaration"
        | "generator_function"
        | "yield_expression"
        | "jsx_element"
        | "jsx_self_closing_element"
        | "jsx_fragment"
        | "jsx_opening_element"
        | "jsx_closing_element"
        | "jsx_expression"
        | "jsx_text"
        | "jsx_attribute"
        | "jsx_identifier"
        | "jsx_namespace_name" => Support::Unsupported,
        // The closed modelled set: `lower` above, plus the structural
        // containers and leaves it is driven with.
        "program"
        | "statement_block"
        | "expression_statement"
        | "variable_declaration"
        | "lexical_declaration"
        | "export_statement"
        | "variable_declarator"
        | "assignment_expression"
        | "augmented_assignment_expression"
        | "return_statement"
        | "throw_statement"
        | "break_statement"
        | "continue_statement"
        | "if_statement"
        | "switch_statement"
        | "switch_body"
        | "switch_case"
        | "switch_default"
        | "try_statement"
        | "catch_clause"
        | "finally_clause"
        | "empty_statement"
        | "debugger_statement"
        | "identifier"
        | "shorthand_property_identifier"
        | "shorthand_property_identifier_pattern"
        | "object_pattern"
        | "array_pattern"
        | "object_assignment_pattern"
        | "assignment_pattern"
        | "pair_pattern"
        | "rest_pattern"
        | "property_identifier"
        | "private_property_identifier"
        | "member_expression"
        | "call_expression"
        | "string"
        | "template_string"
        | "template_substitution"
        | "string_fragment"
        | "escape_sequence"
        | "binary_expression"
        | "ternary_expression"
        | "unary_expression"
        | "arrow_function"
        | "function_expression"
        | "function"
        | "function_declaration"
        | "class_declaration"
        | "class"
        | "abstract_class_declaration"
        | "array"
        | "object"
        | "pair"
        | "parenthesized_expression"
        | "required_parameter"
        | "optional_parameter"
        | "parameter_property"
        | "type_assertion"
        | "as_expression"
        | "satisfies_expression"
        | "non_null_expression"
        | "number"
        | "true"
        | "false"
        | "null"
        | "undefined"
        | "regex" => Support::Modeled,
        _ => Support::Unsupported,
    }
}

/// Whether any runtime node in a JavaScript-family tree is unsupported.
/// One pass, stopping at the first hit; per-file is the disclosure unit.
pub(super) fn has_unsupported(root: Node<'_>) -> bool {
    fn walk(node: Node<'_>) -> bool {
        let kind = node.kind();
        if support(kind) == Support::Unsupported {
            return true;
        }
        // A branch without braces (`else if` too) runs only as far as its
        // expressions go.
        if kind == "if_statement" {
            let bare = |branch: Node<'_>| branch.kind() != "statement_block";
            if node.child_by_field_name("consequence").is_some_and(bare)
                || node
                    .child_by_field_name("alternative")
                    .and_then(|clause| clause.named_child(0))
                    .is_some_and(bare)
            {
                return true;
            }
        }
        // `async` is an anonymous token, so the function node has to be
        // inspected for it.
        if matches!(
            kind,
            "function_declaration"
                | "function_expression"
                | "arrow_function"
                | "method_definition"
        ) {
            let mut cursor = node.walk();
            if node
                .children(&mut cursor)
                .any(|child| child.kind() == "async")
            {
                return true;
            }
        }
        if type_only(kind) {
            return false;
        }
        let mut cursor = node.walk();
        return node.named_children(&mut cursor).any(walk);
    }
    walk(root)
}

pub(super) fn collect_functions(
    node: Node<'_>,
    source: &[u8],
    class: Option<&str>,
    parent: Option<(usize, usize)>,
    out: &mut Vec<FunctionNode>,
) {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "function_expression"
        | "function"
        | "generator_function"
        | "arrow_function" => {
            let method = node.kind() == "method_definition";
            let name =
                function_name(node, source).unwrap_or_else(|| "<anonymous>".to_string());
            let mut specs = function_specs(node, source);
            if method && class.is_some() {
                specs.insert(
                    0,
                    ParamSpec {
                        name: "this".to_string(),
                        kind: ParamKind::Normal,
                        default: None,
                        annotation: class.map(str::to_string),
                        pattern: None,
                        property: false,
                    },
                );
            }
            let span = (node.start_byte(), node.end_byte());
            out.push(FunctionNode {
                start: span.0,
                end: span.1,
                name,
                specs,
                decorators: Vec::<Decorator>::new(),
                class: method.then(|| class.map(str::to_string)).flatten(),
                parent,
                stub: false,
            });
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, None, Some(span), out);
            }
        }
        "class_declaration" | "class" | "abstract_class_declaration" => {
            let name = node
                .child_by_field_name("name")
                .and_then(|name| name.utf8_text(source).ok());
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, name, parent, out);
            }
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, class, parent, out);
            }
        }
    }
}

fn function_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    let text = |node: Node<'_>| node.utf8_text(source).ok().map(str::to_string);
    if let Some(name) = node.child_by_field_name("name").and_then(text) {
        return Some(name);
    }
    let parent = node.parent()?;
    match parent.kind() {
        "variable_declarator" => parent.child_by_field_name("name").and_then(text),
        "field_definition" | "public_field_definition" => parent
            .child_by_field_name("name")
            .or_else(|| parent.child_by_field_name("property"))
            .and_then(text),
        "assignment_expression" => parent.child_by_field_name("left").and_then(|left| {
            left.child_by_field_name("property")
                .and_then(text)
                .or_else(|| text(left))
        }),
        _ => None,
    }
}

/// A function's parameters; an arrow function may have one without
/// parentheses (`v => …`).
pub(super) fn function_specs(function: Node<'_>, source: &[u8]) -> Vec<ParamSpec> {
    match function.child_by_field_name("parameters") {
        Some(parameters) => param_specs(parameters, source),
        None => function
            .child_by_field_name("parameter")
            .and_then(|parameter| param_spec(parameter, source))
            .into_iter()
            .collect(),
    }
}

fn param_specs(parameters: Node<'_>, source: &[u8]) -> Vec<ParamSpec> {
    let mut cursor = parameters.walk();
    parameters
        .named_children(&mut cursor)
        .filter_map(|parameter| param_spec(parameter, source))
        .collect()
}

fn param_spec(node: Node<'_>, source: &[u8]) -> Option<ParamSpec> {
    let text = |node: Node<'_>| node.utf8_text(source).ok().map(str::to_string);
    let normal = |name: String| ParamSpec {
        name,
        kind: ParamKind::Normal,
        default: None,
        annotation: None,
        pattern: None,
        property: false,
    };
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            Some(normal(text(node)?))
        }
        "required_parameter" | "optional_parameter" | "parameter_property" => {
            let mut parameter = node
                .child_by_field_name("pattern")
                .or_else(|| node.child_by_field_name("parameter"))
                .or_else(|| node.named_child(0))
                .and_then(|inner| param_spec(inner, source))?;
            parameter.annotation = node.child_by_field_name("type").and_then(text);
            let mut cursor = node.walk();
            parameter.property = node.children(&mut cursor).any(|child| {
                matches!(
                    child.kind(),
                    "accessibility_modifier" | "override_modifier" | "readonly"
                )
            });
            Some(parameter)
        }
        "assignment_pattern" => {
            let left = node
                .child_by_field_name("left")
                .or_else(|| node.child_by_field_name("name"))?;
            let mut parameter = param_spec(left, source)?;
            parameter.default = node
                .child_by_field_name("right")
                .or_else(|| node.child_by_field_name("value"))
                .map(|value| (value.start_byte(), value.end_byte()));
            Some(parameter)
        }
        "rest_pattern" => {
            let inner = node.named_child(0)?;
            let mut parameter = match inner.kind() {
                "object_pattern" | "array_pattern" => pattern_param(inner),
                _ => normal(text(inner)?),
            };
            parameter.kind = ParamKind::VarArgs;
            parameter.annotation = node.child_by_field_name("type").and_then(text);
            Some(parameter)
        }
        "object_pattern" | "array_pattern" => Some(pattern_param(node)),
        _ => None,
    }
}

/// A destructuring parameter: named by its position in the source, never
/// by its text, which may hold `.`/`[` and would read as an access path.
fn pattern_param(node: Node<'_>) -> ParamSpec {
    ParamSpec {
        name: pattern_param_name(node.start_byte()),
        kind: ParamKind::Normal,
        default: None,
        annotation: None,
        pattern: Some((node.start_byte(), node.end_byte())),
        property: false,
    }
}

/// The synthetic name of a destructuring parameter starting at `start`.
fn pattern_param_name(start: usize) -> String {
    format!("\u{2}pattern@{start}")
}

#[cfg(test)]
mod tests {
    use cgg_lang::{PluginRegistry, parser::ParserPool};

    use super::*;

    #[test]
    fn collects_typed_function_parameters() {
        let registry = PluginRegistry::with_v1_plugins();
        let pool = ParserPool::new(&registry);
        let source = b"function relay(value: string): string { return value; }\n";
        let parsed = pool.parse("typescript", source).expect("TypeScript parse");
        let mut functions = Vec::new();
        collect_functions(parsed.tree.root_node(), source, None, None, &mut functions);

        assert_eq!(functions.len(), 1, "{functions:#?}");
        assert_eq!(functions[0].name, "relay");
        assert_eq!(functions[0].specs.len(), 1, "{functions:#?}");
        assert_eq!(functions[0].specs[0].name, "value");
    }
}

#[cfg(test)]
mod classifier_tests {
    use cgg_lang::{PluginRegistry, parser::ParserPool};

    use super::*;

    #[test]
    fn support_is_three_way_and_fails_safe() {
        assert_eq!(support("call_expression"), Support::Modeled);
        assert_eq!(support("property_identifier"), Support::Modeled);
        assert_eq!(support("comment"), Support::Ignored);
        assert_eq!(support("type_annotation"), Support::Ignored);
        assert_eq!(support("switch_statement"), Support::Modeled);
        assert_eq!(support("jsx_self_closing_element"), Support::Unsupported);
        assert_eq!(support("jsx_expression"), Support::Unsupported);
        assert_eq!(support("a_kind_from_no_grammar"), Support::Unsupported);
    }

    #[test]
    fn scan_ignores_type_only_syntax_and_catches_runtime_syntax() {
        let registry = PluginRegistry::with_v1_plugins();
        let pool = ParserPool::new(&registry);
        let clean = b"function relay(value: string): string { return value; }\n";
        let parsed = pool.parse("typescript", clean).expect("TypeScript parse");
        assert!(!has_unsupported(parsed.tree.root_node()));
        let dirty = b"function f(x: number) { while (x) { break; } }\n";
        let parsed = pool.parse("typescript", dirty).expect("TypeScript parse");
        assert!(has_unsupported(parsed.tree.root_node()));
        let as_only = b"function f(v: unknown) { return v as string; }\n";
        let parsed = pool.parse("typescript", as_only).expect("TypeScript parse");
        assert!(!has_unsupported(parsed.tree.root_node()));
    }
}
