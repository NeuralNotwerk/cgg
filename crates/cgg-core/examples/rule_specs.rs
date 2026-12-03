//! Print every built-in framework rule as one JSON array.
//!
//! `cargo run -q -p cgg-core --example rule_specs`
//!
//! For documentation and diffs generated from the rule table itself rather
//! than from a parse of `rules.rs` (two versions' dumps compared give the
//! rows a release added or changed). Each entry is the serialized
//! `FrameworkRule` plus the `RuleSpec`-only fields (`detect_calls`, `gap`)
//! and whether the rule can enumerate entries (`has_matchers`).

use cgg_core::frameworks::rules::{SPECS, builtin};

fn main() {
    let rules: Vec<serde_json::Value> = SPECS
        .iter()
        .zip(builtin())
        .map(|(spec, rule)| {
            let mut v = serde_json::to_value(&rule).expect("FrameworkRule serializes");
            let o = v.as_object_mut().expect("FrameworkRule is a struct");
            o.insert("detect_calls".into(), serde_json::json!(spec.detect_calls));
            o.insert("gap".into(), serde_json::json!(spec.gap));
            o.insert(
                "has_matchers".into(),
                serde_json::json!(rule.has_matchers()),
            );
            v
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&rules).expect("json"));
}
