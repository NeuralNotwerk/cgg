//! CMake plugin — callable extraction.
//!
//! CMake has user-defined `function(name ...)` / `macro(name ...)`
//! blocks, and every other call is a `normal_command` invocation of
//! either a built-in (`add_library`, `target_link_libraries`, …) or a
//! user-defined function. `include(path)`, `add_subdirectory(dir)` and
//! `find_package(P)` are recorded as imports too.
//!
//! `cmake_language(CALL f)` and `cmake_language(EVAL CODE "f()")` call `f`;
//! `variable_watch(V f)` and `cmake_language(SET_DEPENDENCY_PROVIDER f …)`
//! name it as a value.

use super::bash::IN_FUNCTION;
use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, VALUE_REF_HINT,
    ids::FileId,
};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct CmakePlugin;

impl LanguagePlugin for CmakePlugin {
    fn id(&self) -> &'static str {
        "cmake"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".cmake"]
    }
    fn filenames(&self) -> &'static [&'static str] {
        &["CMakeLists.txt"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_cmake::LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "cmake");
        let mut w = CmakeWalker {
            source,
            facts: &mut facts,
            branches: Vec::new(),
        };
        w.walk(tree.root_node());
        facts
    }
}

/// How deep `cmake_language(EVAL CODE …)` text nested in such text is read.
const EVAL_DEPTH: u8 = 4;

struct CmakeWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    /// The conditions, loops and functions around the node being walked,
    /// outermost first ([`DefRecord::preproc_branches`]).
    branches: Vec<(u32, u32)>,
}

/// An argument's value: without its quotes or brackets.
struct Argument {
    text: String,
    quoted: bool,
    /// Where `text` starts, and the line of the argument.
    byte: usize,
    line: u32,
}

impl Argument {
    /// The command the argument names; `None` when a variable, a generator
    /// expression or a list leaves it open.
    fn command(&self) -> Option<&str> {
        (!self.text.is_empty()
            && !self
                .text
                .contains(|c: char| c.is_whitespace() || "$;\\\"()@<>#".contains(c)))
        .then_some(self.text.as_str())
    }
}

impl<'a> CmakeWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// The arguments of a command, those in nested parentheses left out.
    fn arguments(&self, command: Node) -> Vec<Argument> {
        let Some(list) = command
            .children(&mut command.walk())
            .find(|c| c.kind() == "argument_list")
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut depth = 0usize;
        for c in list.children(&mut list.walk()) {
            match c.kind() {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                "argument" if depth == 0 => out.push(self.argument(c)),
                _ => {}
            }
        }
        out
    }

    fn argument(&self, n: Node) -> Argument {
        let whole = self.text(n);
        let kind = n.named_child(0).map_or("", |c| c.kind());
        let (text, skipped) = match kind {
            "quoted_argument" => (
                whole
                    .strip_prefix('"')
                    .and_then(|t| t.strip_suffix('"'))
                    .unwrap_or(whole),
                1,
            ),
            "bracket_argument" => {
                // `[==[ … ]==]`
                let open = whole[1..].find('[').map_or(0, |i| i + 2);
                let end = whole.len().saturating_sub(open).max(open);
                (whole.get(open..end).unwrap_or(""), open)
            }
            _ => (whole, 0),
        };
        Argument {
            text: text.to_string(),
            quoted: kind == "quoted_argument",
            byte: n.start_byte() + skipped,
            line: (n.start_position().row as u32) + 1,
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "function_def" | "macro_def" => {
                self.record_block(node);
                self.branches.push((node.start_byte() as u32, IN_FUNCTION));
                self.walk_children(node);
                self.branches.pop();
                return;
            }
            "normal_command" => {
                self.record_call(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    fn walk_children(&mut self, node: Node) {
        let kind = node.kind();
        let conditional = matches!(kind, "if_condition" | "foreach_loop" | "while_loop");
        let mut arm = 0;
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                let child = c.node();
                // Two arms of one `if` never both run.
                if matches!(child.kind(), "elseif_command" | "else_command") {
                    arm += 1;
                }
                if conditional {
                    self.branches.push((node.start_byte() as u32, arm));
                }
                self.walk(child);
                if conditional {
                    self.branches.pop();
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn record_block(&mut self, node: Node) {
        let Some(header) = node
            .children(&mut node.walk())
            .find(|c| matches!(c.kind(), "function_command" | "macro_command"))
        else {
            return;
        };
        let Some(name) = self.arguments(header).into_iter().next().map(|a| a.text) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name.clone(),
            qualified_name: name,
            variant: DefVariant::FreeFunction,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            preproc_branches: self.branches.clone(),
            ..Default::default()
        });
    }

    fn record_call(&mut self, node: Node) {
        let Some(ident) = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "identifier")
        else {
            return;
        };
        let name = self.text(ident).to_string();
        if name.is_empty() {
            return;
        }
        let lower = name.to_ascii_lowercase();
        let site_line = (node.start_position().row as u32) + 1;
        let site_byte = node.start_byte() as u32;
        match lower.as_str() {
            "include" | "add_subdirectory" | "find_package" => {
                let path = self.arguments(node).into_iter().next().map(|a| a.text);
                if let Some(path) = path.filter(|p| !p.is_empty()) {
                    self.facts.imports.push(ImportRecord {
                        scope: None,
                        kind: lower,
                        path,
                        alias: String::new(),
                        site_line,
                        site_byte,
                    });
                }
            }
            "cmake_language" => {
                let args = self.arguments(node);
                self.record_cmake_language(&args, EVAL_DEPTH);
            }
            "variable_watch" => {
                if let Some(f) = self.arguments(node).get(1) {
                    self.push_named(f, true);
                }
            }
            _ => {}
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: String::new(),
            site_line,
            site_byte,
            ..Default::default()
        });
    }

    /// The command `arg` names, called or (`value`) handed over.
    fn push_named(&mut self, arg: &Argument, value: bool) {
        let Some(name) = arg.command() else { return };
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: if value { VALUE_REF_HINT } else { "" }.to_string(),
            site_line: arg.line,
            site_byte: arg.byte as u32,
            ..Default::default()
        });
    }

    fn record_cmake_language(&mut self, args: &[Argument], depth: u8) {
        match args.first().map(|a| a.text.as_str()) {
            Some("CALL") => self.record_command_call(&args[1..], depth),
            Some("DEFER") => {
                let mut rest = &args[1..];
                while let [option, _, tail @ ..] = rest
                    && matches!(option.text.as_str(), "DIRECTORY" | "ID" | "ID_VAR")
                {
                    rest = tail;
                }
                if let [call, command @ ..] = rest
                    && call.text == "CALL"
                {
                    self.record_command_call(command, depth);
                }
            }
            Some("EVAL") if args.get(1).is_some_and(|a| a.text == "CODE") => {
                for code in &args[2..] {
                    self.record_code(code, depth);
                }
            }
            Some("SET_DEPENDENCY_PROVIDER") => {
                if let Some(f) = args.get(1) {
                    self.push_named(f, true);
                }
            }
            _ => {}
        }
    }

    /// `cmake_language(CALL <command> <args>…)`, the command first.
    fn record_command_call(&mut self, command: &[Argument], depth: u8) {
        let Some(f) = command.first() else { return };
        self.push_named(f, false);
        if f.text.eq_ignore_ascii_case("cmake_language") {
            self.record_cmake_language(&command[1..], depth);
        }
    }

    /// The commands in the text of `cmake_language(EVAL CODE …)`. They run
    /// where it is written.
    fn record_code(&mut self, code: &Argument, depth: u8) {
        if depth == 0 || !code.text.contains('(') {
            return;
        }
        // The text the parser sees, and where each byte of it was written.
        let mut text: Vec<u8> = Vec::with_capacity(code.text.len());
        let mut at: Vec<usize> = Vec::with_capacity(code.text.len() + 1);
        let mut bytes = code.text.bytes().enumerate().peekable();
        while let Some((i, b)) = bytes.next() {
            at.push(code.byte + i);
            if b != b'\\' || !code.quoted {
                text.push(b);
                continue;
            }
            match bytes.next() {
                Some((_, b'n')) => text.push(b'\n'),
                Some((_, b't')) => text.push(b'\t'),
                Some((_, b'r')) => text.push(b'\r'),
                // A continued line.
                Some((_, b'\n')) => {
                    at.pop();
                }
                Some((_, c)) => text.push(c),
                None => {}
            }
        }
        let mut parser = tree_sitter::Parser::new();
        if parser
            .set_language(&tree_sitter_cmake::LANGUAGE.into())
            .is_err()
        {
            return;
        }
        let Some(tree) = parser.parse(&text, None) else {
            return;
        };
        let mut inner =
            FileFacts::new(self.facts.file, self.facts.path.clone(), "cmake");
        let mut w = CmakeWalker {
            source: &text,
            facts: &mut inner,
            branches: Vec::new(),
        };
        w.walk_code(tree.root_node(), depth - 1);
        // The line and byte the code was written at.
        let written = |line: &mut u32, byte: &mut u32| {
            let b = at.get(*byte as usize).copied().unwrap_or(code.byte);
            let before = &self.source[code.byte.min(b)..b];
            *line = code.line + before.iter().filter(|c| **c == b'\n').count() as u32;
            *byte = b as u32;
        };
        for mut r in inner.references {
            written(&mut r.site_line, &mut r.site_byte);
            self.facts.references.push(r);
        }
        for mut i in inner.imports {
            written(&mut i.site_line, &mut i.site_byte);
            self.facts.imports.push(i);
        }
    }

    /// The calls of evaluated code. One whose name follows text it is part
    /// of (`${prefix}_add(…)`) names no command.
    fn walk_code(&mut self, node: Node, depth: u8) {
        if node.kind() == "normal_command" {
            let start = node.start_byte();
            let whole = start == 0
                || self
                    .source
                    .get(start - 1)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b']');
            if whole {
                let nested = self
                    .text(node)
                    .get(..14)
                    .is_some_and(|t| t.eq_ignore_ascii_case("cmake_language"));
                if nested {
                    let args = self.arguments(node);
                    self.record_cmake_language(&args, depth);
                } else {
                    self.record_call(node);
                }
            }
            return;
        }
        let mut c = node.walk();
        let children: Vec<Node> = node.children(&mut c).collect();
        for child in children {
            self.walk_code(child, depth);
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
        p.set_language(&tree_sitter_cmake::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        CmakePlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.cmake"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn function_macro_and_call() {
        let src = "function(my_helper target)\n  add_library(${target} STATIC src.c)\nendfunction()\nmacro(noisy what)\n  message(STATUS ${what})\nendmacro()\nmy_helper(mylib)\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"my_helper"), "got: {names:?}");
        assert!(names.contains(&"noisy"), "got: {names:?}");
        assert!(f.references.iter().any(|r| r.name == "add_library"));
        assert!(f.references.iter().any(|r| r.name == "my_helper"));
    }

    #[test]
    fn include_is_import() {
        let src = "include(FetchContent)\nadd_subdirectory(deps/foo)\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "FetchContent" && i.kind == "include")
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "deps/foo" && i.kind == "add_subdirectory")
        );
    }
}
