//! Render the `--report-unreferenced` findings.
//!
//! Text is what the CLI writes in place of the graph; JSON is the same
//! findings as a `cgg.unreferenced.v1` document, for the library front
//! ends (`Graph.unreferenced` in Python, `unreferencedJson()` in Node,
//! the `unreferenced-json` render format of the C ABI).

use std::io::{self, Write};

use crate::outcome::UnreferencedFinding;

/// The `schema` value of the JSON document.
pub const SCHEMA: &str = "cgg.unreferenced.v1";

/// Render `--report-unreferenced`.
///
/// Two buckets, because they carry different weight. A callable nothing
/// points at *and* that no root rule explains is the finding — a class
/// documented as a contract between two pipeline stages and imported by
/// nothing, which is the case that prompted this mode. One that a root
/// rule does explain is listed separately rather than hidden, so the
/// reader can check the rule rather than trust it.
pub fn render_text(
    findings: &[UnreferencedFinding],
    out: &mut dyn Write,
) -> io::Result<()> {
    let (explained, bare): (Vec<_>, Vec<_>) =
        findings.iter().partition(|f| f.root.is_some());

    writeln!(out, "cgg unreferenced-callable report")?;
    writeln!(
        out,
        "\nNothing in the analyzed tree points at these. This is a \
         *reference* check,\nnot reachability: no cascade, so nothing \
         here is guilty by association. A\ncaller outside the tree, or \
         through reflection, is still possible."
    )?;

    writeln!(
        out,
        "\n== unreferenced, and no root rule explains it ({}) ==",
        bare.len()
    )?;
    for f in &bare {
        writeln!(
            out,
            "  {:<52} {}:{}",
            f.qualified_name, f.path, f.start_line
        )?;
    }
    if bare.is_empty() {
        writeln!(out, "  (none)")?;
    }

    writeln!(
        out,
        "\n== unreferenced, but cgg treats it as a root ({}) ==",
        explained.len()
    )?;
    for f in &explained {
        writeln!(
            out,
            "  {:<52} {}:{}  [{}]",
            f.qualified_name,
            f.path,
            f.start_line,
            f.root.as_deref().unwrap_or("")
        )?;
    }
    if explained.is_empty() {
        writeln!(out, "  (none)")?;
    }
    Ok(())
}

/// Render the findings as one `cgg.unreferenced.v1` JSON document:
/// `{"schema", "unreferenced": [...], "explained": [...]}`, the two
/// buckets of the text report in the same order. Each entry carries
/// `qualified_name`, `path` and `start_line`; an `explained` entry also
/// carries `root`, the root rule that explains it.
pub fn render_json(
    findings: &[UnreferencedFinding],
    out: &mut dyn Write,
) -> io::Result<()> {
    let entry = |f: &UnreferencedFinding| {
        let mut v = serde_json::json!({
            "qualified_name": f.qualified_name,
            "path": f.path,
            "start_line": f.start_line,
        });
        if let Some(r) = &f.root {
            v["root"] = serde_json::Value::String(r.clone());
        }
        v
    };
    let doc = serde_json::json!({
        "schema": SCHEMA,
        "unreferenced": findings.iter().filter(|f| f.root.is_none()).map(entry).collect::<Vec<_>>(),
        "explained": findings.iter().filter(|f| f.root.is_some()).map(entry).collect::<Vec<_>>(),
    });
    serde_json::to_writer(&mut *out, &doc).map_err(io::Error::other)?;
    writeln!(out)
}

/// [`render_text`] into a `String`.
pub fn text(findings: &[UnreferencedFinding]) -> String {
    let mut buf = Vec::new();
    render_text(findings, &mut buf).expect("writing to a Vec cannot fail");
    String::from_utf8_lossy(&buf).into_owned()
}

/// [`render_json`] into a `String`.
pub fn json(findings: &[UnreferencedFinding]) -> String {
    let mut buf = Vec::new();
    render_json(findings, &mut buf).expect("writing to a Vec cannot fail");
    String::from_utf8_lossy(&buf).into_owned()
}
