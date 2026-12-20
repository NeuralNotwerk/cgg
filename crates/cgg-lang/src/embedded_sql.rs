//! Embedded SQL in C and C++ host files: DB2 `.sqc`/`.sqC`/`.sqx` and
//! PostgreSQL ECPG `.pgc`, read by the C and C++ plugins.
//!
//! Each `EXEC SQL … ;` statement is blanked (spaces, newlines kept) in the
//! bytes the grammar parses, so the host code around it parses as plain C
//! (`LanguagePlugin::parse_source`); offsets and lines are unchanged. The
//! statements themselves are read here:
//!
//! - `EXEC SQL CALL [schema.]proc(…)` is a `sql-call` view ref (`name` the
//!   procedure as written, `detail` `schema=` when qualified), linked by
//!   `cgg_resolve::ffi` to the in-tree SQL procedure of that name;
//! - `EXEC SQL PREPARE s FROM …` and `EXEC SQL EXECUTE IMMEDIATE …` put
//!   `dynamic-sql` on the enclosing function, as the SQL plugin does for
//!   procedural code.
//!
//! Statements inside comments and string literals are not statements.

use cgg_core::{FileFacts, ViewRef};

pub const CALL_KIND: &str = "sql-call";

/// The library an `EXEC SQL` statement is labelled with
/// (`sql-call:embedded-sql`).
pub const LIBRARY: &str = "embedded-sql";

/// Whether `path` names an embedded-SQL host file.
pub fn is_embedded_sql_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e, "sqc" | "sqC" | "sqx" | "pgc"))
}

/// One `EXEC SQL` statement: its byte range (through the `;`) and the
/// SQL text after `EXEC SQL`, whitespace collapsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub start: usize,
    pub end: usize,
    pub sql: String,
}

/// Every `EXEC SQL` statement of a C or C++ source, in order.
pub fn statements(src: &[u8]) -> Vec<Statement> {
    let mut out = Vec::new();
    let n = src.len();
    let mut i = 0;
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    while i < n {
        match src[i] {
            b'/' if src.get(i + 1) == Some(&b'/') => {
                while i < n && src[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if src.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < n && !(src[i] == b'*' && src[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < n && src[i] != q && src[i] != b'\n' {
                    if src[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'E' | b'e'
                if (i == 0 || !ident(src[i - 1])) && starts_exec_sql(&src[i..]) =>
            {
                let start = i;
                let mut j = i;
                // Through the `;` outside quotes and comments.
                while j < n && src[j] != b';' {
                    match src[j] {
                        q @ (b'\'' | b'"') => {
                            j += 1;
                            while j < n && src[j] != q {
                                j += 1;
                            }
                        }
                        b'-' if src.get(j + 1) == Some(&b'-') => {
                            while j < n && src[j] != b'\n' {
                                j += 1;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    j += 1;
                }
                let end = (j + 1).min(n);
                let body = String::from_utf8_lossy(&src[start..j]);
                let sql: Vec<&str> = body.split_whitespace().skip(2).collect();
                out.push(Statement {
                    start,
                    end,
                    sql: sql.join(" "),
                });
                i = end;
            }
            _ => i += 1,
        }
    }
    out
}

/// `EXEC SQL` (any case, any whitespace) followed by a word boundary.
fn starts_exec_sql(s: &[u8]) -> bool {
    if s.len() < 8 || !s[..4].eq_ignore_ascii_case(b"EXEC") {
        return false;
    }
    let mut k = 4;
    if !s.get(k).is_some_and(|b| b.is_ascii_whitespace()) {
        return false;
    }
    while s.get(k).is_some_and(|b| b.is_ascii_whitespace()) {
        k += 1;
    }
    s.len() >= k + 3
        && s[k..k + 3].eq_ignore_ascii_case(b"SQL")
        && !s
            .get(k + 3)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// `src` with every statement blanked, or `None` when it holds none.
pub fn blank(src: &[u8]) -> Option<Vec<u8>> {
    let stmts = statements(src);
    if stmts.is_empty() {
        return None;
    }
    let mut out = src.to_vec();
    for s in &stmts {
        for b in &mut out[s.start..s.end] {
            if *b != b'\n' && *b != b'\r' {
                *b = b' ';
            }
        }
    }
    Some(out)
}

/// The procedure a `CALL` statement names: (schema, name).
fn call_target(sql: &str) -> Option<(Option<String>, String)> {
    let rest = sql
        .strip_prefix("CALL ")
        .or_else(|| sql.strip_prefix("call "))
        .or_else(|| sql.strip_prefix("Call "))?;
    let name: String = rest
        .chars()
        .take_while(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '"' | '$' | '#')
        })
        .collect();
    let name = name.replace('"', "");
    if name.is_empty() {
        return None;
    }
    Some(match name.rsplit_once('.') {
        Some((s, p)) => (Some(s.to_string()), p.to_string()),
        None => (None, name),
    })
}

/// The statement groups of one `EXEC SQL` statement: `FETCH` reads a
/// cursor; `OPEN`/`CLOSE` a cursor, `CONNECT`, and `PREPARE`/`EXECUTE`
/// (a statement prepared elsewhere) have none; anything else is read as
/// host SQL text is (`plugins::sql::read_text`).
fn groups_of(verb: &str, sql: &str) -> Vec<cgg_core::stdlib::SqlGroup> {
    match verb {
        "FETCH" => vec![cgg_core::stdlib::SqlGroup::Read],
        "OPEN" | "CLOSE" | "CONNECT" | "DISCONNECT" | "PREPARE" | "EXECUTE"
        | "DESCRIBE" | "ALLOCATE" | "DEALLOCATE" | "FREE" | "SET" => Vec::new(),
        _ => crate::plugins::sql::read_text(sql).groups,
    }
}

/// Record the file's `CALL`s and mark functions running dynamic SQL.
pub fn annotate(src: &[u8], facts: &mut FileFacts) {
    let line_of = |b: usize| src[..b].iter().filter(|c| **c == b'\n').count() as u32 + 1;
    for s in statements(src) {
        let upper = s.sql.to_ascii_uppercase();
        // Every statement that runs against the database labels its host
        // function, as `cgg_lang::sql_text` does for host-language calls;
        // declarations and preprocessor directives send nothing.
        let verb = upper.split_whitespace().next().unwrap_or("").to_string();
        let declarative = matches!(verb.as_str(), "INCLUDE" | "WHENEVER" | "DECLARE")
            || upper.starts_with("BEGIN DECLARE")
            || upper.starts_with("END DECLARE");
        if !declarative && !verb.is_empty() {
            let dynamic =
                upper.starts_with("PREPARE ") || upper.starts_with("EXECUTE IMMEDIATE");
            let mut detail = format!("call=EXEC SQL\nverb={verb}");
            if let Some((schema, name)) = call_target(&s.sql) {
                detail.push_str("\nproc=");
                if let Some(sc) = schema {
                    detail.push_str(&sc);
                    detail.push('.');
                }
                detail.push_str(&name);
            }
            if dynamic {
                detail.push_str("\ndynamic=1");
            }
            let groups = groups_of(&verb, &s.sql);
            for g in &groups {
                detail.push_str("\ngroup=");
                detail.push_str(g.slug());
            }
            facts.view_refs.push(ViewRef {
                kind: crate::sql_text::TEXT_KIND.into(),
                name: LIBRARY.into(),
                site_line: line_of(s.start),
                site_byte: s.start as u32,
                detail,
            });
            let mut attrs = vec![format!("{}{LIBRARY}", crate::sql_text::ATTR_PREFIX)];
            attrs.extend(
                groups
                    .iter()
                    .map(|g| crate::sql_text::group_attr(*g, false)),
            );
            crate::sql_text::mark(facts, s.start, attrs);
        }
        if let Some((schema, name)) = call_target(&s.sql) {
            facts.view_refs.push(ViewRef {
                kind: CALL_KIND.into(),
                name,
                site_line: line_of(s.start),
                site_byte: s.start as u32,
                detail: schema.map(|s| format!("schema={s}")).unwrap_or_default(),
            });
        } else if upper.starts_with("PREPARE ") || upper.starts_with("EXECUTE IMMEDIATE")
        {
            // The innermost definition holding the statement.
            if let Some(d) = facts
                .definitions
                .iter_mut()
                .filter(|d| {
                    (d.start_byte as usize) <= s.start && s.end <= d.end_byte as usize
                })
                .min_by_key(|d| d.end_byte - d.start_byte)
                && !d.attributes.iter().any(|a| a == "dynamic-sql")
            {
                d.attributes.push("dynamic-sql".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_are_found_outside_comments_and_strings() {
        let src = b"/* EXEC SQL CALL no(); */\nint f() {\n  printf(\"EXEC SQL x;\");\n  EXEC SQL CALL SYSPROC.XSR_REGISTER(:a,\n     :b);\n  exec sql prepare st from :stmt;\n}\n";
        let got = statements(src);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].sql, "CALL SYSPROC.XSR_REGISTER(:a, :b)");
        assert_eq!(got[1].sql, "prepare st from :stmt");
        let b = blank(src).unwrap();
        assert_eq!(b.len(), src.len());
        assert_eq!(
            b.iter().filter(|c| **c == b'\n').count(),
            src.iter().filter(|c| **c == b'\n').count()
        );
        assert!(!String::from_utf8_lossy(&b).contains("XSR_REGISTER"));
        assert_eq!(
            call_target("CALL SYSPROC.XSR_REGISTER(:a)"),
            Some((Some("SYSPROC".into()), "XSR_REGISTER".into()))
        );
        assert_eq!(call_target("call proc (?)"), Some((None, "proc".into())));
    }
}
