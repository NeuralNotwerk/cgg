//! Lean 4 plugin.
//!
//! `lean_read` reads a file from its words: every declaration (`def`,
//! `theorem`, `instance`, `structure`, `where` and `let rec` functions,
//! `macro` and `elab` words, …) with its attributes and visibility, and
//! every name its terms and tactics use. `cgg_resolve::lean_names` then
//! looks the names up as Lean does. An anonymous `instance` goes by the name
//! Lean would give it.
//!
//! What needs the elaborator is not recovered: which instance `a + b` uses,
//! what a macro expands to, and the type of a value nothing written says.

use std::path::Path;

use cgg_core::{FileFacts, ids::FileId};
use tree_sitter::Tree;

use crate::LanguagePlugin;

use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_lean() -> *const ();
}
/// Raw binding to the vendored Lean 4 grammar's C entry point. The only
/// published crate (`tree-sitter-lean4`) links the `tree-sitter` core
/// crate directly and cannot coexist with the workspace runtime; see
/// `vendor/lean4/PROVENANCE.md`.
const LEAN_LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_lean) };

#[derive(Debug)]
pub struct LeanPlugin;

impl LanguagePlugin for LeanPlugin {
    fn id(&self) -> &'static str {
        "lean"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".lean"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        LEAN_LANGUAGE.into()
    }

    /// `lean_read` reads words, and the grammar spends most of a run's time
    /// recovering from the notations it does not know.
    fn reads_tree(&self) -> bool {
        false
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        _tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "lean");
        let text = String::from_utf8_lossy(source);
        super::lean_read::read(&text, ctx.reference_sites, &mut facts);
        facts
    }
}

#[cfg(test)]
mod tests {

    /// Every node-kind name in the compiled grammar is valid UTF-8 and the
    /// non-ASCII ones are the real characters. `parser.c` spells them as
    /// `\uXXXX` escapes, which MSVC encodes in the system code page unless
    /// built with `-utf-8` (build.rs): `·` became the byte 0xB7 and
    /// `Node::kind()` panicked on every Lean file using it, while `λ`/`→`
    /// silently became `?`. Only an MSVC build can fail this.
    #[test]
    fn grammar_symbol_names_survive_compilation_as_utf8() {
        let lang: tree_sitter::Language = super::LEAN_LANGUAGE.into();
        let names: Vec<&str> = (0..lang.node_kind_count() as u16)
            .filter_map(|id| lang.node_kind_for_id(id))
            .collect();
        for want in ["·", "¬", "×", "λ", "→", "∀", "∃"] {
            assert!(names.contains(&want), "no `{want}` symbol: {names:?}");
        }
    }

    #[test]
    fn a_binder_name_is_the_local_not_a_declaration_elsewhere() {
        // `hprob` is bound by the lemma's own signature; applying it is not a
        // call to some other declaration that happens to be named `hprob`.
        let src = "lemma use_it (hprob : P) (X : Nat) : Q := by\n  exact foo hprob X\n";
        let f = extract(src);
        let names: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"foo"), "{names:?}");
        assert!(
            !names.contains(&"hprob") && !names.contains(&"X"),
            "{names:?}"
        );
    }

    #[test]
    fn a_proof_term_is_not_part_of_the_declaration_name() {
        let src = "theorem coe_snd [BEq α] {xs : List α} :\n    ((xs.idx i).2 : Nat) = xs.count i := rfl\ninstance : Inhabited Foo := inferInstance\ninstance [Ord β] : Cmp (on f) := inferInstance\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"coe_snd"), "{names:?}");
        assert!(
            !names
                .iter()
                .any(|n| n.ends_with(".rfl") || n.ends_with("inferInstance")),
            "{names:?}"
        );
    }
    use super::*;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&LEAN_LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        LeanPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.lean"),
            &tree,
            src.as_bytes(),
        )
    }

    // P1 Lean attributes: `@[implemented_by f]` names the function the
    // compiler runs instead, so `f` is used although nothing calls it.
    #[test]
    fn implemented_by_target_is_a_value_reference() {
        let src = "@[implemented_by fastImpl] def slowImpl (n : Nat) : Nat := n\n\
                   @[implemented_by Impl.fast] def slow2 (n : Nat) : Nat := n\n\
                   def fastImpl (n : Nat) : Nat := n\n";
        let mut p = Parser::new();
        p.set_language(&LEAN_LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let ctx = crate::ExtractCtx::plain().with_reference_sites(true);
        let f = LeanPlugin.extract(
            &ctx,
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.lean"),
            &tree,
            src.as_bytes(),
        );
        let vals: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.as_str(), r.name.as_str()))
            .collect();
        assert_eq!(vals, vec![("", "fastImpl"), ("Impl", "fast")]);
        // Without reference sites nothing is recorded.
        assert!(extract(src).references.iter().all(|r| !r.value_ref));
        let slow = f.definitions.iter().find(|d| d.simple_name == "slowImpl");
        assert_eq!(
            slow.map(|d| d.attributes.clone()),
            Some(vec!["@[implemented_by]".to_string()])
        );
    }

    #[test]
    fn plugin_loads() {
        let p = LeanPlugin;
        assert_eq!(p.id(), "lean");
        assert!(p.extensions().contains(&".lean"));
    }

    #[test]
    fn definitions_are_namespaced() {
        let facts = extract(
            r#"
namespace Foo.Bar

def double (n : Nat) : Nat := n + n

theorem double_eq (n : Nat) : double n = 2 * n := by
  simp [double]

end Foo.Bar

def topLevel : Nat := 0
"#,
        );
        let qns: Vec<&str> = facts
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"Foo.Bar.double"), "got {qns:?}");
        assert!(qns.contains(&"Foo.Bar.double_eq"), "got {qns:?}");
        // After `end`, the namespace prefix is dropped.
        assert!(qns.contains(&"topLevel"), "got {qns:?}");
    }

    #[test]
    fn axiom_opaque_and_constant_are_definitions() {
        // Mirrors the shape that went unreported: a certificate axiom named
        // and referenced via a dotted projection (`Cert.sosDeg10`), plus
        // `opaque`/`constant` — three grammar node kinds distinct from
        // `definition` that the walker previously fell through on, so the
        // axiom never became a callable at all.
        let facts = extract(
            r#"
axiom Cert.sosDeg10 : (1:Nat) = 1

opaque hidden : Nat := 0

constant legacy : Nat

theorem restsOnAxiom : (1:Nat) = 1 := Cert.sosDeg10
"#,
        );
        let qns: Vec<&str> = facts
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"Cert.sosDeg10"), "got {qns:?}");
        assert!(qns.contains(&"hidden"), "got {qns:?}");
        assert!(qns.contains(&"legacy"), "got {qns:?}");
        // `simple_name` is the last path segment, matching how the
        // `Cert.sosDeg10` reference below splits into receiver "Cert" +
        // name "sosDeg10" — required for intra-file linking to connect the
        // two (it candidate-matches on `simple_name == ref.name`).
        let sn = facts
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Cert.sosDeg10")
            .map(|d| d.simple_name.as_str());
        assert_eq!(sn, Some("sosDeg10"));
        let refs: Vec<&str> = facts.references.iter().map(|r| r.name.as_str()).collect();
        assert!(refs.contains(&"sosDeg10"), "got {refs:?}");
    }

    #[test]
    fn imports_and_opens() {
        let facts = extract(
            r#"
import Mathlib.Data.List.Basic
open Nat List
"#,
        );
        let imports: Vec<(&str, &str)> = facts
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str()))
            .collect();
        assert!(
            imports.contains(&("import", "Mathlib.Data.List.Basic")),
            "got {imports:?}"
        );
        // `open Nat List` is two separate opened namespaces, not "Nat.List".
        assert!(imports.contains(&("open", "Nat")), "got {imports:?}");
        assert!(imports.contains(&("open", "List")), "got {imports:?}");
    }

    #[test]
    fn application_and_projection_calls() {
        let facts = extract(
            r#"
def usePoint (p : Point) : Nat :=
  double (p.x) + helper p
"#,
        );
        let names: Vec<&str> = facts.references.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"double"), "got {names:?}");
        assert!(names.contains(&"helper"), "got {names:?}");
        // `p.x` projection is recorded by field name with a receiver hint.
        assert!(
            facts
                .references
                .iter()
                .any(|r| r.name == "x" && r.receiver_hint == "p"),
            "projection not recorded: {:?}",
            facts.references
        );
    }

    #[test]
    fn tactic_references_are_captured() {
        let facts = extract(
            r#"
theorem t : True := by
  exact myLemma
"#,
        );
        let names: Vec<&str> = facts.references.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"myLemma"), "got {names:?}");
        // The tactic keyword itself is not a reference.
        assert!(!names.contains(&"exact"), "tactic name leaked: {names:?}");
    }

    #[test]
    fn rewrite_lemmas_are_captured() {
        // Regression: `rw`/`rewrite` parse as `tactic_rewrite`, whose config
        // list was walked in non-bare mode, so bare lemma names were dropped
        // (only dotted ones survived, via the projection branch). Such lemmas
        // showed up as false zero-in-degree orphans.
        let facts = extract(
            r#"
theorem t (n : Nat) : n + 0 = n := by
  rw [add_zero_eq, ← mul_one_eq]
  rewrite [Demo.dotted_eq] at h
"#,
        );
        let names: Vec<&str> = facts.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"add_zero_eq"),
            "bare rw lemma missed: {names:?}"
        );
        assert!(
            names.contains(&"mul_one_eq"),
            "←-prefixed rw lemma missed: {names:?}"
        );
        assert!(
            names.contains(&"dotted_eq"),
            "dotted rewrite lemma missed: {names:?}"
        );
        // The `at h` target is a local hypothesis, not a lemma.
        assert!(
            !names.contains(&"h"),
            "rewrite `at` target leaked: {names:?}"
        );
    }

    #[test]
    fn simp_only_lemmas_are_captured() {
        // Regression: `simp only [..]` parses as `tactic_apply(simp,
        // application(only, list[..]))`. The application branch reset its
        // arguments to non-bare mode, dropping the lemmas in the nested list,
        // and recorded the `only` modifier as a bogus reference.
        let facts = extract(
            r#"
theorem t (n : Nat) : n * 1 = n := by
  simp only [foo_eq, Set.mem_def]
"#,
        );
        let names: Vec<&str> = facts.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"foo_eq"),
            "simp-only lemma missed: {names:?}"
        );
        assert!(
            names.contains(&"mem_def"),
            "dotted simp-only lemma missed: {names:?}"
        );
        // `only` is a tactic modifier, not a lemma reference.
        assert!(
            !names.contains(&"only"),
            "`only` modifier leaked: {names:?}"
        );
    }

    #[test]
    fn attributes_and_instance_marker_are_captured() {
        // Implicitly-used decls (a `@[simp]` lemma fired by bare `simp`, an
        // `instance` chosen by typeclass resolution) carry no by-name call
        // edge, so they look like orphans. Capturing their attributes lets a
        // dead-code pass exclude them.
        let facts = extract(
            r#"
@[simp] theorem foo_eq (n : Nat) : n + 0 = n := by rfl
@[simp, reducible] def bar : Nat := 0
instance instAddFoo : Add Foo where add := myAdd
def plain : Nat := 1
"#,
        );
        let attrs = |name: &str| -> Vec<String> {
            facts
                .definitions
                .iter()
                .find(|d| d.simple_name == name)
                .map(|d| d.attributes.clone())
                .unwrap_or_default()
        };
        assert!(
            attrs("foo_eq").contains(&"@[simp]".to_string()),
            "{:?}",
            attrs("foo_eq")
        );
        assert!(
            attrs("bar").contains(&"@[simp]".to_string()),
            "{:?}",
            attrs("bar")
        );
        assert!(
            attrs("bar").contains(&"@[reducible]".to_string()),
            "{:?}",
            attrs("bar")
        );
        assert!(
            attrs("instAddFoo").contains(&"instance".to_string()),
            "{:?}",
            attrs("instAddFoo")
        );
        // A plain decl carries no attributes (and the marker does not leak).
        assert!(
            attrs("plain").is_empty(),
            "attrs leaked onto plain decl: {:?}",
            attrs("plain")
        );
    }

    #[test]
    fn structures_and_inductives() {
        let facts = extract(
            r#"
structure Point where
  x : Nat
  y : Nat

inductive Color where
  | red
  | green
"#,
        );
        let qns: Vec<&str> = facts
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"Point"), "got {qns:?}");
        assert!(qns.contains(&"Point.x"), "got {qns:?}");
        assert!(qns.contains(&"Color"), "got {qns:?}");
        assert!(qns.contains(&"Color.red"), "got {qns:?}");
    }

    #[test]
    fn unicode_signature_does_not_panic() {
        // Regression: `visibility` capped its scan at byte 48 without honoring
        // char boundaries, so a multi-byte glyph (ℝ, ℕ, ₀) straddling that
        // offset panicked. Sweep padding lengths so the glyph lands across the
        // cap at some offset, and assert extraction succeeds for all of them.
        for pad in 30..60 {
            let name = "f".repeat(pad);
            let src = format!("def {name} : ℝ → ℕ := fun x₀ => x₀\n");
            let facts = extract(&src);
            assert!(
                facts.definitions.iter().any(|d| d.simple_name == name),
                "definition not extracted for pad={pad}"
            );
        }
    }
}
