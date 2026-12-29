pub mod apex;
mod apex_facts;
pub mod asm;
pub mod asyncapi;
pub(crate) mod attrs;
mod aura_self;
pub mod bash;
pub mod c;
pub(crate) mod c_family;
mod c_linkage;
pub mod c_macro;
mod c_values;
pub mod cfg;
pub mod clojure;
pub mod cmake;
mod conditionals;
pub mod cpp;
pub mod cpp_ns_macros;
pub mod csharp;
pub(crate) mod csharp_properties;
pub mod dart;
mod dart_flow;
pub(crate) mod dart_headers;
mod dart_properties;
pub mod dynuse;
pub mod elixir;
pub mod erlang;
pub mod fortran;
mod fortran_names;
pub mod fsharp;
mod generated;
pub mod glsl;
pub mod go;
pub mod graphql;
pub mod groovy;
mod groovy_facts;
#[cfg(test)]
mod groovy_next;
pub mod haskell;
pub mod hcl;
pub mod include_path;
pub mod java;
mod java_facts;
mod java_lombok;
pub use java_lombok::{
    DELEGATE_KIND as LOMBOK_DELEGATE_KIND,
    DELEGATE_TARGET_ATTR as LOMBOK_DELEGATE_TARGET_ATTR,
    settle_delegates as settle_lombok_delegates,
};
pub(crate) mod angular;
pub mod javascript;
mod js_fields;
mod js_objects;
mod js_properties;
mod js_scope;
pub mod julia;
pub mod kivy;
pub mod kotlin;
mod kotlin_headers;
mod kotlin_values;
pub mod lean;
mod lean_read;
mod lean_tokens;
pub mod lua;
mod lua_tables;
pub(crate) mod manifest;
mod markup;
pub mod nix;
mod nix_sets;
pub mod objc;
mod objc_regions;
mod objc_types;
pub mod ocaml;
pub mod openapi;
pub mod perl;
pub(crate) mod perl_source;
mod phoenix_routes;
pub mod php;
pub mod powershell;
pub(crate) mod preproc;
pub mod proto;
pub mod python;
pub mod ql;
pub mod r;
pub(crate) mod rails_routes;
pub(crate) mod registrar;
pub mod ruby;
pub(crate) mod ruby_blocks;
pub mod rust;
mod rust_macro;
mod rust_outside;
mod rust_symbols;
pub mod scala;
mod scala_types;
pub mod smithy;
pub mod solidity;
pub mod sql;
pub mod starlark;
mod starlark_names;
pub mod structured;
pub mod swift;
mod swift_spans;
mod ts_namespaces;
pub mod typescript;
pub mod verilog;
pub mod vhdl;
mod vuex;
pub mod zig;

use crate::PluginRegistry;

/// Extract the signature from a function/method node's full text.
///
/// Takes everything up to (but not including) the opening body delimiter
/// (`{`, or `:` followed by newline for Python), collapses internal
/// whitespace, and trims trailing artifacts.
/// How many arguments an argument-list node passes: its named children,
/// comments aside. For [`cgg_core::RefRecord::arity`], in languages that
/// overload by parameter count.
/// The byte span of the nearest ancestor of `node` whose kind is one of
/// `kinds`: the function body or block an import written there is scoped
/// to ([`cgg_core::ImportRecord::scope`]). `None` when there is none, an
/// import at module level.
pub(crate) fn import_scope(
    node: tree_sitter::Node,
    kinds: &[&str],
) -> Option<(u32, u32)> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if kinds.contains(&n.kind()) {
            return Some((n.start_byte() as u32, n.end_byte() as u32));
        }
        cur = n.parent();
    }
    None
}

pub(crate) fn arg_count(args: tree_sitter::Node) -> u32 {
    let mut c = args.walk();
    args.named_children(&mut c)
        .filter(|n| !n.kind().contains("comment"))
        .count() as u32
}

/// A class field's declared type as type propagation reads it: one plain
/// class name, nullability and maybe-wrappers stripped
/// (`cgg_core::declared_type`), type arguments dropped (`List<Svc>` is a
/// `List`), a PHP leading `\` dropped. `None` for anything else (a
/// primitive, a function or tuple type, a union of several real types)
/// and for a type parameter of the class (`type_params`).
pub(crate) fn field_type(
    lang: &str,
    raw: &str,
    type_params: &[String],
) -> Option<String> {
    let t = cgg_core::declared_type(lang, raw.trim())?.trim();
    // C#: `Foo[]` is an array, whose methods are not `Foo`'s.
    let array = lang == "csharp" && t.ends_with(']');
    let t = t.split(['<', '[']).next().unwrap_or(t).trim();
    let t = t.strip_prefix('\\').unwrap_or(t);
    // Java, C# and Groovy also write a type by its full path (`com.x.Foo`).
    let named = if matches!(lang, "java" | "csharp" | "groovy") {
        t.rsplit('.').next().unwrap_or(t)
    } else {
        t
    };
    let ok = named
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || array && c.is_ascii_lowercase())
        // A private class: `_Store store`.
        || lang == "dart" && crate::receiver::dart_type_name(named);
    let ok = ok
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '\\'))
        && !type_params.iter().any(|p| p == t);
    ok.then(|| format!("{t}{}", if array { "[]" } else { "" }))
}

/// The block the function declaration `node` sits in, when that is part of
/// another function's body ([`cgg_core::NESTED_FN_ATTR`]): climbing out of
/// it, one of the `bodies` kinds comes before one of the `types` kinds (a
/// type's own body). One in a closure no function is around (a field's
/// value, a class header) is not, nor one after a part of the function the
/// grammar could not read, which may have swallowed the function's end and
/// the members after it.
pub(crate) fn nested_in_function(
    node: tree_sitter::Node,
    bodies: &[&str],
    types: &[&str],
) -> Option<(u32, u32)> {
    let block = node.parent()?;
    let around = std::iter::successors(Some(block), |n| n.parent())
        .find(|n| bodies.contains(&n.kind()) || types.contains(&n.kind()))?;
    if !bodies.contains(&around.kind()) || misread_before(node, around) {
        return None;
    }
    // A statement the grammar does not read ends a Swift `statements`
    // before the block's own end.
    let block = match block.parent() {
        Some(p) if block.kind() == "statements" && p.has_error() => p,
        _ => block,
    };
    Some((block.start_byte() as u32, block.end_byte() as u32))
}

/// Whether part of `around` before `node`, which is in it, is a parse error.
fn misread_before(node: tree_sitter::Node, around: tree_sitter::Node) -> bool {
    if !around.has_error() {
        return false;
    }
    let mut at = node;
    while at.id() != around.id() {
        let Some(parent) = at.parent() else {
            return false;
        };
        let mut c = parent.walk();
        if at.is_error()
            || parent
                .children(&mut c)
                .take_while(|k| k.id() != at.id())
                .any(|k| k.has_error())
        {
            return true;
        }
        at = parent;
    }
    false
}

/// Mark the definition a plugin just recorded as declared in `block`.
pub(crate) fn mark_nested(d: &mut cgg_core::DefRecord, block: (u32, u32)) {
    d.attributes.push(cgg_core::NESTED_FN_ATTR.to_string());
    d.nested_in = Some(block);
    // Its enclosing type's member overrides what a base declares; it does
    // not.
    d.base_types.clear();
}

/// The type a field without a written one gets from its value
/// ([`crate::receiver::value_type`]). Not a bare call's result, whose
/// callee is looked up only for locals.
pub(crate) fn field_value_type(
    lang: &str,
    value: tree_sitter::Node<'_>,
    source: &[u8],
) -> Option<String> {
    crate::receiver::value_type(lang, value, source)
        .filter(|t| t.starts_with(char::is_uppercase))
}

/// The type parameter `ft` records for its owner, a generic Dart class: the
/// field is written `<T>`, and has no type.
pub fn dart_type_parameter(ft: &cgg_core::FieldType) -> Option<&str> {
    ft.field.strip_prefix('<')?.strip_suffix('>')
}

/// The type parameters a class header declares (`class Box<T, U extends
/// X>`, `class Box[T]`): the first word of each top-level piece of the
/// first `<…>` or `[…]` group before the body starts. Over-approximate —
/// a name listed here is only ever refused as a field type.
pub(crate) fn header_type_params(header: &str) -> Vec<String> {
    let Some(open) = header.find(['<', '[']) else {
        return Vec::new();
    };
    let (o, c) = if header.as_bytes()[open] == b'<' {
        ('<', '>')
    } else {
        ('[', ']')
    };
    let mut depth = 0usize;
    let mut out = Vec::new();
    let mut piece = String::new();
    for ch in header[open..].chars() {
        if ch == o {
            depth += 1;
            if depth == 1 {
                continue;
            }
        } else if ch == c {
            depth -= 1;
            if depth == 0 {
                out.push(std::mem::take(&mut piece));
                break;
            }
        } else if ch == ',' && depth == 1 {
            out.push(std::mem::take(&mut piece));
            continue;
        }
        piece.push(ch);
    }
    out.iter()
        .filter_map(|p| {
            p.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .find(|w| {
                    !w.is_empty() && !matches!(*w, "in" | "out" | "const" | "covariant")
                })
                .map(str::to_string)
        })
        .collect()
}

/// Records a JVM class's annotations that hand members to a framework
/// (`cgg_core::frameworks::rules::CLASS_ANNOTATION_MARKERS`: JAXB's
/// `@XmlRegistry`, `@XmlType`) as an attributed container spanning the
/// class, owned by its bare name. Other class annotations are not
/// recorded: a container's attributes are detection markers too.
pub(crate) fn record_class_annotations(
    facts: &mut cgg_core::FileFacts,
    class: tree_sitter::Node,
    source: &[u8],
    name: &str,
) {
    let attrs: Vec<String> = attrs::collect(class, source)
        .into_iter()
        .filter(|a| {
            cgg_core::frameworks::rules::is_class_annotation_marker(&facts.language, a)
        })
        .collect();
    if attrs.is_empty() {
        return;
    }
    facts
        .attributed_containers
        .push(cgg_core::AttributedContainer {
            start_byte: class.start_byte() as u32,
            end_byte: class.end_byte() as u32,
            attributes: attrs,
            owner: name.to_string(),
        });
}

/// View-ref kind recording one class declaration and the bases it names
/// (`name`: the class's simple name, or in Swift its full path
/// `Outer.Inner`, which an `extension` part shares; `detail`: its bases as
/// written, one per line), for the languages whose plugins record no
/// `ClassDecl` (JS/TS, Dart, Swift, Objective-C, Groovy). A class declaring no
/// method carries its bases nowhere else, and only with every class of a
/// chain recorded can `super.m()` that finds no `m` up the chain be read
/// as a call into a base outside the tree (`cgg_resolve::cross_file`, the
/// super step). Framework base-type rules read it too
/// (`cgg_resolve::frameworks`, the base-type index), so a chain passes
/// through a class with no members (`class EmptyBase: XCTestCase {}`).
pub const CLASS_BASES_KIND: &str = "class-bases";

/// Before a base in a JS/TS [`CLASS_BASES_KIND`] detail: a class handed to
/// the mixin call the base is (`class App extends Boot(Rest)` records
/// `(mixed)Rest`). The class derives from it as a rule, and from what the
/// mixin adds, which no record names. Any other line with a `(` names no
/// class.
pub const MIXED_BASE: &str = "(mixed)";

/// Before the name of a mixin itself (`(mixin)Boot`), in the same detail.
pub const MIXIN_CALL: &str = "(mixin)";

/// The [`cgg_core::facts::ViewRef`] kind naming the types a Groovy class
/// answers calls with beside its bases, one per line of the detail: those
/// of its `@Delegate` fields, and a trait's `@SelfType`.
pub const GROOVY_LENT_KIND: &str = "groovy-lent-members";

/// The [`cgg_core::facts::ViewRef`] kind naming the JVM class of a Kotlin
/// file with `@file:JvmName`.
pub const KOTLIN_FILE_CLASS_KIND: &str = "kotlin-file-class";

/// Records a [`CLASS_BASES_KIND`] view ref for the class `name` declared
/// at `node`.
pub(crate) fn record_class_bases(
    facts: &mut cgg_core::FileFacts,
    node: tree_sitter::Node,
    name: &str,
    bases: &[String],
) {
    if name.is_empty() {
        return;
    }
    facts.view_refs.push(cgg_core::ViewRef {
        kind: CLASS_BASES_KIND.into(),
        name: name.to_string(),
        site_line: node.start_position().row as u32 + 1,
        site_byte: node.start_byte() as u32,
        detail: bases.join("\n"),
    });
}

/// Records the body of a type without a name
/// ([`cgg_core::facts::AnonymousBody`]): `body`'s own members, each by its
/// node or, for a property, by the function it holds.
pub(crate) fn record_anonymous_body(
    facts: &mut cgg_core::FileFacts,
    body: tree_sitter::Node,
    bases: Vec<String>,
) {
    if bases.is_empty() {
        return;
    }
    let mut members: Vec<u32> = Vec::new();
    for m in body.named_children(&mut body.walk()) {
        members.push(m.start_byte() as u32);
        if m.kind() == "pair"
            && let Some(v) = m.child_by_field_name("value")
        {
            members.push(v.start_byte() as u32);
        }
    }
    if !members.is_empty() {
        facts
            .anonymous_bodies
            .push(cgg_core::facts::AnonymousBody { bases, members });
    }
}

/// The typed fields of the class `owner` (`(name, type)`, types already
/// read by [`field_type`]), recorded as local types `<prefix><name>` of
/// each method of the class from `first_def` on: one per method, keyed by
/// its start byte, as the Python and TypeScript plugins record their
/// `self.`/`this.` fields. Type propagation reads them for a receiver
/// written through the instance (`this.realm`, `self.realm`,
/// `$this->realm`) and, in languages where a bare name reaches a field,
/// for a bare `realm` no local or parameter of the method binds. `sep` is
/// the separator between the class and the member in a qualified name.
/// Merges a type's class-initializer callables into one of each kind.
/// The kinds are `<clinit>` (`cgg_core::STATIC_INITIALIZER_NAME`) and
/// `<instance-init>`. Java records one per `static {}` block, instance
/// block or call-bearing field initializer. C# records one per
/// call-bearing field or auto-property initializer. Those are the code
/// the runtime runs as one, but a type with fifty constants showed fifty
/// same-named nodes.
///
/// Callers are found by span (the innermost definition holding a site),
/// so the merged callable spans the first through the last initializer
/// of its run. Methods and constructors in between hold their own sites,
/// being smaller. A run breaks where something the merged span would
/// wrongly claim lies between two initializers: the other kind's
/// initializer, or a nested type declaration (`breakers`, start bytes).
/// In that case the type keeps one callable per run.
///
/// `qns` holds the type's own two qualified names; a nested type's
/// initializers are not merged here. Only `definitions[first_def..]` is
/// read.
pub(crate) fn merge_class_initializers(
    facts: &mut cgg_core::FileFacts,
    first_def: usize,
    qns: [&str; 2],
    breakers: &[u32],
) {
    let start = first_def.min(facts.definitions.len());
    let own = |d: &cgg_core::DefRecord| -> Option<usize> {
        qns.iter().position(|q| d.qualified_name == *q).filter(|_| {
            d.simple_name == cgg_core::STATIC_INITIALIZER_NAME
                || d.simple_name == cgg_core::INSTANCE_INITIALIZER_NAME
        })
    };
    let mut by_kind: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
    for (i, d) in facts.definitions.iter().enumerate().skip(start) {
        if let Some(k) = own(d) {
            by_kind[k].push(i);
        }
    }
    if by_kind.iter().all(|v| v.len() < 2) {
        return;
    }
    let mut remove: Vec<usize> = Vec::new();
    for k in 0..2 {
        let mut idx = by_kind[k].clone();
        idx.sort_by_key(|&i| facts.definitions[i].start_byte);
        let other: Vec<u32> = by_kind[1 - k]
            .iter()
            .map(|&i| facts.definitions[i].start_byte)
            .chain(breakers.iter().copied())
            .collect();
        let mut head: Option<usize> = None;
        for i in idx {
            let Some(h) = head else {
                head = Some(i);
                continue;
            };
            let (h_end, i_start) = (
                facts.definitions[h].end_byte,
                facts.definitions[i].start_byte,
            );
            if other.iter().any(|&b| h_end <= b && b < i_start) {
                head = Some(i);
                continue;
            }
            let (end_byte, end_line) =
                (facts.definitions[i].end_byte, facts.definitions[i].end_line);
            let d = &mut facts.definitions[h];
            d.end_byte = d.end_byte.max(end_byte);
            d.end_line = d.end_line.max(end_line);
            remove.push(i);
        }
    }
    if remove.is_empty() {
        return;
    }
    remove.sort_unstable();
    let mut n = 0usize;
    facts.definitions.retain(|_| {
        let keep = remove.binary_search(&n).is_err();
        n += 1;
        keep
    });
}

/// The start bytes of a type body's members that may hold call sites
/// without a definition of their own: anything whose kind is not in
/// `safe`. A merged initializer span must not cover these (see
/// [`merge_class_initializers`]). `descend` names wrapper kinds whose own
/// children are the members (Java's `enum_body_declarations`).
pub(crate) fn initializer_breakers(
    body: tree_sitter::Node,
    safe: &[&str],
    descend: &[&str],
    unsafe_property: impl Fn(tree_sitter::Node) -> bool,
) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![body];
    while let Some(b) = stack.pop() {
        let mut c = b.walk();
        for m in b.named_children(&mut c) {
            if descend.contains(&m.kind()) {
                stack.push(m);
            } else if m.kind() == "comment"
                || m.kind().ends_with("_comment")
                || (safe.contains(&m.kind()) && !unsafe_property(m))
            {
                continue;
            } else {
                out.push(m.start_byte() as u32);
            }
        }
    }
    out
}

pub(crate) fn record_member_fields(
    facts: &mut cgg_core::FileFacts,
    source: &[u8],
    first_def: usize,
    owner: &str,
    sep: &str,
    prefix: &str,
    fields: &[(String, String)],
) {
    if fields.is_empty() || owner.is_empty() {
        return;
    }
    // The class's own record of its typed fields, read even when it
    // declares no method (`class Base { protected Svc svc; }`): a
    // subclass inherits them (`cgg_resolve::type_hints::inherit_member_fields`).
    for (f, t) in fields {
        facts.field_types.push(cgg_core::FieldType {
            owner: owner.to_string(),
            field: f.clone(),
            type_name: t.clone(),
        });
    }
    record_method_fields(facts, source, first_def, owner, sep, prefix, fields);
}

/// Past this many pairs of a method and a field of one class, a method is
/// given only the fields its text names: a class of thousands of each would
/// take gigabytes.
const MAX_METHOD_FIELDS: usize = 1 << 16;

/// The per-method half of [`record_member_fields`].
pub(crate) fn record_method_fields(
    facts: &mut cgg_core::FileFacts,
    source: &[u8],
    first_def: usize,
    owner: &str,
    sep: &str,
    prefix: &str,
    fields: &[(String, String)],
) {
    let methods: Vec<(u32, u32)> = facts.definitions
        [first_def.min(facts.definitions.len())..]
        .iter()
        .filter(|d| {
            d.qualified_name
                .strip_suffix(d.simple_name.as_str())
                .and_then(|q| q.strip_suffix(sep))
                == Some(owner)
        })
        .map(|d| (d.start_byte, d.end_byte))
        .collect();
    let mut by_name: std::collections::HashMap<&str, Vec<usize>> = Default::default();
    let by_text = methods.len().saturating_mul(fields.len()) > MAX_METHOD_FIELDS;
    if by_text {
        for (i, (f, _)) in fields.iter().enumerate() {
            let name = f.strip_suffix(cgg_core::FIELD_VALUE_SUFFIX).unwrap_or(f);
            by_name.entry(name).or_default().push(i);
        }
    }
    for (scope_byte, end) in methods {
        let named = by_text.then(|| {
            let text = source.get(scope_byte as usize..end as usize);
            fields_named(&by_name, &String::from_utf8_lossy(text.unwrap_or_default()))
        });
        let given = named.unwrap_or_else(|| (0..fields.len()).collect());
        for (f, t) in given.into_iter().map(|i| &fields[i]) {
            facts.local_types.push(cgg_core::LocalType {
                var_name: format!("{prefix}{f}"),
                type_name: t.clone(),
                scope_byte,
                type_module: String::new(),
            });
        }
    }
}

/// The fields `text` names, in order, by `by_name`: as they are written, or
/// through an accessor (`getName`, `setName`, `isName` for `name`).
fn fields_named(
    by_name: &std::collections::HashMap<&str, Vec<usize>>,
    text: &str,
) -> Vec<usize> {
    let mut out = Vec::new();
    for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')) {
        let mut add = |name: &str| out.extend(by_name.get(name).into_iter().flatten());
        add(word);
        add(word.trim_start_matches('$'));
        for accessor in ["get", "set", "is"] {
            if let Some(rest) = word.strip_prefix(accessor)
                && let Some(first) = rest.chars().next()
            {
                add(rest);
                let lower: String = first.to_lowercase().collect();
                add(&(lower + &rest[first.len_utf8()..]));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn extract_signature(full_text: &str) -> String {
    // Find the body start: first `{` at depth 0, or `:` at depth 0
    // that is followed by a newline (Python/Ruby body delimiter).
    let mut depth = 0i32;
    let mut sig_end = full_text.len();
    for (i, ch) in full_text.char_indices() {
        match ch {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => depth = (depth - 1).max(0),
            '{' if depth == 0 => {
                sig_end = i;
                break;
            }
            ':' if depth == 0 => {
                // Only treat as body delimiter if followed by newline/space+code
                // (not a type annotation like `x: int`)
                let rest = &full_text[i + 1..];
                let next_non_ws = rest.trim_start();
                if rest.starts_with('\n')
                    || rest.starts_with("\r\n")
                    || (next_non_ws.len() < rest.len()
                        && !next_non_ws.is_empty()
                        && !next_non_ws.starts_with(':'))
                {
                    // Check if we're past the closing paren (signature is complete)
                    let before = &full_text[..i];
                    let open = before.chars().filter(|&c| c == '(').count();
                    let close = before.chars().filter(|&c| c == ')').count();
                    if open > 0 && open == close {
                        sig_end = i;
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    let raw = &full_text[..sig_end];
    // Collapse whitespace (newlines, indentation) into single spaces.
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches('{')
        .trim_end_matches(':')
        .trim_end_matches('=')
        .trim()
        .to_string()
}

/// Register every v1 plugin into `reg`.
pub fn register_all(reg: &mut PluginRegistry) {
    reg.register(Box::new(rust::RustPlugin));
    reg.register(Box::new(python::PythonPlugin));
    reg.register(Box::new(kivy::KivyPlugin));
    reg.register(Box::new(javascript::JavaScriptPlugin));
    reg.register(Box::new(typescript::TypeScriptPlugin));
    reg.register(Box::new(go::GoPlugin));
    reg.register(Box::new(java::JavaPlugin));
    reg.register(Box::new(apex::ApexPlugin));
    reg.register(Box::new(kotlin::KotlinPlugin));
    reg.register(Box::new(c::CPlugin));
    reg.register(Box::new(cpp::CppPlugin));
    reg.register(Box::new(glsl::GlslPlugin));
    reg.register(Box::new(csharp::CSharpPlugin));
    reg.register(Box::new(bash::BashPlugin));
    reg.register(Box::new(ruby::RubyPlugin));
    reg.register(Box::new(swift::SwiftPlugin));
    reg.register(Box::new(lua::LuaPlugin));
    reg.register(Box::new(php::PhpPlugin));
    reg.register(Box::new(dart::DartPlugin));
    reg.register(Box::new(scala::ScalaPlugin));
    reg.register(Box::new(hcl::HclPlugin));
    reg.register(Box::new(zig::ZigPlugin));
    reg.register(Box::new(objc::ObjcPlugin));
    reg.register(Box::new(r::RPlugin));
    reg.register(Box::new(groovy::GroovyPlugin));
    reg.register(Box::new(julia::JuliaPlugin));
    reg.register(Box::new(perl::PerlPlugin));
    reg.register(Box::new(elixir::ElixirPlugin));
    reg.register(Box::new(erlang::ErlangPlugin));
    reg.register(Box::new(fortran::FortranPlugin));
    reg.register(Box::new(clojure::ClojurePlugin));
    reg.register(Box::new(haskell::HaskellPlugin));
    reg.register(Box::new(ocaml::OcamlPlugin));
    reg.register(Box::new(powershell::PowerShellPlugin));
    reg.register(Box::new(solidity::SolidityPlugin));
    reg.register(Box::new(fsharp::FsharpPlugin));
    reg.register(Box::new(starlark::StarlarkPlugin));
    reg.register(Box::new(cmake::CmakePlugin));
    reg.register(Box::new(nix::NixPlugin));
    reg.register(Box::new(verilog::VerilogPlugin));
    reg.register(Box::new(vhdl::VhdlPlugin));
    reg.register(Box::new(asm::AsmPlugin));
    reg.register(Box::new(smithy::SmithyPlugin));
    reg.register(Box::new(proto::ProtoPlugin));
    reg.register(Box::new(graphql::GraphqlPlugin));
    reg.register(Box::new(openapi::OpenApiPlugin));
    reg.register(Box::new(asyncapi::AsyncApiPlugin));
    reg.register(Box::new(lean::LeanPlugin));
    reg.register(Box::new(sql::SqlPlugin));
    reg.register(Box::new(ql::QlPlugin));
}

/// Record the function `node` declares, kept from index `recorded` of the
/// file's definitions on, as local to a block
/// ([`cgg_core::FileFacts::local_functions`]) when it is written in one.
/// Kotlin and Rust. `from_declaration`: its name is in scope only from
/// there on.
fn record_local_function(
    facts: &mut cgg_core::FileFacts,
    recorded: usize,
    node: tree_sitter::Node,
    from_declaration: bool,
) {
    let Some(d) = facts.definitions.get(recorded) else {
        return;
    };
    let Some(block) = node.parent().filter(|p| {
        matches!(p.kind(), "block" | "statements" | "control_structure_body")
            && !p.has_error()
    }) else {
        return;
    };
    // In a function, not merely in braces: a class header the grammar
    // cannot read leaves the class's body as a trailing lambda's.
    let function = std::iter::successors(block.parent(), |n| n.parent()).find(|n| {
        matches!(
            n.kind(),
            "function_declaration" | "function_item" | "class_body" | "declaration_list"
        )
    });
    if !function.is_some_and(|f| f.kind().starts_with("function_") && !f.has_error()) {
        return;
    }
    let from = if from_declaration {
        d.start_byte
    } else {
        block.start_byte() as u32
    };
    facts
        .local_functions
        .insert(d.start_byte, (from, block.end_byte() as u32));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A method of a class with too many fields for all of them is given
    /// those its text names.
    #[test]
    fn a_text_names_the_fields_it_reads_or_whose_accessors_it_calls() {
        let mut by_name: std::collections::HashMap<&str, Vec<usize>> = Default::default();
        for (i, name) in ["name", "open", "db", "_x", "URL", "db"].iter().enumerate() {
            by_name.entry(name).or_default().push(i);
        }
        let named = |text: &str| fields_named(&by_name, text);
        assert_eq!(named("db.run(this.name); rename()"), [0, 2, 5]);
        assert_eq!(named("getName(); isOpen(); setURL(u); get()"), [0, 1, 4]);
        assert_eq!(named("$this->db; \"${_x}\""), [2, 3, 5]);
        assert!(named("names dbs renamed").is_empty());
    }

    #[test]
    fn every_plugin_returns_a_language() {
        let mut reg = PluginRegistry::new();
        register_all(&mut reg);
        for p in reg.all() {
            let _ = p.ts_language();
            assert!(!p.extensions().is_empty(), "{} has no extensions", p.id());
        }
    }
}
