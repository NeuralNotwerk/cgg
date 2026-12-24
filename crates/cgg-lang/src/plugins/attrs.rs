//! Attribute / annotation / decorator capture, and base-type capture.
//!
//! Two extraction signals that half the language plugins were missing,
//! shared because the AST shapes differ only in node names.
//!
//! **Attributes** are shape A of the design — a marker sitting on the
//! definition (`@GetMapping("/x")`, `[HttpGet]`, `#[Route]`). It is the
//! highest-evidence shape there is: the framework's own registration
//! syntax is attached to the callable, so only the route string is ever
//! in doubt, never whether this is an entry point.
//!
//! They are stored **verbatim**, never normalized. `python.rs` refines a
//! `DefVariant` from raw decorator text (`@staticmethod`,
//! `@classmethod`, `@property`), and `--ignore-attributes` matches user
//! patterns against what the user actually wrote. Normalizing at storage
//! would break both; the normalizing accessors
//! (`attribute_key`/`attribute_string_arg`) live at the consumer end
//! instead.
//!
//! **Base types** are shape D — a class or interface declares a contract
//! the runtime invokes (`nn.Module.forward`, `IJob.Execute`). They are
//! recorded on each *method* rather than on the type, because cgg's
//! model has no node for a type: the only thing a framework rule can
//! mark is a callable, so the contract has to travel with one.

use tree_sitter::Node;

/// Node kinds that are an attribute/annotation/decorator, across every
/// grammar cgg links. Deliberately one shared list: a plugin author
/// adding a language should not have to rediscover that Java calls it
/// `marker_annotation` and PHP calls it `attribute`.
const ATTR_KINDS: &[&str] = &[
    // Java / Kotlin / Scala / Groovy
    "annotation",
    "marker_annotation",
    // C# / PHP / Rust
    "attribute",
    "attribute_item",
    // TypeScript / JavaScript / Dart / Python
    "decorator",
];

/// Container kinds that hold attributes as children.
const ATTR_CONTAINER_KINDS: &[&str] =
    &["modifiers", "attribute_list", "attributes", "decorators"];

/// Collect the attributes attached to a definition node.
///
/// Looks in the two places most grammars put them: inside a `modifiers`
/// / `attribute_list` child (Java, C#, PHP, Kotlin) or as a direct
/// child of the definition.
///
/// Deliberately does **not** scan preceding siblings — see
/// [`collect_with_preceding`] for why that costs enough to be opt-in.
pub(crate) fn collect(node: Node, source: &[u8]) -> Vec<String> {
    collect_inner(node, source, false).0
}

/// As [`collect`], plus preceding-sibling decorators.
///
/// TypeScript and JavaScript put a decorator *beside* the method inside
/// `class_body`, not inside it, so nothing else finds `@Get('/users')`
/// — the entire NestJS routing surface.
///
/// Separate from [`collect`] because `prev_named_sibling` walks from the
/// parent's first child, making it O(position). Calling it once per
/// definition is O(members²) per class, which on Laravel's larger
/// classes measured as ~4.7s of extra extraction across the corpus.
/// Grammars that keep attributes in a child container must not pay it.
pub(crate) fn collect_with_preceding(node: Node, source: &[u8]) -> Vec<String> {
    collect_inner(node, source, true).0
}

/// As [`collect_with_preceding`], plus where the first preceding-sibling
/// decorator starts (`(line, byte)`), read in the same sibling walk: the
/// declaration's start counting decorators that sit outside its node
/// (`DefRecord::decl_start`). `None` when no decorator precedes it.
pub(crate) fn collect_with_preceding_start(
    node: Node,
    source: &[u8],
) -> (Vec<String>, Option<(u32, u32)>) {
    collect_inner(node, source, true)
}

fn collect_inner(
    node: Node,
    source: &[u8],
    scan_preceding: bool,
) -> (Vec<String>, Option<(u32, u32)>) {
    let mut out = Vec::new();
    let mut push = |n: Node| {
        if let Ok(t) = n.utf8_text(source) {
            let t = bounded(t.trim());
            if !t.is_empty() && !out.contains(&t) {
                out.push(t);
            }
        }
    };

    // (a) inside a modifiers / attribute_list container child.
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if ATTR_CONTAINER_KINDS.contains(&child.kind()) {
            let mut inner = child.walk();
            let mut found = false;
            for a in child.named_children(&mut inner) {
                if ATTR_KINDS.contains(&a.kind()) {
                    push(a);
                    found = true;
                }
            }
            // PHP's `attribute_list` holds one `attribute_group` per
            // `#[…]`; each group is a unit. Read as one text, stacked
            // `#[Group('x')] #[Test]` keyed as `Group` alone.
            if !found && child.kind() == "attribute_list" {
                let mut inner = child.walk();
                let groups: Vec<Node> = child
                    .named_children(&mut inner)
                    .filter(|g| g.kind() == "attribute_group")
                    .collect();
                if groups.len() > 1 {
                    for g in groups {
                        push(g);
                    }
                    continue;
                }
            }
            // C# `attribute_list` is itself the unit when its children
            // are unnamed; keep the whole `[Attr]` text in that case.
            if !found && child.kind() == "attribute_list" {
                push(child);
            }
        } else if ATTR_KINDS.contains(&child.kind()) {
            // (b) a direct child.
            push(child);
        } else if child.kind() == "preproc_if_in_attribute_list" {
            // (c) C# `#if … [A] #else [B] #endif`: each branch's
            // attributes are the member's in some build.
            conditional_attributes(child, &mut push);
        }
    }

    if !scan_preceding {
        return (out, None);
    }

    // (d) preceding siblings, stopping at the first non-attribute so we
    // never pick up the previous declaration's markers.
    let mut sib = node.prev_named_sibling();
    let mut prefix: Vec<Node> = Vec::new();
    while let Some(s) = sib {
        if ATTR_KINDS.contains(&s.kind()) || ATTR_CONTAINER_KINDS.contains(&s.kind()) {
            prefix.push(s);
            sib = s.prev_named_sibling();
        } else {
            break;
        }
    }
    let first = prefix
        .last()
        .map(|s| (s.start_position().row as u32 + 1, s.start_byte() as u32));
    // Source order, not reverse-walk order.
    for s in prefix.into_iter().rev() {
        if ATTR_KINDS.contains(&s.kind()) {
            push(s);
        } else {
            let mut inner = s.walk();
            for a in s.named_children(&mut inner) {
                if ATTR_KINDS.contains(&a.kind()) {
                    push(a);
                }
            }
        }
    }

    (out, first)
}

/// The attributes of every branch of a C# conditional attribute list.
fn conditional_attributes<'t>(node: Node<'t>, push: &mut impl FnMut(Node<'t>)) {
    for child in node.named_children(&mut node.walk()) {
        match child.kind() {
            "attribute_list" => child
                .named_children(&mut child.walk())
                .filter(|a| a.kind() == "attribute")
                .for_each(&mut *push),
            "preproc_if_in_attribute_list" | "preproc_elif" | "preproc_else" => {
                conditional_attributes(child, push);
            }
            _ => {}
        }
    }
}

/// Longest attribute text stored verbatim, in bytes.
const MAX_ATTR_BYTES: usize = 512;

/// An attribute's stored text: verbatim up to [`MAX_ATTR_BYTES`], and
/// past that cut short but still well formed.
///
/// A longer attribute used to be dropped whole, and tool descriptions
/// are prose: a Spring AI `@Tool(description = "…")` over 512 bytes
/// lost its marker and read dead at `high` with a rule naming it. The
/// key and the start of the first argument are what every consumer
/// reads (`attribute_key`, `attribute_string_arg`), so the text is cut
/// on a character boundary, an open string literal is closed with `…`
/// inside it, and the brackets left open are closed.
fn bounded(t: &str) -> String {
    if t.len() <= MAX_ATTR_BYTES {
        return t.to_string();
    }
    let mut cut = MAX_ATTR_BYTES - 16;
    while !t.is_char_boundary(cut) {
        cut -= 1;
    }
    let head = &t[..cut];
    let mut quote: Option<char> = None;
    let mut closers: Vec<char> = Vec::new();
    let mut escaped = false;
    for c in head.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => closers.push(')'),
            '[' => closers.push(']'),
            '{' => closers.push('}'),
            ')' | ']' | '}' if closers.last() == Some(&c) => {
                closers.pop();
            }
            _ => {}
        }
    }
    let mut out = head.to_string();
    if escaped {
        out.pop();
    }
    out.push('…');
    if let Some(q) = quote {
        out.push(q);
    }
    out.extend(closers.iter().rev());
    out
}

/// The marker [`with_override_marker`] records.
pub(crate) const OVERRIDE_MARKER: &str = "override";

/// The marker a bodiless interface or abstract member carries: a
/// declaration its implementations are dispatched from, not a body a
/// call runs. Duck-typed fan-out and intra-file narrowing drop it when a
/// concrete candidate survives.
pub(crate) const ABSTRACT_MARKER: &str = "abstract";

/// Tag every definition pushed onto `defs` since it held `from` records
/// [`ABSTRACT_MARKER`] when `bodiless` holds. Nothing is tagged when the
/// recorder pushed nothing.
pub(crate) fn mark_abstract_from(
    defs: &mut [cgg_core::DefRecord],
    from: usize,
    bodiless: bool,
) {
    if !bodiless {
        return;
    }
    for d in defs.iter_mut().skip(from) {
        if !d.attributes.iter().any(|a| a == ABSTRACT_MARKER) {
            d.attributes.push(ABSTRACT_MARKER.to_string());
        }
    }
}

/// Node kinds that may hold a definition's `override` keyword: modifier
/// containers (Kotlin/Swift `modifiers` > `member_modifier`, Scala
/// `modifiers`, TypeScript `override_modifier`) and C++'s declarator,
/// whose `virtual_specifier` carries `override`/`final`.
const OVERRIDE_HOLDER_KINDS: &[&str] = &[
    "modifiers",
    "member_modifier",
    "override_modifier",
    "function_declarator",
    "pointer_declarator",
    "reference_declarator",
];

/// Whether a definition says it overrides a base member, by grammar
/// shape alone: the `override` keyword token among its modifiers, or a
/// C++ `virtual_specifier` (`override`, `final`). Bodies are never
/// entered, so an `override` inside a nested declaration does not count.
pub(crate) fn has_override_modifier(node: Node) -> bool {
    fn walk(n: Node, depth: u8) -> bool {
        let mut c = n.walk();
        for ch in n.children(&mut c) {
            match ch.kind() {
                "override" | "virtual_specifier" | "override_modifier" => return true,
                k if depth < 3
                    && OVERRIDE_HOLDER_KINDS.contains(&k)
                    && walk(ch, depth + 1) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        false
    }
    walk(node, 0)
}

/// `attrs` plus [`OVERRIDE_MARKER`] when the definition carries an
/// `override` modifier the attribute capture does not see (it is a
/// keyword, not an annotation), as `csharp.rs` records it.
pub(crate) fn with_override_marker(node: Node, mut attrs: Vec<String>) -> Vec<String> {
    if has_override_modifier(node) && !attrs.iter().any(|a| a == OVERRIDE_MARKER) {
        attrs.push(OVERRIDE_MARKER.to_string());
    }
    attrs
}

/// Field names holding a supertype list, across grammars.
const BASE_FIELDS: &[&str] =
    &["superclass", "interfaces", "bases", "superclasses", "type"];

/// Node kinds holding a supertype list.
const BASE_CONTAINER_KINDS: &[&str] = &[
    "superclass",
    "super_interfaces",
    "interfaces",
    "type_list",
    "base_list",
    "class_heritage",
    "extends_clause",
    "implements_clause",
    "argument_list",
    "base_clause",
    "base_class_clause",
    "class_interface_clause",
    "extends_type_clause",
    "extends_interfaces",
    "delegation_specifier",
    "delegation_specifiers",
];

/// Collect the base classes / implemented interfaces of a type
/// declaration node.
///
/// Generic arguments are kept as written (`IConsumer<OrderPlaced>`); the
/// matcher strips them, because a rule should be able to name either
/// form and the raw text is what a reader would recognise.
pub(crate) fn base_types(node: Node, source: &[u8]) -> Vec<String> {
    base_types_impl(node, source, false)
}

/// [`base_types`] for a language whose supertype clause calls the base
/// class's constructor (Scala `extends Base[T](a, b)`): the argument list
/// is not part of the type. Read as written, `Base[T](a, b)` was no type
/// name at all, and the class lost its base.
pub(crate) fn base_types_with_ctor_args(node: Node, source: &[u8]) -> Vec<String> {
    base_types_impl(node, source, true)
}

/// The types of a Scala supertype clause given as text (`A(x) with B[T]`).
pub(crate) fn base_types_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in split_type_list(text) {
        let part = strip_ctor_args(&part).to_string();
        if is_type_name(&part) && !out.contains(&part) {
            out.push(part);
        }
    }
    out
}

fn base_types_impl(node: Node, source: &[u8], ctor_args: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let consider = |n: Node, out: &mut Vec<String>| {
        let Ok(t) = n.utf8_text(source) else { return };
        for part in split_type_list(t) {
            let part = if ctor_args {
                strip_ctor_args(&part).to_string()
            } else {
                part
            };
            if is_type_name(&part) && !out.contains(&part) {
                out.push(part);
            }
        }
    };

    for f in BASE_FIELDS {
        if let Some(n) = node.child_by_field_name(f) {
            consider(n, &mut out);
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        // TypeScript's `class_heritage` holds both clauses: read as one
        // text, `extends A implements B` splits into the single part
        // `A implements B`, which no type name matches.
        if child.kind() == "class_heritage" {
            let mut inner = child.walk();
            let clauses: Vec<Node> = child
                .named_children(&mut inner)
                .filter(|c| BASE_CONTAINER_KINDS.contains(&c.kind()))
                .collect();
            if !clauses.is_empty() {
                for c in clauses {
                    consider(c, &mut out);
                }
                continue;
            }
        }
        if BASE_CONTAINER_KINDS.contains(&child.kind()) {
            consider(child, &mut out);
        }
    }
    out
}

/// `Base[T](a, b)` -> `Base[T]`: the trailing argument lists (one per
/// parameter list) at bracket depth 0, when what precedes them is
/// non-empty.
fn strip_ctor_args(part: &str) -> &str {
    let mut t = part.trim_end();
    while t.ends_with(')') {
        let mut depth = 0i32;
        let mut open = None;
        for (i, c) in t.char_indices().rev() {
            match c {
                ')' | ']' | '>' => depth += 1,
                '(' | '[' | '<' => {
                    depth -= 1;
                    if depth == 0 {
                        open = Some((i, c));
                        break;
                    }
                }
                _ => {}
            }
        }
        match open {
            Some((i, '(')) if i > 0 => t = t[..i].trim_end(),
            _ => break,
        }
    }
    t
}

/// Split a supertype clause into individual type names.
///
/// Handles `extends A implements B, C`, `: A, B`, `(A, B)` and
/// `< Super`, and skips keyword-argument noise Python allows in a base
/// list (`class C(Base, metaclass=Meta)`).
fn split_type_list(raw: &str) -> Vec<String> {
    // One space between words: `dart format` breaks a long clause before
    // its `with` (`extends A\n    with B`), which the ` with ` split
    // below must still see.
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = collapsed.as_str();
    let s = trim_unbalanced_close(s.trim_start_matches(['(', ':', '<', '[']).trim());
    let s = strip_leading_type_kws(s);
    // Scala / Dart mixins: `extends A with B with C` lists three bases.
    let joined = s.replace(" with ", ", ");
    let s = joined.as_str();

    let mut parts: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    let mut prev = ' ';
    for c in s.chars() {
        let arrow = is_arrow_head(prev, c);
        prev = c;
        match c {
            '<' | '[' | '(' | '{' => {
                depth += 1;
                cur.push(c);
            }
            '>' | ']' | ')' | '}' if !arrow => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth <= 0 => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    parts.push(cur);

    parts
        .into_iter()
        .map(|p| strip_leading_type_kws(p.trim()))
        .filter(|p| !p.is_empty())
        .collect()
}

/// Strip `public` / `virtual` / `extends` prefixes (and a leading `::`)
/// until none remain.
///
/// C++ writes both `public virtual Shape` and `virtual public Shape`.
/// One pass left the second as `public Shape`, which `is_type_name`
/// rejects because of the space. A keyword is a whole word: `virtualDevice`
/// and `public_api.Base` are type names, not `Device` and `_api.Base`.
fn strip_leading_type_kws(s: &str) -> String {
    let word = |t: &str, kw: &str| -> Option<String> {
        let rest = t.strip_prefix(kw)?;
        let joined = rest
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
        (!joined).then(|| rest.to_string())
    };
    let mut t = s.trim().to_string();
    loop {
        let next = word(&t, "extends")
            .or_else(|| word(&t, "implements"))
            .or_else(|| word(&t, "public"))
            .or_else(|| word(&t, "private"))
            .or_else(|| word(&t, "protected"))
            .or_else(|| word(&t, "virtual"))
            // A Dart clause of mixins alone (`class P with EquatableMixin`)
            // and a mixin's `on` clause. Whole words only: `without` and
            // `onboarding` are type names.
            .or_else(|| t.strip_prefix("with ").map(str::to_string))
            .or_else(|| t.strip_prefix("on ").map(str::to_string))
            // C++/Ruby global-scope qualifier: `::testing::Test` is
            // `testing::Test`.
            .or_else(|| t.strip_prefix("::").map(str::to_string));
        let Some(rest) = next else {
            return t;
        };
        let rest = rest.trim_start().to_string();
        if rest == t {
            return t;
        }
        t = rest;
    }
}

/// Strip trailing closers that close nothing — the container's own
/// delimiter, left over after the matching opener was trimmed.
///
/// A blanket `trim_end_matches` cannot tell that apart from the `>` of a
/// generic argument list, and eating it truncates
/// `RequestHandler<String, String>` into `RequestHandler<String, String`
/// — which then fails every downstream check. Java's
/// `implements Foo<A, B>` is exactly that shape.
fn trim_unbalanced_close(s: &str) -> &str {
    let mut t = s.trim_end();
    while let Some(last) = t.chars().last() {
        if !matches!(last, ')' | ']' | '>') {
            break;
        }
        let (opens, closes) = bracket_counts(t);
        if closes <= opens {
            break;
        }
        t = t[..t.len() - last.len_utf8()].trim_end();
    }
    t
}

/// The `>` of an arrow (`=>`, `->`) inside a type argument, which
/// closes nothing: `Agent<Env, { f: () => void }>`.
fn is_arrow_head(prev: char, c: char) -> bool {
    c == '>' && matches!(prev, '=' | '-')
}

/// Openers and closers in `s` (`(`, `[`, `<`), arrow heads not counted.
fn bracket_counts(s: &str) -> (usize, usize) {
    let (mut opens, mut closes) = (0, 0);
    let mut prev = ' ';
    for c in s.chars() {
        if matches!(c, '(' | '[' | '<') {
            opens += 1;
        } else if matches!(c, ')' | ']') || (c == '>' && !is_arrow_head(prev, c)) {
            closes += 1;
        }
        prev = c;
    }
    (opens, closes)
}

/// Whether a token looks like a type name rather than a keyword
/// argument, a literal, or grammar noise.
///
/// The name before any type arguments is held to identifier characters;
/// the type arguments themselves may hold any type expression, because
/// TypeScript writes object and function types there
/// (`extends Agent<Env, { n: number }>`), and rejecting those lost the
/// class's base outright.
fn is_type_name(s: &str) -> bool {
    let s = s.trim();
    let (head, args) = match s.find(['<', '[']) {
        Some(i) => (&s[..i], &s[i..]),
        None => (s, ""),
    };
    if head.is_empty() || head.len() > 128 || args.len() > 512 {
        return false;
    }
    if matches!(
        s,
        "object" | "Object" | "extends" | "implements" | "class" | "struct" | "where"
    ) {
        return false;
    }
    // `metaclass=Meta` and `**kwargs` are not base types; a space before
    // the type arguments means the splitter handed over two types it
    // could not separate (`A implements B`), not one type with a space
    // in it.
    // PHP writes an absolute name with a leading `\` (`extends \Exception`),
    // which decides what class it is.
    let head_ok = head
        .strip_prefix('\\')
        .unwrap_or(head)
        .starts_with(|c: char| c.is_alphabetic() || c == '_')
        && head
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '\\'));
    if !head_ok {
        return false;
    }
    if args.is_empty() {
        return true;
    }
    // Type arguments close where they end (`[` / `]`: Scala writes
    // generics that way) and balance.
    let (opens, closes) = bracket_counts(args);
    (args.ends_with('>') || args.ends_with(']')) && opens == closes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_global_scope_qualifier_is_not_part_of_the_base() {
        assert_eq!(
            split_type_list(": public ::testing::Test"),
            vec!["testing::Test".to_string()]
        );
    }

    #[test]
    fn constructor_arguments_after_a_base_are_not_part_of_it() {
        assert_eq!(strip_ctor_args("Log[Entry](v, spark, path)"), "Log[Entry]");
        assert_eq!(strip_ctor_args("Base(a)(b)"), "Base");
        assert_eq!(strip_ctor_args("Base[Array[T]]"), "Base[Array[T]]");
        assert_eq!(strip_ctor_args("(x)"), "(x)");
    }

    #[test]
    fn type_lists_split_on_top_level_commas_only() {
        assert_eq!(split_type_list("(nn.Module)"), vec!["nn.Module"]);
        assert_eq!(
            split_type_list("extends A implements B, C"),
            vec!["A implements B", "C"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        // Generic arguments must not be mistaken for separators.
        assert_eq!(
            split_type_list(": IConsumer<Order, Item>, IJob"),
            vec!["IConsumer<Order, Item>", "IJob"]
        );
        // A generic's own `>` must survive. Trimming it as if it were
        // the container's delimiter truncated Java's
        // `implements RequestHandler<String, String>` into a token no
        // rule could match, which is why AWS Lambda's Java handler —
        // the one runtime where the entry point is a declared contract
        // — produced no entry at all.
        assert_eq!(
            split_type_list("implements RequestHandler<String, String>"),
            vec!["RequestHandler<String, String>"]
        );
        // The container's own delimiter still goes.
        assert_eq!(split_type_list("(Base, Mixin)"), vec!["Base", "Mixin"]);
        // C++ access specifiers, including virtual inheritance either order.
        assert_eq!(
            split_type_list(": virtual public Shape, public Circle"),
            vec!["Shape", "Circle"]
        );
        assert_eq!(split_type_list(": public virtual Shape"), vec!["Shape"]);
        // A keyword is a whole word, not the head of a type's name.
        assert_eq!(
            split_type_list(": public virtualDevice, protected privateBase"),
            vec!["virtualDevice", "privateBase"]
        );
        assert_eq!(split_type_list("extends publicApi"), vec!["publicApi"]);
        assert_eq!(
            split_type_list("(public_api.Base)"),
            vec!["public_api.Base"]
        );
    }

    #[test]
    fn multi_argument_generics_are_type_names() {
        // Spaces inside generic arguments are legal; `is_type_name`
        // rejected every one of them, so `IRequestHandler<Req, Res>`
        // and `RequestHandler<String, String>` were dropped before any
        // rule saw them.
        assert!(is_type_name("RequestHandler<String, String>"));
        assert!(is_type_name("IRequestHandler<GetUser, UserDto>"));
        // Two types the splitter could not separate are still not one.
        assert!(!is_type_name("A implements B"));
    }

    #[test]
    fn long_attribute_text_keeps_its_key_and_first_argument() {
        // REGRESSION: an attribute over 512 bytes was dropped whole, so
        // a `@Tool(description = "…")` with a long description lost the
        // marker every tool rule reads.
        let prose = "Return the weather. ".repeat(40);
        let raw = format!("@Tool(description = \"{prose}\")");
        let t = bounded(&raw);
        assert!(t.len() <= MAX_ATTR_BYTES, "{} bytes", t.len());
        assert!(t.starts_with("@Tool(description = \"Return the weather."));
        assert!(t.ends_with("…\")"), "{t}");
        // C#: the closing bracket comes back too.
        let raw = format!("[Description(\"{prose}\", Name = \"x\")]");
        assert!(bounded(&raw).ends_with("…\")]"));
        // A multi-byte character at the cut is not split.
        let raw = format!("@Tool(\"{}\")", "é".repeat(400));
        assert!(bounded(&raw).ends_with("…\")"));
        // Short text is untouched.
        assert_eq!(bounded("@Tool(\"x\")"), "@Tool(\"x\")");
    }

    #[test]
    fn object_and_function_type_arguments_keep_their_base() {
        // REGRESSION: `{`, `;` and `=>` in a TypeScript type argument
        // rejected the whole base, so `class MyAgent extends Agent<Env,
        // { n: number }>` matched no `Agent` rule.
        assert_eq!(
            split_type_list("extends Agent<Env, { n: number; m: string }>"),
            vec!["Agent<Env, { n: number; m: string }>"]
        );
        assert!(is_type_name("Agent<Env, { n: number; m: string }>"));
        assert_eq!(
            split_type_list("extends Base<{ f: () => void }, X>, Other"),
            vec!["Base<{ f: () => void }, X>", "Other"]
        );
        assert!(is_type_name("Base<{ f: () => void }, X>"));
        assert!(is_type_name("Base<(Int) -> Unit>"));
        // Unbalanced or trailing junk is still not a type.
        assert!(!is_type_name("Base<A"));
        assert!(!is_type_name("A<B> implements C"));
        assert!(!is_type_name("x=y[1]"));
    }

    #[test]
    fn python_keyword_bases_are_not_types() {
        assert!(!is_type_name("metaclass=Meta"));
        assert!(!is_type_name("**kwargs"));
        // `object` carries no information; every Python class has it.
        assert!(!is_type_name("object"));
        assert!(is_type_name("nn.Module"));
        assert!(is_type_name("Sidekiq::Job"));
        assert!(is_type_name("IConsumer<OrderPlaced>"));
    }
}
