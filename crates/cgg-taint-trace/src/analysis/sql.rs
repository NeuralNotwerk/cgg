//! SQL sinks by statement group (`--sink sql`, `--sink sql:write,schema`).
//!
//! The sink set is cgg's own: the calls `cgg_lang::sql_text` labels
//! `sql-call:<library>` (the rows of `cgg_core::stdlib::SQL_TEXT_APIS`,
//! gated per file by the library's import exactly as cgg gates them), each
//! read the way cgg reads it. A call is a sink only at the argument its row
//! reads the SQL text from (`execute(sql, params)`: `sql`; a fragment; a
//! procedure's name; an option field such as `query({ text })`), so the
//! bound parameters a call passes beside the text are never a sink, and a
//! tagged template whose holes the library binds (`` $queryRaw`…${x}` ``,
//! `` sql`…` ``) has no text argument at all.
//!
//! A site's statement groups are cgg's: read off the text's literal part,
//! else the API function's own group, marked inferred (`executemany`
//! writes, `$queryRawUnsafe` reads), else none.

use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Result, bail};
use cgg_core::ids::FileId;
use cgg_core::stdlib::SqlGroup;
use serde::Serialize;
use tree_sitter::{Node, Tree};

use super::{AnalysisLanguage, Port};

/// The selector text that asks for SQL sinks: `sql`, or `sql:` and a comma
/// list of groups.
pub(super) const SELECTOR: &str = "sql";

/// Which SQL sites a `sql` sink selector takes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SqlFilter {
    /// `sql` alone: every site, with or without a group.
    all: bool,
    /// The groups `sql:<group>,…` names; a site holding any of them is
    /// taken (an inferred group counts).
    groups: Vec<SqlGroup>,
    /// `sql:none`: the sites with no group (computed text with no API
    /// group, `PRAGMA`, `SET`, a fragment).
    none: bool,
}

impl SqlFilter {
    /// Parses a sink selector, `None` when it is not a SQL one. `sql`
    /// alone, `sql:write`, `sql:write,schema` (`sql:write,sql:schema` too),
    /// `sql:none` for the sites with no group. A port or an argument filter
    /// is an error: the port is each call's text argument.
    pub(super) fn parse(raw: &str) -> Result<Option<Self>> {
        if raw == SELECTOR {
            return Ok(Some(Self {
                all: true,
                ..Self::default()
            }));
        }
        let Some(list) = raw.strip_prefix("sql:") else {
            return Ok(None);
        };
        let mut filter = Self::default();
        for part in list.split(',').map(str::trim) {
            let part = part.strip_prefix("sql:").unwrap_or(part);
            if part == "none" {
                filter.none = true;
            } else if let Some(group) = SqlGroup::from_slug(part) {
                if !filter.groups.contains(&group) {
                    filter.groups.push(group);
                }
            } else {
                bail!(
                    "invalid SQL sink {raw:?}: expected `sql`, or `sql:` and a comma list of \
                     {} or none (the port is each call's SQL text argument, so `@` and `?` \
                     filters do not apply)",
                    SqlGroup::ALL
                        .iter()
                        .map(|g| g.slug())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        filter.groups.sort();
        Ok(Some(filter))
    }

    /// Whether a site of these groups is a sink of this selector.
    pub(super) fn admits(&self, groups: &[SqlGroup]) -> bool {
        self.all
            || (self.none && groups.is_empty())
            || groups.iter().any(|g| self.groups.contains(g))
    }
}

/// One call cgg labels as sending SQL, read for the tracer.
#[derive(Debug)]
pub(super) struct SqlSite {
    pub(super) library: &'static str,
    pub(super) callee: String,
    pub(super) groups: Vec<SqlGroup>,
    pub(super) inferred: bool,
    /// The argument holding the text, as written at the call.
    pub(super) port: Port,
    /// The option field the text is under (`query({ text: … })`), as the
    /// engine names a field (`.text`, `["text"]`).
    pub(super) field: Option<String>,
}

impl SqlSite {
    /// `psycopg2 execute: write (inferred)`.
    pub(super) fn describe(&self) -> String {
        let groups = if self.groups.is_empty() {
            "no statement group".to_string()
        } else {
            self.groups
                .iter()
                .map(|g| g.slug())
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "{} {}: {groups}{}",
            self.library,
            self.callee,
            if self.inferred { " (inferred)" } else { "" }
        )
    }

    pub(super) fn report(&self) -> TaintSqlSink {
        TaintSqlSink {
            library: self.library.to_string(),
            callee: self.callee.clone(),
            groups: self.groups.iter().map(|g| g.slug()).collect(),
            groups_inferred: self.inferred,
        }
    }
}

/// The SQL call a finding's sink is ([`crate::TaintFinding::sql`]).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TaintSqlSink {
    /// The library, as cgg's `sql-call:<library>` label names it.
    pub library: String,
    /// The API function called (`execute`, `query`, `$queryRawUnsafe`).
    pub callee: String,
    /// The call's statement groups (`read`, `write`, `schema`, `proc`,
    /// `transaction`), canonical order; empty when the text names no
    /// statement and the function fixes none.
    pub groups: Vec<&'static str>,
    /// The groups come from the API function's name (the text is built at
    /// run time), not from the text.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub groups_inferred: bool,
}

/// The SQL sites of one file, by the call node's byte span (a chained
/// call shares its first byte with the call it is made on). Empty for a
/// file importing none of its language's SQL libraries.
pub(super) fn file_sites(
    registry: &cgg_lang::PluginRegistry,
    language: AnalysisLanguage,
    file: FileId,
    path: &std::path::Path,
    tree: &Tree,
    source: &[u8],
) -> HashMap<(usize, usize), Rc<SqlSite>> {
    let mut out = HashMap::new();
    let Some(plugin) = registry.by_id(language.id()) else {
        return out;
    };
    // cgg reads no minified file's SQL (`analyze_in_pool`), so neither do we.
    if cgg_lang::longest_line_bytes(source) > cgg_lang::MINIFIED_LINE_BYTES {
        return out;
    }
    // Every way a row admits a file (an import of its library, a marker,
    // a `require('lib')(…)`) writes its prefix or marker in the text, so a
    // file holding none of them is skipped before the extraction.
    let text = std::str::from_utf8(source).unwrap_or("");
    if !cgg_core::stdlib::sql_text_apis(language.id()).any(|a| {
        a.detect
            .iter()
            .chain(a.markers.iter())
            .any(|p| text.contains(p))
    }) {
        return out;
    }
    let facts = plugin.extract(&cgg_lang::ExtractCtx::plain(), file, path, tree, source);
    let apis = cgg_lang::sql_text::apis_for(language.id(), &facts.imports, source);
    if apis.is_empty() {
        return out;
    }
    let locals = cgg_lang::locals::collect(language.id(), tree, source);
    for site in cgg_lang::sql_text::text_arg_sites(
        tree,
        source,
        language.id(),
        &apis,
        &locals,
        &facts.imports,
    ) {
        let Some((start, end)) = site.text else {
            continue;
        };
        let Some((call, port, field)) =
            text_port(tree.root_node(), source, site.byte, start, end)
        else {
            continue;
        };
        out.insert(
            call,
            Rc::new(SqlSite {
                library: site.library,
                callee: site.callee,
                groups: site.groups,
                inferred: site.inferred,
                port,
                field,
            }),
        );
    }
    out
}

/// The written argument of the call starting at `byte` that holds the
/// text node `start..end`: a positional index (a method's receiver is not
/// an argument), a keyword, and the option field when the text is a
/// field of an object argument.
fn text_port(
    root: Node<'_>,
    source: &[u8],
    byte: usize,
    start: usize,
    end: usize,
) -> Option<((usize, usize), Port, Option<String>)> {
    let mut node = root.descendant_for_byte_range(byte, byte)?;
    let call = loop {
        if node.start_byte() != byte {
            return None;
        }
        if matches!(node.kind(), "call" | "call_expression")
            && node.end_byte() >= end
            && node.start_byte() <= start
        {
            break node;
        }
        node = node.parent()?;
    };
    let span = (call.start_byte(), call.end_byte());
    let arguments = call.child_by_field_name("arguments")?;
    if !matches!(arguments.kind(), "argument_list" | "arguments") {
        return None;
    }
    let mut index = 0;
    let mut cursor = arguments.walk();
    for argument in arguments.named_children(&mut cursor) {
        let holds = argument.start_byte() <= start && end <= argument.end_byte();
        match argument.kind() {
            "comment" => continue,
            "keyword_argument" => {
                if holds {
                    let name = argument
                        .child_by_field_name("name")?
                        .utf8_text(source)
                        .ok()?;
                    let value = argument.child_by_field_name("value")?;
                    let field = field_of(value, source, start, end)?;
                    return Some((span, Port::Name(name.to_string()), field));
                }
            }
            // Positions after a splat are unknown.
            "list_splat" | "dictionary_splat" | "spread_element" => return None,
            _ => {
                if holds {
                    let field = field_of(argument, source, start, end)?;
                    return Some((span, Port::Index(index), field));
                }
                index += 1;
            }
        }
    }
    None
}

/// `None` when the argument is not the text and holds it in no field the
/// engine names; `Some(None)` when the argument is the text itself.
#[allow(clippy::option_option)]
fn field_of(
    value: Node<'_>,
    source: &[u8],
    start: usize,
    end: usize,
) -> Option<Option<String>> {
    let mut value = value;
    while value.kind() == "parenthesized_expression" && value.named_child_count() == 1 {
        value = value.named_child(0)?;
    }
    if value.start_byte() >= start && value.end_byte() <= end {
        return Some(None);
    }
    if !matches!(value.kind(), "object" | "dictionary") {
        // The text is inside an expression of the argument (an `await`, a
        // cast): the argument's whole value.
        return Some(None);
    }
    let mut cursor = value.walk();
    for pair in value.named_children(&mut cursor) {
        if pair.kind() != "pair" || pair.start_byte() > start || end > pair.end_byte() {
            continue;
        }
        let key = pair.child_by_field_name("key")?;
        let text = key.utf8_text(source).ok()?;
        return Some(Some(match key.kind() {
            "property_identifier" | "identifier" => format!(".{text}"),
            _ => format!(
                "[\"{}\"]",
                text.trim_matches(|c| c == '"' || c == '\'' || c == '`')
            ),
        }));
    }
    None
}
