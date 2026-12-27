//! Verilog / SystemVerilog plugin.
//!
//! Definitions: modules, interfaces, programs, primitives, tasks, functions
//! and class methods. Sites: instantiations, `bind`, task and function
//! calls, `new` and system calls.
//!
//! The file is read from its tokens, not from the tree: the grammar takes
//! `do_it(1);`, `u1.run();` and any `` `ifdef `` in a port list for errors,
//! and one of those in the wrong place costs it the whole file. The
//! language closes everything it opens with a keyword of its own
//! (`endmodule`, `endtask`), so the tokens suffice.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, RefRecord, VerilogFacts, VerilogObject,
    VerilogObjectKind, VerilogPart, VerilogScope, VerilogScopeKind, VerilogSite,
    VerilogSiteKind, ids::FileId,
};
use std::path::Path;
use tree_sitter::Tree;

#[derive(Debug)]
pub struct VerilogPlugin;

impl LanguagePlugin for VerilogPlugin {
    fn id(&self) -> &'static str {
        "verilog"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".v", ".vh", ".sv", ".svh"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_verilog::LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        _tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "verilog");
        let old = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("v") || e.eq_ignore_ascii_case("vh"));
        Reader::new(source, old, &mut facts).run();
        facts
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum T {
    Id,
    Keyword,
    /// `$display`.
    System,
    /// `` `NAME ``.
    Macro,
    Number,
    Str,
    /// `::`.
    Scope,
    Punct(u8),
}

#[derive(Clone, Copy, Debug)]
struct Token {
    t: T,
    a: u32,
    b: u32,
    line: u32,
}

/// What the preprocessor does between two tokens.
#[derive(Clone, Copy, Debug)]
enum Directive {
    If,
    Else,
    Endif,
    /// `` `include `` of the path at these bytes.
    Include(u32, u32),
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

/// Words that name nothing, in either language.
fn is_keyword(w: &str) -> bool {
    matches!(
        w,
        "accept_on"
            | "alias"
            | "always"
            | "always_comb"
            | "always_ff"
            | "always_latch"
            | "and"
            | "assert"
            | "assign"
            | "assume"
            | "automatic"
            | "before"
            | "begin"
            | "bind"
            | "bins"
            | "binsof"
            | "bit"
            | "break"
            | "buf"
            | "bufif0"
            | "bufif1"
            | "byte"
            | "case"
            | "casex"
            | "casez"
            | "cell"
            | "chandle"
            | "checker"
            | "class"
            | "clocking"
            | "cmos"
            | "config"
            | "const"
            | "constraint"
            | "context"
            | "continue"
            | "cover"
            | "covergroup"
            | "coverpoint"
            | "cross"
            | "deassign"
            | "default"
            | "defparam"
            | "design"
            | "disable"
            | "dist"
            | "do"
            | "edge"
            | "else"
            | "end"
            | "endcase"
            | "endchecker"
            | "endclass"
            | "endclocking"
            | "endconfig"
            | "endfunction"
            | "endgenerate"
            | "endgroup"
            | "endinterface"
            | "endmodule"
            | "endpackage"
            | "endprimitive"
            | "endprogram"
            | "endproperty"
            | "endspecify"
            | "endsequence"
            | "endtable"
            | "endtask"
            | "enum"
            | "event"
            | "eventually"
            | "expect"
            | "export"
            | "extends"
            | "extern"
            | "final"
            | "first_match"
            | "for"
            | "force"
            | "foreach"
            | "forever"
            | "fork"
            | "forkjoin"
            | "function"
            | "generate"
            | "genvar"
            | "global"
            | "highz0"
            | "highz1"
            | "if"
            | "iff"
            | "ifnone"
            | "ignore_bins"
            | "illegal_bins"
            | "implements"
            | "implies"
            | "import"
            | "incdir"
            | "include"
            | "initial"
            | "inout"
            | "input"
            | "inside"
            | "instance"
            | "int"
            | "integer"
            | "interconnect"
            | "interface"
            | "intersect"
            | "join"
            | "join_any"
            | "join_none"
            | "large"
            | "let"
            | "liblist"
            | "library"
            | "local"
            | "localparam"
            | "logic"
            | "longint"
            | "macromodule"
            | "matches"
            | "medium"
            | "modport"
            | "module"
            | "nand"
            | "negedge"
            | "nettype"
            | "new"
            | "nexttime"
            | "nmos"
            | "nor"
            | "noshowcancelled"
            | "not"
            | "notif0"
            | "notif1"
            | "null"
            | "or"
            | "output"
            | "package"
            | "packed"
            | "parameter"
            | "pmos"
            | "posedge"
            | "primitive"
            | "priority"
            | "program"
            | "property"
            | "protected"
            | "pull0"
            | "pull1"
            | "pulldown"
            | "pullup"
            | "pulsestyle_ondetect"
            | "pulsestyle_onevent"
            | "pure"
            | "rand"
            | "randc"
            | "randcase"
            | "randsequence"
            | "rcmos"
            | "real"
            | "realtime"
            | "ref"
            | "reg"
            | "reject_on"
            | "release"
            | "repeat"
            | "restrict"
            | "return"
            | "rnmos"
            | "rpmos"
            | "rtran"
            | "rtranif0"
            | "rtranif1"
            | "s_always"
            | "s_eventually"
            | "s_nexttime"
            | "s_until"
            | "s_until_with"
            | "scalared"
            | "sequence"
            | "shortint"
            | "shortreal"
            | "showcancelled"
            | "signed"
            | "small"
            | "soft"
            | "solve"
            | "specify"
            | "specparam"
            | "static"
            | "string"
            | "strong"
            | "strong0"
            | "strong1"
            | "struct"
            | "super"
            | "supply0"
            | "supply1"
            | "sync_accept_on"
            | "sync_reject_on"
            | "table"
            | "tagged"
            | "task"
            | "this"
            | "throughout"
            | "time"
            | "timeprecision"
            | "timeunit"
            | "tran"
            | "tranif0"
            | "tranif1"
            | "tri"
            | "tri0"
            | "tri1"
            | "triand"
            | "trior"
            | "trireg"
            | "type"
            | "typedef"
            | "union"
            | "unique"
            | "unique0"
            | "unsigned"
            | "until"
            | "until_with"
            | "untyped"
            | "use"
            | "uwire"
            | "var"
            | "vectored"
            | "virtual"
            | "void"
            | "wait"
            | "wait_order"
            | "wand"
            | "weak"
            | "weak0"
            | "weak1"
            | "while"
            | "wildcard"
            | "wire"
            | "with"
            | "within"
            | "wor"
            | "xnor"
            | "xor"
    )
}

/// Keywords a declaration's type is made of.
fn is_type_word(w: &str) -> bool {
    matches!(
        w,
        "bit"
            | "byte"
            | "chandle"
            | "event"
            | "genvar"
            | "int"
            | "integer"
            | "interconnect"
            | "logic"
            | "longint"
            | "real"
            | "realtime"
            | "reg"
            | "shortint"
            | "shortreal"
            | "string"
            | "supply0"
            | "supply1"
            | "time"
            | "tri"
            | "tri0"
            | "tri1"
            | "triand"
            | "trior"
            | "trireg"
            | "uwire"
            | "void"
            | "wand"
            | "wire"
            | "wor"
    )
}

/// Keywords that may stand before a declaration's type.
fn is_qualifier(w: &str) -> bool {
    matches!(
        w,
        "automatic"
            | "const"
            | "global"
            | "inout"
            | "input"
            | "local"
            | "localparam"
            | "output"
            | "parameter"
            | "protected"
            | "rand"
            | "randc"
            | "ref"
            | "scalared"
            | "signed"
            | "specparam"
            | "static"
            | "unsigned"
            | "var"
            | "vectored"
            | "virtual"
    )
}

fn is_gate(w: &str) -> bool {
    matches!(
        w,
        "and"
            | "buf"
            | "bufif0"
            | "bufif1"
            | "cmos"
            | "nand"
            | "nmos"
            | "nor"
            | "not"
            | "notif0"
            | "notif1"
            | "or"
            | "pmos"
            | "pulldown"
            | "pullup"
            | "rcmos"
            | "rnmos"
            | "rpmos"
            | "rtran"
            | "rtranif0"
            | "rtranif1"
            | "tran"
            | "tranif0"
            | "tranif1"
            | "xnor"
            | "xor"
    )
}

/// The tokens of a file, and what the preprocessor does before the token of
/// each index. Both arms of an `` `ifdef `` are kept; a macro's definition
/// is not.
fn tokens(src: &[u8]) -> (Vec<Token>, Vec<(usize, Directive)>) {
    let mut out: Vec<Token> = Vec::with_capacity(src.len() / 5);
    let mut directives = Vec::new();
    let (mut i, mut line) = (0usize, 1u32);
    let at = |i: usize| src.get(i).copied().unwrap_or(0);
    let word = |mut i: usize| {
        while is_word(at(i)) {
            i += 1;
        }
        i
    };
    // The end of a line, past every backslash-continued one.
    let line_end = |mut i: usize| {
        while i < src.len() && at(i) != b'\n' {
            let more = at(i) == b'\\'
                && (at(i + 1) == b'\n' || at(i + 1) == b'\r' && at(i + 2) == b'\n');
            i += if !more {
                1
            } else if at(i + 1) == b'\r' {
                3
            } else {
                2
            };
        }
        i.min(src.len())
    };
    let quoted = |mut i: usize| {
        i += 1;
        while i < src.len() && at(i) != b'"' && at(i) != b'\n' {
            i += if at(i) == b'\\' { 2 } else { 1 };
        }
        (i + usize::from(at(i) == b'"')).min(src.len())
    };
    let find = |from: usize, what: &[u8]| {
        src.get(from..)
            .and_then(|s| s.windows(what.len()).position(|w| w == what))
            .map(|p| from + p + what.len())
    };
    while i < src.len() {
        let (c, from) = (src[i], i);
        let kind = match c {
            b'/' if at(i + 1) == b'/' => {
                while i < src.len() && src[i] != b'\n' {
                    i += 1;
                }
                None
            }
            b'/' if at(i + 1) == b'*' => {
                i = find(i + 2, b"*/").unwrap_or(src.len());
                None
            }
            // An attribute, not the `(*)` of a sensitivity list.
            b'(' if at(i + 1) == b'*' && {
                let mut j = i + 2;
                while at(j).is_ascii_whitespace() {
                    j += 1;
                }
                at(j) != b')'
            } =>
            {
                match find(i + 2, b"*)") {
                    Some(end) => {
                        i = end;
                        None
                    }
                    None => {
                        i += 1;
                        Some(T::Punct(c))
                    }
                }
            }
            b'"' => {
                i = quoted(i);
                Some(T::Str)
            }
            b'`' => {
                let end = word(i + 1);
                let name = std::str::from_utf8(&src[i + 1..end]).unwrap_or("");
                let n = out.len();
                let mut skip = |to: usize| {
                    i = to;
                    None
                };
                match name {
                    "define" | "undef" | "default_nettype" | "begin_keywords"
                    | "timescale" | "line" | "pragma" | "unconnected_drive" | "error"
                    | "warning" => skip(line_end(end)),
                    "ifdef" | "ifndef" | "elsif" => {
                        directives.push((
                            n,
                            if name == "elsif" {
                                Directive::Else
                            } else {
                                Directive::If
                            },
                        ));
                        let mut j = end;
                        while matches!(at(j), b' ' | b'\t') {
                            j += 1;
                        }
                        skip(word(j))
                    }
                    "else" | "endif" => {
                        directives.push((
                            n,
                            if name == "else" {
                                Directive::Else
                            } else {
                                Directive::Endif
                            },
                        ));
                        skip(end)
                    }
                    "include" => {
                        let mut j = end;
                        while matches!(at(j), b' ' | b'\t') {
                            j += 1;
                        }
                        let stop = match at(j) {
                            b'"' => quoted(j),
                            b'<' => find(j, b">").unwrap_or(j),
                            _ => j,
                        };
                        if stop > j + 2 {
                            directives.push((
                                n,
                                Directive::Include(j as u32 + 1, stop as u32 - 1),
                            ));
                        }
                        skip(stop)
                    }
                    "celldefine"
                    | "endcelldefine"
                    | "resetall"
                    | "end_keywords"
                    | "undefineall"
                    | "nounconnected_drive" => skip(end),
                    _ => {
                        i = end;
                        Some(T::Macro)
                    }
                }
            }
            // `\any-name ` up to the white space.
            b'\\' => {
                while i < src.len() && !src[i].is_ascii_whitespace() {
                    i += 1;
                }
                Some(T::Id)
            }
            b'$' => {
                i = word(i + 1);
                Some(T::System)
            }
            b'\'' => {
                i += 1;
                let base = i + usize::from(matches!(at(i), b's' | b'S'));
                if at(i).is_ascii_alphanumeric() {
                    i = word(base);
                    while matches!(at(i), b'?') || is_word(at(i)) {
                        i += 1;
                    }
                    Some(T::Number)
                } else {
                    Some(T::Punct(c))
                }
            }
            b'0'..=b'9' => {
                i = word(i);
                if at(i) == b'.' && at(i + 1).is_ascii_digit() {
                    i = word(i + 1);
                }
                Some(T::Number)
            }
            b':' if at(i + 1) == b':' => {
                i += 2;
                Some(T::Scope)
            }
            _ if c.is_ascii_alphabetic() || c == b'_' => {
                i = word(i);
                let w = std::str::from_utf8(&src[from..i]).unwrap_or("");
                Some(if is_keyword(w) { T::Keyword } else { T::Id })
            }
            _ => {
                i += 1;
                (!c.is_ascii_whitespace()).then_some(T::Punct(c))
            }
        };
        if let Some(t) = kind {
            out.push(Token {
                t,
                a: from as u32,
                b: i as u32,
                line,
            });
        }
        line += src[from..i.min(src.len())]
            .iter()
            .filter(|c| **c == b'\n')
            .count() as u32;
    }
    (out, directives)
}

/// Whether only SystemVerilog keeps `w` as a keyword, of the words a
/// Verilog file uses as names.
fn is_new_keyword(w: &str) -> bool {
    matches!(
        w,
        "alias"
            | "assert"
            | "assume"
            | "before"
            | "bind"
            | "bins"
            | "break"
            | "checker"
            | "class"
            | "clocking"
            | "const"
            | "context"
            | "continue"
            | "cover"
            | "cross"
            | "dist"
            | "do"
            | "expect"
            | "export"
            | "extends"
            | "extern"
            | "final"
            | "first_match"
            | "global"
            | "iff"
            | "implements"
            | "implies"
            | "import"
            | "inside"
            | "interface"
            | "intersect"
            | "join_any"
            | "join_none"
            | "let"
            | "local"
            | "matches"
            | "modport"
            | "new"
            | "nexttime"
            | "null"
            | "package"
            | "packed"
            | "priority"
            | "program"
            | "property"
            | "protected"
            | "pure"
            | "rand"
            | "randc"
            | "ref"
            | "restrict"
            | "return"
            | "sequence"
            | "soft"
            | "solve"
            | "static"
            | "strong"
            | "super"
            | "tagged"
            | "this"
            | "throughout"
            | "type"
            | "typedef"
            | "unique"
            | "unique0"
            | "until"
            | "untyped"
            | "var"
            | "virtual"
            | "wait_order"
            | "weak"
            | "wildcard"
            | "with"
            | "within"
    )
}

/// Read a SystemVerilog keyword as a name throughout a Verilog file that
/// declares one of that name (`task expect;`, `reg do;`).
fn free_names(src: &[u8], toks: &mut [Token]) {
    let text = |t: &Token| {
        let s = src.get(t.a as usize..t.b as usize).unwrap_or_default();
        std::str::from_utf8(s).unwrap_or("")
    };
    let mut names: Vec<String> = Vec::new();
    for w in toks.windows(3) {
        let declares = match w[0].t {
            T::Punct(b']') => true,
            T::Keyword => matches!(
                text(&w[0]),
                "function"
                    | "input"
                    | "inout"
                    | "integer"
                    | "module"
                    | "output"
                    | "reg"
                    | "task"
                    | "wire"
            ),
            _ => false,
        };
        let name = text(&w[1]);
        if declares
            && w[1].t == T::Keyword
            && matches!(w[2].t, T::Punct(b';' | b',' | b'='))
            && is_new_keyword(name)
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_string());
        }
    }
    if names.is_empty() {
        return;
    }
    for t in toks {
        if t.t == T::Keyword && names.iter().any(|n| n == text(t)) {
            t.t = T::Id;
        }
    }
}

/// For each bracket, the index of the one that closes it, or 0. Where the
/// arms of an `` `ifdef `` each close one, the last. `None` when brackets or
/// `` `ifdef ``s nest past [`crate::MAX_NESTING`].
fn mates(toks: &[Token], directives: &[(usize, Directive)]) -> Option<Vec<u32>> {
    let mut mate = vec![0u32; toks.len()];
    let mut open: Vec<(u8, u32)> = Vec::new();
    let mut saved: Vec<Vec<(u8, u32)>> = Vec::new();
    let mut next = directives.iter().peekable();
    for (i, t) in toks.iter().enumerate() {
        while let Some((_, d)) = next.next_if(|(at, _)| *at <= i) {
            match d {
                Directive::If => saved.push(open.clone()),
                Directive::Else => open = saved.last().cloned().unwrap_or(open),
                Directive::Endif => {
                    saved.pop();
                }
                Directive::Include(..) => {}
            }
        }
        if open.len() > crate::MAX_NESTING || saved.len() > crate::MAX_NESTING {
            return None;
        }
        match t.t {
            T::Punct(c @ (b'(' | b'[' | b'{')) => open.push((c, i as u32)),
            T::Punct(c @ (b')' | b']' | b'}')) => {
                let want = match c {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if let Some(at) = open.iter().rposition(|(o, _)| *o == want) {
                    mate[open[at].1 as usize] = i as u32;
                    open.truncate(at);
                }
            }
            _ => {}
        }
    }
    Some(mate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    /// Everything `endmodule`, `endinterface`, … closes.
    Unit,
    Class,
    Routine,
    Begin,
    Fork,
    Case,
    Checker,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    kind: BlockKind,
    scope: u32,
    /// Whether `scope` was made for this block.
    own: bool,
    /// Index into `FileFacts::definitions`.
    def: Option<usize>,
    /// Whether its statements are run in order (a call may stand alone).
    procedural: bool,
    /// Whether it is the statement of an `always`, `initial` or `final`.
    once: bool,
}

/// Bracket nesting past which nothing is read.
const MAX_NESTING: u32 = 200;
/// Parts of a hierarchical name past which it is not read.
const MAX_PATH: usize = 24;

struct Reader<'a> {
    src: &'a [u8],
    toks: Vec<Token>,
    mate: Vec<u32>,
    directives: Vec<(usize, Directive)>,
    facts: &'a mut FileFacts,
    out: VerilogFacts,
    stack: Vec<Block>,
    /// The next token begins a statement or an item.
    start: bool,
    /// Inside the statement of an `always`, `initial` or `final`.
    once: bool,
    /// `?` of the statement whose `:` has not come.
    ternary: u32,
    /// The token before the statement is a macro: it may be its type.
    after_macro: bool,
    /// Names `export "DPI-C"` lists, with their scope.
    dpi_exports: Vec<(u32, String)>,
    nesting: u32,
}

impl<'a> Reader<'a> {
    /// `old`: the file may be plain Verilog.
    fn new(src: &'a [u8], old: bool, facts: &'a mut FileFacts) -> Self {
        let (mut toks, directives) = tokens(src);
        if old {
            free_names(src, &mut toks);
        }
        let mate = mates(&toks, &directives).unwrap_or_else(|| {
            facts.too_deep = true;
            Vec::new()
        });
        let out = VerilogFacts {
            scopes: vec![VerilogScope::default()],
            ..Default::default()
        };
        Self {
            src,
            toks,
            mate,
            directives,
            facts,
            out,
            stack: Vec::new(),
            start: true,
            once: false,
            ternary: 0,
            after_macro: false,
            dpi_exports: Vec::new(),
            nesting: 0,
        }
    }

    fn slice(&self, a: u32, b: u32) -> &'a str {
        let s = self.src.get(a as usize..b as usize).unwrap_or_default();
        std::str::from_utf8(s).unwrap_or("")
    }

    fn text(&self, i: usize) -> &'a str {
        self.toks.get(i).map_or("", |t| self.slice(t.a, t.b))
    }

    /// The name at `i`, an escaped one without its backslash.
    fn name(&self, i: usize) -> &'a str {
        let t = self.text(i);
        t.strip_prefix('\\').unwrap_or(t)
    }

    fn is(&self, i: usize, c: u8) -> bool {
        self.toks.get(i).is_some_and(|t| t.t == T::Punct(c))
    }

    fn is_id(&self, i: usize) -> bool {
        self.toks.get(i).is_some_and(|t| t.t == T::Id)
    }

    fn is_scope(&self, i: usize) -> bool {
        self.toks.get(i).is_some_and(|t| t.t == T::Scope)
    }

    /// The keyword at `i`, or `""`.
    fn word(&self, i: usize) -> &'a str {
        match self.toks.get(i) {
            Some(t) if t.t == T::Keyword => self.slice(t.a, t.b),
            _ => "",
        }
    }

    /// The index past the bracket group that opens at `i`.
    fn past(&self, i: usize) -> Option<usize> {
        match self.mate.get(i) {
            Some(m) if *m > 0 => Some(*m as usize + 1),
            _ => None,
        }
    }

    /// The `;` that ends the statement at `i`, or the end of the file.
    fn semicolon(&self, mut i: usize) -> usize {
        while i < self.toks.len() && !self.is(i, b';') {
            i = match self.toks[i].t {
                T::Punct(b'(' | b'[' | b'{') => self.past(i).unwrap_or(i + 1),
                _ => i + 1,
            };
        }
        i
    }

    fn scope(&self) -> u32 {
        self.stack.last().map_or(0, |b| b.scope)
    }

    fn kind(&self) -> VerilogScopeKind {
        self.out.scopes[self.scope() as usize].kind
    }

    fn procedural(&self) -> bool {
        self.once || self.stack.last().is_some_and(|b| b.procedural)
    }

    fn new_scope(&mut self, scope: VerilogScope) -> u32 {
        self.out.scopes.push(scope);
        self.out.scopes.len() as u32 - 1
    }

    /// The scope a declaration here is in: a block gets one with its first.
    fn declaring(&mut self) -> u32 {
        let around = self.scope();
        match self.stack.last() {
            Some(b) if !b.own => {
                let scope = self.new_scope(VerilogScope {
                    kind: VerilogScopeKind::Block,
                    around,
                    ..Default::default()
                });
                if let Some(b) = self.stack.last_mut() {
                    b.scope = scope;
                    b.own = true;
                }
                scope
            }
            _ => around,
        }
    }

    fn declare(&mut self, name: &str, ty: &str, dims: u8, kind: VerilogObjectKind) {
        let scope = self.declaring();
        self.out.objects.push(VerilogObject {
            scope,
            name: name.to_string(),
            ty: ty.to_string(),
            dims,
            kind,
        });
    }

    /// `name` under the definitions, packages, classes and named blocks
    /// around `scope`.
    fn qualified(&self, scope: u32, name: &str) -> String {
        let mut parts = vec![name];
        let mut at = scope;
        while at > 0 {
            let s = &self.out.scopes[at as usize];
            if !s.name.is_empty() {
                parts.push(&s.name);
            }
            if !s.owner.is_empty() {
                parts.push(&s.owner);
            }
            at = s.around;
        }
        parts.reverse();
        parts.join(".")
    }

    fn reference(&mut self, i: usize, name: &str) -> RefRecord {
        let t = self.toks[i];
        RefRecord {
            name: name.to_string(),
            site_line: t.line,
            site_byte: t.a,
            ..Default::default()
        }
    }

    fn site(&mut self, i: usize, kind: VerilogSiteKind, path: Vec<VerilogPart>) {
        let scope = self.scope();
        self.out.sites.push(VerilogSite {
            byte: self.toks[i].a,
            scope,
            kind,
            path,
        });
    }

    /// Record the call whose name is token `i`, the last of `path`.
    fn call(&mut self, i: usize, path: &[VerilogPart], bare: bool) {
        let Some((last, receiver)) = path.split_last() else {
            return;
        };
        let mut hint = String::new();
        for (k, p) in receiver.iter().enumerate() {
            hint.push_str(&p.name);
            if k + 1 < receiver.len() {
                hint.push_str(if p.scoped { "::" } else { "." });
            }
        }
        let mut r = self.reference(i, &last.name);
        r.receiver_hint = hint;
        // An instance has none (`externals`).
        r.arity = Some(self.arguments(i + 1));
        r.paren_less = bare;
        self.facts.references.push(r);
        self.site(i, VerilogSiteKind::Call, path.to_vec());
    }

    /// How many arguments the bracket group at `i` holds.
    fn arguments(&self, i: usize) -> u32 {
        let Some(end) = self.past(i).filter(|e| *e > i + 2) else {
            return 0;
        };
        let (mut j, mut n) = (i + 1, 1);
        while j < end - 1 {
            n += u32::from(self.is(j, b','));
            j = self.past(j).unwrap_or(j + 1);
        }
        n
    }

    fn system(&mut self, i: usize) {
        let name = self.text(i);
        if name.len() > 1 {
            let r = self.reference(i, name);
            self.facts.references.push(r);
        }
    }

    // ----- expressions -----

    /// The calls written in tokens `a..b`.
    fn expr(&mut self, a: usize, b: usize) {
        if self.nesting >= MAX_NESTING {
            return;
        }
        self.nesting += 1;
        let mut i = a;
        while i < b {
            i = match self.toks[i].t {
                // `.port(value)`, and `.*`.
                T::Punct(b'.')
                    if !matches!(
                        self.toks.get(i + 1),
                        None | Some(Token { t: T::Punct(_), .. })
                    ) =>
                {
                    i + 2
                }
                _ => self.operand(i, false),
            };
        }
        self.nesting -= 1;
    }

    /// One token, bracket group or name of an expression.
    fn operand(&mut self, i: usize, start: bool) -> usize {
        match self.toks[i].t {
            T::Punct(b'(' | b'[' | b'{') => self.group(i),
            T::Id => self.path(i, start),
            T::System if matches!(self.text(i), "$unit" | "$root") => self.path(i, start),
            T::Keyword if matches!(self.text(i), "this" | "super") => self.path(i, start),
            T::System => {
                self.system(i);
                i + 1
            }
            _ => i + 1,
        }
    }

    /// Read the bracket group at `i`; the index past it.
    fn group(&mut self, i: usize) -> usize {
        match self.past(i) {
            Some(end) => {
                self.expr(i + 1, end - 1);
                end
            }
            None => i + 1,
        }
    }

    /// Read `a.b[1].f(x).g`, recording each call in it.
    fn path(&mut self, i: usize, start: bool) -> usize {
        let mut path: Vec<VerilogPart> = Vec::new();
        let (mut j, mut at) = (i, i);
        while path.len() < MAX_PATH {
            at = j;
            let name = self.name(j).to_string();
            j += 1;
            // `box#(int)::get()`.
            if self.is(j, b'#')
                && self.is(j + 1, b'(')
                && let Some(end) = self.past(j + 1)
                && self.is_scope(end)
            {
                j = self.group(j + 1);
            }
            let mut part = VerilogPart {
                name,
                ..Default::default()
            };
            while self.is(j, b'[') && self.past(j).is_some() {
                j = self.group(j);
                part.indices = part.indices.saturating_add(1);
            }
            if self.is(j, b'(') && part.indices == 0 && self.past(j).is_some() {
                part.called = true;
                path.push(part.clone());
                self.call(at, &path, false);
                path.pop();
                j = self.group(j);
                while self.is(j, b'[') && self.past(j).is_some() {
                    j = self.group(j);
                    part.indices = part.indices.saturating_add(1);
                }
            }
            let next = self.toks.get(j + 1).map(|t| t.t);
            let more = matches!(next, Some(T::Id | T::Keyword));
            part.scoped = more && self.is_scope(j);
            let dotted = more && self.is(j, b'.');
            path.push(part);
            if !dotted && !path.last().is_some_and(|p| p.scoped) {
                break;
            }
            j += 1;
        }
        if !start {
            return j;
        }
        let called = path.last().is_some_and(|p| p.called);
        let indexed = path.last().is_some_and(|p| p.indices > 0);
        if self.is(j, b';') {
            // A task is run by its name alone.
            if self.procedural() && !called && !indexed && !self.after_macro {
                self.call(at, &path, true);
            }
            return j;
        }
        let value = match () {
            _ if self.is(j, b'=') => j + 1,
            _ if self.is(j, b'<') && self.is(j + 1, b'=') => j + 2,
            _ => return j,
        };
        self.construction(value, path)
    }

    /// `new(…)` at `i`, the value of `path`; the index past it, or `i`.
    fn construction(&mut self, i: usize, path: Vec<VerilogPart>) -> usize {
        // `new[4]` makes an array and `new src` a copy.
        let args = self.is(i + 1, b'(');
        if self.word(i) != "new"
            || !(args || self.is(i + 1, b';') || self.is(i + 1, b','))
        {
            return i;
        }
        let mut r = self.reference(i, "new");
        r.receiver_hint = path.last().map_or(String::new(), |p| p.name.clone());
        r.arity = Some(self.arguments(i + 1));
        // Most classes declare none.
        r.paren_less = true;
        self.facts.references.push(r);
        self.site(i, VerilogSiteKind::New, path);
        if args { self.group(i + 1) } else { i + 1 }
    }

    // ----- declarations -----

    /// The type named at `i` (`p::c #(4)`, `bus.master`) and the index past
    /// it and its packed dimensions, when a name follows.
    fn named_type(&mut self, i: usize) -> Option<(String, usize)> {
        let mut ty = self.name(i).to_string();
        let mut j = i + 1;
        let mut groups: Vec<usize> = Vec::new();
        loop {
            if self.is(j, b'#') {
                if self.is(j + 1, b'(') {
                    groups.push(j + 1);
                    j = self.past(j + 1)?;
                } else {
                    j += 2;
                }
            }
            if !self.is_scope(j) || !self.is_id(j + 1) {
                break;
            }
            ty.push_str("::");
            ty.push_str(self.name(j + 1));
            j += 2;
        }
        // `bus.master b`: which modport is no matter here.
        if self.is(j, b'.') && self.is_id(j + 1) {
            j += 2;
        }
        while self.is(j, b'[') {
            groups.push(j);
            j = self.past(j)?;
        }
        if !self.is_id(j) {
            return None;
        }
        for g in groups {
            self.group(g);
        }
        Some((ty, j))
    }

    /// The type a declaration at `i` begins with, whether it declares a
    /// type parameter, and the index of the first name. No type: the one
    /// before it in the list goes on.
    fn declared_type(&mut self, i: usize) -> (Option<String>, bool, usize) {
        let mut j = i;
        let (mut ty, mut is_type) = (None, false);
        loop {
            let w = self.word(j);
            if matches!(w, "struct" | "union" | "enum") {
                ty = Some(String::new());
                while j < self.toks.len() && !self.is(j, b'{') && !self.is(j, b';') {
                    j += 1;
                }
                if self.is(j, b'{') {
                    j = self.group(j);
                }
            } else if w == "type" {
                if self.is(j + 1, b'(') {
                    ty = Some("?".into());
                    j = self.group(j + 1);
                } else {
                    is_type = true;
                    ty = Some("?".into());
                    j += 1;
                }
            } else if w == "interface" {
                // A generic interface port, or `virtual interface bus b`.
                if self.word(j.wrapping_sub(1)) != "virtual" {
                    ty = Some("?".into());
                }
                j += 1;
                if self.is(j, b'.') {
                    j += 2;
                }
            } else if is_type_word(w) || is_qualifier(w) {
                ty.get_or_insert_with(String::new);
                j += 1;
            } else if self.toks.get(j).is_some_and(|t| t.t == T::Macro) {
                ty = Some("?".into());
                j += 1;
                if self.is(j, b'(') {
                    j = self.group(j);
                }
            } else if self.is(j, b'[') || self.is(j, b'(') && j > i {
                // Dimensions; a net's strength.
                j = self.group(j);
            } else if self.is(j, b'#') {
                j = if self.is(j + 1, b'(') {
                    self.group(j + 1)
                } else {
                    j + 2
                };
            } else {
                break;
            }
        }
        if !is_type
            && ty.as_deref() != Some("?")
            && self.is_id(j)
            && let Some((named, at)) = self.named_type(j)
        {
            return (Some(named), false, at);
        }
        (ty, is_type, j)
    }

    /// The names at `i` on, up to `end` or what is no name.
    fn declarators(&mut self, i: usize, ty: &str, kind: VerilogObjectKind) -> usize {
        let mut j = i;
        while self.is_id(j) {
            let name = self.name(j).to_string();
            let mut dims = 0u8;
            j += 1;
            while self.is(j, b'[') && self.past(j).is_some() {
                j = self.group(j);
                dims = dims.saturating_add(1);
            }
            self.declare(&name, ty, dims, kind);
            if self.is(j, b'=') {
                let part = VerilogPart {
                    name,
                    ..Default::default()
                };
                j = self.construction(j + 1, vec![part]);
            }
            while j < self.toks.len() && !self.is(j, b',') && !self.is(j, b';') {
                j = self.operand(j, false);
            }
            if !self.is(j, b',') {
                break;
            }
            j += 1;
        }
        j
    }

    /// The declarations of a port, parameter or argument list, `a..b`.
    fn list(&mut self, a: usize, b: usize) {
        let mut i = a;
        let mut last: Option<(String, bool)> = None;
        while i < b {
            let (ty, is_type, mut j) = self.declared_type(i);
            j = j.min(b);
            if let Some(ty) = ty {
                last = Some((ty, is_type));
            }
            if j < b
                && self.is_id(j)
                && let Some((ty, is_type)) = last.clone()
            {
                let name = self.name(j).to_string();
                let mut dims = 0u8;
                j += 1;
                while j < b && self.is(j, b'[') && self.past(j).is_some() {
                    j = self.group(j);
                    dims = dims.saturating_add(1);
                }
                let kind = if is_type {
                    VerilogObjectKind::Type
                } else {
                    VerilogObjectKind::Value
                };
                self.declare(&name, &ty, dims, kind);
            }
            while j < b && !self.is(j, b',') {
                j = if self.is(j, b'.') {
                    j + 2
                } else {
                    self.operand(j, false)
                };
            }
            i = j + 1;
        }
    }

    // ----- scopes -----

    fn open(&mut self, kind: BlockKind, scope: u32, def: Option<usize>) {
        self.stack.push(Block {
            kind,
            scope,
            own: true,
            def,
            procedural: kind == BlockKind::Routine,
            once: false,
        });
        self.once = false;
    }

    fn define(
        &mut self,
        (from, to): (usize, usize),
        scope: VerilogScope,
        variant: DefVariant,
        attributes: Vec<String>,
    ) -> (u32, usize) {
        let (first, last) = (self.toks[from], self.toks[to.min(self.toks.len() - 1)]);
        let name = scope.name.clone();
        let mut path = name.clone();
        if !scope.owner.is_empty() {
            path = format!("{}.{name}", scope.owner);
        }
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: self.qualified(scope.around, &path),
            variant,
            start_line: first.line,
            end_line: last.line,
            start_byte: first.a,
            end_byte: self.src.len() as u32,
            signature_hint: super::extract_signature(
                self.slice(first.a, last.b).trim_end_matches(';'),
            ),
            attributes,
            ..Default::default()
        });
        (self.new_scope(scope), self.facts.definitions.len() - 1)
    }

    /// End the definition of `b` with token `i`.
    fn close(&mut self, b: Block, i: usize) {
        let t = match self.toks.get(i).or(self.toks.last()) {
            Some(t) => *t,
            None => return,
        };
        if let Some(d) = b.def {
            let d = &mut self.facts.definitions[d];
            d.end_byte = t.b;
            d.end_line = t.line;
            self.out.scopes[b.scope as usize].span = Some((d.start_byte, t.b));
        }
    }

    /// Close the blocks from index `keep` on, the last of them with token
    /// `i`.
    fn close_to(&mut self, keep: usize, i: usize) {
        while self.stack.len() > keep {
            if let Some(b) = self.stack.pop() {
                self.close(b, i);
            }
        }
    }

    /// Past `: name` at `i`.
    fn label(&self, i: usize) -> usize {
        if self.is(i, b':') && (self.is_id(i + 1) || self.word(i + 1) == "new") {
            i + 2
        } else {
            i
        }
    }

    /// The keyword at `i` closes the innermost block of one of `kinds`,
    /// unless a block of `within` is nearer.
    fn end(&mut self, i: usize, kinds: &[BlockKind], within: &[BlockKind]) -> usize {
        let at = self
            .stack
            .iter()
            .rposition(|b| kinds.contains(&b.kind) || within.contains(&b.kind));
        let mut once = false;
        if let Some(at) = at
            && kinds.contains(&self.stack[at].kind)
        {
            once = self.stack[at].once;
            self.close_to(at, i);
        }
        let next = self.label(i + 1);
        self.once = once && self.word(next) == "else";
        self.begin_statement();
        next
    }

    fn begin_statement(&mut self) {
        self.start = true;
        self.ternary = 0;
        self.after_macro = false;
    }

    /// `begin`, `fork` or `case`, with its label.
    fn block(&mut self, i: usize, kind: BlockKind, before: Option<&str>) -> usize {
        let next = if kind == BlockKind::Case {
            i
        } else {
            self.label(i)
        };
        let name = if next > i {
            Some(self.name(next - 1).to_string())
        } else {
            before.map(str::to_string)
        };
        let around = self.scope();
        // A generate block may name what it declares further down.
        let generate = kind == BlockKind::Begin && !self.procedural();
        let (scope, own) = match name.or(generate.then(String::new)) {
            Some(name) => (
                self.new_scope(VerilogScope {
                    kind: VerilogScopeKind::Block,
                    name,
                    around,
                    ..Default::default()
                }),
                true,
            ),
            None => (around, false),
        };
        self.stack.push(Block {
            kind,
            scope,
            own,
            def: None,
            procedural: self.procedural(),
            once: self.once,
        });
        self.once = false;
        self.begin_statement();
        next
    }

    // ----- items and statements -----

    fn run(mut self) {
        let mut saved: Vec<(Vec<Block>, bool, bool)> = Vec::new();
        let (mut i, mut d) = (0, 0);
        while i < self.toks.len() && !self.facts.too_deep {
            self.facts.too_deep = self.stack.len() > crate::MAX_NESTING;
            while let Some((at, directive)) = self.directives.get(d).copied()
                && at <= i
            {
                d += 1;
                match directive {
                    Directive::If => {
                        saved.push((self.stack.clone(), self.start, self.once));
                    }
                    Directive::Else => {
                        // The other arm starts where this one did.
                        if let Some((stack, start, once)) = saved.last().cloned() {
                            let same = self
                                .stack
                                .iter()
                                .zip(&stack)
                                .take_while(|(a, b)| {
                                    a.scope == b.scope && a.kind == b.kind
                                })
                                .count();
                            self.close_to(same, at.saturating_sub(1));
                            self.stack = stack;
                            self.start = start;
                            self.once = once;
                            self.ternary = 0;
                        }
                    }
                    Directive::Endif => {
                        saved.pop();
                    }
                    Directive::Include(a, b) => {
                        let path = self.slice(a, b).trim().replace('\\', "/");
                        let scope = self.scope();
                        self.out.includes.push((scope, path));
                    }
                }
            }
            i = if self.start {
                self.start = false;
                self.statement(i)
            } else {
                self.token(i)
            };
        }
        // Includes after the last token.
        for (_, directive) in self.directives.split_off(d.min(self.directives.len())) {
            if let Directive::Include(a, b) = directive {
                let path = self.slice(a, b).trim().replace('\\', "/");
                self.out.includes.push((0, path));
            }
        }
        self.close_to(0, self.toks.len());
        for (scope, name) in std::mem::take(&mut self.dpi_exports) {
            let exported = self.qualified(scope, &name);
            for d in &mut self.facts.definitions {
                if d.qualified_name == exported {
                    d.attributes.push(cgg_core::DPI_EXPORT_ATTR.into());
                }
            }
        }
        self.facts.references.sort_by_key(|r| r.site_byte);
        self.out.sites.sort_by_key(|s| s.byte);
        self.facts.verilog = Some(Box::new(self.out));
    }

    /// A token inside a statement.
    fn token(&mut self, i: usize) -> usize {
        match self.toks[i].t {
            T::Punct(b';') => {
                self.begin_statement();
                self.once = self.once && self.word(i + 1) == "else";
                i + 1
            }
            T::Punct(b'?') => {
                self.ternary += 1;
                i + 1
            }
            T::Punct(b':') => {
                if self.ternary > 0 {
                    self.ternary -= 1;
                } else {
                    // Past a label or a case item.
                    self.begin_statement();
                }
                i + 1
            }
            // A module begins one wherever a line above it lost its `;`.
            T::Keyword
                if matches!(
                    self.word(i),
                    "module"
                        | "macromodule"
                        | "primitive"
                        | "package"
                        | "function"
                        | "task"
                ) =>
            {
                self.begin_statement();
                self.start = false;
                self.statement(i)
            }
            T::Keyword => self.structure(i).unwrap_or_else(|| self.operand(i, false)),
            _ => self.operand(i, false),
        }
    }

    /// The keywords that open or close a block wherever they stand.
    fn structure(&mut self, i: usize) -> Option<usize> {
        use BlockKind::*;
        let units: &[BlockKind] = &[Unit];
        Some(match self.word(i) {
            "begin" => self.block(i + 1, Begin, None),
            "fork" => self.block(i + 1, Fork, None),
            "end" => self.end(i, &[Begin], &[Unit, Class, Routine, Fork, Case, Checker]),
            "join" | "join_any" | "join_none" => {
                self.end(i, &[Fork], &[Unit, Class, Routine, Checker])
            }
            "endcase" => self.end(i, &[Case], &[Unit, Class, Routine, Checker]),
            "endfunction" | "endtask" => self.end(i, &[Routine], &[Unit, Class, Checker]),
            "endclass" => self.end(i, &[Class], units),
            "endmodule" | "endinterface" | "endprogram" | "endpackage"
            | "endprimitive" => self.end(i, units, &[]),
            "endchecker" => self.end(i, &[Checker], units),
            "else" => {
                self.begin_statement();
                i + 1
            }
            "endgenerate" | "endproperty" | "endsequence" | "endclocking"
            | "endgroup" | "endspecify" | "endtable" | "endconfig" => {
                self.begin_statement();
                self.label(i + 1)
            }
            _ => return None,
        })
    }

    /// Past the keyword `end`, or past `i` when the file has none.
    fn skip_to(&mut self, i: usize, end: &str, read: bool) -> usize {
        let n = self.toks.len();
        match (i..n).find(|j| self.word(*j) == end) {
            Some(at) => {
                if read {
                    self.expr(i + 1, at);
                }
                self.begin_statement();
                self.label(at + 1)
            }
            None => i + 1,
        }
    }

    /// An item or a statement that begins at `i`.
    fn statement(&mut self, i: usize) -> usize {
        match self.toks[i].t {
            T::Id => self.named_statement(i),
            T::Keyword => self.keyword_statement(i),
            T::System => self.operand(i, true),
            T::Macro => {
                // A macro may be a whole item, with or without a `;`.
                let next = if self.is(i + 1, b'(') {
                    self.group(i + 1)
                } else {
                    i + 1
                };
                self.start = true;
                self.after_macro = true;
                next
            }
            T::Punct(b'@') => {
                let next = if self.is(i + 1, b'(') {
                    self.group(i + 1)
                } else if self.is_id(i + 1) {
                    self.path(i + 1, false)
                } else {
                    i + 2
                };
                self.begin_statement();
                next
            }
            T::Punct(b'#') => {
                let j = i + 1 + usize::from(self.is(i + 1, b'#'));
                let next = if self.is(j, b'(') {
                    self.group(j)
                } else {
                    j + 1
                };
                self.begin_statement();
                next
            }
            _ => self.token(i),
        }
    }

    fn named_statement(&mut self, i: usize) -> usize {
        // `name : begin`, `name : assert (…)`.
        if self.is(i + 1, b':') {
            if matches!(self.word(i + 2), "begin" | "fork") {
                let kind = if self.word(i + 2) == "begin" {
                    BlockKind::Begin
                } else {
                    BlockKind::Fork
                };
                return self.block(i + 3, kind, Some(self.name(i)));
            }
            self.begin_statement();
            return i + 2;
        }
        let item = !self.procedural();
        if self.after_macro {
            // `` `TYPE x; `` and `` `MODULE u(…); ``.
            let past =
                self.is(i + 1, b';') || self.is(i + 1, b',') || self.is(i + 1, b'=');
            if past {
                return self.declarators(i, "?", VerilogObjectKind::Value);
            }
            if item && self.is(i + 1, b'(') {
                return self.group(i + 1);
            }
        }
        let refs = self.facts.references.len();
        let sites = self.out.sites.len();
        if let Some((ty, j)) = self.named_type(i) {
            let mut k = j + 1;
            while self.is(k, b'[') {
                match self.past(k) {
                    Some(end) => k = end,
                    None => break,
                }
            }
            if self.is(k, b'(') && item && !ty.contains("::") {
                return self.instances(i, j, &ty, VerilogSiteKind::Instance);
            }
            if [b';', b',', b'='].iter().any(|c| self.is(k, *c)) {
                return self.declarators(j, &ty, VerilogObjectKind::Value);
            }
            // No declaration: what its brackets hold is read below.
            self.facts.references.truncate(refs);
            self.out.sites.truncate(sites);
        }
        // `my_udp (o, a, b);`: an instance needs no name of a primitive.
        if item
            && self.is(i + 1, b'(')
            && self
                .past(i + 1)
                .is_some_and(|e| self.is(e, b';') || self.is(e, b','))
            && matches!(
                self.kind(),
                VerilogScopeKind::Module
                    | VerilogScopeKind::Interface
                    | VerilogScopeKind::Block
            )
        {
            let ty = self.name(i).to_string();
            return self.instance_site(i, &ty, VerilogSiteKind::Instance, i + 1);
        }
        self.path(i, true)
    }

    fn instance_site(
        &mut self,
        i: usize,
        ty: &str,
        kind: VerilogSiteKind,
        next: usize,
    ) -> usize {
        let mut r = self.reference(i, ty);
        // Written in no module of its own: nothing to report when unbound.
        r.paren_less = matches!(kind, VerilogSiteKind::Bind(_));
        self.facts.references.push(r);
        let part = VerilogPart {
            name: ty.to_string(),
            ..Default::default()
        };
        self.site(i, kind, vec![part]);
        next
    }

    /// `ty u1(…), u2(…)`, the type at `i` and the first name at `j`.
    fn instances(
        &mut self,
        i: usize,
        mut j: usize,
        ty: &str,
        kind: VerilogSiteKind,
    ) -> usize {
        let bound = matches!(kind, VerilogSiteKind::Bind(_));
        self.instance_site(i, ty, kind, j);
        while self.is_id(j) {
            let name = self.name(j).to_string();
            j += 1;
            let mut dims = 0u8;
            while self.is(j, b'[') && self.past(j).is_some() {
                j = self.group(j);
                dims = dims.saturating_add(1);
            }
            if !bound {
                self.declare(&name, ty, dims, VerilogObjectKind::Instance);
            }
            if self.is(j, b'(') {
                j = self.group(j);
            }
            if !self.is(j, b',') {
                break;
            }
            j += 1;
        }
        j
    }

    fn keyword_statement(&mut self, i: usize) -> usize {
        if let Some(next) = self.structure(i) {
            return next;
        }
        let w = self.word(i);
        match w {
            "module" | "macromodule" | "package" | "program" | "primitive" => {
                self.unit(i, i + 1, w)
            }
            "interface" if self.word(i + 1) == "class" => self.class(i + 1),
            "interface" => self.unit(i, i + 1, w),
            "class" => self.class(i),
            "checker" if self.is_id(i + 1) => {
                let scope = self.new_scope(VerilogScope {
                    kind: VerilogScopeKind::Block,
                    name: self.name(i + 1).to_string(),
                    around: self.scope(),
                    ..Default::default()
                });
                self.open(BlockKind::Checker, scope, None);
                self.semicolon(i + 1)
            }
            "function" | "task" => self.routine(i, i, false),
            "extern" | "pure" | "virtual" | "static" | "protected" | "local"
            | "automatic" | "const" | "default" | "global" | "rand" | "randc" => {
                self.qualified_item(i)
            }
            "import" => self.import(i),
            "export" => self.export(i),
            "typedef" => self.typedef(i + 1),
            "bind" => self.bind(i + 1),
            "modport" | "nettype" | "alias" | "timeunit" | "timeprecision" => {
                self.semicolon(i)
            }
            "let" => {
                if self.is_id(i + 1) {
                    let name = self.name(i + 1).to_string();
                    self.declare(&name, "", 0, VerilogObjectKind::Prototype);
                }
                self.semicolon(i)
            }
            "constraint" => self.constraint(i),
            "covergroup" => self.skip_to(i, "endgroup", true),
            "specify" => self.skip_to(i, "endspecify", false),
            "table" => self.skip_to(i, "endtable", false),
            "config" => self.skip_to(i, "endconfig", false),
            "clocking" => self.clocking(i),
            "property" | "sequence" if self.is_id(i + 1) => {
                let name = self.name(i + 1).to_string();
                self.declare(&name, "", 0, VerilogObjectKind::Prototype);
                let end = if w == "property" {
                    "endproperty"
                } else {
                    "endsequence"
                };
                self.skip_to(i + 1, end, true)
            }
            "initial" | "final" | "always" | "always_comb" | "always_ff"
            | "always_latch" => {
                self.begin_statement();
                self.once = !self.procedural();
                i + 1
            }
            "generate" | "forever" | "do" | "unique" | "unique0" | "priority" => {
                self.begin_statement();
                i + 1
            }
            "if" | "for" | "foreach" | "while" | "repeat" | "wait"
                if self.is(i + 1, b'(') =>
            {
                let next = self.group(i + 1);
                self.begin_statement();
                next
            }
            "case" | "casex" | "casez" if self.is(i + 1, b'(') => {
                let next = self.group(i + 1);
                self.block(next, BlockKind::Case, None)
            }
            "randcase" => self.block(i + 1, BlockKind::Case, None),
            "assert" | "assume" | "cover" | "restrict" | "expect" => {
                let mut j = i + 1;
                while j < self.toks.len() && !self.is(j, b'(') && !self.is(j, b';') {
                    j += 1;
                }
                if self.is(j, b'(') {
                    j = self.group(j);
                    self.begin_statement();
                }
                j
            }
            _ if is_gate(w) => {
                // `and g1(o, a), g2(…);`
                let end = self.semicolon(i);
                let mut j = i + 1;
                while j < end {
                    j = match self.toks[j].t {
                        T::Punct(b'(' | b'[' | b'{') => self.group(j),
                        _ => j + 1,
                    };
                }
                end
            }
            "this" | "super" => self.path(i, true),
            _ if is_type_word(w)
                || is_qualifier(w)
                || matches!(w, "struct" | "union" | "enum" | "type") =>
            {
                self.declaration(i)
            }
            _ => self.token(i),
        }
    }

    /// A declaration that begins with a keyword.
    fn declaration(&mut self, i: usize) -> usize {
        // Ports declared in the body of the module.
        if matches!(self.word(i), "input" | "output" | "inout")
            && let Some(d) = self
                .stack
                .last()
                .and_then(|b| (b.kind == BlockKind::Unit).then_some(b.def).flatten())
        {
            let attributes = &mut self.facts.definitions[d].attributes;
            attributes.retain(|a| a != cgg_core::HDL_TESTBENCH_ATTR);
        }
        let (ty, is_type, j) = self.declared_type(i);
        let kind = if is_type {
            VerilogObjectKind::Type
        } else {
            VerilogObjectKind::Value
        };
        let j = self.declarators(j, ty.as_deref().unwrap_or("?"), kind);
        j.max(i + 1)
    }

    /// `static function`, `extern task`, `virtual class`, `rand int x`.
    fn qualified_item(&mut self, i: usize) -> usize {
        let mut j = i;
        let (mut prototype, mut fixed) = (false, false);
        loop {
            match self.word(j) {
                "extern" | "pure" => prototype = true,
                "static" => fixed = true,
                "virtual" | "protected" | "local" | "automatic" | "const" | "default"
                | "global" | "forkjoin" | "rand" | "randc" => {}
                _ => break,
            }
            j += 1;
        }
        // `virtual interface bus b;`, `virtual bus b;` are declarations.
        match self.word(j) {
            // The method a call through the base names.
            "function" | "task" if (i..j).any(|k| self.word(k) == "pure") => {
                let depth = self.stack.len();
                let end = self.routine(i, j, false);
                if self.stack.len() > depth {
                    if let Some(d) = self.facts.definitions.last_mut() {
                        d.attributes.push("abstract".into());
                    }
                    self.close_to(depth, end.min(self.toks.len() - 1));
                }
                end
            }
            "function" | "task" if prototype => self.prototype(j),
            "function" | "task" => self.routine(i, j, fixed),
            "class" => self.class(j),
            "constraint" => self.constraint(j),
            "clocking" => self.clocking(j),
            "module" | "macromodule" | "program" => self.semicolon(j),
            "interface" if prototype => self.semicolon(j),
            _ if self.word(i) == "default" => i + 1,
            _ => self.declaration(i),
        }
    }

    fn constraint(&mut self, i: usize) -> usize {
        let mut j = i;
        while j < self.toks.len() && !self.is(j, b'{') && !self.is(j, b';') {
            j += 1;
        }
        self.begin_statement();
        if self.is(j, b'{') {
            self.past(j).unwrap_or(j + 1)
        } else {
            j + 1
        }
    }

    fn clocking(&mut self, i: usize) -> usize {
        // `default clocking cb;` names one declared elsewhere.
        let end = self.semicolon(i);
        if (i..end).any(|j| self.is(j, b'@')) {
            self.skip_to(i, "endclocking", false)
        } else {
            end
        }
    }

    /// The name a routine's head at `i` (its `function` or `task`) gives,
    /// and where its arguments, or its `;`, begin.
    fn routine_name(&self, i: usize) -> Option<(usize, usize)> {
        let mut j = i + 1;
        while j < self.toks.len() {
            match self.toks[j].t {
                T::Punct(b'#') if self.is(j + 1, b'(') => j = self.past(j + 1)?,
                T::Punct(b'[' | b'{') => j = self.past(j)?,
                T::Punct(b'(' | b';') => {
                    let name = j - 1;
                    let named = self.is_id(name) || self.word(name) == "new";
                    return (name > i && named).then_some((name, j));
                }
                T::Punct(b'=' | b')') => return None,
                _ => j += 1,
            }
        }
        None
    }

    /// The type written in `a..b`, before a routine's name.
    fn result_type(&self, a: usize, b: usize) -> String {
        let mut ty = String::new();
        let mut j = a;
        while j < b {
            match self.toks[j].t {
                T::Id => {
                    if !ty.is_empty() {
                        ty.push_str("::");
                    }
                    ty.push_str(self.name(j));
                }
                T::Macro => return "?".into(),
                T::Punct(b'(' | b'[' | b'{') => {
                    j = self.past(j).unwrap_or(j + 1);
                    continue;
                }
                _ => {}
            }
            j += 1;
        }
        ty
    }

    fn prototype(&mut self, i: usize) -> usize {
        if let Some((name, _)) = self.routine_name(i) {
            let ty = self.result_type(i + 1, name);
            let name = self.name(name).to_string();
            self.declare(&name, &ty, 0, VerilogObjectKind::Prototype);
        }
        self.semicolon(i)
    }

    /// A task or function with a body: its first token at `from`, its
    /// keyword at `i`.
    fn routine(&mut self, from: usize, i: usize, fixed: bool) -> usize {
        let Some((name, args)) = self.routine_name(i) else {
            return i + 1;
        };
        // One routine holds no other: an earlier one was not closed.
        if let Some(at) = self
            .stack
            .iter()
            .rposition(|b| b.kind == BlockKind::Routine)
        {
            self.close_to(at, i.saturating_sub(1));
        }
        // `function int c::f();`, `task bus.send();`
        let (mut first, mut owner) = (name, Vec::new());
        while first > i + 2 && (self.is_scope(first - 1) || self.is(first - 1, b'.')) {
            let mut at = first - 2;
            // `box#(T)::get`.
            if self.is(at, b')') {
                match (i..at).find(|k| self.mate[*k] as usize == at) {
                    Some(open) if open > i + 2 => at = open - 2,
                    _ => break,
                }
            }
            if !self.is_id(at) {
                break;
            }
            owner.insert(0, self.name(at));
            first = at;
        }
        let mut ty = self.result_type(i + 1, first);
        let simple = self.name(name).to_string();
        let task = self.word(i) == "task";
        let in_class = !owner.is_empty() || self.kind() == VerilogScopeKind::Class;
        let variant = match self.kind() {
            _ if simple == "new" => DefVariant::Constructor,
            _ if fixed && in_class => DefVariant::StaticMethod,
            _ if in_class => DefVariant::InherentMethod,
            VerilogScopeKind::File | VerilogScopeKind::Package => {
                DefVariant::FreeFunction
            }
            _ => DefVariant::InherentMethod,
        };
        if simple == "new" {
            ty = "?".into();
        }
        let mut attributes = vec![if task { "task" } else { "function" }.to_string()];
        if in_class && matches!(simple.as_str(), "pre_randomize" | "post_randomize") {
            attributes.push(cgg_core::RANDOMIZE_HOOK_ATTR.into());
        }
        let end = self.semicolon(args);
        let scope = VerilogScope {
            kind: VerilogScopeKind::Routine,
            name: simple,
            around: self.scope(),
            span: None,
            ty,
            owner: owner.join("."),
            fixed,
            dynamic: (from..i).any(|j| self.word(j) == "virtual"),
        };
        let (scope, def) = self.define((i, end), scope, variant, attributes);
        self.open(BlockKind::Routine, scope, Some(def));
        // `[clog2(N)-1:0]` of the result.
        for j in i + 1..first {
            if self.is(j, b'[') {
                self.group(j);
            }
        }
        if self.is(args, b'(')
            && let Some(past) = self.past(args)
        {
            self.list(args + 1, past - 1);
        }
        end
    }

    fn unit(&mut self, i: usize, mut j: usize, word: &str) -> usize {
        while matches!(self.word(j), "automatic" | "static") {
            j += 1;
        }
        if !self.is_id(j) {
            return i + 1;
        }
        // A unit is in another or in none.
        let keep = self
            .stack
            .iter()
            .rposition(|b| b.kind == BlockKind::Unit)
            .map_or(0, |at| at + 1);
        self.close_to(keep, i.saturating_sub(1));
        let name = self.name(j).to_string();
        let kind = match word {
            "package" => VerilogScopeKind::Package,
            "interface" => VerilogScopeKind::Interface,
            _ => VerilogScopeKind::Module,
        };
        let scope = VerilogScope {
            kind,
            name,
            around: self.scope(),
            ..Default::default()
        };
        j += 1;
        if kind == VerilogScopeKind::Package {
            let scope = self.new_scope(scope);
            self.open(BlockKind::Unit, scope, None);
            return self.semicolon(j);
        }
        // `module m import p::*; #(…) (…);`
        let mut imports = Vec::new();
        while self.word(j) == "import" {
            imports.push(j);
            j = self.semicolon(j) + 1;
        }
        let end = self.semicolon(j);
        let mut attributes = vec![match word {
            "interface" => cgg_core::HDL_INTERFACE_ATTR.to_string(),
            "macromodule" => "module".to_string(),
            w => w.to_string(),
        }];
        let ports = (j..end).rev().find(|k| {
            self.is(*k, b'(') && !self.is(k.wrapping_sub(1), b'#') && {
                self.past(*k) == Some(end)
            }
        });
        if ports.is_none_or(|p| self.past(p) == Some(p + 2))
            && matches!(word, "module" | "macromodule" | "program")
        {
            attributes.push(cgg_core::HDL_TESTBENCH_ATTR.into());
        }
        let (scope, def) =
            self.define((i, end), scope, DefVariant::FreeFunction, attributes);
        self.open(BlockKind::Unit, scope, Some(def));
        for at in imports {
            self.import(at);
        }
        if self.is(j, b'#')
            && self.is(j + 1, b'(')
            && let Some(past) = self.past(j + 1)
        {
            self.list(j + 2, past - 1);
        }
        if let Some(p) = ports
            && let Some(past) = self.past(p)
        {
            self.list(p + 1, past - 1);
        }
        end
    }

    fn class(&mut self, i: usize) -> usize {
        let mut j = i + 1;
        while matches!(self.word(j), "automatic" | "static") {
            j += 1;
        }
        if !self.is_id(j) {
            return i + 1;
        }
        let end = self.semicolon(j);
        let base = (j..end).find(|k| self.word(*k) == "extends");
        let ty = base.map_or(String::new(), |k| {
            let mut stop = k + 1;
            while stop < end && self.word(stop).is_empty() && !self.is(stop, b'(') {
                stop = match self.is(stop, b'#') {
                    true => self.past(stop + 1).unwrap_or(stop + 1),
                    false => stop + 1,
                };
            }
            self.result_type(k + 1, stop)
        });
        let scope = VerilogScope {
            kind: VerilogScopeKind::Class,
            name: self.name(j).to_string(),
            around: self.scope(),
            ty,
            ..Default::default()
        };
        let scope = self.new_scope(scope);
        self.open(BlockKind::Class, scope, None);
        if self.is(j + 1, b'#')
            && let Some(past) = self.past(j + 2)
        {
            self.list(j + 3, past - 1);
        }
        end
    }

    fn import(&mut self, i: usize) -> usize {
        if self.toks.get(i + 1).is_some_and(|t| t.t == T::Str) {
            let end = self.semicolon(i);
            if let Some(at) =
                (i..end).find(|j| matches!(self.word(*j), "function" | "task"))
            {
                self.prototype(at);
            }
            return end;
        }
        let scope = self.declaring();
        self.packages(i + 1, scope, false)
    }

    /// `p::f, q::*` at `i`.
    fn packages(&mut self, i: usize, scope: u32, export: bool) -> usize {
        let mut j = i;
        while (self.is_id(j) || self.is(j, b'*')) && self.is_scope(j + 1) {
            let package = self.name(j).to_string();
            let name = if self.is(j + 2, b'*') {
                String::new()
            } else {
                self.name(j + 2).to_string()
            };
            let entry = (scope, package, name);
            let list = if export {
                &mut self.out.exports
            } else {
                &mut self.out.imports
            };
            // An import repeated before each use says nothing new.
            if !list.iter().rev().take(16).any(|e| *e == entry) {
                list.push(entry);
            }
            j += 3 + usize::from(self.is(j + 3, b','));
        }
        self.semicolon(j)
    }

    fn export(&mut self, i: usize) -> usize {
        let end = self.semicolon(i);
        if self.toks.get(i + 1).is_some_and(|t| t.t == T::Str) {
            // `export "DPI-C" [name =] function f;`
            if end > 0 && self.is_id(end - 1) {
                let name = self.name(end - 1).to_string();
                let scope = self.scope();
                self.dpi_exports.push((scope, name));
            }
            return end;
        }
        let scope = self.declaring();
        self.packages(i + 1, scope, true)
    }

    fn typedef(&mut self, i: usize) -> usize {
        let end = self.semicolon(i);
        // `typedef class c;` and `typedef c;` only announce the name.
        if self.word(i) == "class"
            || self.word(i) == "interface" && self.word(i + 1) == "class"
            || end <= i + 1
        {
            return end;
        }
        let (ty, _, j) = self.declared_type(i);
        self.declarators(j, ty.as_deref().unwrap_or("?"), VerilogObjectKind::Type);
        end
    }

    /// `bind target[: u1, u2] checker_module #(…) name (…);`
    fn bind(&mut self, i: usize) -> usize {
        let end = self.semicolon(i);
        let mut target = self.name(i).to_string();
        let mut j = i + 1;
        while self.is(j, b'.') || self.is(j, b',') || self.is(j, b':') || self.is(j, b'[')
        {
            if self.is(j, b'.') {
                target.clear();
            }
            j = match self.is(j, b'[') {
                true => self.past(j).unwrap_or(j + 1),
                false => j + 2,
            };
        }
        if self.is_id(j)
            && let Some((ty, name)) = self.named_type(j)
        {
            self.instances(j, name, &ty, VerilogSiteKind::Bind(target));
        }
        end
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
        p.set_language(&tree_sitter_verilog::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        VerilogPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.v"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn modules_are_callables() {
        let src = "module counter; endmodule\nmodule top;\n  counter c0();\nendmodule\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"counter"), "got: {names:?}");
        assert!(names.contains(&"top"), "got: {names:?}");
        assert!(
            f.references.iter().any(|r| r.name == "counter"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn task_and_function() {
        let src = "module M;\n  task do_it; endtask\n  function f; f = 0; endfunction\nendmodule\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"do_it"), "got: {names:?}");
        assert!(names.contains(&"f"), "got: {names:?}");
    }

    #[test]
    fn system_call_captured() {
        let src = "module M; initial begin $display(\"x\"); end endmodule\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "$display"),
            "refs: {:?}",
            f.references
        );
    }
}
