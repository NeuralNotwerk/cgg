//! Calls that send SQL to a database, read out of host-language code.
//!
//! Which calls count is the table `cgg_core::stdlib::SQL_TEXT_APIS`: per
//! language and library, the import evidence a file must carry and the
//! calls that take SQL text or a stored procedure's name, with where the
//! text is. The walk runs on every run (the labels are part of the default
//! graph), so it is gated per file first: a file importing none of its
//! language's libraries (and naming none of their marker methods) is never
//! walked ([`apis_for`]).
//!
//! The text handed to a call is read as
//!
//! - a literal, or a concatenation of literals and constants the file
//!   assigns (a local assigned once before the call in the same function,
//!   or a module-level binding), or a template or f-string whose holes are
//!   read as `?`: SQL text, which counts when it starts with a statement
//!   keyword (`SQL_STATEMENT_KEYWORDS`), or for a fragment row
//!   (`whereRaw("id = ?")`) whatever it holds;
//! - text built at run time (a hole, a `%`/`.format`/`+` of a variable, a
//!   parameter): dynamic. Computed text whose head is not a literal counts
//!   only for a row marked `computed`;
//! - a call result other than string formatting (`select(User)`,
//!   `text("…")` handed to `execute`): not SQL text; the inner call is
//!   read on its own.
//!
//! A tagged template's holes are bound parameters, never dynamic.
//!
//! Each accepted call records:
//!
//! - the attribute `sql-call:<library>` on the innermost definition holding
//!   it ([`ATTR_PREFIX`]), plus `dynamic-sql` (`dynamic-sql:parameter` when
//!   the computed part names a parameter of that definition);
//! - a `sql-text` view ref ([`TEXT_KIND`]) at the call, `name` the library,
//!   `detail` lines `call=<callee>`, `verb=<VERB>` per statement,
//!   `proc=[schema.]name` per procedure or user function called and
//!   `dynamic=1|parameter`, read only by the `--externals` pass;
//! - a `sql-call` view ref (`cgg_lang::embedded_sql::CALL_KIND`) per
//!   procedure or function called, `detail` `schema=` and `host=<library>`,
//!   which `cgg_resolve::ffi::link_embedded_sql` binds to the in-tree SQL
//!   callable of that name (`Via::Ffi("host-sql")`).

use cgg_core::facts::{ImportRecord, ViewRef};
use cgg_core::stdlib::{
    SQL_CONTEXT_VERBS, SQL_FRAGMENT_KEYWORDS, SQL_PROSE_KEYWORDS, SQL_STATEMENT_KEYWORDS,
    SqlCall, SqlGroup, SqlShape, SqlText, SqlTextApi, sql_text_apis, sql_verb_group,
};
use cgg_core::{FileFacts, LocalBinding};
use std::borrow::Cow;
use tree_sitter::Node;

use crate::channels::{import_has_prefix, is_call};
use crate::embedded_sql::CALL_KIND;
use crate::plugins::registrar;
use crate::queues::{OPTION_KINDS, split_keyed, unwrap};

mod dotnet_go_php;
mod jvm;
mod native;
mod receiver;
mod scripting;

/// `ViewRef::kind` of a labelled call.
pub const TEXT_KIND: &str = "sql-text";
/// The host definition's attribute: `sql-call:<library>`.
pub const ATTR_PREFIX: &str = "sql-call:";
pub const DYNAMIC_ATTR: &str = "dynamic-sql";
pub const DYNAMIC_PARAM_ATTR: &str = "dynamic-sql:parameter";
/// The verb of a fragment (`whereRaw("…")`).
pub const FRAGMENT_VERB: &str = "FRAGMENT";
/// The host definition's statement-group label: `sql-<group>`
/// (`sql-read`, `sql-write`, `sql-schema`, `sql-proc`,
/// `sql-transaction`), read off the SQL text.
pub const GROUP_ATTR_PREFIX: &str = "sql-";
/// Suffix of a group label the API function's name supplied
/// (`sql-write:api`), the text naming no statement.
pub const INFERRED_SUFFIX: &str = ":api";

/// The label a group puts on the calling definition.
pub fn group_attr(g: SqlGroup, inferred: bool) -> String {
    let mut a = format!("{GROUP_ATTR_PREFIX}{}", g.slug());
    if inferred {
        a.push_str(INFERRED_SUFFIX);
    }
    a
}

/// Whether an attribute is one of cgg's SQL labels (`sql-call:<library>`,
/// `dynamic-sql`, `dynamic-sql:parameter`, a statement-group label).
pub fn is_label(attr: &str) -> bool {
    attr.starts_with(ATTR_PREFIX)
        || attr.starts_with(DYNAMIC_ATTR)
        || attr
            .strip_prefix(GROUP_ATTR_PREFIX)
            .map(|r| r.strip_suffix(INFERRED_SUFFIX).unwrap_or(r))
            .and_then(SqlGroup::from_slug)
            .is_some()
}

/// A hole in reconstructed text: read as `?`.
const HOLE: char = '\u{1}';
/// Longest text read.
const MAX_TEXT: usize = 64 * 1024;
/// How many assignments an identifier is followed through.
const MAX_DEPTH: u8 = 4;

/// The rows a file of `language` with `imports` may use: those whose
/// library it imports, or whose marker methods its text names. A library
/// the file imports only the errors of is among them, and labels only a
/// call through a driver's own object ([`imports_errors_only`]).
pub fn apis_for(
    language: &str,
    imports: &[ImportRecord],
    src: &[u8],
) -> Vec<&'static SqlTextApi> {
    let clients = client_apis_for(language, imports, src);
    let errors: Vec<_> = sql_text_apis(language)
        .filter(|a| {
            imports_errors_only(a, imports)
                && !clients.iter().any(|c| c.library == a.library)
        })
        .collect();
    [clients, errors].concat()
}

/// Whether the file imports the row's library, and only its error types or
/// error module ([`brings_client`]).
fn imports_errors_only(api: &SqlTextApi, imports: &[ImportRecord]) -> bool {
    let mut any = false;
    for (i, p) in imports
        .iter()
        .flat_map(|i| api.detect.iter().map(move |p| (i, p)))
    {
        if import_matches(&i.path, p) {
            if brings_client(i, p) {
                return false;
            }
            any = true;
        }
    }
    any
}

/// The rows whose library's client the file reaches: imported, or named by
/// a marker.
fn client_apis_for(
    language: &str,
    imports: &[ImportRecord],
    src: &[u8],
) -> Vec<&'static SqlTextApi> {
    let mut rows = sql_text_apis(language).peekable();
    if rows.peek().is_none() {
        return Vec::new();
    }
    // The file's text, read only when an import did not decide a row.
    let text = std::cell::OnceCell::new();
    let text = || *text.get_or_init(|| std::str::from_utf8(src).unwrap_or(""));
    let js = matches!(language, "javascript" | "typescript");
    let requires = std::cell::OnceCell::new();
    let requires = || *requires.get_or_init(|| js && text().contains("require("));
    rows.filter(|a| {
        a.detect.iter().any(|p| {
            imports
                .iter()
                .any(|i| import_matches(&i.path, p) && brings_client(i, p))
        }) || a.markers.iter().any(|m| text().contains(m))
            || requires() && a.detect.iter().any(|p| required_and_called(text(), p))
    })
    .collect()
}

/// `require('p')(…)` / `require("p/x")(…)` / `require('p').verbose()`: a
/// factory called, or a member read, on the spot, which the import table
/// does not record (`pg-promise`, node-sqlite3's
/// `require('sqlite3').verbose()`).
fn required_and_called(text: &str, prefix: &str) -> bool {
    ['\'', '"'].iter().any(|q| {
        text.contains(&format!("require({q}{prefix}{q})("))
            || text.contains(&format!("require({q}{prefix}{q})."))
            || text.contains(&format!("require({q}{prefix}/"))
    })
}

/// An import path naming the library: `pg`, `pg/lib`, `node:sqlite`,
/// `psycopg2.extras`, a JS path written with quotes.
fn import_matches(path: &str, prefix: &str) -> bool {
    let p = path.trim().trim_matches(['"', '\'', '`', '<', '>']);
    import_has_prefix(p, prefix)
        && !cgg_core::stdlib::SQL_IMPORTS_NOT_THE_LIBRARY
            .iter()
            .any(|(pre, not)| *pre == prefix && import_has_prefix(p, not))
}

/// Whether an import under `prefix` brings the library's client API: not
/// when it names only an error module (`stdlib::SQL_ERROR_MODULES`:
/// `asyncpg.exceptions`, `psycopg.errors`) or only error types
/// (`stdlib::SQL_ERROR_NAME_SUFFIXES`: `from asyncpg import
/// UndefinedColumnError`, `import java.sql.SQLException;`).
fn brings_client(i: &ImportRecord, prefix: &str) -> bool {
    use cgg_core::stdlib::{SQL_ERROR_MODULES, SQL_ERROR_NAME_SUFFIXES};
    let p = i.path.trim().trim_matches(['"', '\'', '`', '<', '>']);
    let p = p.trim_start_matches('\\');
    let below = p.get(prefix.len()..).unwrap_or("");
    let segments: Vec<&str> = below
        .split(['.', '/', ':', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    let error_type = |name: &str| {
        let name = name.split(" as ").next().unwrap_or(name).trim();
        name.starts_with(|c: char| c.is_ascii_uppercase())
            && SQL_ERROR_NAME_SUFFIXES.iter().any(|x| name.ends_with(x))
    };
    if segments
        .iter()
        .any(|s| SQL_ERROR_MODULES.iter().any(|m| s.eq_ignore_ascii_case(m)))
    {
        return false;
    }
    if segments.last().is_some_and(|s| error_type(s)) {
        return false;
    }
    // `from m import A, B` (Python, JS/TS named imports): the names are in
    // `alias`.
    if i.kind == "from-import" {
        let names: Vec<&str> = i
            .alias
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        if !names.is_empty() && names.iter().all(|n| error_type(n)) {
            return false;
        }
    }
    true
}

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// What a call hands over, reconstructed.
#[derive(Clone, Debug, Default)]
struct Built {
    /// Literal text, holes written [`HOLE`].
    text: String,
    /// Some part is built at run time.
    holes: bool,
    /// Some computed part names a parameter of the host definition.
    param: bool,
    /// The whole value is a variable holding a statement object a SQL
    /// library built (`stmt = select(T).where(…)`): no SQL text, unless
    /// joined into a string.
    call_result: bool,
}

impl Built {
    fn hole(param: bool) -> Self {
        Built {
            text: HOLE.to_string(),
            holes: true,
            param,
            call_result: false,
        }
    }
    /// A variable holding a library's statement object
    /// ([`Cx::library_statement`]).
    fn call_result() -> Self {
        Built {
            call_result: true,
            ..Built::hole(false)
        }
    }
    fn join(mut self, other: Built) -> Self {
        self.call_result = false;
        if self.text.len() < MAX_TEXT {
            self.text.push_str(&other.text);
        }
        self.holes |= other.holes;
        self.param |= other.param;
        self
    }
    /// Starts with literal text (not a hole, not empty).
    fn literal_head(&self) -> bool {
        let text = line_escapes(&self.text);
        let t = skip_sql_noise(&text);
        !t.is_empty() && !t.starts_with(HOLE)
    }
    /// The SQL text, holes as `?` and line-break escapes (`\n`, `\r`)
    /// as line breaks.
    fn sql(&self) -> String {
        line_escapes(&self.text.replace(HOLE, "?")).into_owned()
    }
}

/// Text with the `\n`/`\r` escapes a reader kept as written (the generic
/// and JVM readers take a literal's source text) read as line breaks: a
/// `--` comment ends at one, so the statement after it is read
/// (`"WITH t AS (\n -- c\n SELECT …"`). An escaped backslash stays
/// two characters. Nothing else changes: an escape inside a quoted SQL
/// string never moves a statement word.
fn line_escapes(t: &str) -> std::borrow::Cow<'_, str> {
    if !t.contains('\\') {
        return t.into();
    }
    let mut out = String::with_capacity(t.len());
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.peek() {
            Some('n' | 'r') => {
                it.next();
                out.push('\n');
            }
            Some('\\') => {
                it.next();
                out.push_str("\\\\");
            }
            _ => out.push('\\'),
        }
    }
    out.into()
}

/// Leading whitespace and SQL comments skipped.
fn skip_sql_noise(mut t: &str) -> &str {
    loop {
        t = t.trim_start();
        if let Some(r) = t.strip_prefix("--") {
            t = r.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(r) = t.strip_prefix("/*") {
            t = r.split_once("*/").map_or("", |(_, r)| r);
        } else {
            return t;
        }
    }
}

/// Whether `t` reads as a SQL statement: its first word is a statement
/// keyword, and a keyword that also opens prose is written all in
/// capitals, or all in lower case with no sentence punctuation at the end.
pub fn starts_with_statement(t: &str) -> bool {
    let t = skip_sql_noise(t);
    let t = t.trim_start_matches(['(', '{']).trim_start();
    let word: &str = {
        let end = t
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(t.len());
        &t[..end]
    };
    if word.is_empty() {
        return false;
    }
    let up = word.to_ascii_uppercase();
    if !SQL_STATEMENT_KEYWORDS.contains(&up.as_str()) {
        return false;
    }
    // `{call p}` / `{? = call p}` were trimmed to `call`.
    if !SQL_PROSE_KEYWORDS.contains(&up.as_str()) || word == up {
        return true;
    }
    word == word.to_ascii_lowercase() && !t.trim_end().ends_with(['.', '!', ':'])
}

/// Whether a fragment's text is SQL: it holds whitespace, an operator or
/// punctuation, a hole, or a SQL keyword. A bare name (`table("users")`,
/// `schema.users`) is not.
fn is_fragment_sql(t: &str) -> bool {
    let t = t.trim();
    if t.is_empty() {
        return false;
    }
    if t.chars().any(|c| {
        c.is_whitespace() || c == HOLE || "=<>!+-*/%|&,()?:'\"[]@$#;~^".contains(c)
    }) {
        return true;
    }
    t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map(|w| w.to_ascii_uppercase())
        .any(|w| {
            SQL_FRAGMENT_KEYWORDS.contains(&w.as_str())
                || SQL_STATEMENT_KEYWORDS.contains(&w.as_str())
        })
}

/// Scope of a file's walk.
struct Cx<'a> {
    /// The file's language.
    lang: &'a str,
    src: &'a [u8],
    root: Node<'a>,
    locals: &'a [LocalBinding],
    /// The names an import of one of the file's SQL libraries binds
    /// ([`library_names`]): roots of statement objects.
    libraries: &'a [&'a str],
}

/// Function-like node kinds (Python, JS/TS): a local is looked up in the
/// nearest one.
const FUNCTION_KINDS: &[&str] = &[
    "function_definition",
    "function_declaration",
    "function_expression",
    "function",
    "arrow_function",
    "method_definition",
    "generator_function_declaration",
    "generator_function",
    "lambda",
    // Java, Kotlin, Groovy.
    "method_declaration",
    "constructor_declaration",
    "compact_constructor_declaration",
    "secondary_constructor",
    "anonymous_function",
    // Ruby
    "method",
    "singleton_method",
    // Rust
    "function_item",
    "closure_expression",
    // C++ (and Java)
    "lambda_expression",
    // Swift
    "lambda_literal",
    "init_declaration",
    // Dart (the signature is a sibling of the body)
    "function_body",
];

/// Identifier kinds (Kotlin's `simple_identifier`, and `$x` in a template).
fn is_identifier(n: Node) -> bool {
    matches!(
        n.kind(),
        "identifier"
            | "simple_identifier"
            | "interpolated_identifier"
            | "identifier_dollar_escaped"
    )
}

impl Cx<'_> {
    fn is_param(&self, name: &str, site: usize) -> bool {
        self.locals.iter().any(|b| {
            b.param
                && b.name == name
                && (b.start_byte as usize) <= site
                && site < b.end_byte as usize
        }) || jvm::declared_param(self.root, name, site, self.src)
            || native::is_param(self, name, site)
    }

    /// Whether some identifier inside `n` is a parameter in scope at `site`.
    fn names_param(&self, n: Node, site: usize) -> bool {
        let mut stack = vec![n];
        let mut seen = 0;
        while let Some(x) = stack.pop() {
            seen += 1;
            if seen > 256 {
                break;
            }
            if is_identifier(x) && self.is_param(text(x, self.src), site) {
                return true;
            }
            let mut c = x.walk();
            stack.extend(x.named_children(&mut c));
        }
        false
    }

    /// A string-ish node: a literal, a template, an f-string.
    fn string_node(&self, n: Node, site: usize) -> Built {
        let start = n.start_byte();
        let mut out = String::new();
        let mut holes = false;
        let mut param = false;
        let mut at = start;
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            if matches!(ch.kind(), "interpolation" | "template_substitution") {
                out.push_str(&String::from_utf8_lossy(&self.src[at..ch.start_byte()]));
                out.push(HOLE);
                holes = true;
                param |= self.names_param(ch, site);
                at = ch.end_byte();
            }
        }
        out.push_str(&String::from_utf8_lossy(&self.src[at..n.end_byte()]));
        Built {
            text: strip_quotes(&out),
            holes,
            param,
            call_result: false,
        }
    }

    /// The text a node evaluates to, or `None` when it is not string-like.
    fn eval(&self, n: Node, site: usize, depth: u8) -> Option<Built> {
        if scripting::reads(self.lang) {
            return scripting::eval(self, n, site, depth);
        }
        let n = unwrap(n);
        if let Some(b) = native::eval(self, n, site, depth) {
            return b;
        }
        if let Some(b) = dotnet_go_php::eval(self, n, site, depth) {
            return b;
        }
        match n.kind() {
            "string" | "template_string" => Some(self.string_node(n, site)),
            "concatenated_string" => {
                let mut c = n.walk();
                let parts: Vec<Node> = n.named_children(&mut c).collect();
                let mut out = Built::default();
                for p in parts {
                    out =
                        out.join(self.eval(p, site, depth).unwrap_or(Built::hole(false)));
                }
                Some(out)
            }
            "parenthesized_expression" => {
                let inner = n.named_child(0)?;
                self.eval(inner, site, depth)
            }
            "binary_operator" | "binary_expression" => {
                let op = n
                    .child_by_field_name("operator")
                    .or_else(|| {
                        // Groovy writes no operator field.
                        let mut c = n.walk();
                        n.children(&mut c).find(|ch| !ch.is_named())
                    })
                    .map(|o| text(o, self.src).trim())
                    .unwrap_or("");
                let left = n.child_by_field_name("left")?;
                let right = n.child_by_field_name("right")?;
                match op {
                    "+" => {
                        let l = self.eval(left, site, depth);
                        let r = self.eval(right, site, depth);
                        if l.is_none() && r.is_none() {
                            return None;
                        }
                        let hole = |x: Node| Built::hole(self.names_param(x, site));
                        Some(
                            l.unwrap_or_else(|| hole(left))
                                .join(r.unwrap_or_else(|| hole(right))),
                        )
                    }
                    // `"… %s" % x`.
                    "%" => {
                        let mut l = self.eval(left, site, depth)?;
                        l.holes = true;
                        l.param |= self.names_param(right, site);
                        Some(l)
                    }
                    _ => None,
                }
            }
            "call" | "call_expression" => {
                // `"… {}".format(x)`, `" ".join(parts)`.
                let f = registrar::callee_of(n)?;
                let (object, member) = match f.kind() {
                    "attribute" => (
                        f.child_by_field_name("object")?,
                        f.child_by_field_name("attribute")?,
                    ),
                    "member_expression" => (
                        f.child_by_field_name("object")?,
                        f.child_by_field_name("property")?,
                    ),
                    _ => return jvm::eval_call(self, n, site, depth),
                };
                let args_param =
                    registrar::arguments_of(n).is_some_and(|a| self.names_param(a, site));
                match text(member, self.src) {
                    "format" | "replace" | "concat" => {
                        let mut b = self.eval(object, site, depth)?;
                        b.holes = true;
                        b.param |= args_param;
                        Some(b)
                    }
                    "join" if matches!(unwrap(object).kind(), "string") => {
                        Some(Built::hole(args_param))
                    }
                    _ => None,
                }
            }
            "identifier" | "simple_identifier" => {
                // A JVM argument declared with a type that holds no text
                // (`PreparedStatementCreator psc`) is no SQL text.
                if jvm::JVM.contains(&self.lang)
                    && jvm::typed_not_text(self.root, text(n, self.src), site, self.src)
                {
                    return None;
                }
                Some(self.ident(n, site, depth))
            }
            "attribute" | "member_expression" | "subscript" | "subscript_expression" => {
                Some(Built::hole(false))
            }
            _ => jvm::eval(self, n, site, depth),
        }
    }

    /// Whether `n` is itself a string literal holding no text (`""`), not a
    /// name bound to one.
    fn is_empty_literal(&self, n: Node, site: usize) -> bool {
        self.eval(n, site, MAX_DEPTH)
            .is_some_and(|b| !b.holes && b.text.trim().is_empty())
    }

    /// An identifier: a parameter (computed), the text its last assignment
    /// holds, else computed.
    fn ident(&self, n: Node, site: usize, depth: u8) -> Built {
        let name = text(n, self.src);
        if self.is_param(name, site) {
            return Built::hole(true);
        }
        if depth < MAX_DEPTH
            && let Some(b) = self.assigned(name, n.start_byte(), site, depth)
        {
            return b;
        }
        Built::hole(false)
    }

    /// The value the last assignment of `name` before `before`, in the
    /// nearest function holding it (else at module level), evaluates to;
    /// `+=` after it makes the text dynamic.
    fn assigned(
        &self,
        name: &str,
        before: usize,
        site: usize,
        depth: u8,
    ) -> Option<Built> {
        let mut bound_here = false;
        if let Some(f) = enclosing_function(self.root, before) {
            if let Some(b) = self.assigned_in(f, name, before, site, depth) {
                return Some(b);
            }
            bound_here = !self.bindings_in(f, name, before).is_empty();
        }
        // A module-level binding, written anywhere at the top level; never
        // its statement object where the function binds the name itself.
        self.assigned_in(self.root, name, usize::MAX, site, depth)
            .filter(|b| !(bound_here && b.call_result))
    }

    fn assigned_in(
        &self,
        scope: Node,
        name: &str,
        before: usize,
        site: usize,
        depth: u8,
    ) -> Option<Built> {
        let found = self.bindings_in(scope, name, before);
        // The last plain assignment, then the `+=`s after it.
        let at = found.iter().rposition(|(_, _, a)| !a)?;
        let Some(mut b) = self.eval(found[at].1, site, depth + 1) else {
            return (at + 1 == found.len()
                && self.library_statement(found[at].1, site, 4))
            .then(Built::call_result);
        };
        for (_, r, _) in &found[at + 1..] {
            let part = self
                .eval(*r, site, depth + 1)
                .unwrap_or_else(|| Built::hole(self.names_param(*r, site)));
            b = b.join(part);
        }
        Some(b)
    }

    /// Whether `value`, a variable's last plain binding with no `+=` after
    /// it, is a statement object a SQL library built (`stmt =
    /// select(T).where(c == x)`, `stmt = sa.delete(t)`, `q =
    /// stmt.limit(n)` over such a `stmt`): a call other than string
    /// formatting whose callee is rooted in a name an import of one of the
    /// file's SQL libraries binds, or in a variable holding such an object
    /// (`depth` hops). Such a value is no SQL text, the rule a call written
    /// as the argument follows. A helper's, a request's or a formatter's
    /// result stays computed text: it is text often enough (`sql =
    /// build_sql(t)`, `$sql = $qb->getSQL()`, C `zSql =
    /// sqlite3MPrintf(…)`), measured over the corpus repos (0.20.1).
    fn library_statement(&self, value: Node, site: usize, depth: u8) -> bool {
        if self.libraries.is_empty() {
            return false;
        }
        let value = unwrap(value);
        if !matches!(value.kind(), "call" | "call_expression")
            || self.eval(value, site, 1).is_some()
        {
            return false;
        }
        let Some(root) = callee_root(value) else {
            return false;
        };
        let head = text(root, self.src);
        if self.libraries.contains(&head) {
            return true;
        }
        // `stmt = stmt.where(…)`: the binding before this one, since the
        // value is read before its own assignment.
        if depth == 0 || self.is_param(head, root.start_byte()) {
            return false;
        }
        let scopes = enclosing_function(self.root, root.start_byte())
            .map(|f| (f, root.start_byte()))
            .into_iter()
            .chain([(self.root, root.start_byte())]);
        for (scope, until) in scopes {
            let found = self.bindings_in(scope, head, until);
            let Some(at) = found.iter().rposition(|(_, _, a)| !a) else {
                continue;
            };
            return at + 1 == found.len()
                && self.library_statement(found[at].1, site, depth - 1);
        }
        false
    }

    /// The assignments of `name` in `scope` before `before`, outside nested
    /// functions, in source order: (start byte, value, is `+=`).
    fn bindings_in<'t>(
        &self,
        scope: Node<'t>,
        name: &str,
        before: usize,
    ) -> Vec<(usize, Node<'t>, bool)> {
        // (start byte, value, is `+=`)
        let mut found: Vec<(usize, Node, bool)> = Vec::new();
        let mut stack = vec![scope];
        let mut seen = 0usize;
        while let Some(x) = stack.pop() {
            seen += 1;
            if seen > 20_000 || x.start_byte() >= before {
                continue;
            }
            // Never into a nested function: its locals are its own.
            if x.id() != scope.id() && FUNCTION_KINDS.contains(&x.kind()) {
                continue;
            }
            let (l, r, append) = match native::assignment(self.lang, x, self.src) {
                Some((l, r, a)) => (Some(l), Some(r), a),
                None => match x.kind() {
                    // Python, JS/TS (`+=` is its own kind there); Kotlin's
                    // `assignment` and Java's `+=` are read by `jvm::assignment`.
                    "assignment" | "assignment_expression"
                        if x.child_by_field_name("left").is_some() =>
                    {
                        let append =
                            matches!(jvm::assignment(x, self.src), Some((_, _, true)));
                        (
                            x.child_by_field_name("left"),
                            x.child_by_field_name("right"),
                            append,
                        )
                    }
                    "variable_declarator" => (
                        x.child_by_field_name("name"),
                        x.child_by_field_name("value"),
                        false,
                    ),
                    "augmented_assignment" | "augmented_assignment_expression" => (
                        x.child_by_field_name("left"),
                        x.child_by_field_name("right"),
                        true,
                    ),
                    _ => match jvm::assignment(x, self.src) {
                        Some((l, r, append)) => (Some(l), Some(r), append),
                        None => (None, None, false),
                    },
                },
            };
            if let (Some(l), Some(r)) = (l, r)
                && (is_identifier(l) || native::is_name(self.lang, l))
                && text(l, self.src) == name
                && r.end_byte() <= before
            {
                found.push((x.start_byte(), r, append));
            }
            let mut c = x.walk();
            stack.extend(x.named_children(&mut c));
        }
        found.sort_by_key(|(b, _, _)| *b);
        found
    }
}

impl Cx<'_> {
    /// The argument a row reads its text from, through the language's own
    /// reading where it has one.
    fn arg<'t>(
        &self,
        node: Node<'t>,
        own: Option<&[(Option<String>, Node<'t>)]>,
        index: u8,
        keywords: &[&str],
        fields: &[&str],
    ) -> Option<Node<'t>> {
        if own.is_none()
            && let Some(v) = dotnet_go_php::arg_node(self, node, index, keywords)
        {
            return v;
        }
        arg_node(self.lang, node, self.src, own, index, keywords, fields)
    }
}

/// A name a binding can carry (`sa`, `select`, `$queryRaw`).
fn is_plain_name(n: &str) -> bool {
    n.chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The identifier a call's callee chain starts from: `sa` of
/// `sa.delete(t).where(c)`, `select` of `select(T)`, `stmt` of
/// `stmt.limit(1)`.
fn callee_root(call: Node) -> Option<Node> {
    let mut n = call;
    for _ in 0..32 {
        n = match n.kind() {
            "call" | "call_expression" => n.child_by_field_name("function")?,
            "attribute" | "member_expression" => n.child_by_field_name("object")?,
            "parenthesized_expression" | "await" | "await_expression" => {
                n.named_child(0)?
            }
            _ if is_identifier(n) => return Some(n),
            _ => return None,
        };
    }
    None
}

/// The nearest function-like ancestor holding byte `at`.
fn enclosing_function(root: Node, at: usize) -> Option<Node> {
    let mut n = root.descendant_for_byte_range(at, at)?;
    loop {
        if FUNCTION_KINDS.contains(&n.kind()) {
            return Some(n);
        }
        n = n.parent()?;
    }
}

/// A literal's text without its prefix and quotes (`f"…"`, `r'''…'''`,
/// `` `…` ``).
fn strip_quotes(raw: &str) -> String {
    let s = raw.trim();
    let s = s.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    for q in ["\"\"\"", "'''", "\"", "'", "`"] {
        if s.len() >= 2 * q.len()
            && let Some(inner) = s.strip_prefix(q).and_then(|r| r.strip_suffix(q))
        {
            return inner.to_string();
        }
    }
    s.to_string()
}

/// The callee of a call: `(last segment, receiver as written or "")`.
fn callee_parts<'s>(node: Node, src: &'s [u8]) -> Option<(&'s str, &'s str)> {
    if let Some(parts) = jvm::callee_parts(node, src) {
        return Some(parts);
    }
    let f = match node.kind() {
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => registrar::callee_of(node)?,
    };
    let t = text(f, src).trim();
    let t = t.split('<').next().unwrap_or(t).trim_end();
    Some(match t.rsplit_once('.') {
        Some((recv, last)) => (last.trim(), recv.trim_end_matches(['?', '!']).trim()),
        None => (t, ""),
    })
}

fn shape_admits(shape: SqlShape, receiver: &str, tagged: bool, construct: bool) -> bool {
    match shape {
        SqlShape::Tag => tagged,
        _ if tagged => false,
        SqlShape::Any => !construct,
        SqlShape::Member => !construct && !receiver.is_empty(),
        SqlShape::Receiver(names) => {
            let last = receiver.rsplit('.').next().unwrap_or(receiver);
            !construct && names.contains(&last)
        }
        SqlShape::Construct => construct,
        // Readers for these come with the languages that use them.
        SqlShape::Annotation | SqlShape::Property => false,
    }
}

/// The argument a row reads its text from.
fn arg_node<'t>(
    lang: &str,
    node: Node<'t>,
    src: &[u8],
    own: Option<&[(Option<String>, Node<'t>)]>,
    index: u8,
    keywords: &[&str],
    fields: &[&str],
) -> Option<Node<'t>> {
    let args = match own {
        Some(a) => a.to_vec(),
        None => native::args(lang, node, src)
            .unwrap_or_else(|| jvm::call_args(lang, node, src)),
    };
    for (k, v) in &args {
        if let Some(k) = k
            && keywords.iter().any(|w| w == k)
        {
            return Some(*v);
        }
    }
    let v = args
        .iter()
        .filter(|(k, _)| k.is_none())
        .map(|(_, v)| *v)
        .nth(index as usize)?;
    if !fields.is_empty() && OPTION_KINDS.contains(&v.kind()) {
        let mut c = v.walk();
        for p in v.named_children(&mut c) {
            if let (Some(k), val) = split_keyed(p, src)
                && fields.contains(&k.as_str())
            {
                return Some(val);
            }
        }
        return None;
    }
    Some(v)
}

/// One labelled call.
struct Site {
    byte: usize,
    line: u32,
    library: &'static str,
    callee: String,
    verbs: Vec<String>,
    calls: Vec<(Option<String>, String)>,
    dynamic: bool,
    param: bool,
    /// The statement groups: the text's, or the API name's (`inferred`).
    groups: Vec<SqlGroup>,
    inferred: bool,
    /// The API name's group, when the text names a statement outside it.
    conflict: Option<SqlGroup>,
    /// The argument node the text is read from (byte range); `None` for a
    /// template whose holes the library binds, an annotation or an
    /// assignment ([`TextArgSite::text`]).
    text: Option<(usize, usize)>,
}

impl Site {
    /// A labelled call of `call` (its API group, `SqlCall::group`) at
    /// `at`, read as `r`. The text's groups win; the API name's group is
    /// used, marked inferred, only when the text names no statement
    /// (computed text, a fragment, a script file), and recorded as the
    /// conflict only when the text's statements have a group and the API
    /// group is not among them. Text naming only ungrouped statements
    /// (`PRAGMA`, `SET`, `EXPLAIN`) has no group and no conflict: the text
    /// is known, so the name is not a fallback, and it does not disagree.
    fn new(
        at: Node,
        library: &'static str,
        callee: String,
        r: Reading,
        api: Option<SqlGroup>,
    ) -> Site {
        let statement = !r.groups.is_empty()
            || r.verbs
                .iter()
                .any(|v| v != FRAGMENT_VERB && v != scripting::SCRIPT_VERB);
        let (groups, inferred, conflict) = match api {
            Some(g) if !statement => (vec![g], true, None),
            Some(g) if !r.groups.is_empty() && !r.groups.contains(&g) => {
                (r.groups, false, Some(g))
            }
            _ => (r.groups, false, None),
        };
        Site {
            byte: at.start_byte(),
            line: at.start_position().row as u32 + 1,
            library,
            callee,
            verbs: r.verbs,
            calls: r.calls,
            dynamic: r.dynamic,
            param: r.param,
            groups,
            inferred,
            conflict,
            text: None,
        }
    }
}

/// What a row makes of a call, if it counts.
fn read_call<'t>(
    cx: &Cx,
    node: Node<'t>,
    library: &str,
    call: &SqlCall,
    tagged: bool,
    own: Option<&[(Option<String>, Node<'t>)]>,
) -> Option<Reading> {
    let site = node.start_byte();
    match call.text {
        SqlText::Template { fragment } => {
            let (b, spliced) = match own {
                Some(a) => (cx.eval(a.first()?.1, site, 0)?, false),
                None => {
                    let Some(t) = template_of(node) else {
                        // A call taking a `FormattableString` (C#).
                        return dotnet_go_php::read_formattable(cx, node, tagged);
                    };
                    // Slick's `#$x` splices text; every other hole is bound.
                    (cx.string_node(t, site), jvm::spliced(t, cx.src))
                }
            };
            let param = spliced && b.param;
            let sql = b.sql();
            if starts_with_statement(&sql) {
                let r = crate::plugins::sql::read_text(&sql);
                Some(Reading::text(r, spliced, param))
            } else if fragment && is_fragment_sql(&sql) {
                Some(Reading::statement(
                    vec![FRAGMENT_VERB.into()],
                    vec![],
                    spliced,
                    param,
                ))
            } else {
                None
            }
        }
        _ if tagged => None,
        SqlText::Arg {
            index,
            keywords,
            fields,
        } => {
            let v = cx.arg(node, own, index, keywords, fields)?;
            // A statement the library prepared is the SQL site, not this call.
            if native::prepared(cx, library, v, site) {
                return None;
            }
            let b = native::adjust(cx, library, call.callee, v, text_value(cx, v, site)?);
            if b.literal_head() {
                let sql = b.sql();
                if !starts_with_statement(&sql) {
                    return dotnet_go_php::procedure_form(cx, node, &b);
                }
                if !native::text_ok(cx.lang, call.callee, &sql, false) {
                    return None;
                }
                let r = crate::plugins::sql::read_text(&sql);
                Some(Reading::text(r, b.holes, b.param))
            } else if cx.is_empty_literal(v, site) {
                // `QueryRow("")` sends no statement, and nothing computes
                // one. A variable that starts empty may be filled later.
                None
            } else if call.computed {
                // A constant named, not written (`Sql.FIND`), is fixed.
                Some(Reading::statement(vec![], vec![], b.holes, b.param))
            } else {
                None
            }
        }
        SqlText::Fragment { index, keywords } => {
            let v = cx.arg(node, own, index, keywords, &[])?;
            let b = text_value(cx, v, site)?;
            let sql = b.sql();
            if !b.literal_head()
                || !is_fragment_sql(&sql)
                || !native::text_ok(cx.lang, call.callee, &sql, true)
                || !dotnet_go_php::fragment_admits(cx, call.callee, &b)
            {
                return None;
            }
            Some(Reading::statement(
                vec![FRAGMENT_VERB.into()],
                vec![],
                b.holes,
                b.param,
            ))
        }
        SqlText::Procedure { index, keywords } => {
            let v = cx.arg(node, own, index, keywords, &[])?;
            let b = text_value(cx, v, site)?;
            if b.holes {
                return Some(Reading::statement(
                    vec!["CALL".into()],
                    vec![],
                    true,
                    b.param,
                ));
            }
            let name = b.text.trim().replace(['"', '[', ']'], "");
            if name.is_empty()
                || !name.chars().all(|c| {
                    c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '#' | '@')
                })
            {
                return None;
            }
            let call = match name.rsplit_once('.') {
                Some((s, p)) => (Some(s.to_string()), p.to_string()),
                None => (None, name),
            };
            Some(Reading::statement(
                vec!["CALL".into()],
                vec![call],
                false,
                false,
            ))
        }
        SqlText::Assigned => dotnet_go_php::read_assigned(cx, node, call),
    }
}

/// What the argument `v` hands over as SQL text: `None` when it is not
/// string-like, or is a variable holding a statement object a SQL library
/// built (`stmt = select(T).where(…)`; `session.execute(stmt)` sends no
/// SQL text of its own: [`Cx::library_statement`]).
fn text_value(cx: &Cx, v: Node, site: usize) -> Option<Built> {
    cx.eval(v, site, 0).filter(|b| !b.call_result)
}

/// A tagged template's text: JS `` tag`…` ``, Scala `sql"…"`.
fn template_of(node: Node) -> Option<Node> {
    registrar::arguments_of(node)
        .filter(|a| a.kind() == "template_string")
        .or_else(|| jvm::template_of(node))
}

struct Reading {
    verbs: Vec<String>,
    calls: Vec<(Option<String>, String)>,
    dynamic: bool,
    param: bool,
    /// The statement groups the text holds.
    groups: Vec<SqlGroup>,
}

impl Reading {
    /// A reading made without the SQL reader (`CALL` of a procedure-name
    /// form, a `FRAGMENT`, computed text): its groups are the verbs'.
    fn statement(
        verbs: Vec<String>,
        calls: Vec<(Option<String>, String)>,
        dynamic: bool,
        param: bool,
    ) -> Self {
        let mut groups: Vec<SqlGroup> = verbs
            .iter()
            .filter(|v| !SQL_CONTEXT_VERBS.contains(&v.as_str()))
            .filter_map(|v| sql_verb_group(v))
            .collect();
        groups.sort();
        groups.dedup();
        Reading {
            verbs,
            calls,
            dynamic,
            param,
            groups,
        }
    }

    /// What the SQL reader made of the text.
    fn text(r: crate::plugins::sql::TextReading, dynamic: bool, param: bool) -> Self {
        Reading {
            verbs: r.verbs,
            calls: r.calls,
            dynamic,
            param,
            groups: r.groups,
        }
    }
}

/// Label every call of `apis` in the file.
pub fn collect(
    tree: &tree_sitter::Tree,
    src: &[u8],
    apis: &[&'static SqlTextApi],
    facts: &mut FileFacts,
) {
    if apis.is_empty() {
        return;
    }
    let libraries = library_names(&facts.imports, apis);
    let sites = walk(
        tree,
        src,
        apis,
        &facts.language,
        &facts.locals,
        &facts.imports,
        &libraries,
        false,
    );
    record(sites, facts);
}

/// One labelled call and where its SQL text is: the sink a taint tracer
/// (`cgg-taint-trace`'s `sql` sinks) checks. The same calls, readings and
/// groups [`collect`] labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextArgSite {
    /// First byte of the call (the `sql-text` view ref's `site_byte`).
    pub byte: usize,
    pub line: u32,
    pub library: &'static str,
    pub callee: String,
    /// Statement groups, canonical order: the text's, or the API name's
    /// (`inferred`).
    pub groups: Vec<SqlGroup>,
    pub inferred: bool,
    pub conflict: Option<SqlGroup>,
    /// Some part of the text is built at run time.
    pub dynamic: bool,
    /// The argument node the text is read from, as a byte range: the
    /// statement (`execute(sql, params)`: `sql`), a fragment, a procedure's
    /// name, or the value of an option field (`query({ text })`). `None`
    /// when no argument carries text built from values: a tagged template
    /// (`` $queryRaw`…${x}` ``), whose holes the library binds as
    /// parameters, an annotation or an assignment. Bound parameters are
    /// never part of it.
    pub text: Option<(usize, usize)>,
}

/// The calls [`collect`] would label in a file of `language`, with the
/// argument each reads its SQL text from. `locals` (`cgg_lang::locals`)
/// decide parameters and may be empty; `imports` are the file's, which
/// gate the libraries and name those whose statement objects are no text
/// (a call handed one is no site: [`Cx::library_statement`]).
pub fn text_arg_sites(
    tree: &tree_sitter::Tree,
    src: &[u8],
    language: &str,
    apis: &[&'static SqlTextApi],
    locals: &[LocalBinding],
    imports: &[ImportRecord],
) -> Vec<TextArgSite> {
    if apis.is_empty() {
        return Vec::new();
    }
    let libraries = library_names(imports, apis);
    walk(tree, src, apis, language, locals, imports, &libraries, true)
        .into_iter()
        .map(|s| TextArgSite {
            byte: s.byte,
            line: s.line,
            library: s.library,
            callee: s.callee,
            groups: s.groups,
            inferred: s.inferred,
            conflict: s.conflict,
            dynamic: s.dynamic,
            text: s.text,
        })
        .collect()
}

/// Every call of `apis` in the file, read; with `text_args`, each with its
/// text argument. `imports` are the file's, `libraries` the names the file's SQL libraries bind
/// ([`library_names`]).
#[allow(clippy::too_many_arguments)]
fn walk(
    tree: &tree_sitter::Tree,
    src: &[u8],
    apis: &[&'static SqlTextApi],
    lang: &str,
    locals: &[LocalBinding],
    imports: &[ImportRecord],
    libraries: &[&str],
    text_args: bool,
) -> Vec<Site> {
    let cx = Cx {
        lang,
        src,
        root: tree.root_node(),
        locals,
        libraries,
    };
    let own_reader = scripting::reads(cx.lang);
    let receivers = receiver::Receivers::new(lang, tree, src, imports, apis);
    // Rows a client import or a marker admits; the others' library is known
    // by its errors only.
    let clients: Vec<&'static SqlTextApi> = {
        let admitted = client_apis_for(lang, imports, src);
        apis.iter()
            .copied()
            .filter(|a| {
                !imports_errors_only(a, imports)
                    || admitted.iter().any(|c| c.library == a.library)
            })
            .collect()
    };
    let mut sites: Vec<Site> = Vec::new();
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        crate::push_named_children(&mut stack, node, &mut cursor);
        if dotnet_go_php::property_site(&cx, node, &clients, &mut sites) {
            continue;
        }
        // `@Query("…")`: the annotated declaration is the host.
        if !own_reader && let Some(s) = jvm::annotation_site(&cx, node, &clients) {
            sites.push(s);
            continue;
        }
        // A language with its own call reader (`scripting`) names the
        // callee, receiver and arguments itself.
        let own = if own_reader {
            match scripting::call(&cx, node, apis) {
                Some(c) => Some(c),
                None => continue,
            }
        } else {
            None
        };
        let interpolator = if own.is_none() {
            jvm::interpolator(node, src)
        } else {
            None
        };
        let construct = match &own {
            Some(c) => c.construct,
            None => {
                // `native` names the call shapes the generic walk does
                // not read (Rust macros, Objective-C messages, …), and
                // `dotnet_go_php` C# constructions and F# applications.
                let (construct, call) =
                    native::site(cx.lang, node).unwrap_or_else(|| {
                        let c = node.kind() == "new_expression"
                            || dotnet_go_php::is_construct(&cx, node);
                        (
                            c,
                            c || interpolator.is_some()
                                || is_call(node)
                                || jvm::is_command(cx.lang, node)
                                || dotnet_go_php::is_call(&cx, node),
                        )
                    });
                if !call {
                    continue;
                }
                construct
            }
        };
        let Some((last, receiver)) = (match &own {
            Some(c) => Some((c.callee.as_str(), Cow::Borrowed(c.receiver.as_str()))),
            None => interpolator.map(|i| (i, Cow::Borrowed(""))).or_else(|| {
                dotnet_go_php::callee_parts(&cx, node).or_else(|| {
                    native::callee_parts(cx.lang, node, src)
                        .unwrap_or_else(|| callee_parts(node, src))
                        .map(|(l, r)| (l, Cow::Borrowed(r)))
                })
            }),
        }) else {
            continue;
        };
        if last.is_empty() {
            continue;
        }
        if !apis
            .iter()
            .any(|a| a.calls.iter().any(|c| c.callee == last))
        {
            continue;
        }
        let tagged = match &own {
            Some(c) => c.tagged,
            None => {
                interpolator.is_some()
                    || registrar::arguments_of(node)
                        .is_some_and(|a| a.kind() == "template_string")
            }
        };
        let own_args = own.as_ref().map(|c| c.args.as_slice());
        let mut rows: Vec<(&'static SqlTextApi, &SqlCall)> = apis
            .iter()
            .flat_map(|api| api.calls.iter().map(move |call| (*api, call)))
            .filter(|(api, call)| {
                call.callee == last
                    && shape_admits(call.shape, &receiver, tagged, construct)
                    && !jvm::static_receiver(api, call, &receiver)
                    && native::admits(cx.lang, api.library, call.callee, node, src)
            })
            .collect();
        narrow_to_receiver(
            &receivers,
            &clients,
            if receiver.is_empty() { last } else { &receiver },
            node.start_byte(),
            &mut rows,
        );
        for (api, call) in rows {
            let reading = match &own {
                // A script file the client runs (`psql -f f.sql`).
                Some(c) if c.script_file => Some(Reading::statement(
                    vec![scripting::SCRIPT_VERB.into()],
                    vec![],
                    false,
                    false,
                )),
                _ => read_call(&cx, node, api.library, call, tagged, own_args).map(
                    |mut r| {
                        if jvm::gstring_binds(api, cx.lang, node, src) {
                            r.dynamic = false;
                            r.param = false;
                        }
                        r
                    },
                ),
            };
            if let Some(r) = reading {
                let at = own.as_ref().map_or_else(
                    || jvm::groovy_site(cx.lang, node).unwrap_or(node),
                    |c| c.site,
                );
                let callee = own
                    .as_ref()
                    .and_then(|c| c.claim.clone())
                    .unwrap_or_else(|| call.callee.to_string());
                let mut site = Site::new(at, api.library, callee, r, call.group);
                if text_args {
                    site.text = text_arg(&cx, node, call, tagged, own_args);
                }
                sites.push(site);
                break;
            }
        }
    }
    sites.sort_by_key(|s| s.byte);
    sites
}

/// Leave the rows of the libraries the call's receiver can belong to. A row
/// outside `clients` (its library known by an error import alone) stays only
/// for a driver's own object; when several libraries are left, the one the
/// receiver traces to, if the file says ([`receiver`]).
fn narrow_to_receiver(
    receivers: &receiver::Receivers,
    clients: &[&'static SqlTextApi],
    written: &str,
    at: usize,
    rows: &mut Vec<(&'static SqlTextApi, &SqlCall)>,
) {
    let is_client = |a: &SqlTextApi| clients.iter().any(|c| std::ptr::eq(*c, a));
    if rows.iter().any(|(a, _)| !is_client(a)) && !receivers.is_driver_object(written, at)
    {
        rows.retain(|(a, _)| is_client(a));
    }
    let Some(first) = rows.first().map(|(a, _)| a.library) else {
        return;
    };
    if rows.iter().all(|(a, _)| a.library == first) {
        return;
    }
    let of = receivers.libraries(written, at);
    if rows.iter().any(|(a, _)| of.contains(&a.library)) {
        rows.retain(|(a, _)| of.contains(&a.library));
    }
}

/// The argument node a row read its text from ([`TextArgSite::text`]).
fn text_arg<'t>(
    cx: &Cx,
    node: Node<'t>,
    call: &SqlCall,
    tagged: bool,
    own: Option<&[(Option<String>, Node<'t>)]>,
) -> Option<(usize, usize)> {
    if tagged {
        return None;
    }
    let v = match call.text {
        SqlText::Arg {
            index,
            keywords,
            fields,
        } => cx.arg(node, own, index, keywords, fields),
        SqlText::Fragment { index, keywords }
        | SqlText::Procedure { index, keywords } => {
            cx.arg(node, own, index, keywords, &[])
        }
        SqlText::Template { .. } | SqlText::Assigned => None,
    }?;
    Some((v.start_byte(), v.end_byte()))
}

/// The names an import of one of `apis`' libraries binds: `sa` of
/// `import sqlalchemy as sa`, `select` of `from sqlalchemy import select`.
fn library_names<'i>(
    imports: &'i [ImportRecord],
    apis: &[&'static SqlTextApi],
) -> Vec<&'i str> {
    let mut libraries: Vec<&'i str> = imports
        .iter()
        .filter(|i| {
            apis.iter()
                .any(|a| a.detect.iter().any(|p| import_matches(&i.path, p)))
        })
        .flat_map(|i| {
            // The alias holds the names bound: `sa`, or a list such as
            // `select, text as t` (a Python `from` import, a JS named
            // import) or `* as db`; none binds the module's last segment.
            let names: Vec<&str> = if i.alias.trim().is_empty() {
                vec![
                    i.path
                        .trim()
                        .trim_matches(['"', '\'', '`'])
                        .rsplit(['.', '/', ':'])
                        .next()
                        .unwrap_or(""),
                ]
            } else {
                i.alias
                    .split(',')
                    .map(|item| {
                        let item = item.trim().trim_matches(['{', '}', '(', ')', ' ']);
                        item.rsplit(" as ").next().unwrap_or(item).trim()
                    })
                    .collect()
            };
            names
                .into_iter()
                .filter(|n| !n.is_empty() && *n != "*" && is_plain_name(n))
        })
        .collect();
    libraries.sort_unstable();
    libraries.dedup();
    libraries
}

/// Attributes and view refs of the labelled calls.
fn record(sites: Vec<Site>, facts: &mut FileFacts) {
    for s in sites {
        let mut detail = format!("call={}", s.callee);
        for v in &s.verbs {
            detail.push_str("\nverb=");
            detail.push_str(v);
        }
        for (schema, name) in &s.calls {
            detail.push_str("\nproc=");
            if let Some(sc) = schema {
                detail.push_str(sc);
                detail.push('.');
            }
            detail.push_str(name);
            let mut d = format!("host={}", s.library);
            if let Some(sc) = schema {
                d = format!("schema={sc}\n{d}");
            }
            facts.view_refs.push(ViewRef {
                kind: CALL_KIND.into(),
                name: name.clone(),
                site_line: s.line,
                site_byte: s.byte as u32,
                detail: d,
            });
        }
        if s.dynamic {
            detail.push_str(if s.param {
                "\ndynamic=parameter"
            } else {
                "\ndynamic=1"
            });
        }
        for g in &s.groups {
            detail.push_str("\ngroup=");
            detail.push_str(g.slug());
        }
        if s.inferred {
            detail.push_str("\ninferred=1");
        }
        if let Some(g) = s.conflict {
            detail.push_str("\nconflict=");
            detail.push_str(g.slug());
        }
        facts.view_refs.push(ViewRef {
            kind: TEXT_KIND.into(),
            name: s.library.to_string(),
            site_line: s.line,
            site_byte: s.byte as u32,
            detail,
        });
        let mut attrs = vec![format!("{ATTR_PREFIX}{}", s.library)];
        if s.dynamic {
            attrs.push(DYNAMIC_ATTR.into());
            if s.param {
                attrs.push(DYNAMIC_PARAM_ATTR.into());
            }
        }
        attrs.extend(s.groups.iter().map(|g| group_attr(*g, s.inferred)));
        mark(facts, s.byte, attrs);
    }
    settle_inferred(facts);
}

/// A definition carrying both `sql-<g>` and `sql-<g>:api` keeps only the
/// label read off the text.
fn settle_inferred(facts: &mut FileFacts) {
    for d in &mut facts.definitions {
        if !d.attributes.iter().any(|a| a.ends_with(INFERRED_SUFFIX)) {
            continue;
        }
        let plain: Vec<String> = d
            .attributes
            .iter()
            .filter(|a| a.starts_with(GROUP_ATTR_PREFIX) && is_label(a))
            .filter(|a| !a.ends_with(INFERRED_SUFFIX))
            .map(|a| format!("{a}{INFERRED_SUFFIX}"))
            .collect();
        d.attributes.retain(|a| !plain.contains(a));
    }
}

/// Put `attrs` on the innermost definition holding `byte`.
pub fn mark(facts: &mut FileFacts, byte: usize, attrs: Vec<String>) {
    if let Some(d) = facts
        .definitions
        .iter_mut()
        .filter(|d| (d.start_byte as usize) <= byte && byte < d.end_byte as usize)
        .min_by_key(|d| d.end_byte - d.start_byte)
    {
        for a in attrs {
            if !d.attributes.contains(&a) {
                d.attributes.push(a);
            }
        }
    }
}

/// One `sql-text` view ref, read back (`--externals`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextSite {
    pub library: String,
    pub callee: String,
    pub verbs: Vec<String>,
    pub procedures: Vec<String>,
    pub dynamic: bool,
    pub parameter: bool,
    /// Statement groups, canonical order.
    pub groups: Vec<SqlGroup>,
    /// The groups came from the API function's name, not the text.
    pub inferred: bool,
    /// The API name's group, which the text overrode.
    pub conflict: Option<SqlGroup>,
}

/// Read a `sql-text` view ref.
pub fn parse_site(v: &ViewRef) -> TextSite {
    let mut s = TextSite {
        library: v.name.clone(),
        ..Default::default()
    };
    for line in v.detail.lines() {
        match line.split_once('=') {
            Some(("call", c)) => s.callee = c.to_string(),
            Some(("verb", c)) => s.verbs.push(c.to_string()),
            Some(("proc", c)) => s.procedures.push(c.to_string()),
            Some(("dynamic", c)) => {
                s.dynamic = true;
                s.parameter = c == "parameter";
            }
            Some(("group", c)) => s.groups.extend(SqlGroup::from_slug(c)),
            Some(("inferred", _)) => s.inferred = true,
            Some(("conflict", c)) => s.conflict = SqlGroup::from_slug(c),
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statement_keywords_and_prose() {
        assert!(starts_with_statement("SELECT * FROM t"));
        assert!(starts_with_statement("  -- note\n select 1"));
        assert!(starts_with_statement("insert into t values (?)"));
        assert!(starts_with_statement("PRAGMA journal_mode=WAL"));
        assert!(starts_with_statement("{call p(?)}"));
        assert!(!starts_with_statement("Select a file to upload."));
        assert!(!starts_with_statement("Show me the money"));
        assert!(!starts_with_statement("hello world"));
        assert!(!starts_with_statement("x"));
        assert!(starts_with_statement("SHOW TABLES"));
    }

    /// The text argument of each labelled call: the statement, never the
    /// bound parameters; a call handed a variable holding a library's
    /// statement object is no site at all, as in the default labels.
    #[test]
    fn text_arg_sites_point_at_the_statement() {
        let src = "import sqlite3\n\
                   def f(cur, q, rows):\n    \
                   cur.execute(\"DELETE FROM t WHERE id = \" + q, (1,))\n    \
                   cur.executemany(q, rows)\n    \
                   stmt = build(q)\n    \
                   cur.execute(stmt)\n    \
                   obj = sqlite3.Row(q).keys()\n    \
                   cur.execute(obj)\n    \
                   sql = \"SELECT {} FROM t\".format(q)\n    \
                   cur.execute(sql)\n";
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let apis: Vec<&'static SqlTextApi> = sql_text_apis("python")
            .filter(|a| a.library == "sqlite3")
            .collect();
        let imports = [ImportRecord {
            kind: "import".into(),
            path: "sqlite3".into(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
            scope: None,
        }];
        let sites = text_arg_sites(&tree, src.as_bytes(), "python", &apis, &[], &imports);
        let texts: Vec<(u32, Option<&str>, Vec<SqlGroup>, bool)> = sites
            .iter()
            .map(|s| {
                (
                    s.line,
                    s.text.map(|(a, b)| &src[a..b]),
                    s.groups.clone(),
                    s.inferred,
                )
            })
            .collect();
        assert_eq!(
            texts,
            vec![
                (
                    3,
                    Some("\"DELETE FROM t WHERE id = \" + q"),
                    vec![SqlGroup::Write],
                    false
                ),
                (4, Some("q"), vec![SqlGroup::Write], true),
                (6, Some("stmt"), vec![], false),
                (10, Some("sql"), vec![SqlGroup::Read], false),
            ]
        );
    }

    #[test]
    fn quotes_are_stripped() {
        assert_eq!(strip_quotes("f\"SELECT {x}\""), "SELECT {x}");
        assert_eq!(strip_quotes("'''\nSELECT 1\n'''"), "\nSELECT 1\n");
        assert_eq!(strip_quotes("`SELECT 1`"), "SELECT 1");
    }
}
