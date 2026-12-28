//! What Dart code learns of a variable's type on the way: `if (x is Foo)
//! {…}`, `if (x is! Foo) return;`, `x is Foo && x.go()`, `case Foo f:`.
//!
//! A pattern's variable has the type it is written with. A checked variable
//! has the type it was checked for only where the language promotes it,
//! which [`cgg_core::FileFacts::promotions`] leaves to the resolver: it
//! knows what the name is bound to and what type that has.

use cgg_core::{FileFacts, ScopedType};
use std::collections::HashMap;
use tree_sitter::Node;

/// `(name, type)`.
type Tested = Vec<(String, String)>;

/// How deep a condition is read.
const MAX_CONDITION: u8 = 12;

/// How many loops and closures around a write are kept.
const MAX_AROUND: usize = 64;

/// The checks and writes of one file, gathered by the plugin's walk.
#[derive(Default)]
pub(super) struct Flow {
    /// Where the loops and closures around the node start.
    around: Vec<u32>,
    tests: Vec<ScopedType>,
    /// Name -> the byte of each write to it, in order, with the outermost
    /// loops and closures around it.
    writes: HashMap<String, Vec<(u32, Vec<u32>)>>,
}

impl Flow {
    /// Reads `node` before its children; returns whether [`Self::leave`] is
    /// to be called after them.
    pub(super) fn enter(
        &mut self,
        node: Node,
        src: &[u8],
        facts: &mut FileFacts,
    ) -> bool {
        match node.kind() {
            "if_statement" => {
                let read = self.condition_of(node, src, facts);
                let then = node.child_by_field_name("consequence");
                let otherwise = node.child_by_field_name("alternative");
                self.over(then, &read.0);
                self.over(otherwise, &read.1);
            }
            "conditional_expression" => {
                if let Some(c) = node.named_child(0) {
                    let (yes, no) = tested(c, src, 0);
                    self.over(node.child_by_field_name("consequence"), &yes);
                    self.over(node.child_by_field_name("alternative"), &no);
                }
            }
            "logical_and_expression" | "logical_or_expression" => {
                let left = node.named_child(0);
                let right = node.named_child((node.named_child_count() as u32) - 1);
                if let Some(left) = left {
                    let (yes, no) = tested(left, src, 0);
                    let and = node.kind() == "logical_and_expression";
                    self.over(right, if and { &yes } else { &no });
                }
            }
            "while_statement" | "for_statement" => {
                if let Some(c) = node.child_by_field_name("condition") {
                    let (yes, _) = tested(c, src, 0);
                    self.over(node.child_by_field_name("body"), &yes);
                }
            }
            "block" => self.rest_of(node, src),
            "switch_statement" | "switch_expression" => {
                let on = node.child_by_field_name("condition").and_then(plain);
                let on = on.and_then(|n| n.utf8_text(src).ok());
                let mut c = node.walk();
                for body in node.children_by_field_name("body", &mut c) {
                    if body.kind() == "switch_expression_case" {
                        self.case(body, on, src, facts);
                    }
                    let mut c = body.walk();
                    for k in body.named_children(&mut c) {
                        if k.kind() == "switch_statement_case" {
                            self.case(k, on, src, facts);
                        }
                    }
                }
            }
            "assignment_expression" => {
                let left = node.child_by_field_name("left");
                self.write(left, src);
            }
            "postfix_expression" | "unary_expression" => {
                let mut c = node.walk();
                let left = node
                    .named_children(&mut c)
                    .find(|k| k.kind() == "assignable_expression");
                self.write(left, src);
            }
            _ => {}
        }
        let again = matches!(
            node.kind(),
            "while_statement"
                | "for_statement"
                | "do_statement"
                | "function_expression"
                | "local_function_declaration"
        );
        if again {
            self.around.push(node.start_byte() as u32);
        }
        again
    }

    pub(super) fn leave(&mut self) {
        self.around.pop();
    }

    /// The promotions of the file: each check up to the next write of the
    /// name, or to the loop or closure that writes it.
    pub(super) fn finish(self) -> Vec<ScopedType> {
        let mut out = self.tests;
        out.retain_mut(|t| {
            if let Some(writes) = self.writes.get(&t.name) {
                let next = writes.partition_point(|(at, _)| *at < t.start_byte);
                if let Some((at, around)) =
                    writes.get(next).filter(|(at, _)| *at < t.end_byte)
                {
                    let again = around.iter().copied().find(|a| *a >= t.start_byte);
                    t.end_byte = again.unwrap_or(*at);
                }
            }
            t.start_byte < t.end_byte
        });
        out
    }

    fn write(&mut self, target: Option<Node>, src: &[u8]) {
        let name = target
            .filter(|t| t.named_child_count() == 1 && t.child_count() == 1)
            .and_then(|t| t.named_child(0))
            .filter(|n| n.kind() == "identifier");
        if let Some(name) = name
            && let Ok(text) = name.utf8_text(src)
        {
            // The walk reads them in order.
            let around = self.around.iter().take(MAX_AROUND).copied().collect();
            self.writes
                .entry(text.to_string())
                .or_default()
                .push((name.start_byte() as u32, around));
        }
    }

    fn over(&mut self, span: Option<Node>, tested: &Tested) {
        let Some(span) = span else { return };
        self.span(span.start_byte(), span.end_byte(), tested);
    }

    fn span(&mut self, start: usize, end: usize, tested: &Tested) {
        for (name, ty) in tested {
            self.tests.push(ScopedType {
                name: name.clone(),
                type_name: ty.clone(),
                start_byte: start as u32,
                end_byte: end as u32,
            });
        }
    }

    /// `if (x is! Foo) return;`: `x` is a `Foo` in the rest of `block`.
    fn rest_of(&mut self, block: Node, src: &[u8]) {
        let mut c = block.walk();
        for s in block.named_children(&mut c) {
            if s.kind() != "if_statement" || condition_parts(s).1.is_some() {
                continue;
            }
            let then = s.child_by_field_name("consequence");
            let otherwise = s.child_by_field_name("alternative");
            let left = then.is_some_and(|n| exits(n, 0));
            let left_else = otherwise.is_some_and(|n| exits(n, 0));
            if left == left_else {
                continue;
            }
            if let Some(c) = condition_parts(s).0 {
                let (yes, no) = tested(c, src, 0);
                self.span(
                    s.end_byte(),
                    block.end_byte(),
                    if left { &no } else { &yes },
                );
            }
        }
    }

    /// What the condition of the `if` statement `node` says where it holds
    /// and where it does not; the variables of its pattern are typed.
    fn condition_of(
        &mut self,
        node: Node,
        src: &[u8],
        facts: &mut FileFacts,
    ) -> (Tested, Tested) {
        let (value, pattern) = condition_parts(node);
        match (value, pattern) {
            (Some(value), Some(pattern)) => {
                let on = plain(value).and_then(|n| n.utf8_text(src).ok());
                let to = node
                    .child_by_field_name("consequence")
                    .map_or(node.end_byte(), |c| c.end_byte());
                pattern_types(pattern, (pattern.start_byte(), to), src, facts, 0);
                (matched(pattern, on, src).into_iter().collect(), Vec::new())
            }
            (Some(value), None) => tested(value, src, 0),
            _ => Default::default(),
        }
    }

    /// `case Foo f:` and `Foo f => …`, of a switch on the variable `on`.
    fn case(&mut self, case: Node, on: Option<&str>, src: &[u8], facts: &mut FileFacts) {
        let Some(pattern) = case
            .named_child(0)
            .filter(|p| p.kind().ends_with("_pattern"))
        else {
            return;
        };
        pattern_types(pattern, (case.start_byte(), case.end_byte()), src, facts, 0);
        let promoted: Tested = matched(pattern, on, src).into_iter().collect();
        self.span(pattern.end_byte(), case.end_byte(), &promoted);
    }
}

/// The condition of an `if` statement: its expression, and the pattern of an
/// `if (x case …)`.
fn condition_parts(node: Node<'_>) -> (Option<Node<'_>>, Option<Node<'_>>) {
    let then = node.child_by_field_name("consequence");
    let end = then.map_or(node.end_byte(), |t| t.start_byte());
    let mut c = node.walk();
    let mut parts = node
        .named_children(&mut c)
        .take_while(|k| k.start_byte() < end)
        .filter(|k| !k.kind().contains("comment"));
    let value = parts.next();
    let pattern = parts.next().filter(|p| p.kind().ends_with("_pattern"));
    (value, pattern)
}

/// The identifier `n` is, parentheses aside.
fn plain(n: Node<'_>) -> Option<Node<'_>> {
    let mut n = n;
    for _ in 0..MAX_CONDITION {
        match n.kind() {
            "identifier" => return Some(n),
            "parenthesized_expression" => n = n.named_child(0)?,
            _ => return None,
        }
    }
    None
}

/// What the condition `n` says of variables where it holds, and where it
/// does not.
fn tested(n: Node, src: &[u8], depth: u8) -> (Tested, Tested) {
    if depth > MAX_CONDITION {
        return Default::default();
    }
    let sides = || {
        let last = n.named_child((n.named_child_count() as u32).saturating_sub(1));
        n.named_child(0).zip(last)
    };
    match n.kind() {
        "parenthesized_expression" => n
            .named_child(0)
            .map(|k| tested(k, src, depth + 1))
            .unwrap_or_default(),
        "unary_expression" => {
            let not = n.child(0).is_some_and(|c| c.kind() == "negate_operator");
            let of = n.named_child((n.named_child_count() as u32).saturating_sub(1));
            match of.filter(|_| not) {
                Some(of) => {
                    let (yes, no) = tested(of, src, depth + 1);
                    (no, yes)
                }
                None => Default::default(),
            }
        }
        "logical_and_expression" | "logical_or_expression" => {
            let Some((a, b)) = sides() else {
                return Default::default();
            };
            let (mut yes, mut no) = tested(a, src, depth + 1);
            let (also, nor) = tested(b, src, depth + 1);
            if n.kind() == "logical_and_expression" {
                yes.extend(also);
                (yes, Vec::new())
            } else {
                no.extend(nor);
                (Vec::new(), no)
            }
        }
        "type_test_expression" => {
            let read = || {
                let name = plain(n.named_child(0)?)?.utf8_text(src).ok()?;
                let mut c = n.walk();
                let test = n.named_children(&mut c).find(|k| k.kind() == "type_test")?;
                let mut c = test.walk();
                let ty = test.named_children(&mut c).find(|k| k.kind() == "type")?;
                let ty = crate::closure_types::nominal("dart", ty.utf8_text(src).ok()?)?;
                let op = test.named_child(0)?.utf8_text(src).ok()?;
                Some((name.to_string(), ty.to_string(), op.contains('!')))
            };
            match read() {
                Some((name, ty, false)) => (vec![(name, ty)], Vec::new()),
                Some((name, ty, true)) => (Vec::new(), vec![(name, ty)]),
                None => Default::default(),
            }
        }
        _ => Default::default(),
    }
}

/// The type the variable `on` has where it matched `pattern`: `Foo(…)`,
/// `Foo f`.
fn matched(pattern: Node, on: Option<&str>, src: &[u8]) -> Option<(String, String)> {
    let mut c = pattern.walk();
    let ty = match pattern.kind() {
        "object_pattern" => pattern.named_child(0)?,
        "variable_pattern" => pattern
            .named_children(&mut c)
            .find(|k| k.kind() == "type")?,
        _ => return None,
    };
    let ty = crate::closure_types::nominal("dart", ty.utf8_text(src).ok()?)?;
    Some((on?.to_string(), ty.to_string()))
}

/// The variables `pattern` declares with a type, in scope over `span`.
fn pattern_types(
    pattern: Node,
    span: (usize, usize),
    src: &[u8],
    facts: &mut FileFacts,
    depth: u8,
) {
    if depth > MAX_CONDITION {
        return;
    }
    let mut c = pattern.walk();
    if pattern.kind() == "variable_pattern" {
        let ty = pattern.named_children(&mut c).find(|k| k.kind() == "type");
        let name = pattern.child_by_field_name("name");
        if let Some((name, ty)) = name.zip(ty)
            && let (Ok(name), Ok(ty)) = (name.utf8_text(src), ty.utf8_text(src))
            && let Some(ty) = crate::closure_types::nominal("dart", ty)
        {
            facts.scoped_types.push(ScopedType {
                name: name.to_string(),
                type_name: ty.to_string(),
                start_byte: span.0 as u32,
                end_byte: span.1 as u32,
            });
        }
        return;
    }
    for k in pattern.named_children(&mut c) {
        if k.kind().ends_with("_pattern") {
            pattern_types(k, span, src, facts, depth + 1);
        }
    }
}

/// Whether control never goes past the statement `n`.
fn exits(n: Node, depth: u8) -> bool {
    if depth > MAX_CONDITION {
        return false;
    }
    let last = || n.named_child((n.named_child_count() as u32).saturating_sub(1));
    match n.kind() {
        "return_statement" | "break_statement" | "continue_statement"
        | "rethrow_statement" => true,
        "expression_statement" => {
            n.named_child(0).is_some_and(|e| e.kind().contains("throw"))
        }
        "block" => last().is_some_and(|l| exits(l, depth + 1)),
        "if_statement" => ["consequence", "alternative"].iter().all(|f| {
            n.child_by_field_name(f)
                .is_some_and(|b| exits(b, depth + 1))
        }),
        _ => false,
    }
}
