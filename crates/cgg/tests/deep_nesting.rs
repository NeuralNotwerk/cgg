//! Deeply nested source must never crash the process.
//!
//! Every language plugin walks the syntax tree by recursive descent, and
//! before 0.8.5 nothing bounded that recursion. A tree deeper than the
//! 2 MiB default worker stack — roughly 2,000 levels, reached by an
//! ordinary generated `a + b + c …` expression, a fluent method chain or
//! a big data literal — overflowed the stack and **aborted the process**.
//! A stack overflow is not a panic, so the `catch_unwind` in the C, Python
//! and Node front ends could not turn it into an error: the host process
//! died with it.
//!
//! Two things fix it, and these tests pin both:
//!
//! * `cgg_lang::exceeds_depth` gates extraction, so a file nesting past
//!   `MAX_TREE_DEPTH` is skipped (`SkipReason::TooDeep`) and reported,
//!   never walked.
//! * The analysis runs on threads with a large stack, so a file *under*
//!   the cap that used to sit on the old 2 MiB cliff now analyzes.

use std::path::PathBuf;

use cgg::RunOptions;
use tempfile::TempDir;

fn analyze_one(dir: &TempDir, name: &str, body: &str) -> cgg::RunOutcome {
    let p: PathBuf = dir.path().join(name);
    std::fs::write(&p, body).unwrap();
    let opts = RunOptions {
        paths: vec![p],
        jobs: 1,
        ..Default::default()
    };
    // Reaching the `expect` at all is the assertion that matters: the
    // old code never returned from this call, it aborted.
    cgg::analyze(&opts).expect("analysis returns instead of aborting")
}

/// A tree far past the cap is skipped, reported, and the process lives.
#[test]
fn file_nested_past_the_cap_is_skipped_not_crashed() {
    let tmp = TempDir::new().unwrap();
    let depth = 100_000;
    let src = format!("y = {}1{}\n", "[".repeat(depth), "]".repeat(depth));
    let out = analyze_one(&tmp, "deep.py", &src);

    assert_eq!(
        out.metrics.files_analyzed, 0,
        "a too-deep file is not analyzed"
    );
    assert_eq!(out.metrics.files_skipped, 1, "…it is skipped, and counted");
    assert!(
        out.graph.callables.is_empty(),
        "nothing is extracted from a skipped file"
    );
    // The skip is named in the audit, so nothing is silently dropped.
    let slugs: Vec<String> = out
        .events
        .iter()
        .filter_map(|e| match e {
            cgg_core::audit::AuditEvent::FileSkipped { reason, .. } => {
                Some(reason.slug().to_string())
            }
            _ => None,
        })
        .collect();
    assert_eq!(slugs, vec!["too-deep"], "audit names the reason: {slugs:?}");
}

/// Nesting under the cap analyzes normally — including depths that sat on
/// the old 2 MiB cliff, because every analysis thread now has headroom.
///
/// Nested *lists*, deliberately: one tree level per bracket, so 3,000 of
/// them is 3,000 levels — past the old crash threshold, under the cap. A
/// nested *call* is two levels (`call` → `argument_list` → `call`), so
/// 3,000 of those would be ~6,000 levels and correctly skipped instead.
#[test]
fn file_nested_under_the_cap_analyzes() {
    let tmp = TempDir::new().unwrap();
    let depth = 3_000;
    let src = format!(
        "def f(x):\n    return x\n\ny = {}1{}\n",
        "[".repeat(depth),
        "]".repeat(depth)
    );
    let out = analyze_one(&tmp, "deep_list.py", &src);

    assert_eq!(out.metrics.files_skipped, 0, "under the cap is not skipped");
    assert_eq!(out.metrics.files_analyzed, 1);
    assert!(
        out.graph.callables.values().any(|c| c.simple_name == "f"),
        "the callable in a deep-but-legal file is still found"
    );
}

/// The shapes generated code actually produces — long operator chains —
/// nest one level per term. 3,000 terms crashed 0.8.4 in C, Go, Java,
/// JavaScript, Python and Rust; they must simply analyze now.
#[test]
fn long_operator_chain_analyzes() {
    let tmp = TempDir::new().unwrap();
    let terms = vec!["1"; 3_000].join(" + ");
    let src = format!("int h(void) {{ return {terms}; }}\n");
    let out = analyze_one(&tmp, "sum.c", &src);

    assert_eq!(out.metrics.files_analyzed, 1);
    assert!(
        out.graph.callables.values().any(|c| c.simple_name == "h"),
        "the function wrapping a 3,000-term expression is found"
    );
}

/// Lean and Verilog are read without a syntax tree, so the readers hold the
/// limit themselves. What they keep per level (block names, scopes, locals,
/// the arms of an `` `ifdef ``) grew with the square of these files' size: a
/// few hundred kilobytes took gigabytes.
#[test]
fn a_file_its_plugin_reads_itself_has_the_same_limit() {
    let n = 20_000;
    let cases = [
        (
            "blocks.sv",
            "module m;\n".to_string()
                + &"if (1) begin : a\nfunction g; endfunction\n".repeat(n),
        ),
        (
            "ifdefs.sv",
            "module m;\n".to_string() + &"`ifdef X\n( ".repeat(n),
        ),
        (
            "opens.lean",
            (0..n)
                .map(|i| format!("open A{i}\ndef f{i} := g\n"))
                .collect(),
        ),
        ("open_in.lean", "open A in\n".repeat(n) + "def f := g\n"),
        (
            "variable_in.lean",
            "variable (x : A) in\n".repeat(n) + "def f := g\n",
        ),
        (
            "namespaces.lean",
            "namespace A\n".repeat(n) + "def f := g\n",
        ),
        (
            "binders.lean",
            "def f :=\n".to_string() + &"  fun x =>\n".repeat(n) + "  g\n",
        ),
        (
            "wheres.lean",
            "def f := h0\nwhere\n".to_string()
                + &(0..n)
                    .map(|i| format!("  h{i} := h0\n"))
                    .collect::<String>(),
        ),
    ];
    for (name, src) in cases {
        let tmp = TempDir::new().unwrap();
        let out = analyze_one(&tmp, name, &src);
        assert_eq!(out.metrics.files_skipped, 1, "{name} is skipped");
        let deep = out.events.iter().any(|e| {
            matches!(e, cgg_core::audit::AuditEvent::FileSkipped { reason, .. }
                if reason.slug() == "too-deep")
        });
        assert!(deep, "{name}: the audit names the reason");
    }
}

/// Far more scopes than anyone writes, and still under the limits.
#[test]
fn a_nested_lean_or_verilog_file_under_the_limit_is_read() {
    let cases = [
        (
            "a.lean",
            "open A\n".repeat(100)
                + "def g := 1\ndef f :=\n"
                + &"  fun x =>\n".repeat(2_000)
                + "  g\n",
        ),
        (
            "a.sv",
            "module m;\nfunction g; endfunction\ninitial\n".to_string()
                + &"begin\n".repeat(150)
                + "g();\n"
                + &"end\n".repeat(150)
                + "endmodule\n",
        ),
    ];
    for (name, src) in cases {
        let tmp = TempDir::new().unwrap();
        let out = analyze_one(&tmp, name, &src);
        assert_eq!(out.metrics.files_analyzed, 1, "{name}");
        assert_eq!(out.graph.edges.len(), 1, "{name}: the call to `g` is found");
    }
}
