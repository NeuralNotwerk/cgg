//! Route paths a Java or Kotlin annotation writes with a constant:
//! `@GetMapping(Paths.USERS)`, `@RequestMapping(Paths.API + "/v1")`.
//!
//! [`path_parts`] reads the annotation's path as literals and constant
//! names, [`field_parts`] the value a class gives such a constant. Finding
//! the class is the pipeline's, which sees every file.

use std::sync::LazyLock;

use crate::http::split_top;

/// [`cgg_core::ViewRef::kind`] of a class's route prefix written with a
/// constant this file does not declare: `name` the annotation's arguments,
/// `detail` its class (`class=…`) and annotation (`annotation=…`). The
/// pipeline turns one it can read into a [`crate::http::PREFIX_KIND`].
pub const PREFIX_CONSTANT_KIND: &str = "http-prefix-constant";

/// [`cgg_core::ViewRef::kind`] of a method annotation whose path is
/// written with a constant: `site_byte` the method's first byte, `detail`
/// the annotation as recorded, `name` the path, empty when it is unknown.
pub const ANNOTATION_ROUTE_KIND: &str = "annotation-route";

/// One operand of a constant string expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Literal(String),
    /// A name as written: `USERS`, `Paths.USERS`, `c.Paths.USERS`.
    Constant(String),
}

/// The operands of `a + "b" + C.D`, or `None` for any other expression.
fn parts(expr: &str) -> Option<Vec<Part>> {
    split_top(expr, '+')
        .into_iter()
        .map(|p| {
            let p = p.trim();
            if let Some(body) = p.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                // An escape or a Kotlin template is no plain text.
                return (!body.contains(['"', '\\', '$']))
                    .then(|| Part::Literal(body.to_string()));
            }
            let name = p.split('.').all(|s| {
                s.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && s.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
            name.then(|| Part::Constant(p.to_string()))
        })
        .collect()
}

/// The path an annotation's arguments write, when a constant is part of
/// it: the `value` or `path` argument, or the positional one; the first
/// element of an array.
pub fn path_parts(args: &str) -> Option<Vec<Part>> {
    static KEY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^\s*([A-Za-z_]\w*)\s*=\s*").unwrap());
    let expr = split_top(args, ',')
        .into_iter()
        .find_map(|a| match KEY.captures(a) {
            Some(c) => matches!(&c[1], "value" | "path").then(|| &a[c[0].len()..]),
            None => Some(a),
        })?;
    let expr = expr.trim();
    let list = [("{", "}"), ("[", "]"), ("arrayOf(", ")")]
        .iter()
        .find_map(|(o, c)| expr.strip_prefix(o)?.strip_suffix(c));
    let parts = parts(match list {
        Some(l) => split_top(l, ',')[0],
        None => expr,
    })?;
    parts
        .iter()
        .any(|p| matches!(p, Part::Constant(_)))
        .then_some(parts)
}

/// The arguments of the annotation `attr` (`@GetMapping(X)`) when it is
/// one that maps a route.
pub fn route_annotation_args(attr: &str) -> Option<&str> {
    use cgg_core::frameworks::rules::{
        HTTP_DECLARATIVE_ANNOTATIONS, HTTP_PREFIX_ANNOTATIONS,
    };
    let (name, rest) = attr.trim().strip_prefix('@')?.split_once('(')?;
    let name = name.trim().rsplit('.').next()?;
    (HTTP_PREFIX_ANNOTATIONS.contains(&name)
        || HTTP_DECLARATIVE_ANNOTATIONS.iter().any(|(a, _)| *a == name))
    .then(|| rest.trim_end().strip_suffix(')'))?
}

/// The value the class `class` of `text` (`Outer.Inner`, without its
/// package) gives its constant `name`.
pub fn field_parts(text: &str, class: &str, name: &str) -> Option<Vec<Part>> {
    let mut body = text.to_string();
    for c in class.split('.') {
        body = class_body(&body, c)?;
    }
    let own = own_level(&body);
    let mut found = None;
    for (at, _) in own.match_indices(name) {
        let before = own[..at].chars().next_back();
        let rest = &own[at + name.len()..];
        if before.is_none_or(|c| !c.is_whitespace())
            || rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let rest = rest.trim_start();
        // Kotlin's `const val USERS: String = "/users"`.
        let rest = match rest.strip_prefix(':') {
            Some(r) => r.trim_start().trim_start_matches("String").trim_start(),
            None => rest,
        };
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        if value.starts_with('=') {
            continue;
        }
        // Two fields of one name are two classes this did not tell apart.
        if found.replace(parts(expression(value))?).is_some() {
            return None;
        }
    }
    found
}

/// `value` up to its `;`, or up to the line end no `+` stands at.
fn expression(value: &str) -> &str {
    let value = split_top(value, ';')[0];
    let mut end = 0;
    for line in value.split_inclusive('\n') {
        let before = value[..end].trim_end();
        if end > 0
            && !before.is_empty()
            && !before.ends_with('+')
            && !line.trim_start().starts_with('+')
        {
            break;
        }
        end += line.len();
    }
    &value[..end]
}

/// The body of the class, interface, enum, record or object `name`.
fn class_body(text: &str, name: &str) -> Option<String> {
    let own = own_level(text);
    let mut at = None;
    for (i, _) in own.match_indices(name) {
        let head = own[..i].trim_end();
        let word = head
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next();
        if head.len() < i
            && matches!(
                word,
                Some("class" | "interface" | "enum" | "record" | "object")
            )
            && !own[i + name.len()..]
                .starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            at = Some(i);
            break;
        }
    }
    let open = at? + own[at?..].find('{')?;
    let mut end = text.len();
    let mut depth = 0i32;
    scan(&text[open..], |i, c| {
        depth += i32::from(c == '{') - i32::from(c == '}');
        if depth == 0 {
            end = open + i;
        }
        depth > 0
    });
    Some(text[open + 1..end].to_string())
}

/// `text` with every comment and every nested block's inside blanked, byte
/// for byte.
fn own_level(text: &str) -> String {
    let mut keep = vec![false; text.len()];
    let mut depth = 0i32;
    // Literals and code are kept, comments (skipped by `scan`) are not.
    scan(text, |i, c| {
        let shown = depth - i32::from(c == '}') <= 0;
        depth = (depth + i32::from(c == '{') - i32::from(c == '}')).max(0);
        keep[i..i + c.len_utf8()].fill(shown);
        true
    });
    text.char_indices()
        .flat_map(|(i, c)| {
            let n = if keep[i] { 1 } else { c.len_utf8() };
            std::iter::repeat_n(if keep[i] { c } else { ' ' }, n)
        })
        .collect()
}

/// Calls `f` with every character of `text` outside a comment until it
/// answers `false`. A brace inside a literal is given as a space.
fn scan(text: &str, mut f: impl FnMut(usize, char) -> bool) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut skip_to = 0;
    for (i, c) in text.char_indices() {
        if i < skip_to {
            continue;
        }
        let mut seen = c;
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q || c == '\n' {
                quote = None;
            }
            if matches!(c, '{' | '}') {
                seen = ' ';
            }
        } else if text[i..].starts_with("//") {
            skip_to = text[i..].find('\n').map_or(text.len(), |n| i + n);
            continue;
        } else if text[i..].starts_with("/*") {
            skip_to = text[i..].find("*/").map_or(text.len(), |n| i + n + 2);
            continue;
        } else if matches!(c, '"' | '\'') {
            quote = Some(c);
        }
        if !f(i, seen) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(s: &str) -> Part {
        Part::Literal(s.into())
    }
    fn con(s: &str) -> Part {
        Part::Constant(s.into())
    }

    #[test]
    fn an_annotations_path_is_read_from_its_own_argument() {
        for (args, want) in [
            ("Paths.USERS", Some(vec![con("Paths.USERS")])),
            ("value = P.A + \"/x\"", Some(vec![con("P.A"), lit("/x")])),
            ("{P.A, \"/b\"}", Some(vec![con("P.A")])),
            ("produces = P.JSON, path = [P.A]", Some(vec![con("P.A")])),
            ("produces = P.JSON", None),
            ("\"/x\"", None),
            ("\"/a\" + \"/b\"", None),
            ("P.of(1)", None),
            ("P.A + \"/${x}\"", None),
        ] {
            assert_eq!(path_parts(args), want, "{args}");
        }
    }

    #[test]
    fn a_constant_is_its_own_classes() {
        let text = "package c;\n// class P { String A = \"/no\"; }\n\
            public final class P {\n  /* A = \"/no\" */\n  static final String BRACE = \"{\";\n\
            \x20 public static final String A = \"/a\";\n  static final String B = A\n    + \"/b\";\n\
            \x20 void f() { String C = \"/local\"; }\n\
            \x20 interface Q { String A = \"/q\"; String C = P.A + \"/é\"; }\n}\n";
        assert_eq!(field_parts(text, "P", "A"), Some(vec![lit("/a")]));
        assert_eq!(field_parts(text, "P", "B"), Some(vec![con("A"), lit("/b")]));
        assert_eq!(field_parts(text, "P", "C"), None);
        assert_eq!(field_parts(text, "P.Q", "A"), Some(vec![lit("/q")]));
        assert_eq!(
            field_parts(text, "P.Q", "C"),
            Some(vec![con("P.A"), lit("/é")])
        );
        let kt = "object R {\n  const val A = \"/a\"\n  const val B: String = A +\n    \"/b\"\n  val n = 1\n}\n";
        assert_eq!(field_parts(kt, "R", "A"), Some(vec![lit("/a")]));
        assert_eq!(field_parts(kt, "R", "B"), Some(vec![con("A"), lit("/b")]));
    }
}
