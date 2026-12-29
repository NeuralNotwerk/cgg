//! Reads a Dart or Swift type as it is written.

use cgg_core::elements::ElType;

/// Nesting read of one written type.
const DEPTH: u32 = 8;
/// Longer ones are not read.
const MAX_LENGTH: usize = 600;

/// The type `text` writes; [`ElType::Unknown`] for one that is not followed.
pub(crate) fn parse(lang: &str, text: &str) -> ElType {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_LENGTH {
        return ElType::Unknown;
    }
    let mut r = Reader {
        rest: text,
        dart: lang == "dart",
    };
    let ty = r.ty(0);
    r.space();
    match ty {
        Some(ty) if r.rest.is_empty() => ty,
        _ => ElType::Unknown,
    }
}

/// A parameter of a Dart signature.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    /// It is given by its name.
    pub named: bool,
    /// Its type; [`ElType::Unknown`] too for one that has a field's.
    pub ty: ElType,
    /// `this.name`.
    pub field: bool,
}

/// The parameters of the function or constructor `name` with the Dart
/// signature `sig`; `None` where it cannot be read.
pub fn parameters(sig: &str, name: &str) -> Option<Vec<Parameter>> {
    if name.is_empty() {
        return None;
    }
    let mut r = sig.match_indices(name).find_map(|(i, _)| {
        let mut r = Reader {
            rest: &sig[i + name.len()..],
            dart: true,
        };
        if r.rest.starts_with('<') {
            r.type_params()?;
        }
        r.eat("(").then_some(r)
    })?;
    let mut out = Vec::new();
    let mut named = false;
    loop {
        if r.eat(")") {
            return Some(out);
        }
        if r.eat("{") {
            named = true;
        } else if r.eat("}") || r.eat("[") || r.eat("]") || r.eat(",") {
            continue;
        } else if r.eat("@") {
            while !r.word().is_empty() && r.eat(".") {}
            if r.rest.starts_with('(') {
                r.skip_group()?;
            }
        } else {
            while matches!(r.ahead(), "required" | "covariant" | "final" | "var") {
                r.word();
            }
            let mut ty = r.ty(0)?;
            let mut name = r.word().to_string();
            let mut field = false;
            if name.is_empty() {
                // It names no type.
                let ElType::Named(of, _) = std::mem::take(&mut ty) else {
                    return None;
                };
                field = of.starts_with("this.");
                name = of.rsplit('.').next().unwrap_or("").to_string();
            } else if r.eat(".") {
                // `int this.x`.
                name = r.word().to_string();
            }
            r.space();
            if r.rest.starts_with('(') {
                // `int cb(A a)` is a function.
                r.skip_group()?;
                (ty, field) = (ElType::Unknown, false);
                r.eat("?");
            }
            if r.eat("=") {
                r.skip_value()?;
            }
            out.push(Parameter {
                name,
                named,
                ty,
                field,
            });
        }
    }
}

struct Reader<'t> {
    rest: &'t str,
    dart: bool,
}

impl<'t> Reader<'t> {
    fn space(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            if self.rest.starts_with("//") {
                self.rest = self.rest.find('\n').map_or("", |i| &self.rest[i..]);
            } else if self.rest.starts_with("/*") {
                self.rest = self.rest.find("*/").map_or("", |i| &self.rest[i + 2..]);
            } else {
                return;
            }
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        self.space();
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn word(&mut self) -> &'t str {
        self.space();
        let end = self
            .rest
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '`')))
            .unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        word.trim_matches('`')
    }

    /// The word that comes next, which stays.
    fn ahead(&self) -> &'t str {
        let mut r = Reader { ..*self };
        r.word()
    }

    /// Past the bracket that closes the one next.
    fn skip_group(&mut self) -> Option<()> {
        self.space();
        let mut depth = 0usize;
        for (i, c) in self.rest.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        self.rest = &self.rest[i + 1..];
                        return Some(());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Past `<T extends A>`.
    fn type_params(&mut self) -> Option<()> {
        let mut depth = 0usize;
        for (i, c) in self.rest.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        self.rest = &self.rest[i + 1..];
                        return Some(());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Past a default value, to the `,` or bracket after it.
    fn skip_value(&mut self) -> Option<()> {
        let mut depth = 0usize;
        let mut quote = None;
        let mut escaped = false;
        for (i, c) in self.rest.char_indices() {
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
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' | ',' if depth == 0 => {
                    self.rest = &self.rest[i..];
                    return Some(());
                }
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        None
    }

    fn ty(&mut self, depth: u32) -> Option<ElType> {
        if depth > DEPTH {
            return None;
        }
        if self.dart {
            self.dart(depth)
        } else {
            self.swift(depth)
        }
    }

    /// `<A, B>`, if it comes next.
    fn args(&mut self, depth: u32) -> Option<Vec<ElType>> {
        let mut out = Vec::new();
        if !self.eat("<") {
            return Some(out);
        }
        loop {
            out.push(self.ty(depth + 1)?);
            if self.eat(">") {
                return Some(out);
            }
            if !self.eat(",") {
                return None;
            }
        }
    }

    fn dart(&mut self, depth: u32) -> Option<ElType> {
        let mut ty = if self.eat("(") {
            self.record(depth)?
        } else {
            let mut name = self.word().to_string();
            while self.eat(".") {
                name.push('.');
                name.push_str(self.word());
            }
            if name.is_empty() {
                return None;
            }
            if name == "Function" {
                self.eat("?");
                return self.rest.trim().is_empty().then_some(ElType::Unknown);
            }
            let args = self.args(depth)?;
            match name.as_str() {
                "void" | "dynamic" | "Object" | "Never" | "Null" | "var" => {
                    ElType::Unknown
                }
                _ => ElType::Named(name, args),
            }
        };
        self.eat("?");
        while self.ahead() == "Function" {
            self.word();
            self.args(depth)?;
            self.skip_group()?;
            self.eat("?");
            ty = ElType::Function(Box::new(ty));
        }
        Some(ty)
    }

    /// `(A, {B b})`, past its first bracket.
    fn record(&mut self, depth: u32) -> Option<ElType> {
        let mut parts = Vec::new();
        let mut named = false;
        loop {
            if self.eat(")") {
                break;
            }
            if self.eat("{") {
                named = true;
            } else if self.eat("}") {
                named = false;
            } else if !self.eat(",") {
                let ty = self.ty(depth + 1)?;
                let name = self.word();
                parts.push((if named { name } else { "" }.to_string(), ty));
            }
        }
        Some(ElType::Tuple(parts))
    }

    fn swift(&mut self, depth: u32) -> Option<ElType> {
        loop {
            if self.eat("@") {
                self.word();
                if self.rest.starts_with('(') {
                    self.skip_group()?;
                }
            } else if matches!(
                self.ahead(),
                "inout"
                    | "some"
                    | "any"
                    | "borrowing"
                    | "consuming"
                    | "sending"
                    | "isolated"
                    | "__owned"
                    | "__shared"
            ) {
                self.word();
            } else {
                break;
            }
        }
        let mut ty = if self.eat("[") {
            let key = self.ty(depth + 1)?;
            let ty = if self.eat(":") {
                let value = self.ty(depth + 1)?;
                ElType::Named("Dictionary".into(), vec![key, value])
            } else {
                ElType::Named("Array".into(), vec![key])
            };
            if !self.eat("]") {
                return None;
            }
            ty
        } else if self.eat("(") {
            let mut parts = Vec::new();
            loop {
                if self.eat(")") {
                    break;
                }
                if self.eat(",") {
                    continue;
                }
                let mut r = Reader { ..*self };
                let mut name = r.word();
                let second = r.word();
                if !second.is_empty() {
                    name = second;
                }
                let label = if r.eat(":") && !name.is_empty() {
                    self.rest = r.rest;
                    if name == "_" { "" } else { name }
                } else {
                    ""
                };
                let ty = self.ty(depth + 1)?;
                self.eat("...");
                parts.push((label.to_string(), ty));
            }
            while matches!(self.ahead(), "async" | "throws" | "rethrows") {
                self.word();
                if self.rest.starts_with('(') {
                    self.skip_group()?;
                }
            }
            if self.eat("->") {
                let gives = self.ty(depth + 1)?;
                return Some(ElType::Function(Box::new(gives)));
            }
            match parts.len() {
                0 => ElType::Unknown,
                1 => parts.remove(0).1,
                _ => ElType::Tuple(parts),
            }
        } else {
            let mut name = self.word().to_string();
            if name.is_empty() {
                return None;
            }
            let mut args = self.args(depth)?;
            while self.eat(".") {
                let next = self.word();
                if matches!(next, "Type" | "Protocol") {
                    return Some(ElType::Unknown);
                }
                name.push('.');
                name.push_str(next);
                args = self.args(depth)?;
            }
            if let Some(plain) = name.strip_prefix("Swift.") {
                name = plain.to_string();
            }
            match name.as_str() {
                "Any" | "AnyObject" | "Void" | "Never" => ElType::Unknown,
                "Optional" if args.len() == 1 => {
                    ElType::Optional(Box::new(args.remove(0)))
                }
                _ => ElType::Named(name, args),
            }
        };
        loop {
            if self.eat("?") {
                ty = match ty {
                    ElType::Unknown => ty,
                    ty => ElType::Optional(Box::new(ty)),
                };
            } else if !self.eat("!") {
                break;
            }
        }
        // `A & B` may have the members of either.
        while self.eat("&") {
            self.ty(depth + 1)?;
            ty = ElType::Unknown;
        }
        Some(ty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(n: &str, args: &[ElType]) -> ElType {
        ElType::Named(n.into(), args.to_vec())
    }

    #[test]
    fn dart_types_are_read_as_written() {
        let a = named("A", &[]);
        let list = named("List", std::slice::from_ref(&a));
        for (text, want) in [
            ("A", a.clone()),
            ("A?", a.clone()),
            ("p.A", named("p.A", &[])),
            ("List<A>?", list.clone()),
            (
                "Map<String, List<A>>",
                named("Map", &[named("String", &[]), list]),
            ),
            ("A Function(int)?", ElType::Function(Box::new(a.clone()))),
            (
                "(int, {A a})",
                ElType::Tuple(vec![(String::new(), named("int", &[])), ("a".into(), a)]),
            ),
            ("dynamic", ElType::Unknown),
            ("List<A", ElType::Unknown),
        ] {
            assert_eq!(parse("dart", text), want, "{text}");
        }
    }

    #[test]
    fn dart_parameters_are_read_from_the_signature() {
        let sig = "const Tile.of(this.a, B b, [int c = f(1, 'x,)')], \
                   {super.key, required final List<A> xs, void Function(int)? cb, \
                   @Old('y') int g(A a), k})";
        let read = parameters(sig, "of").unwrap();
        let read: Vec<(&str, bool, bool, bool)> = read
            .iter()
            .map(|p| (&*p.name, p.named, p.field, p.ty != ElType::Unknown))
            .collect();
        assert_eq!(
            read,
            [
                ("a", false, true, false),
                ("b", false, false, true),
                ("c", false, false, true),
                ("key", true, false, false),
                ("xs", true, false, true),
                ("cb", true, false, true),
                ("g", true, false, false),
                ("k", true, false, false),
            ]
        );
        assert!(parameters("A get of => A(1)", "of").is_none());
        assert!(parameters("T of<T extends List<A>>(T x)", "of").is_some());
    }

    #[test]
    fn swift_types_are_read_as_written() {
        let a = named("A", &[]);
        let list = named("Array", std::slice::from_ref(&a));
        for (text, want) in [
            ("[A]", list.clone()),
            ("inout [A]!", list.clone()),
            ("any A", a.clone()),
            ("A?", ElType::Optional(Box::new(a.clone()))),
            (
                "[String: [A]]",
                named("Dictionary", &[named("String", &[]), list]),
            ),
            (
                "@escaping (Int, _ x: A) async throws -> A",
                ElType::Function(Box::new(a.clone())),
            ),
            (
                "(k: A, B)",
                ElType::Tuple(vec![
                    ("k".into(), a.clone()),
                    (String::new(), named("B", &[])),
                ]),
            ),
            ("A & B", ElType::Unknown),
            ("Box<A>.Item", named("Box.Item", &[])),
            ("A.Type", ElType::Unknown),
        ] {
            assert_eq!(parse("swift", text), want, "{text}");
        }
    }
}
