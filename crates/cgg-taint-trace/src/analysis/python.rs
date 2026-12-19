//! Python syntax lowering into the shared flow vocabulary.

use tree_sitter::Node;

use super::flow::Kind;

/// Classifies one Python syntax node as a language-neutral flow operation.
#[inline]
pub(super) fn lower(node: Node<'_>) -> Kind {
    match node.kind() {
        "class_definition" => Kind::ClassDefinition,
        "decorated_definition" => Kind::DecoratedDefinition,
        "function_definition" => Kind::FunctionDefinition,
        "block"
        | "module"
        | "elif_clause"
        | "else_clause"
        | "except_clause"
        | "except_group_clause"
        | "finally_clause"
        | "expression_statement" => Kind::Sequence,
        "assignment" => Kind::Assign,
        "augmented_assignment" => Kind::Augment,
        "return_statement" => Kind::Return,
        "raise_statement" => Kind::Raise,
        "break_statement" => Kind::Break,
        "continue_statement" => Kind::Continue,
        "global_statement" => Kind::Global,
        "nonlocal_statement" => Kind::Nonlocal,
        "delete_statement" => Kind::Delete,
        "for_statement" => Kind::For,
        "while_statement" => Kind::While,
        "if_statement" => Kind::If,
        "try_statement" => Kind::Try,
        "with_statement" => Kind::With,
        "match_statement" => Kind::Match,
        "pass_statement"
        | "import_statement"
        | "import_from_statement"
        | "future_import_statement" => Kind::Noop,
        "identifier" => Kind::Name,
        "attribute" => Kind::Field,
        "subscript" => Kind::Index,
        "call" => Kind::Call,
        "string" | "concatenated_string" => Kind::String,
        "binary_operator" => Kind::Binary,
        "conditional_expression" => Kind::Conditional,
        "lambda" => Kind::Closure,
        "list" => Kind::List,
        "tuple" | "expression_list" | "pattern_list" | "list_pattern"
        | "tuple_pattern" => Kind::Tuple,
        "set" => Kind::Set,
        "dictionary" => Kind::Map,
        "list_comprehension"
        | "set_comprehension"
        | "generator_expression"
        | "dictionary_comprehension" => Kind::Comprehension,
        "named_expression" => Kind::Named,
        "yield" => Kind::Yield,
        "await" => Kind::Await,
        "dotted_name" => Kind::DottedName,
        "keyword_pattern" => Kind::KeywordPattern,
        "class_pattern" => Kind::ClassPattern,
        "as_pattern" => Kind::AliasPattern,
        "dict_pattern" => Kind::DictPattern,
        "list_splat_pattern" | "list_splat" | "splat_pattern" => Kind::Spread,
        "parenthesized_expression" | "keyword_argument" => Kind::Transparent,
        "integer" | "float" | "true" | "false" | "none" | "ellipsis" => Kind::Literal,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use cgg_lang::{PluginRegistry, parser::ParserPool};

    use super::*;

    #[test]
    fn lowers_python_statements_and_expressions_to_shared_flow() {
        let registry = PluginRegistry::with_v1_plugins();
        let pool = ParserPool::new(&registry);
        let parsed = pool
            .parse("python", b"value = source()\nif value:\n    sink(value)\n")
            .expect("Python parse");
        let root = parsed.tree.root_node();
        let block: Vec<_> = root.named_children(&mut root.walk()).collect();

        assert_eq!(lower(root), Kind::Sequence);
        let assignment = block[0].named_child(0).expect("assignment");
        assert_eq!(lower(assignment), Kind::Assign);
        assert_eq!(lower(block[1]), Kind::If);
        let call = assignment.child_by_field_name("right").expect("call");
        assert_eq!(lower(call), Kind::Call);
    }
}
