//! Fortran plugin — callable extraction.

use super::fortran_names::Names;
use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

/// `use m, x => f`: the module's `f` (path `m::f`) brought in as `x`.
pub const USE_RENAME_KIND: &str = "use-rename";

#[derive(Debug)]
pub struct FortranPlugin;

impl LanguagePlugin for FortranPlugin {
    fn id(&self) -> &'static str {
        "fortran"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[
            ".f90", ".f95", ".f03", ".f08", ".f", ".for", ".f77", ".ftn", ".fpp",
        ]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_fortran::LANGUAGE.into()
    }

    /// The grammar reads free-form source only, so a fixed-form file's
    /// column-1 `C`/`c`/`*` comment lines parse as statements and can
    /// sink the whole file into ERROR nodes. Turn them into `!` comments.
    fn parse_source(&self, path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        fixed_form_comments_as_bang(path, source)
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "fortran");
        let mut w = FortranWalker {
            source,
            facts: &mut facts,
            module: String::new(),
            names: Names::new(source, ctx.reference_sites),
            ctx: *ctx,
        };
        w.walk(tree.root_node());
        let names = w.names.facts;
        facts.fortran = Some(Box::new(names));
        facts
    }
}

/// Extensions whose source form is fixed by convention (compared
/// lowercased, so `.F` and `.FOR` count). `.fpp` is either form.
const FIXED_FORM_EXTENSIONS: &[&str] = &["f", "for", "f77", "ftn"];

/// A same-length copy of a fixed-form file with every column-1 comment
/// line (`C`, `c`, `*`, and the `D`/`d` debug lines compilers drop by
/// default) starting with `!`, or `None` when nothing changes.
///
/// The extension alone is not trusted: a `.f` file written in free form
/// would have `call x` or `do i = 1, n` at column 1 destroyed. A file is
/// read as free form, and left alone, when any line starts at column 1
/// with a letter that is not a comment marker, or has a letter as its
/// first character in columns 2 to 5 (only labels may sit there in fixed
/// form). A tab before the first character is the fixed-form tab layout
/// and says nothing.
pub(crate) fn fixed_form_comments_as_bang(path: &Path, source: &[u8]) -> Option<Vec<u8>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !FIXED_FORM_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let is_comment_mark = |b: u8| matches!(b, b'C' | b'c' | b'*' | b'D' | b'd');
    let mut starts = Vec::new();
    for line in source.split(|&b| b == b'\n') {
        let Some(&first) = line.first() else { continue };
        if first.is_ascii_alphabetic() && !is_comment_mark(first) {
            return None;
        }
        if is_comment_mark(first) {
            let offset = line.as_ptr() as usize - source.as_ptr() as usize;
            starts.push(offset);
            continue;
        }
        for (col, &b) in line.iter().enumerate().take(5) {
            match b {
                b' ' => continue,
                b'\t' => break,
                _ if b.is_ascii_alphabetic() && col > 0 => return None,
                _ => break,
            }
        }
    }
    if starts.is_empty() {
        return None;
    }
    let mut out = source.to_vec();
    for i in starts {
        out[i] = b'!';
    }
    Some(out)
}

struct FortranWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    module: String,
    names: Names<'a>,
    /// The registrar-verb gate: ESMF/NUOPC hand a component's phase
    /// routines to the framework by name
    /// (`call NUOPC_CompSpecialize(m, specLabel=l, specRoutine=Advance)`).
    ctx: crate::ExtractCtx<'a>,
}

impl<'a> FortranWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.module.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.module)
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            // The module's name holds up to its `end module`: a program unit
            // written after it is not one of its procedures.
            "module" => {
                let name = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "module_statement")
                    .and_then(|s| self.module_name(s))
                    .unwrap_or_default();
                let outer = std::mem::replace(&mut self.module, name.clone());
                let scope = self.names.enter_module(node, &name);
                self.walk_children(node);
                self.names.leave(scope);
                self.module = outer;
            }
            // The procedures of a submodule are its module's.
            "submodule" => {
                let scope = self.names.enter_submodule(node);
                let of = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "submodule_statement")
                    .and_then(|s| s.child_by_field_name("ancestor"))
                    .and_then(|a| a.named_child(0).or(Some(a)))
                    .map(|a| self.text(a).trim().to_string())
                    .unwrap_or_default();
                let outer = std::mem::replace(&mut self.module, of);
                self.walk_children(node);
                self.names.leave(scope);
                self.module = outer;
            }
            // Outside a `module` node: a module the grammar lost the
            // beginning or the end of.
            "module_statement" => {
                if node.parent().is_none_or(|p| p.kind() != "module")
                    && let Some(name) = self.module_name(node)
                {
                    self.names.enter_module(node, &name);
                    self.module = name;
                }
                self.walk_children(node);
            }
            "end_module_statement" => {
                if node.parent().is_none_or(|p| p.kind() != "module") {
                    self.names.leave_module();
                    self.module.clear();
                }
            }
            "use_statement" => {
                self.record_import(node);
                self.names.use_statement(node);
                self.walk_children(node);
            }
            // Match the enclosing form so the byte range covers the
            // body, not just the header line — needed for intra-file
            // edges to attribute call sites to their containing routine.
            "function" | "subroutine" | "program" | "module_procedure" => {
                let from = self.facts.definitions.len();
                self.record_callable(node);
                // A body inside an `interface` block declares a routine
                // defined elsewhere (or an abstract interface): a
                // declaration, not the routine.
                let in_interface = std::iter::successors(node.parent(), |n| n.parent())
                    .take_while(|n| {
                        !matches!(n.kind(), "function" | "subroutine" | "program")
                    })
                    .any(|n| n.kind() == "interface");
                super::attrs::mark_abstract_from(
                    &mut self.facts.definitions,
                    from,
                    in_interface,
                );
                if in_interface {
                    for d in &mut self.facts.definitions[from..] {
                        d.attributes.push(cgg_core::AMBIENT_DECLARATION.into());
                    }
                }
                let scope = self.names.enter_procedure(node);
                self.walk_children(node);
                self.names.leave(scope);
            }
            "interface" => {
                self.names.interface(node);
                self.walk_children(node);
            }
            "block_construct" | "associate_statement" | "type_statement" => {
                let scope = self.names.enter_block(node);
                self.walk_children(node);
                if let Some(outer) = scope {
                    self.names.leave(outer);
                }
            }
            "derived_type_definition" => {
                self.names.derived_type(node);
                let outer = self.names.set_in_type(true);
                self.walk_children(node);
                self.names.set_in_type(outer);
            }
            "variable_declaration" | "variable_modification" => {
                self.names.variables(node);
                self.walk_children(node);
            }
            "common_statement" => self.names.common(node),
            "private_statement" | "public_statement" => self.names.access(node),
            "include_statement" | "preproc_include" => self.names.includes(),
            "implicit_statement" => self.names.implicit(),
            "entry_statement" => self.names.entry(node),
            "pointer_association_statement" => {
                self.names.pointer_assignment(node);
                self.walk_children(node);
            }
            "assignment_statement"
            | "math_expression"
            | "relational_expression"
            | "logical_expression"
            | "concatenation_expression"
            | "unary_expression" => {
                self.names.operator(node);
                self.walk_children(node);
            }
            "call_expression" | "subroutine_call" => {
                if self.names.call(node) {
                    self.record_call(node);
                }
                self.walk_children(node);
            }
            _ => self.walk_children(node),
        }
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// The name a `module` statement gives.
    fn module_name(&self, statement: Node) -> Option<String> {
        statement
            .children(&mut statement.walk())
            .find(|c| c.kind() == "name")
            .map(|n| self.text(n).to_string())
    }

    fn record_import(&mut self, node: Node) {
        // use module_name
        // Find the name child
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32)
                && matches!(child.kind(), "name" | "module_name")
            {
                let module_name = self.text(child).to_string();
                // A `use` is in scope in the program unit (and its
                // `contains` part) or `block` it is written in.
                let scope = super::import_scope(
                    node,
                    &[
                        "subroutine",
                        "function",
                        "program",
                        "module",
                        "submodule",
                        "module_procedure",
                        "block_construct",
                        "interface",
                    ],
                );
                self.facts.imports.push(ImportRecord {
                    scope,
                    kind: "use".to_string(),
                    path: module_name.clone(),
                    alias: String::new(),
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                });
                self.record_use_list(node, &module_name, scope);
                break;
            }
        }
    }

    /// `use m, only: f, g` admits only the names listed; a rename
    /// `x => f` (in an `only` list or not) brings `f` in as `x` alone: a
    /// `use-rename` record (`m::f`, alias `x`) and, without `only`, a
    /// hiding list taking `f` away.
    fn record_use_list(&mut self, node: Node, module: &str, scope: Option<(u32, u32)>) {
        let site_byte = node.start_byte() as u32;
        let mut only: Option<Vec<String>> = None;
        let mut renamed: Vec<String> = Vec::new();
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            match child.kind() {
                "use_alias" => {
                    if let Some(orig) =
                        self.record_rename(child, module, scope, site_byte)
                    {
                        renamed.push(orig);
                    }
                }
                "included_items" => {
                    let names = only.get_or_insert_with(Vec::new);
                    let mut ic = child.walk();
                    for item in child.named_children(&mut ic) {
                        match item.kind() {
                            "identifier" => names.push(self.text(item).to_string()),
                            "use_alias" => {
                                self.record_rename(item, module, scope, site_byte);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let list = match only {
            Some(names) => Some((false, names)),
            None if !renamed.is_empty() => Some((true, renamed)),
            None => None,
        };
        if let Some((hiding, names)) = list {
            self.facts.import_lists.push(cgg_core::ImportList {
                path: module.to_string(),
                site_byte,
                hiding,
                names,
            });
        }
    }

    /// One `local => name` rename of a `use`: the original name.
    fn record_rename(
        &mut self,
        alias: Node,
        module: &str,
        scope: Option<(u32, u32)>,
        site_byte: u32,
    ) -> Option<String> {
        let mut c = alias.walk();
        let mut local = None;
        let mut orig = None;
        for part in alias.named_children(&mut c) {
            match part.kind() {
                "local_name" => local = Some(self.text(part).to_string()),
                "identifier" => orig = Some(self.text(part).to_string()),
                _ => {}
            }
        }
        let (local, orig) = (local?, orig?);
        if local.is_empty() || orig.is_empty() {
            return None;
        }
        self.facts.imports.push(ImportRecord {
            scope,
            kind: USE_RENAME_KIND.to_string(),
            path: format!("{module}::{orig}"),
            alias: local,
            site_line: (alias.start_position().row as u32) + 1,
            site_byte,
        });
        Some(orig)
    }

    fn record_callable(&mut self, node: Node) {
        // The header (`subroutine_statement` / `function_statement` /
        // `program_statement`) is a direct child of the enclosing form;
        // the routine's name lives inside that header.
        let header_kind = match node.kind() {
            "subroutine" => "subroutine_statement",
            "function" => "function_statement",
            "program" => "program_statement",
            "module_procedure" => "module_procedure_statement",
            _ => return,
        };
        let header = node
            .children(&mut node.walk())
            .find(|c| c.kind() == header_kind);
        let Some(header) = header else { return };
        let name = header
            .children(&mut header.walk())
            .find(|c| c.kind() == "name")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }

        let qn = self.qn(&name);
        let variant = DefVariant::FreeFunction;
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: if node.kind() == "program" {
                vec![cgg_core::FORTRAN_PROGRAM_ATTR.into()]
            } else {
                Vec::new()
            },
            ..Default::default()
        });
    }

    fn record_call(&mut self, node: Node) {
        // tree-sitter-fortran doesn't expose field names on call_expression /
        // subroutine_call. The callee is the first named `identifier` child.
        let mut c = node.walk();
        if !c.goto_first_child() {
            return;
        }
        loop {
            let n = c.node();
            if n.kind() == "identifier" {
                let name = self.text(n).to_string();
                if !name.is_empty() {
                    let extra =
                        super::registrar::capture(&self.ctx, node, self.source, &name);
                    self.facts.references.push(RefRecord {
                        name,
                        receiver_hint: String::new(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                    extra.into_facts(self.facts);
                }
                return;
            }
            if !c.goto_next_sibling() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_fortran::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        FortranPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.f90"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn module_and_functions() {
        let src = "module math_utils\ncontains\nfunction add(a, b) result(c)\nreal :: a, b, c\nc = a + b\nend function add\nend module math_utils\n";
        let f = extract(src);
        eprintln!("Definitions found: {}", f.definitions.len());
        for def in &f.definitions {
            eprintln!("  - {}: {}", def.simple_name, def.qualified_name);
        }
        assert!(!f.definitions.is_empty(), "Expected definitions, got none");
        assert_eq!(f.definitions[0].simple_name, "add");
    }

    /// `use m, only: f, x => g` admits `f` and brings `g` in as `x` only;
    /// a rename without `only` takes its original name away.
    #[test]
    fn use_only_lists_and_renames_are_recorded() {
        let f = extract(
            "subroutine a()\n  use mb, only: area, myvol => volume\n  use mc, rn => other\n  call area()\nend subroutine\n",
        );
        let lists: Vec<(&str, bool, Vec<&str>)> = f
            .import_lists
            .iter()
            .map(|l| {
                (
                    l.path.as_str(),
                    l.hiding,
                    l.names.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            lists,
            vec![("mb", false, vec!["area"]), ("mc", true, vec!["other"])]
        );
        let renames: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == USE_RENAME_KIND)
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(renames, vec![("mb::volume", "myvol"), ("mc::other", "rn")]);
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: a routine body in an `interface` block declares a
    // routine; the module procedure is the routine.
    #[test]
    fn interface_bodies_are_tagged_abstract() {
        let f = extract(
            "module m\n  interface\n    function g(x) result(r)\n      real :: x, r\n    end function g\n  end interface\ncontains\n  function g(x) result(r)\n    real :: x, r\n    r = x\n  end function g\nend module m\n",
        );
        assert_eq!(abstract_tags(&f, "m::g"), vec![true, false]);
    }

    /// Parse `src` as the pipeline does for a file at `path`: through
    /// `parse_source` when it rewrites, extracting from the original.
    fn extract_at(path: &str, src: &str) -> FileFacts {
        let rewritten = FortranPlugin.parse_source(Path::new(path), src.as_bytes());
        let mut p = Parser::new();
        p.set_language(&tree_sitter_fortran::LANGUAGE.into())
            .unwrap();
        let tree = p
            .parse(rewritten.as_deref().unwrap_or(src.as_bytes()), None)
            .unwrap();
        FortranPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from(path),
            &tree,
            src.as_bytes(),
        )
    }

    const FIXED_FORM: &str = "C*****************************\n\
        C   HEADER\n\
        *   another comment\n\
        \x20     SUBROUTINE UMAT(STRESS,\n\
        \x20    1 NTENS)\n\
        C   body\n\
        \x20     CALL HELPER(STRESS)\n\
        \x20     RETURN\n\
        \x20     END\n\
        c lower-case comment\n\
        \x20     SUBROUTINE HELPER(S)\n\
        \x20     RETURN\n\
        \x20     END\n";

    // P1 fixed-form rewrite: column-1 `C` comments sank every routine of
    // a fixed-form Abaqus UMAT file into ERROR nodes (0 callables).
    #[test]
    fn fixed_form_column_one_comments_do_not_hide_routines() {
        let f = extract_at("/t/umat.for", FIXED_FORM);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(
            names.iter().any(|n| n.eq_ignore_ascii_case("umat")),
            "{names:?}"
        );
        assert!(
            names.iter().any(|n| n.eq_ignore_ascii_case("helper")),
            "{names:?}"
        );
        // Same length, offsets unchanged, only column-1 marks touched.
        let r = FortranPlugin
            .parse_source(Path::new("/t/UMAT.F"), FIXED_FORM.as_bytes())
            .unwrap();
        assert_eq!(r.len(), FIXED_FORM.len());
        let text = String::from_utf8(r).unwrap();
        assert!(text.starts_with("!*****"), "{text}");
        assert!(text.contains("\n!   HEADER\n!   another"), "{text}");
        assert!(text.contains("\n! lower-case"), "{text}");
        assert!(text.contains("      CALL HELPER"), "{text}");
    }

    #[test]
    fn free_form_sources_are_never_rewritten() {
        // A free-form extension, whatever its content.
        assert!(
            FortranPlugin
                .parse_source(Path::new("/t/m.f90"), FIXED_FORM.as_bytes())
                .is_none()
        );
        // A `.f` file written in free form: `call` at column 1 is code.
        let free = "subroutine s()\ncall t()\nend subroutine s\n";
        assert!(
            FortranPlugin
                .parse_source(Path::new("/t/m.f"), free.as_bytes())
                .is_none()
        );
        // Indented free form: a letter in columns 2-5 is not fixed form.
        let indented =
            "module m\ncontains\n  subroutine s()\n  end subroutine s\nend module m\n";
        assert!(
            FortranPlugin
                .parse_source(Path::new("/t/m.f"), indented.as_bytes())
                .is_none()
        );
    }
}
