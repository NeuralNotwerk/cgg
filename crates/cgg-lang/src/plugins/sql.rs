//! Procedural SQL: stored procedures, functions and triggers of Db2 SQL
//! PL, PL/pgSQL, T-SQL and MySQL, read off one dialect-agnostic token
//! grammar (`vendor/sqlproc`).
//!
//! - **Definitions**: `CREATE [OR REPLACE | OR ALTER] PROCEDURE | PROC |
//!   FUNCTION | TRIGGER name` (and T-SQL `ALTER PROCEDURE`). A body is a
//!   balanced `BEGIN … END` block, a dollar-quoted PL/pgSQL body
//!   (`$$ … $$`, `$tag$ … $tag$`), or, with neither, runs to the next
//!   statement terminator `@`, T-SQL `GO` line, next `CREATE`/`ALTER` or
//!   the end of the file.
//! - **Calls**: `CALL p(…)`, T-SQL `EXEC[UTE] [@rc =] p`, PL/pgSQL
//!   `PERFORM f(…)`, and function invocations `f(…)` that are not SQL
//!   keywords or types, nor a table or column list (`INSERT INTO t (…)`).
//!   Builtin functions resolve as stdlib (`stdlib/sql.txt`).
//! - **Attributes**: `dynamic-sql` on a body that runs a statement built
//!   at run time (`EXECUTE IMMEDIATE`, `PREPARE … FROM`, `EXEC(@sql)`,
//!   `sp_executesql`, PL/pgSQL `EXECUTE`), `dynamic-sql:parameter` when
//!   that statement's variable is assigned from a concatenation naming a
//!   parameter, `admin-command` for `SYSPROC.ADMIN_CMD`, and
//!   `shell-command` for `xp_cmdshell`. A trigger carries `trigger`.
//!
//! Unquoted names are recorded as written; a call that matches a same-file
//! definition only ignoring case is rewritten to the definition's spelling.

use std::collections::HashSet;
use std::path::Path;

use cgg_core::{DefRecord, DefVariant, FileFacts, RefRecord, ids::FileId};
use tree_sitter::Tree;
use tree_sitter_language::LanguageFn;

use crate::LanguagePlugin;

unsafe extern "C" {
    fn tree_sitter_sqlproc() -> *const ();
}
/// Raw binding to the vendored SQL token grammar's C entry point.
const SQL_LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_sqlproc) };

#[derive(Debug)]
pub struct SqlPlugin;

impl LanguagePlugin for SqlPlugin {
    fn id(&self) -> &'static str {
        "sql"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".sql", ".db2", ".sqlsp"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        SQL_LANGUAGE.into()
    }
    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "sql");
        let toks = tokens(tree, source);
        extract_tokens(&toks, source, &mut facts);
        facts
    }
}

#[derive(Clone, Debug)]
struct Tok<'a> {
    kind: Kind,
    text: &'a str,
    start: u32,
    end: u32,
    line: u32,
    /// The first token on its line.
    line_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Str,
    Num,
    Punct,
}

impl Tok<'_> {
    fn is(&self, kw: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(kw)
    }
    fn punct(&self, p: &str) -> bool {
        self.kind == Kind::Punct && self.text == p
    }
    /// An identifier: a word or a quoted identifier, unquoted.
    fn ident(&self) -> Option<&str> {
        match self.kind {
            Kind::Word => Some(self.text),
            Kind::Quoted => Some(&self.text[1..self.text.len() - 1]),
            _ => None,
        }
    }
    /// A PL/pgSQL dollar quote: `$$`, `$body$`.
    fn dollar_quote(&self) -> bool {
        self.kind == Kind::Word
            && self.text.len() >= 2
            && self.text.starts_with('$')
            && self.text.ends_with('$')
    }
}

fn tokens<'a>(tree: &Tree, source: &'a [u8]) -> Vec<Tok<'a>> {
    let root = tree.root_node();
    let mut out = Vec::new();
    let mut last_row = usize::MAX;
    let mut c = root.walk();
    for n in root.children(&mut c) {
        let kind = match n.kind() {
            "word" => Kind::Word,
            "quoted_identifier" => Kind::Quoted,
            "string" => Kind::Str,
            "number" => Kind::Num,
            "punct" => Kind::Punct,
            _ => continue, // comments, errors
        };
        let row = n.start_position().row;
        let text =
            std::str::from_utf8(&source[n.start_byte()..n.end_byte()]).unwrap_or("");
        out.push(Tok {
            kind,
            text,
            start: n.start_byte() as u32,
            end: n.end_byte() as u32,
            line: row as u32 + 1,
            line_start: row != last_row,
        });
        last_row = n.end_position().row;
    }
    out
}

/// Words that may precede `(` without being a call.
const NOT_CALLEES: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "AS",
    "ATOMIC",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASE",
    "CHECK",
    "CURSOR",
    "DEFAULT",
    "DO",
    "ELSE",
    "ELSEIF",
    "ELSIF",
    "END",
    "EXISTS",
    "FOR",
    "FROM",
    "GROUP",
    "HAVING",
    "IF",
    "IN",
    "INOUT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "LIKE",
    "NOT",
    "OF",
    "ON",
    "OR",
    "ORDER",
    "OUT",
    "OVER",
    "PARTITION",
    "PRIMARY",
    "RETURN",
    "RETURNS",
    "SELECT",
    "SET",
    "SOME",
    "TABLE",
    "THEN",
    "UNION",
    "UNIQUE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WHILE",
    "WITH",
    "UNTIL",
    "EXCEPT",
    "INTERSECT",
    "LATERAL",
    "FOREIGN",
    "REFERENCES",
    "INCLUDE",
    "OUTPUT",
    "MERGE",
    "OPTION",
    "TOP",
    "PIVOT",
    "UNPIVOT",
    "CONTAINS",
    "FREETEXT",
    "WITHIN",
    "FILTER",
    "ROWS",
    "RANGE",
    "INDEX",
    "UPDATE",
    "DELETE",
    "INSERT",
    "TRIGGER",
    "VIEW",
    "PROCEDURE",
    "FUNCTION",
    "PROC",
    "TYPE",
    "CONSTRAINT",
    "RECURSIVE",
    "SIGNAL",
    "RESIGNAL",
    "DECLARE",
    "LOOP",
    "REPEAT",
    "ARRAY",
    "ROW",
    "MULTISET",
    "NEXT",
    "LIMIT",
    "OFFSET",
    "FETCH",
    "CLUSTERED",
    "NONCLUSTERED",
    "WINDOW",
    "QUALIFY",
    "MATCHED",
    "SOURCE",
    "TARGET",
    "TABLESAMPLE",
    "COLUMNS",
    "IDENTITY",
    "PERIOD",
    "SYSTEM_TIME",
    "SYSTEM_VERSIONING",
    "HISTORY_TABLE",
    "DATA_COMPRESSION",
    "FILLFACTOR",
    "PAD_INDEX",
    "MAXDOP",
    "RAISERROR",
    "THROW",
    "PRINT",
    "GRANT",
    "REVOKE",
    "ROOT",
    "PATH",
];

/// Type names: `VARCHAR(10)` declares, never calls.
const TYPES: &[&str] = &[
    "BIGINT",
    "BINARY",
    "BIT",
    "BLOB",
    "BOOLEAN",
    "CHAR",
    "CHARACTER",
    "CLOB",
    "DATE",
    "DATETIME",
    "DATETIME2",
    "DATETIMEOFFSET",
    "DBCLOB",
    "DEC",
    "DECIMAL",
    "DECFLOAT",
    "DOUBLE",
    "FLOAT",
    "GRAPHIC",
    "INT",
    "INTEGER",
    "MONEY",
    "NCHAR",
    "NUMBER",
    "NUMERIC",
    "NVARCHAR",
    "REAL",
    "SMALLINT",
    "TIME",
    "TIMESTAMP",
    "TINYINT",
    "VARBINARY",
    "VARCHAR",
    "VARCHAR2",
    "VARGRAPHIC",
    "XML",
    "TEXT",
    "NTEXT",
    "IMAGE",
    "UNIQUEIDENTIFIER",
    "SMALLDATETIME",
    "SMALLMONEY",
    "GEOGRAPHY",
    "GEOMETRY",
    "HIERARCHYID",
    "SQL_VARIANT",
    "ROWVERSION",
    "SERIAL",
    "BIGSERIAL",
    "BYTEA",
    "JSON",
    "JSONB",
    "UUID",
    "INTERVAL",
    "VARYING",
    "PRECISION",
    "TIMESTAMPTZ",
    "TIMETZ",
    "CITEXT",
    "INET",
    "CIDR",
    "MEDIUMINT",
    "MEDIUMTEXT",
    "LONGTEXT",
    "TINYTEXT",
    "ENUM",
    "VECTOR",
    "BINARY_DOUBLE",
    "BINARY_FLOAT",
    "NVARCHAR2",
    "RAW",
];

/// Tokens before `(` that make it a table or column list.
const TABLE_CONTEXT: &[&str] = &[
    "INTO",
    "INSERT",
    "TABLE",
    "VIEW",
    "INDEX",
    "ON",
    "REFERENCES",
    "UPDATE",
    "KEY",
    "TYPE",
    "MERGE",
    "CONSTRAINT",
    "COPY",
    "EXISTS",
    "AS",
    "EXEC",
    "EXECUTE",
    "CALL",
    "PERFORM",
    "PROCEDURE",
    "FUNCTION",
    "PROC",
    "TRIGGER",
    "CURSOR",
];

/// Table hints T-SQL writes in parentheses right after a table's name
/// (`FROM orders (NOLOCK)`): the name before them is a table.
const TABLE_HINTS: &[&str] = &[
    "FORCESEEK",
    "HOLDLOCK",
    "INDEX",
    "NOLOCK",
    "NOWAIT",
    "PAGLOCK",
    "READCOMMITTED",
    "READPAST",
    "READUNCOMMITTED",
    "REPEATABLEREAD",
    "ROWLOCK",
    "SERIALIZABLE",
    "TABLOCK",
    "TABLOCKX",
    "UPDLOCK",
    "XLOCK",
];

/// Whether the name before the `(` at token `open`, written after `before`,
/// names a table, an alias or a routine it does not run.
fn names_no_call(toks: &[Tok<'_>], before: &Tok<'_>, open: usize) -> bool {
    // `unnest(a) t(x, y)`: an alias with its columns.
    if before.punct(")") || before.is("ORDINALITY") {
        return true;
    }
    if before.is("FROM") || before.is("JOIN") {
        return toks
            .get(open + 1)
            .is_some_and(|h| TABLE_HINTS.iter().any(|w| h.is(w)));
    }
    // `JOIN t ON f(t.x) = 1` calls; `CREATE INDEX i ON t (x)` lists columns.
    if before.is("ON") {
        return !after_parens(toks, open)
            .and_then(|k| toks.get(k))
            .is_some_and(|n| {
                ["=", "<", ">", "!", "+", "-", "*", "/", "|"]
                    .iter()
                    .any(|p| n.punct(p))
                    || ["AND", "OR", "IS", "IN", "LIKE", "BETWEEN", "NOT"]
                        .iter()
                        .any(|w| n.is(w))
            });
    }
    if TABLE_CONTEXT.iter().any(|w| before.is(w)) {
        return true;
    }
    // `WITH t (x) AS (SELECT …), u (y) AS (…)`: a common table expression.
    (before.is("WITH") || before.is("RECURSIVE") || before.punct(","))
        && after_parens(toks, open).is_some_and(|mut k| {
            if !toks.get(k).is_some_and(|t| t.is("AS")) {
                return false;
            }
            k += 1;
            while toks
                .get(k)
                .is_some_and(|t| t.is("NOT") || t.is("MATERIALIZED"))
            {
                k += 1;
            }
            toks.get(k).is_some_and(|t| t.punct("("))
                && toks.get(k + 1).is_some_and(|t| {
                    t.punct("(")
                        || [
                            "SELECT", "WITH", "VALUES", "INSERT", "UPDATE", "DELETE",
                            "MERGE",
                        ]
                        .iter()
                        .any(|w| t.is(w))
                })
        })
}

/// The token index after the parentheses opening at token `k`; `None` when
/// a `;` cuts them.
fn after_parens(toks: &[Tok<'_>], k: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, t) in toks.iter().enumerate().skip(k).take(4096) {
        if t.punct(";") {
            return None;
        } else if t.punct("(") {
            depth += 1;
        } else if t.punct(")") {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}

struct Def {
    rec: DefRecord,
    params: Vec<String>,
}

fn extract_tokens(toks: &[Tok<'_>], source: &[u8], facts: &mut FileFacts) {
    let mut defs: Vec<Def> = Vec::new();
    // T-SQL: a `GO` line ends each batch, and a routine runs to its end.
    let batches = toks.iter().any(|t| t.line_start && t.is("GO"));
    // Bodies, as token index ranges, so calls are attributed by byte.
    let mut i = 0;
    while i < toks.len() {
        if let Some((def, next)) = definition(toks, i, source, batches) {
            defs.push(def);
            i = next;
        } else {
            i += 1;
        }
    }
    let not_callee: HashSet<&str> = NOT_CALLEES.iter().chain(TYPES).copied().collect();
    let upper = |s: &str| s.to_ascii_uppercase();
    let mut refs: Vec<RefRecord> = Vec::new();
    // (callable index, attribute)
    let mut attrs: Vec<(usize, String)> = Vec::new();
    let owner_of = |byte: u32| {
        defs.iter()
            .enumerate()
            .filter(|(_, d)| d.rec.start_byte <= byte && byte < d.rec.end_byte)
            .min_by_key(|(_, d)| d.rec.end_byte - d.rec.start_byte)
            .map(|(k, _)| k)
    };
    // Definition header names, never calls.
    let def_name_bytes: HashSet<u32> = def_name_sites(toks);
    // Prepared statement names: `EXECUTE s1` runs one, it calls nothing.
    let prepared: HashSet<String> = toks
        .windows(3)
        .filter(|w| w[0].is("PREPARE") && w[2].is("FROM"))
        .filter_map(|w| w[1].ident().map(str::to_ascii_uppercase))
        .collect();
    for (k, t) in toks.iter().enumerate() {
        // `CALL p(…)`, `PERFORM f(…)`.
        if t.is("CALL") || t.is("PERFORM") {
            if let Some((name, at)) = dotted_name(toks, k + 1) {
                if t.is("CALL")
                    && toks[at]
                        .ident()
                        .is_some_and(|n| n.eq_ignore_ascii_case("ADMIN_CMD"))
                    && let Some(o) = owner_of(t.start)
                {
                    attrs.push((o, "admin-command".into()));
                }
                refs.push(RefRecord {
                    arity: argument_count(toks, at + 1),
                    ..call(&name, t.line, toks[at].start)
                });
            }
            continue;
        }
        // T-SQL `EXEC[UTE] [@rc =] p`, dynamic forms, `EXECUTE IMMEDIATE`.
        if t.is("EXEC") || t.is("EXECUTE") {
            let mut j = k + 1;
            let Some(n) = toks.get(j) else { continue };
            let in_dollar = owner_of(t.start)
                .is_some_and(|d| defs[d].rec.attributes.iter().any(|a| a == "plpgsql"));
            let dynamic = |attrs: &mut Vec<(usize, String)>, var: Option<&str>| {
                if let Some(o) = owner_of(t.start) {
                    attrs.push((o, "dynamic-sql".into()));
                    if let Some(v) = var
                        && built_from_parameter(toks, &defs[o], v)
                    {
                        attrs.push((o, "dynamic-sql:parameter".into()));
                    }
                }
            };
            // `EXECUTE AS OWNER` / `EXECUTE AS USER = …`: a security
            // context, not a call; `GRANT EXECUTE ON p`: a privilege.
            if n.is("AS") || n.is("ON") {
                continue;
            }
            // A trigger's `EXECUTE FUNCTION f()` (PostgreSQL; `EXECUTE
            // PROCEDURE` in older versions, and Informix's own call form).
            if n.is("FUNCTION") || n.is("PROCEDURE") {
                if let Some((name, at)) = dotted_name(toks, j + 1) {
                    refs.push(call(&name, toks[at].line, toks[at].start));
                }
                continue;
            }
            if n.is("IMMEDIATE") {
                let var = toks.get(j + 1).and_then(|t| t.ident());
                dynamic(&mut attrs, var);
                continue;
            }
            if in_dollar || n.punct("(") || n.kind == Kind::Str {
                let var = if n.punct("(") {
                    toks.get(j + 1).and_then(|t| t.ident())
                } else {
                    n.ident()
                };
                dynamic(&mut attrs, var);
                continue;
            }
            // `@rc =`.
            if n.kind == Kind::Word
                && n.text.starts_with('@')
                && toks.get(j + 1).is_some_and(|t| t.punct("="))
            {
                j += 2;
            }
            if n.ident()
                .is_some_and(|x| prepared.contains(&x.to_ascii_uppercase()))
            {
                continue;
            }
            let Some((name, at)) = dotted_name(toks, j) else {
                continue;
            };
            let last = name.rsplit('.').next().unwrap_or(&name);
            if last.starts_with('@') {
                // `EXEC @proc_name`: the procedure is a variable.
                dynamic(&mut attrs, None);
                continue;
            }
            if last.eq_ignore_ascii_case("sp_executesql") {
                let var = toks.get(at + 1).and_then(|t| t.ident());
                dynamic(&mut attrs, var);
                continue;
            }
            if last.eq_ignore_ascii_case("xp_cmdshell")
                && let Some(o) = owner_of(t.start)
            {
                attrs.push((o, "shell-command".into()));
            }
            refs.push(call(&name, toks[at].line, toks[at].start));
            continue;
        }
        // Db2 `PREPARE s1 FROM stmt`.
        if t.is("PREPARE")
            && toks.get(k + 2).is_some_and(|f| f.is("FROM"))
            && let Some(o) = owner_of(t.start)
        {
            attrs.push((o, "dynamic-sql".into()));
            if let Some(v) = toks.get(k + 3).and_then(|t| t.ident())
                && built_from_parameter(toks, &defs[o], v)
            {
                attrs.push((o, "dynamic-sql:parameter".into()));
            }
            continue;
        }
        // `f(…)`.
        if !(t.kind == Kind::Word || t.kind == Kind::Quoted)
            || !toks.get(k + 1).is_some_and(|n| n.punct("("))
        {
            continue;
        }
        if def_name_bytes.contains(&t.start) {
            continue;
        }
        // Part of a dotted name: only its last segment calls.
        if toks.get(k + 1).is_some_and(|n| n.punct(".")) {
            continue;
        }
        let mut head = k;
        while head >= 2 && toks[head - 1].punct(".") && toks[head - 2].ident().is_some() {
            head -= 2;
        }
        let before = head.checked_sub(1).map(|p| &toks[p]);
        // `geography::STGeomFromWKB(…)`: a CLR type's static method.
        if before.is_some_and(|b| b.punct(":")) {
            continue;
        }
        let Some(simple) = t.ident() else { continue };
        // A schema before it makes a type's or keyword's name a routine's
        // (`app.date(x)`).
        if t.kind == Kind::Word
            && (head == k && not_callee.contains(upper(simple).as_str())
                || simple.starts_with('@')
                || simple.starts_with('$')
                || simple.starts_with('#'))
        {
            continue;
        }
        if before.is_some_and(|b| names_no_call(toks, b, k + 1)) {
            continue;
        }
        let name: Vec<&str> = (head..=k)
            .step_by(2)
            .filter_map(|x| toks[x].ident())
            .collect();
        refs.push(RefRecord {
            arity: argument_count(toks, k + 1),
            ..call(&name.join("."), t.line, t.start)
        });
        if name.len() > 1
            && name
                .last()
                .is_some_and(|n| n.eq_ignore_ascii_case("ADMIN_CMD"))
            && let Some(o) = owner_of(t.start)
        {
            attrs.push((o, "admin-command".into()));
        }
    }
    for (o, a) in attrs {
        if !defs[o].rec.attributes.contains(&a) {
            defs[o].rec.attributes.push(a);
        }
    }
    // A call spelled differently from its same-file definition.
    let spelled: Vec<String> = defs.iter().map(|d| d.rec.simple_name.clone()).collect();
    for r in &mut refs {
        if !spelled.contains(&r.name)
            && let Some(s) = spelled.iter().find(|s| s.eq_ignore_ascii_case(&r.name))
        {
            r.name = s.clone();
        }
    }
    for d in defs {
        let mut rec = d.rec;
        rec.attributes.retain(|a| a != "plpgsql");
        facts.definitions.push(rec);
    }
    facts.references = refs;
}

/// Across the run: a call whose name no definition spells exactly but
/// exactly one spelling matches ignoring case takes that spelling.
pub fn settle_case(facts: &mut [&mut FileFacts]) {
    use std::collections::HashMap;
    let mut spellings: HashMap<String, Vec<String>> = HashMap::new();
    for f in facts.iter() {
        for d in &f.definitions {
            let v = spellings
                .entry(d.simple_name.to_ascii_uppercase())
                .or_default();
            if !v.contains(&d.simple_name) {
                v.push(d.simple_name.clone());
            }
        }
    }
    for f in facts.iter_mut() {
        for r in &mut f.references {
            if let Some(v) = spellings.get(&r.name.to_ascii_uppercase())
                && v.len() == 1
                && v[0] != r.name
            {
                r.name = v[0].clone();
            }
        }
    }
}

/// `schema.name` from token `k`, with the index of its last segment.
fn dotted_name(toks: &[Tok<'_>], k: usize) -> Option<(String, usize)> {
    let first = toks.get(k)?.ident()?;
    let mut parts = vec![first.to_string()];
    let mut at = k;
    while toks.get(at + 1).is_some_and(|t| t.punct("."))
        && let Some(n) = toks.get(at + 2).and_then(|t| t.ident())
    {
        parts.push(n.to_string());
        at += 2;
    }
    Some((parts.join("."), at))
}

/// The arguments written in the parentheses at token `k`: `None` when there
/// are none to read.
fn argument_count(toks: &[Tok<'_>], k: usize) -> Option<u32> {
    Some(parenthesized(toks, k)?.len() as u32)
}

/// The comma-separated items of the parenthesized list opening at token
/// `k`, each as its tokens. `()` holds none; a list a `;` cuts or longer
/// than any routine takes is not read.
fn parenthesized<'t, 'a>(toks: &'t [Tok<'a>], k: usize) -> Option<Vec<&'t [Tok<'a>]>> {
    if !toks.get(k)?.punct("(") {
        return None;
    }
    let mut items = Vec::new();
    let mut depth = 0;
    let mut from = k + 1;
    for (i, t) in toks.iter().enumerate().skip(k).take(4096) {
        if t.punct(";") {
            return None;
        } else if t.punct("(") {
            depth += 1;
        } else if t.punct(")") {
            depth -= 1;
            if depth == 0 {
                if i > from || !items.is_empty() {
                    items.push(&toks[from..i]);
                }
                return Some(items);
            }
        } else if t.punct(",") && depth == 1 {
            items.push(&toks[from..i]);
            from = i + 1;
        }
    }
    None
}

/// A routine's parameter list as `DefRecord::declared_signature` holds it:
/// `f(a int, b text=, c int...)`. A default and an `OUT` parameter (which a
/// `CALL` passes and a function call does not) may be left out.
fn declared_signature(toks: &[Tok<'_>], name: &str, k: usize) -> String {
    let Some(items) = parenthesized(toks, k) else {
        return String::new();
    };
    let params: Vec<String> = items
        .iter()
        .map(|p| {
            let default = p.iter().position(|t| t.is("DEFAULT") || t.punct("="));
            let mut s = p[..default.unwrap_or(p.len())]
                .iter()
                .map(|t| t.text.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(" ");
            let out = p.iter().take(2).any(|t| t.is("OUT") || t.is("OUTPUT"))
                || p.last().is_some_and(|t| t.is("OUT") || t.is("OUTPUT"));
            if p.first().is_some_and(|t| t.is("VARIADIC")) {
                s.push_str("...");
            } else if default.is_some() || out {
                s.push('=');
            }
            s
        })
        .collect();
    format!("{name}({})", params.join(", "))
}

/// Schemas whose procedures and functions ship with the database.
const SYSTEM_SCHEMAS: &[&str] = &[
    "sys",
    "dbo",
    "master.dbo",
    "msdb.dbo",
    "master.sys",
    "SYSPROC",
    "SYSIBM",
    "SYSFUN",
    "SYSIBMADM",
    "pg_catalog",
    "information_schema",
];

fn call(name: &str, line: u32, byte: u32) -> RefRecord {
    let (qual, simple) = name.rsplit_once('.').map_or(("", name), |(q, s)| (q, s));
    // Builtins are listed uppercase; SQL names ignore case. A system
    // schema's qualifier (`sys.sp_rename`, `SYSPROC.ADMIN_CMD`) is dropped
    // for them.
    let up = simple.to_ascii_uppercase();
    let builtin =
        cgg_core::stdlib::stdlib_names("sql").is_some_and(|s| s.contains(up.as_str()));
    let qual = if builtin && SYSTEM_SCHEMAS.iter().any(|s| qual.eq_ignore_ascii_case(s)) {
        ""
    } else {
        qual
    };
    let simple = if qual.is_empty() && builtin {
        up.as_str()
    } else {
        simple
    };
    RefRecord {
        name: simple.to_string(),
        receiver_hint: qual.to_string(),
        site_line: line,
        site_byte: byte,
        ..Default::default()
    }
}

/// The start bytes of the names a `CREATE`, `ALTER` or `DROP` writes
/// (`CREATE PROCEDURE p(`).
fn def_name_sites(toks: &[Tok<'_>]) -> HashSet<u32> {
    let mut out = HashSet::new();
    for (k, t) in toks.iter().enumerate() {
        if ["PROCEDURE", "PROC", "FUNCTION", "TRIGGER"]
            .iter()
            .any(|w| t.is(w))
            && let Some((_, at)) = dotted_name(toks, routine_name_at(toks, k + 1))
        {
            out.insert(toks[at].start);
        }
        // `DROP FUNCTION [IF EXISTS] f(int), g(text)`: every name of the list.
        if t.is("DROP")
            && toks.get(k + 1).is_some_and(|n| {
                ["PROCEDURE", "PROC", "FUNCTION", "ROUTINE", "AGGREGATE"]
                    .iter()
                    .any(|w| n.is(w))
            })
        {
            let mut n = k + 2;
            if toks.get(n).is_some_and(|t| t.is("IF")) {
                n += 2;
            }
            while let Some((_, at)) = dotted_name(toks, n) {
                out.insert(toks[at].start);
                let next = after_parens_at(toks, at + 1);
                if !toks.get(next).is_some_and(|t| t.punct(",")) {
                    break;
                }
                n = next + 1;
            }
        }
    }
    out
}

/// The token index after the parentheses that open at token `k`, or `k`
/// when none do.
fn after_parens_at(toks: &[Tok<'_>], k: usize) -> usize {
    if toks.get(k).is_some_and(|t| t.punct("(")) {
        after_parens(toks, k).unwrap_or(k)
    } else {
        k
    }
}

/// Past the `IF NOT EXISTS` (MySQL, SQLite) between a routine's keyword and
/// its name.
fn routine_name_at(toks: &[Tok<'_>], k: usize) -> usize {
    let clause = ["IF", "NOT", "EXISTS"]
        .iter()
        .enumerate()
        .all(|(i, w)| toks.get(k + i).is_some_and(|t| t.is(w)));
    if clause { k + 3 } else { k }
}

/// A definition starting at token `i`, and the token index after it.
fn definition(
    toks: &[Tok<'_>],
    i: usize,
    source: &[u8],
    batches: bool,
) -> Option<(Def, usize)> {
    let t = &toks[i];
    if !(t.is("CREATE") || t.is("ALTER")) {
        return None;
    }
    let mut j = i + 1;
    if toks.get(j).is_some_and(|t| t.is("OR")) {
        j += 2; // OR REPLACE | OR ALTER
    }
    // MySQL `DEFINER = user@host`.
    if toks.get(j).is_some_and(|t| t.is("DEFINER")) {
        j += 1;
        while toks
            .get(j)
            .is_some_and(|t| !(t.is("PROCEDURE") || t.is("FUNCTION") || t.is("TRIGGER")))
            && j < i + 12
        {
            j += 1;
        }
    }
    // PostgreSQL `CONSTRAINT TRIGGER` and `EVENT TRIGGER`, SQLite `TEMP
    // TRIGGER`, Oracle `EDITIONABLE`.
    if toks.get(j).is_some_and(|t| {
        [
            "CONSTRAINT",
            "EVENT",
            "TEMP",
            "TEMPORARY",
            "EDITIONABLE",
            "NONEDITIONABLE",
        ]
        .iter()
        .any(|w| t.is(w))
    }) {
        j += 1;
    }
    let kw = toks.get(j)?;
    let trigger = kw.is("TRIGGER");
    if !(kw.is("PROCEDURE") || kw.is("PROC") || kw.is("FUNCTION") || trigger) {
        return None;
    }
    if t.is("ALTER") && trigger {
        return None;
    }
    let (qn, name_at) = dotted_name(toks, routine_name_at(toks, j + 1))?;
    let simple = qn.rsplit('.').next().unwrap_or(&qn).to_string();
    let params = parameters(toks, name_at + 1);
    // The body.
    let mut k = name_at + 1;
    let mut end = None;
    let mut plpgsql = false;
    let mut began = false;
    let mut paren = 0i32;
    // T-SQL `AS` followed by statements (the token after it): `;` separates
    // them, `GO` ends.
    let mut tsql_body: Option<usize> = None;
    // The body's own statement began before any `AS`: a later one names a
    // column.
    let mut statement = false;
    // T-SQL itself, by its batches, `[bracketed]` names or `@` variables.
    let bracketed = |t: &Tok<'_>| t.kind == Kind::Quoted && t.text.starts_with('[');
    let mut tsql = batches || toks[j..=name_at].iter().any(bracketed);
    while k < toks.len() {
        let u = &toks[k];
        if u.punct("(") {
            paren += 1;
        } else if u.punct(")") {
            paren -= 1;
        }
        tsql |= u.kind == Kind::Word && u.text.starts_with('@');
        if paren == 0 && u.is("BEGIN") && !begin_without_end(toks, k) {
            began = true;
            end = block_end(toks, k);
            // One block among a T-SQL body's statements (`AS SET …; IF x
            // BEGIN … END; EXEC p`, `BEGIN TRY … END TRY BEGIN CATCH`): the
            // rest of the batch is the routine's too.
            if tsql
                && let (Some(first), Some(e)) = (tsql_body, end)
                && (k != first
                    || toks
                        .get(k + 1)
                        .is_some_and(|n| n.is("TRY") || n.is("CATCH")))
            {
                end = None;
                k = e + 1;
                continue;
            }
            break;
        }
        if u.dollar_quote() {
            plpgsql = true;
            end = toks[k + 1..]
                .iter()
                .position(|v| v.text == u.text)
                .map(|p| k + 1 + p);
            break;
        }
        if k > name_at + 1
            && (u.is("GO") && u.line_start
                || (paren == 0
                    && (u.is("CREATE") || u.is("ALTER"))
                    && statement_start(toks, k)
                    && (!tsql || tsql_body.is_none() || creates_module(toks, k))))
        {
            end = Some(k - 1);
            break;
        }
        statement |= paren == 0
            && tsql_body.is_none()
            && ["SELECT", "RETURN", "VALUES", "CALL"]
                .iter()
                .any(|w| u.is(w));
        // A trigger's `REFERENCING NEW AS n` names a row.
        let names_row = trigger
            && ["NEW", "OLD", "ROW", "TABLE", "NEW_TABLE", "OLD_TABLE"]
                .iter()
                .any(|w| toks[k - 1].is(w));
        if paren == 0
            && !statement
            && !names_row
            && u.is("AS")
            && toks
                .get(k + 1)
                .is_some_and(|n| n.kind == Kind::Word && !n.dollar_quote())
        {
            // `WITH EXECUTE AS OWNER AS`: the last one opens the body.
            if tsql_body.is_none_or(|b| b + 1 == k) {
                tsql_body = Some(k + 1);
            }
        }
        if paren == 0 && (u.punct("@") || (u.punct(";") && tsql_body.is_none())) {
            end = Some(k);
            break;
        }
        k += 1;
    }
    // `ALTER FUNCTION f(int) OWNER TO x`: a property changes, no body.
    if t.is("ALTER") && !(plpgsql || began || tsql_body.is_some()) {
        return None;
    }
    let last = end.unwrap_or(toks.len() - 1).min(toks.len() - 1);
    let end_tok = &toks[last];
    let start = t.start as usize;
    let head_end = toks.get(name_at + 1).map_or(t.end, |x| x.start) as usize;
    let sig = std::str::from_utf8(&source[start..head_end.max(start)])
        .unwrap_or("")
        .trim()
        .to_string();
    // A trigger takes no arguments: the parentheses after its name are
    // not its own.
    let declared_signature = if trigger {
        String::new()
    } else {
        declared_signature(toks, &simple, name_at + 1)
    };
    let mut attributes = Vec::new();
    if trigger {
        attributes.push(cgg_core::SQL_TRIGGER_ATTR.to_string());
    }
    if plpgsql {
        attributes.push("plpgsql".to_string());
    }
    let rec = DefRecord {
        simple_name: simple,
        qualified_name: qn,
        variant: DefVariant::FreeFunction,
        start_line: t.line,
        end_line: end_tok.line,
        start_byte: t.start,
        end_byte: end_tok.end,
        signature_hint: sig,
        declared_signature,
        visibility: "public".into(),
        attributes,
        ..Default::default()
    };
    Some((Def { rec, params }, last + 1))
}

/// Whether the `CREATE`/`ALTER` at token `k` makes a T-SQL module, which must
/// head its own batch, unlike the `CREATE TABLE #t` of a routine's body.
fn creates_module(toks: &[Tok<'_>], k: usize) -> bool {
    let at = if toks.get(k + 1).is_some_and(|t| t.is("OR")) {
        k + 3
    } else {
        k + 1
    };
    toks.get(at).is_some_and(|t| {
        ["PROCEDURE", "PROC", "FUNCTION", "TRIGGER", "VIEW", "SCHEMA"]
            .iter()
            .any(|w| t.is(w))
    })
}

/// `CREATE` heading a statement: first on its line, or after `;`/`@`.
fn statement_start(toks: &[Tok<'_>], k: usize) -> bool {
    toks[k].line_start || k == 0 || toks[k - 1].punct(";") || toks[k - 1].punct("@")
}

/// T-SQL `BEGIN TRAN[SACTION]`, `BEGIN DISTRIBUTED`, `BEGIN DIALOG`,
/// `BEGIN CONVERSATION`: no `END` closes them.
fn begin_without_end(toks: &[Tok<'_>], k: usize) -> bool {
    toks.get(k + 1).is_some_and(|n| {
        [
            "TRAN",
            "TRANSACTION",
            "DISTRIBUTED",
            "DIALOG",
            "CONVERSATION",
            "WORK",
        ]
        .iter()
        .any(|w| n.is(w))
    })
}

/// The token closing the `BEGIN` at `k`.
fn block_end(toks: &[Tok<'_>], k: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut x = k;
    while x < toks.len() {
        let u = &toks[x];
        let opens_case =
            u.is("CASE") && !toks.get(x.wrapping_sub(1)).is_some_and(|p| p.is("END"));
        if (u.is("BEGIN") && !begin_without_end(toks, x)) || opens_case {
            depth += 1;
        } else if u.is("END") {
            let next = toks.get(x + 1);
            // `END IF`, `END LOOP`, `END WHILE`, `END FOR`, `END REPEAT`
            // close constructs that opened nothing here.
            let closes_other = next.is_some_and(|n| {
                ["IF", "LOOP", "WHILE", "FOR", "REPEAT"]
                    .iter()
                    .any(|w| n.is(w))
                    && n.line == u.line
            });
            if !closes_other {
                depth -= 1;
                if depth == 0 {
                    return Some(x);
                }
            }
        }
        x += 1;
    }
    None
}

/// Parameter names: `(IN a INT, OUT b INT)` or T-SQL `@a int, @b int`.
fn parameters(toks: &[Tok<'_>], k: usize) -> Vec<String> {
    let mut out = Vec::new();
    if toks.get(k).is_some_and(|t| t.punct("(")) {
        let mut depth = 0;
        let mut expect = true;
        for t in &toks[k..] {
            if t.punct("(") {
                depth += 1;
                if depth == 1 {
                    expect = true;
                    continue;
                }
            } else if t.punct(")") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else if t.punct(",") && depth == 1 {
                expect = true;
                continue;
            }
            if expect && depth == 1 {
                if ["IN", "OUT", "INOUT", "VARIADIC"].iter().any(|w| t.is(w)) {
                    continue;
                }
                if let Some(n) = t.ident() {
                    out.push(n.trim_start_matches('@').to_ascii_uppercase());
                }
                expect = false;
            }
        }
    } else {
        for t in &toks[k..] {
            if t.is("AS") || t.is("BEGIN") || t.is("WITH") {
                break;
            }
            if t.kind == Kind::Word && t.text.starts_with('@') && t.text.len() > 1 {
                out.push(t.text[1..].to_ascii_uppercase());
            }
        }
    }
    out
}

/// Whether `var` holds, inside `def`, a value built from one of its
/// parameters: assigned (`SET v = …`, `v := …`, `DECLARE @v t = …`) from
/// an expression naming a parameter or a variable that itself does, to
/// any depth (`SET n = 'DEPT_' || dept; SET stmt = 'DROP ' || n`).
fn built_from_parameter(toks: &[Tok<'_>], def: &Def, var: &str) -> bool {
    if def.params.is_empty() {
        return false;
    }
    let norm = |s: &str| s.trim_start_matches('@').to_ascii_uppercase();
    let body: Vec<&Tok<'_>> = toks
        .iter()
        .filter(|t| def.rec.start_byte <= t.start && t.end <= def.rec.end_byte)
        .collect();
    // (assigned variable, names read on the right).
    let mut assigns: Vec<(String, Vec<String>)> = Vec::new();
    for (k, t) in body.iter().enumerate() {
        let Some(name) = t.ident() else { continue };
        let Some(eq) = body[k + 1..]
            .iter()
            .take(8)
            .take_while(|u| !(u.punct(";") || u.punct(",") || u.punct("@")))
            .position(|u| u.punct("="))
            .map(|p| k + 1 + p)
        else {
            continue;
        };
        // Only a statement's target: after `SET`/`DECLARE`, or first on
        // its line (`v := …`), never a comparison inside a condition.
        let prev = k.checked_sub(1).map(|p| body[p]);
        let target = prev.is_some_and(|p| p.is("SET") || p.is("DECLARE") || p.punct(","))
            || t.line_start;
        if !target {
            continue;
        }
        let mut reads = Vec::new();
        for u in body.iter().skip(eq + 1) {
            if u.punct(";")
                || u.punct("@")
                || (u.line_start
                    && ["SET", "EXEC", "EXECUTE", "PREPARE", "DECLARE", "IF", "END"]
                        .iter()
                        .any(|w| u.is(w)))
            {
                break;
            }
            if let Some(n) = u.ident() {
                reads.push(norm(n));
            }
        }
        assigns.push((norm(name), reads));
    }
    let mut tainted: HashSet<String> = def.params.iter().cloned().collect();
    loop {
        let before = tainted.len();
        for (v, reads) in &assigns {
            if reads.iter().any(|r| tainted.contains(r)) {
                tainted.insert(v.clone());
            }
        }
        if tainted.len() == before {
            break;
        }
    }
    let var = norm(var);
    // A parameter run as written is still built from a parameter.
    tainted.contains(&var)
}

/// What one piece of SQL text handed to a database API says
/// (`cgg_lang::sql_text`): the statement verbs in order, and the
/// procedures and functions it calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextReading {
    /// Each statement's first keyword, uppercase, in order, deduplicated.
    pub verbs: Vec<String>,
    /// Procedures and user functions called (`CALL p`, `EXEC s.p`,
    /// `SELECT f(x)`), as `(schema, name)`; builtins and system
    /// procedures left out.
    pub calls: Vec<(Option<String>, String)>,
    /// The statement groups the text holds (`cgg_core::stdlib::SqlGroup`),
    /// in canonical order: each statement's verb through
    /// `stdlib::sql_verb_group`, the context verbs (`WITH`, `COPY`,
    /// `BEGIN`, …; `stdlib::SQL_CONTEXT_VERBS`) by the words after them.
    pub groups: Vec<cgg_core::stdlib::SqlGroup>,
}

/// Words a host string's SQL puts before `(` that call nothing, beyond the
/// procedural reader's own list (`ON CONFLICT (id)`, `USING INDEX (…)`).
const HOST_NOT_CALLEES: &[&str] = &[
    "CONFLICT",
    "NOTHING",
    "EXCLUDED",
    "COLLATE",
    "RETURNING",
    "CAST",
    "COALESCE",
    "COUNT",
    "DISTINCT",
    "NOW",
    "LOWER",
    "UPPER",
    "MAX",
    "MIN",
    "SUM",
    "AVG",
];

/// Read SQL text handed to a database API with the same token grammar the
/// SQL plugin parses files with. A JDBC/ODBC escape (`{call p(?)}`,
/// `{? = call f(?)}`) is read as the `CALL` inside it.
/// Statement verbs that define, change or remove schema objects.
const DDL_VERBS: &[&str] = &[
    "CREATE", "ALTER", "DROP", "COMMENT", "GRANT", "REVOKE", "TRUNCATE", "RENAME",
];

pub fn read_text(text: &str) -> TextReading {
    use std::cell::RefCell;
    thread_local! {
        static PARSER: RefCell<Option<tree_sitter::Parser>> = const { RefCell::new(None) };
    }
    let trimmed = text.trim_start();
    let owned;
    let text = if let Some(rest) = trimmed.strip_prefix('{') {
        let rest = rest.trim_start();
        let rest = match rest.strip_prefix('?') {
            Some(r) => r.trim_start().strip_prefix('=').unwrap_or(r),
            None => rest,
        };
        owned = rest.replace('}', " ");
        owned.as_str()
    } else {
        text
    };
    let tree = PARSER.with(|p| {
        let mut p = p.borrow_mut();
        let parser = p.get_or_insert_with(|| {
            let mut parser = tree_sitter::Parser::new();
            let _ = parser.set_language(&SQL_LANGUAGE.into());
            parser
        });
        parser.parse(text, None)
    });
    let Some(tree) = tree else {
        return TextReading::default();
    };
    let toks = tokens(&tree, text.as_bytes());
    let mut out = TextReading::default();
    let mut at_start = true;
    // Byte ranges of definition statements (`CREATE FUNCTION …`, `ALTER
    // TABLE … DEFAULT f()`, `DROP FUNCTION f(int)`): what they name is
    // defined, dropped or stored, never called by the host.
    let mut ddl: Vec<(usize, usize)> = Vec::new();
    for t in &toks {
        if t.punct(";") {
            at_start = true;
            continue;
        }
        if at_start && t.kind == Kind::Word {
            let v = t.text.to_ascii_uppercase();
            if DDL_VERBS.contains(&v.as_str()) {
                ddl.push((t.start as usize, usize::MAX));
            } else if let Some(last) = ddl.last_mut()
                && last.1 == usize::MAX
            {
                last.1 = t.start as usize;
            }
            if !out.verbs.contains(&v) {
                out.verbs.push(v);
            }
        } else if at_start
            && let Some(last) = ddl.last_mut()
            && last.1 == usize::MAX
        {
            last.1 = t.start as usize;
        }
        at_start = false;
    }
    out.groups = statement_groups(&toks);
    let mut facts = FileFacts::new(FileId::new(0), std::path::PathBuf::new(), "sql");
    extract_tokens(&toks, text.as_bytes(), &mut facts);
    let builtins = cgg_core::stdlib::stdlib_names("sql");
    for r in facts.references {
        let up = r.name.to_ascii_uppercase();
        let at = r.site_byte as usize;
        if ddl.iter().any(|(a, b)| at >= *a && at < *b)
            || HOST_NOT_CALLEES.contains(&up.as_str())
            || r.name.starts_with(['?', ':', '%'])
            || r.receiver_hint.is_empty()
                && (builtins.is_some_and(|b| b.contains(up.as_str()))
                    || cgg_core::stdlib::is_sql_dialect_builtin(&up))
        {
            continue;
        }
        let schema = (!r.receiver_hint.is_empty()).then(|| r.receiver_hint.clone());
        if schema
            .as_deref()
            .is_some_and(|s| SYSTEM_SCHEMAS.iter().any(|x| x.eq_ignore_ascii_case(s)))
        {
            continue;
        }
        let call = (schema, r.name);
        if !out.calls.contains(&call) {
            out.calls.push(call);
        }
    }
    out
}

/// The statement groups of host SQL text, one statement at a time. A
/// statement ends at a `;` outside a dollar-quoted body and, in a schema
/// statement (`CREATE TRIGGER … BEGIN …; END`), outside `BEGIN`/`CASE` …
/// `END`, so a routine's body is part of the statement defining it.
fn statement_groups(toks: &[Tok]) -> Vec<cgg_core::stdlib::SqlGroup> {
    use cgg_core::stdlib::{SqlGroup, sql_verb_group};
    let mut out: Vec<SqlGroup> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if toks[i].punct(";") {
            i += 1;
            continue;
        }
        let start = i;
        let schema = toks[i].kind == Kind::Word
            && sql_verb_group(&toks[i].text.to_ascii_uppercase())
                == Some(SqlGroup::Schema);
        let mut block = 0u32;
        let mut dollar: Option<&str> = None;
        while i < toks.len() {
            let t = &toks[i];
            if let Some(d) = dollar {
                if t.kind == Kind::Word && t.text == d {
                    dollar = None;
                }
            } else if t.dollar_quote() {
                dollar = Some(t.text);
            } else if schema && (t.is("BEGIN") || t.is("CASE")) {
                block += 1;
            } else if schema && t.is("END") {
                block = block.saturating_sub(1);
            } else if block == 0 && t.punct(";") {
                break;
            }
            i += 1;
        }
        statement_group(&toks[start..i], &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// The groups of one statement (see `stdlib::SQL_CONTEXT_VERBS`).
fn statement_group(stmt: &[Tok], out: &mut Vec<cgg_core::stdlib::SqlGroup>) {
    use cgg_core::stdlib::{SqlGroup, sql_verb_group};
    // `(SELECT …) UNION (SELECT …)`.
    let stmt = &stmt[stmt.iter().take_while(|t| t.punct("(")).count()..];
    let Some(first) = stmt.first().filter(|t| t.kind == Kind::Word) else {
        return;
    };
    let next = stmt.get(1);
    let next_is = |w: &[&str]| next.is_some_and(|t| w.iter().any(|w| t.is(w)));
    let verb = first.text.to_ascii_uppercase();
    let group = match verb.as_str() {
        "WITH" => {
            // The main statement after the CTE list; a CTE whose body
            // changes rows (`WITH d AS (DELETE … RETURNING *)`) writes.
            const MAIN: &[&str] = &[
                "SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "VALUES", "TABLE",
            ];
            const WRITES: &[&str] = &["INSERT", "UPDATE", "DELETE", "MERGE"];
            let mut depth = 0u32;
            let mut main = None;
            for (k, t) in stmt.iter().enumerate().skip(1) {
                if t.punct("(") {
                    if depth == 0
                        && stmt
                            .get(k + 1)
                            .is_some_and(|n| WRITES.iter().any(|w| n.is(w)))
                    {
                        out.push(SqlGroup::Write);
                    }
                    depth += 1;
                } else if t.punct(")") {
                    depth = depth.saturating_sub(1);
                } else if depth == 0 && MAIN.iter().any(|w| t.is(w)) {
                    main = sql_verb_group(&t.text.to_ascii_uppercase());
                    break;
                }
            }
            main
        }
        // `COPY t FROM …` loads rows, `COPY t TO …` / `COPY (SELECT …) TO`
        // reads them; `COPY INTO` (Snowflake) goes either way.
        "COPY" if !next_is(&["INTO"]) => {
            let mut depth = 0u32;
            let mut g = None;
            for t in &stmt[1..] {
                if t.punct("(") {
                    depth += 1;
                } else if t.punct(")") {
                    depth = depth.saturating_sub(1);
                } else if depth == 0 && t.is("FROM") {
                    g = Some(SqlGroup::Write);
                    break;
                } else if depth == 0 && t.is("TO") {
                    g = Some(SqlGroup::Read);
                    break;
                }
            }
            g
        }
        "BEGIN"
            if next.is_none()
                || next_is(&[
                    "TRANSACTION",
                    "WORK",
                    "TRAN",
                    "DEFERRED",
                    "IMMEDIATE",
                    "EXCLUSIVE",
                    "ISOLATION",
                    "READ",
                    "DISTRIBUTED",
                ]) =>
        {
            Some(SqlGroup::Transaction)
        }
        // A block (`BEGIN UPDATE …; END`): its first statement.
        "BEGIN" => return statement_group(&stmt[1..], out),
        "START" | "SET" if next_is(&["TRANSACTION"]) => Some(SqlGroup::Transaction),
        "LOAD" if next_is(&["DATA"]) => Some(SqlGroup::Write),
        // T-SQL `EXEC p`; `EXEC (@sql)` runs text, not a procedure.
        "EXEC" if next.is_some_and(|t| t.ident().is_some()) => Some(SqlGroup::Proc),
        // `EXECUTE p @x` (T-SQL); not `EXECUTE IMMEDIATE` or a prepared
        // plan run with arguments (`EXECUTE plan(1)`, PostgreSQL).
        "EXECUTE" if next.is_some_and(|t| t.ident().is_some() && !t.is("IMMEDIATE")) => {
            let mut k = 1;
            while stmt.get(k + 1).is_some_and(|t| t.punct("."))
                && stmt.get(k + 2).is_some_and(|t| t.ident().is_some())
            {
                k += 2;
            }
            (!stmt.get(k + 1).is_some_and(|t| t.punct("("))).then_some(SqlGroup::Proc)
        }
        v if cgg_core::stdlib::SQL_CONTEXT_VERBS.contains(&v) => None,
        v => sql_verb_group(v),
    };
    if let Some(g) = group {
        out.push(g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_text_statement_groups() {
        use cgg_core::stdlib::SqlGroup::*;
        let g = |s: &str| read_text(s).groups;
        assert_eq!(g("SELECT * FROM t"), vec![Read]);
        assert_eq!(g("insert into t values (?)"), vec![Write]);
        assert_eq!(g("UPDATE t SET a = 1; DELETE FROM u"), vec![Write]);
        assert_eq!(
            g("CREATE TABLE t (a int); INSERT INTO t VALUES (1)"),
            vec![Write, Schema]
        );
        assert_eq!(g("WITH x AS (SELECT 1) SELECT * FROM x"), vec![Read]);
        assert_eq!(
            g("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x"),
            vec![Write]
        );
        assert_eq!(
            g("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d"),
            vec![Read, Write]
        );
        assert_eq!(
            g("WITH RECURSIVE r(n) AS (SELECT 1 UNION SELECT n FROM r) SELECT n FROM r"),
            vec![Read]
        );
        assert_eq!(g("COPY t FROM STDIN"), vec![Write]);
        assert_eq!(g("COPY (SELECT a FROM t) TO STDOUT"), vec![Read]);
        assert!(g("COPY INTO t FROM @stage").is_empty());
        assert_eq!(g("BEGIN"), vec![Transaction]);
        assert_eq!(g("BEGIN TRANSACTION; COMMIT"), vec![Transaction]);
        assert!(g("BEGIN UPDATE t SET a = 1; END").contains(&Write));
        assert_eq!(g("START TRANSACTION"), vec![Transaction]);
        assert_eq!(g("CALL app.refresh(?)"), vec![Proc]);
        assert_eq!(g("{call p(?)}"), vec![Proc]);
        assert_eq!(g("EXEC dbo.p @a = 1"), vec![Proc]);
        assert!(g("EXEC (@sql)").is_empty());
        assert_eq!(g("EXECUTE dbo.p"), vec![Proc]);
        assert!(g("EXECUTE plan(1)").is_empty());
        assert!(g("EXECUTE IMMEDIATE x").is_empty());
        assert!(g("PRAGMA journal_mode=WAL").is_empty());
        assert!(g("SET search_path TO x").is_empty());
        assert_eq!(g("LOAD DATA INFILE 'f' INTO TABLE t"), vec![Write]);
        assert_eq!(g("(SELECT 1) UNION (SELECT 2)"), vec![Read]);
        assert_eq!(
            g(
                "CREATE FUNCTION f() RETURNS int AS $$ BEGIN UPDATE t SET a = 1; RETURN 1; END $$ LANGUAGE plpgsql"
            ),
            vec![Schema]
        );
        assert_eq!(
            g("CREATE TRIGGER tr AFTER INSERT ON t BEGIN UPDATE u SET a = 1; END"),
            vec![Schema]
        );
        assert_eq!(g("TRUNCATE t"), vec![Write]);
        assert_eq!(g("GRANT SELECT ON t TO r"), vec![Schema]);
    }

    #[test]
    fn host_text_reads_verbs_and_called_routines_only() {
        let r = read_text("SELECT score(a), count(*) FROM t; CALL app.refresh(1)");
        assert_eq!(r.verbs, vec!["SELECT", "CALL"]);
        assert_eq!(
            r.calls,
            vec![
                (None, "score".to_string()),
                (Some("app".to_string()), "refresh".to_string())
            ]
        );
        let r = read_text(
            "CREATE FUNCTION f(a int) RETURNS int AS $$ SELECT g(a) $$ LANGUAGE sql; DROP FUNCTION h(int)",
        );
        assert!(r.calls.is_empty(), "{:?}", r.calls);
        let r = read_text("{call p(?)}");
        assert_eq!(r.calls, vec![(None, "p".to_string())]);
    }
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str, path: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&SQL_LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        SqlPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from(path),
            &tree,
            src.as_bytes(),
        )
    }

    fn calls(f: &FileFacts) -> Vec<(String, u32)> {
        f.references
            .iter()
            .map(|r| (r.name.clone(), r.site_line))
            .collect()
    }

    #[test]
    fn db2_nested_procedures_and_calls() {
        let src = "CONNECT TO sample@\n\
CREATE PROCEDURE MAX_SALARY (OUT maxSalary DOUBLE)\nLANGUAGE SQL\nBEGIN\n  SELECT MAX(salary) INTO maxSalary FROM staff;\nEND @\n\
CREATE PROCEDURE OUT_MEDIAN (OUT medianSalary DOUBLE, OUT maxSalary DOUBLE)\nBEGIN\n  CASE v_mod\n    WHEN 0 THEN\n      WHILE v < 1 DO\n        SET v = v + 1;\n      END WHILE;\n  END CASE;\n  IF v > 1 THEN SET v = 0; END IF;\n  CALL max_salary(maxSalary);\nEND @\n\
CREATE PROCEDURE OUT_AVERAGE (OUT a DOUBLE)\nBEGIN\n  CALL OUT_MEDIAN(a, a);\nEND @\n\
CALL OUT_AVERAGE(?)@\n";
        let f = extract(src, "nestedsp.db2");
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.start_line, d.end_line))
            .collect();
        assert_eq!(
            names,
            [
                ("MAX_SALARY", 2, 6),
                ("OUT_MEDIAN", 7, 17),
                ("OUT_AVERAGE", 18, 21)
            ]
        );
        let c = calls(&f);
        assert!(c.contains(&("MAX_SALARY".into(), 16)), "{c:?}");
        assert!(c.contains(&("OUT_MEDIAN".into(), 20)), "{c:?}");
        assert!(c.contains(&("OUT_AVERAGE".into(), 22)), "{c:?}");
        assert!(c.contains(&("MAX".into(), 5)), "{c:?}");
        // No table, type or keyword is a call.
        assert!(
            !c.iter().any(|(n, _)| n == "DOUBLE" || n == "staff"),
            "{c:?}"
        );
    }

    #[test]
    fn dynamic_sql_built_from_a_parameter() {
        let src = "CREATE PROCEDURE create_dept_table (IN deptNumber VARCHAR(3), OUT table_name VARCHAR(30))\n\
LANGUAGE SQL\nBEGIN\n  DECLARE stmt VARCHAR(1000);\n  SET table_name = 'DEPT_'||deptNumber||'_T';\n  SET stmt = 'CREATE TABLE '||table_name||'( empno CHAR(6) NOT NULL)';\n  PREPARE s1 FROM stmt;\n  EXECUTE s1;\nEND@\n\
CREATE PROCEDURE fixed ()\nBEGIN\n  DECLARE stmt VARCHAR(100);\n  SET stmt = 'DELETE FROM t';\n  EXECUTE IMMEDIATE stmt;\nEND@\n";
        let f = extract(src, "dynamic.db2");
        let a = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap()
                .attributes
                .clone()
        };
        assert_eq!(
            a("create_dept_table"),
            ["dynamic-sql", "dynamic-sql:parameter"]
        );
        assert!(
            !f.references.iter().any(|r| r.name == "s1"),
            "{:?}",
            f.references
        );
        assert_eq!(a("fixed"), ["dynamic-sql"]);
        // `EXECUTE s1` runs a prepared statement, not a procedure.
        let src2 = "CREATE PROCEDURE p (IN dept VARCHAR(3))\nBEGIN\n  DECLARE stmt VARCHAR(100);\n  SET stmt = 'DROP TABLE T_' || dept;\n  PREPARE s1 FROM stmt;\nEND@\n";
        let f2 = extract(src2, "p.db2");
        assert_eq!(
            f2.definitions[0].attributes,
            ["dynamic-sql", "dynamic-sql:parameter"]
        );
    }

    #[test]
    fn tsql_procedures_exec_and_batches() {
        let src = "CREATE PROCEDURE [DataLoadSimulation].[Deactivate]\nAS BEGIN\n  SET NOCOUNT ON;\n  BEGIN TRAN;\n  ALTER TABLE x SET (SYSTEM_VERSIONING = OFF);\n  COMMIT;\nEND;\nGO\n\
CREATE PROC dbo.Runner @Name nvarchar(50)\nAS\n  DECLARE @sql nvarchar(max) = N'SELECT * FROM ' + @Name;\n  EXEC sp_executesql @sql;\n  EXEC @rc = DataLoadSimulation.Deactivate;\n  EXECUTE [Application].Configuration_ApplyAuditing;\nGO\n\
EXEC DataLoadSimulation.Deactivate;\n";
        let f = extract(src, "x.sql");
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.start_line, d.end_line))
            .collect();
        assert_eq!(
            names,
            [
                ("DataLoadSimulation.Deactivate", 1, 7),
                ("dbo.Runner", 9, 14)
            ]
        );
        assert_eq!(
            f.definitions[1].attributes,
            ["dynamic-sql", "dynamic-sql:parameter"]
        );
        let c = calls(&f);
        assert!(c.contains(&("Deactivate".into(), 13)), "{c:?}");
        assert!(
            c.contains(&("Configuration_ApplyAuditing".into(), 14)),
            "{c:?}"
        );
        assert!(c.contains(&("Deactivate".into(), 16)), "{c:?}");
        assert!(
            !c.iter()
                .any(|(n, _)| n == "sp_executesql" || n == "nvarchar"),
            "{c:?}"
        );
    }

    fn spans(f: &FileFacts) -> Vec<(&str, u32, u32)> {
        f.definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.start_line, d.end_line))
            .collect()
    }

    #[test]
    fn table_functions_are_calls_and_table_names_are_not() {
        let names = |body: &str| -> Vec<String> {
            let f = extract(&format!("{body};"), "q.sql");
            f.references.into_iter().map(|r| r.name).collect()
        };
        for body in [
            "SELECT * FROM app.f(1)",
            "SELECT * FROM t JOIN f(1) x",
            "SELECT * FROM t JOIN u ON f(t.a) = u.a",
            "SELECT * FROM t, LATERAL f(1)",
            "SELECT * FROM t CROSS APPLY dbo.f(t.a)",
            "SELECT app.f(1)",
        ] {
            assert_eq!(names(body), ["f"], "{body}");
        }
        // A type's name with a schema is a routine's; without one, a type.
        assert_eq!(names("SELECT app.date(1), date(1)"), ["date"]);
        for body in [
            "SELECT * FROM f (NOLOCK) JOIN f WITH (NOLOCK) ON 1 = 1",
            "CREATE INDEX i ON f (a) WHERE a > 1",
            "COPY f (a, b) FROM stdin",
            "CREATE TABLE IF NOT EXISTS f (a int)",
            "WITH RECURSIVE f(a) AS (SELECT 1), f (b) AS MATERIALIZED (SELECT 2) SELECT 1",
            "SELECT * FROM (SELECT 1) f(a)",
            "DROP FUNCTION IF EXISTS f(int), app.f(text)",
            "ALTER FUNCTION f(int) OWNER TO x",
        ] {
            assert_eq!(names(body), Vec::<String>::new(), "{body}");
        }
    }

    #[test]
    fn a_changed_property_defines_nothing() {
        let f = extract(
            "CREATE FUNCTION f(a int) RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;\n\
ALTER FUNCTION f(int) OWNER TO x;\nALTER FUNCTION public.f(a int) SET search_path = public;\n",
            "a.sql",
        );
        assert_eq!(spans(&f), [("f", 1, 1)]);
        let f = extract("ALTER PROCEDURE dbo.p AS SELECT 1\nGO\n", "b.sql");
        assert_eq!(spans(&f), [("dbo.p", 1, 1)]);
    }

    #[test]
    fn a_tsql_body_runs_to_the_end_of_its_batch() {
        let src = "CREATE PROCEDURE dbo.a @x int AS\nCREATE TABLE #t (id int)\n\
IF @x = 1 BEGIN EXEC dbo.b END\nEXEC dbo.c\nGO\n\
CREATE PROCEDURE dbo.t AS BEGIN TRY\n EXEC dbo.b\nEND TRY\nBEGIN CATCH\n EXEC dbo.c\nEND CATCH\nGO\n\
CREATE PROCEDURE dbo.z AS BEGIN\n EXEC dbo.b\nEND\nEXEC dbo.z\nGO\n";
        assert_eq!(
            spans(&extract(src, "a.sql")),
            [("dbo.a", 1, 4), ("dbo.t", 6, 11), ("dbo.z", 13, 15)]
        );
        // Without `GO`, a bracketed name or a variable tells T-SQL.
        let src =
            "CREATE PROCEDURE [dbo].[a] AS\nIF 1 = 1 BEGIN SELECT 1 END\nEXEC dbo.c\n";
        assert_eq!(spans(&extract(src, "a.sql")), [("dbo.a", 1, 3)]);
        // Oracle declarations end with the block.
        let src =
            "CREATE PROCEDURE a AS v NUMBER; BEGIN NULL; END;\n/\nBEGIN a(); END;\n";
        assert_eq!(spans(&extract(src, "a.sql")), [("a", 1, 1)]);
        // An `AS` that names a row or a column opens no body.
        let src = "CREATE TRIGGER t AFTER INSERT ON x REFERENCING NEW TABLE AS n EXECUTE FUNCTION f();\n\
SELECT f();\n\
CREATE FUNCTION g(a INT) RETURNS INT RETURN SELECT 1 AS x;\nSELECT f();\n";
        assert_eq!(spans(&extract(src, "a.sql")), [("t", 1, 1), ("g", 3, 3)]);
    }

    #[test]
    fn a_called_admin_cmd_is_an_admin_command() {
        for call in ["CALL SYSPROC.ADMIN_CMD('x')", "CALL admin_cmd('x')"] {
            let src = format!("CREATE PROCEDURE p ()\nBEGIN\n  {call};\nEND@\n");
            let f = extract(&src, "a.db2");
            assert_eq!(f.definitions[0].attributes, ["admin-command"], "{call}");
        }
    }

    #[test]
    fn plpgsql_dollar_bodies() {
        let src = "CREATE OR REPLACE FUNCTION app.refresh(p_id int) RETURNS void AS $$\nBEGIN\n  PERFORM app.audit(p_id);\n  EXECUTE format('DELETE FROM %I', p_id);\n  INSERT INTO log (id) VALUES (p_id);\nEND;\n$$ LANGUAGE plpgsql;\n\
CREATE FUNCTION app.audit(x int) RETURNS void AS $body$ BEGIN END; $body$ LANGUAGE plpgsql;\n";
        let f = extract(src, "fn.sql");
        assert_eq!(f.definitions.len(), 2);
        assert_eq!(f.definitions[0].attributes, ["dynamic-sql"]);
        let c = calls(&f);
        assert!(c.contains(&("audit".into(), 3)), "{c:?}");
        assert!(!c.iter().any(|(n, _)| n == "log" || n == "int"), "{c:?}");
    }
}
