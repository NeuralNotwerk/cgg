//! Assembly plugin — callable extraction.
//!
//! Assembly call graphs are pragmatically simple: each code `label:` is
//! a callable, and every call, jump or branch to a symbol (`call`, `jmp`,
//! `jcc`, `bl`, `b.cond`, `cbz`, RISC-V `j`/`tail`/`beq`…, `jal`) is a
//! call site. Local labels (`1:`, `.L*`) are branch targets inside a
//! function and data labels (in a data section, or in front of `.word`
//! and kin) are data, so neither is a callable. Under reference sites a
//! symbol whose address is taken (`la`/`lla`/`adr`/`lea`, `ldr =sym`,
//! AT&T `$sym`), laid down in a table (`.word`/`.quad`/`dd`…) or aliased
//! (`.set a, sym`) is a value reference. `.globl`/`.weak`/`global`/
//! `PUBLIC` set visibility.
//!
//! Assembly is one statement per line in every dialect, but the dialects
//! share neither comment characters nor operand syntax, and the tree-sitter
//! grammar drops a line it cannot read (`f: call g`, `ENTRY(f)`). So the
//! statements are read from the text ([`statements`]), not from the tree.
//! A function-defining macro (`SYM_FUNC_START(f)`, `cglobal f`, and any
//! `.macro` of the file whose body lays down `\\name:`) defines a callable
//! like a label does, and a use of a `.macro` of the file makes the calls of
//! its body.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, RefRecord, Vis, ids::FileId};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::Tree;

#[derive(Debug)]
pub struct AsmPlugin;

impl LanguagePlugin for AsmPlugin {
    fn id(&self) -> &'static str {
        "asm"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".s", ".S", ".asm"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_asm::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        _tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "asm");
        if is_symbol_list(source) {
            return facts;
        }
        let lines = LineIndex::new(source);
        let mut w = AsmReader {
            lines: &lines,
            facts: &mut facts,
            reference_sites: ctx.reference_sites,
            bounds: Vec::new(),
            globals: HashMap::new(),
            data_section: false,
            go: false,
            macros: c_macros(path, source),
            macro_budget: FILE_MACRO_BUDGET,
            no_macro_end: false,
            register_like: Vec::new(),
        };
        w.read(&statements(path, source));
        let AsmReader {
            mut bounds,
            globals,
            ..
        } = w;
        // Stretch each label's owned range to cover the instructions that
        // follow it — up to the next code or data label, section switch,
        // macro definition or EOF, so that the calls after the label are
        // attributed to it. Local labels (`1:`, `.L1:`) are not boundaries:
        // they sit inside the function.
        let total = source.len() as u32;
        bounds.extend(facts.definitions.iter().map(|d| d.start_byte));
        bounds.sort_unstable();
        bounds.dedup();
        for def in facts.definitions.iter_mut() {
            let next = bounds
                .get(bounds.partition_point(|&b| b <= def.start_byte))
                .copied()
                .unwrap_or(total);
            def.end_byte = next.saturating_sub(1).max(def.end_byte);
            def.end_line = lines.line(next);
        }
        // `.globl`/`.global`/`.weak` (GAS), `global` (NASM) and `PUBLIC`
        // (MASM) export a symbol to the linker. In a file that declares
        // any, a label it does not name is local to the object file.
        if !globals.is_empty() {
            for def in facts.definitions.iter_mut() {
                match globals.get(def.simple_name.as_str()) {
                    Some(token) => {
                        def.visibility = token.clone();
                        def.vis = Vis::Public;
                    }
                    None => {
                        def.visibility = "local".into();
                        def.vis = Vis::Private;
                    }
                }
            }
        }
        facts
    }
}

/// A file of labels with no code or data behind any of them: the symbol
/// list a linker stub library is assembled from (`.globl f`, `.type f,
/// %function;`, `f:`, on to the next name). It says which names a shared
/// library exports and implements none, so no call may end there. Any line
/// not known to emit nothing makes it an ordinary source.
fn is_symbol_list(source: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(source) else {
        return false;
    };
    let emits_nothing = |d: &str| {
        matches!(
            d,
            ".globl"
                | ".global"
                | ".weak"
                | ".local"
                | ".hidden"
                | ".protected"
                | ".internal"
                | ".type"
                | ".size"
                | ".text"
                | ".data"
                | ".bss"
                | ".rodata"
                | ".section"
                | ".previous"
                | ".align"
                | ".balign"
                | ".p2align"
        )
    };
    // `#define WEAK64 .weak`
    let mut directives: std::collections::HashSet<&str> = Default::default();
    let mut labels = false;
    for line in text.lines() {
        let line = line.trim();
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        if let Some(label) = line.strip_suffix(':') {
            if !label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'$'))
            {
                return false;
            }
            labels = true;
            continue;
        }
        if let Some(d) = first.strip_prefix('#') {
            match d {
                "define" => {
                    if let (Some(name), Some(d)) = (words.next(), words.next())
                        && emits_nothing(d)
                        && words.next().is_none()
                    {
                        directives.insert(name);
                    }
                }
                "if" | "ifdef" | "ifndef" | "elif" | "else" | "endif" | "undef" => {}
                _ => return false,
            }
            continue;
        }
        if !emits_nothing(first) && !directives.contains(first) {
            return false;
        }
        // `.globl f; f: ret` puts several statements on the line.
        if line
            .split_once(';')
            .is_some_and(|(_, rest)| !rest.trim().is_empty())
        {
            return false;
        }
    }
    labels
}

/// Mnemonics that transfer control to a labelled target: calls, jumps
/// and conditional branches, across x86, ARM/AArch64, RISC-V and MIPS.
/// A jump or tail call to a label is recorded like a call — it is the
/// only way that label's code runs.
fn is_call_mnemonic(mn: &str) -> bool {
    let mn = mn.to_ascii_lowercase();
    // AArch64 conditional branches (`b.eq`, `b.hs`, ...).
    if let Some(cond) = mn.strip_prefix("b.") {
        return !cond.is_empty() && cond.chars().all(|c| c.is_ascii_alphabetic());
    }
    // Thumb width suffixes (`b.w`, `bl.n`) and PowerPC branch hints (`beq+`).
    let mn = mn
        .strip_suffix(".w")
        .or_else(|| mn.strip_suffix(".n"))
        .unwrap_or(&mn)
        .trim_end_matches(['+', '-']);
    // Conditional ARM calls (`bleq f`, `blxne r3`).
    if let Some(cond) = mn.strip_prefix("blx").or_else(|| mn.strip_prefix("bl"))
        && matches!(
            cond,
            "eq" | "ne"
                | "cs"
                | "cc"
                | "hs"
                | "lo"
                | "mi"
                | "pl"
                | "vs"
                | "vc"
                | "hi"
                | "ls"
                | "ge"
                | "lt"
                | "gt"
                | "le"
                | "al"
        )
    {
        return true;
    }
    matches!(
        mn,
        // x86
        "call" | "callq" | "calll" | "callw"
        | "jmp" | "jmpq" | "jmpl" | "jmpw"
        | "je" | "jne" | "jz" | "jnz" | "jg" | "jge" | "jl" | "jle"
        | "ja" | "jae" | "jb" | "jbe" | "jo" | "jno" | "js" | "jns"
        | "jc" | "jnc" | "jp" | "jnp" | "jpe" | "jpo" | "jna" | "jnae"
        | "jnb" | "jnbe" | "jng" | "jnge" | "jnl" | "jnle"
        | "jcxz" | "jecxz" | "jrcxz" | "loop" | "loope" | "loopne"
        | "loopz" | "loopnz"
        // ARM / AArch64
        | "bl" | "blx" | "bx" | "b"
        | "beq" | "bne" | "bcs" | "bcc" | "bhs" | "blo" | "bmi" | "bpl"
        | "bvs" | "bvc" | "bhi" | "bls" | "bge" | "blt" | "bgt" | "ble"
        | "cbz" | "cbnz" | "tbz" | "tbnz"
        // RISC-V (`call`/`tail`/`j` are assembler pseudo-instructions)
        | "jal" | "jalr" | "j" | "tail"
        | "bltu" | "bgeu" | "beqz" | "bnez" | "blez" | "bgez" | "bltz"
        | "bgtz" | "bgtu" | "bleu"
        // MIPS / PowerPC-ish
        | "bal" | "bgezal" | "bltzal" | "jr"
        | "beql" | "bnel" | "beqzl" | "bnezl" | "blezl" | "bgtzl" | "bgezl" | "bltzl"
        | "bdnz" | "bdz"
        // s390, Xtensa, AVR, m68k and 6502, Z80
        | "brasl" | "call0" | "call4" | "call8" | "call12"
        | "rcall" | "rjmp" | "jsr" | "bsr" | "bra" | "djnz"
    )
}

/// Instructions that load a symbol's address — the function is handed
/// on as a value (`lla a4, _trap_handler` then `csrw mtvec, a4`).
fn is_address_mnemonic(mn: &str) -> bool {
    matches!(
        mn.to_ascii_lowercase().as_str(),
        "la" | "lla" | "adr" | "adrp" | "adrl" | "lea" | "leaq" | "leal" | "leaw"
    )
}

/// Data directives wide enough to hold an address: every symbol operand
/// is a value (vector, syscall and jump tables). GAS spells them with a
/// leading `.`, NASM/MASM without.
fn is_data_directive(d: &str) -> bool {
    matches!(
        d.to_ascii_lowercase().as_str(),
        ".word"
            | ".long"
            | ".quad"
            | ".dword"
            | ".xword"
            | ".int"
            | ".4byte"
            | ".8byte"
            | ".ptr"
            | ".dc.a"
            | ".dc.l"
            | "dd"
            | "dq"
    )
}

/// Directives that lay down data or reserve space: a label in front of
/// one is a datum, not code.
fn is_data_layout_directive(d: &str) -> bool {
    is_data_directive(d)
        || matches!(
            d.to_ascii_lowercase().as_str(),
            ".byte"
                | ".short"
                | ".hword"
                | ".2byte"
                | ".half"
                | ".ascii"
                | ".asciz"
                | ".string"
                | ".space"
                | ".skip"
                | ".zero"
                | ".fill"
                | ".float"
                | ".double"
                | ".octa"
                | ".incbin"
                | ".comm"
                | ".lcomm"
                | "db"
                | "dw"
                | "dt"
                | "resb"
                | "resw"
                | "resd"
                | "resq"
                | "times"
                // Z80, 6502, 6809 and armasm; `X: EQU 5` is a constant.
                | "ds" | "defb" | "defw" | "defs" | "defm" | "equ"
                | ".db" | ".dw" | ".ds" | ".res" | ".addr" | ".dbyt"
                | "fcb" | "fcc" | "fdb" | "rmb"
                | "dcb" | "dcw" | "dcd" | "space"
        )
}

/// Directives naming the symbols the object file exports, and the token
/// recorded as their visibility.
fn export_directive(d: &str) -> Option<&'static str> {
    match d.to_ascii_lowercase().as_str() {
        ".globl" | ".global" | "global" | "public" | "export" | ".export" => {
            Some("global")
        }
        ".weak" | "weak" => Some("weak"),
        _ => None,
    }
}

/// Symbol aliases: `.set a, b` makes `a` another name for `b`.
fn is_alias_directive(d: &str) -> bool {
    matches!(
        d.to_ascii_lowercase().as_str(),
        ".set" | ".equ" | ".equiv" | ".thumb_set" | ".weakref"
    )
}

/// Section switches. `Some(true)` enters a data section.
fn section_switch(d: &str, operands: &str) -> Option<bool> {
    let d = d.to_ascii_lowercase();
    let named = |name: &str| {
        let n = name.trim().trim_matches('"').to_ascii_lowercase();
        n.starts_with(".data")
            || n.starts_with(".bss")
            || n.starts_with(".rodata")
            || n.starts_with(".sdata")
            || n.starts_with(".sbss")
            || n.starts_with(".tdata")
            || n.starts_with(".tbss")
            || n == "data"
            || n == "bss"
            || n == "rodata"
    };
    match d.as_str() {
        ".text" => Some(false),
        // MASM; `.code 16` is GAS for an operand size.
        ".code" if operands.is_empty() => Some(false),
        ".data" | ".bss" | ".rodata" => Some(true),
        ".section" | "section" | "segment" => {
            let first = operands.split([',', ' ', '\t']).next().unwrap_or("");
            Some(named(first))
        }
        _ => None,
    }
}

/// A label that is local to the assembler: GAS numeric labels (`1:`,
/// referenced as `1f`/`1b`) and `.L` labels, NASM `.`-prefixed labels
/// local to the previous label. They are branch targets inside a
/// function, never functions.
fn is_local_label(name: &str) -> bool {
    name.starts_with('.') || name.starts_with(|c: char| c.is_ascii_digit())
}

/// Register names written without a sigil (RISC-V, ARM/AArch64, Intel
/// syntax x86), which share the operand position with symbols.
fn is_register(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let numbered = |prefix: &str, max: u32| {
        n.strip_prefix(prefix)
            .and_then(|d| d.parse::<u32>().ok())
            .is_some_and(|v| v <= max)
    };
    if matches!(
        n.as_str(),
        "zero"
            | "ra"
            | "sp"
            | "gp"
            | "tp"
            | "fp"
            | "lr"
            | "pc"
            | "ip"
            | "sb"
            | "sl"
            | "xzr"
            | "wzr"
            | "rip"
            | "eip"
            | "rax"
            | "rbx"
            | "rcx"
            | "rdx"
            | "rsi"
            | "rdi"
            | "rbp"
            | "rsp"
            | "eax"
            | "ebx"
            | "ecx"
            | "edx"
            | "esi"
            | "edi"
            | "ebp"
            | "esp"
            | "ax"
            | "bx"
            | "cx"
            | "dx"
            | "si"
            | "di"
            | "bp"
            | "al"
            | "ah"
            | "bl"
            | "bh"
            | "cl"
            | "ch"
            | "dl"
            | "dh"
            | "sil"
            | "dil"
            | "bpl"
            | "spl"
            | "cs"
            | "ds"
            | "es"
            | "fs"
            | "gs"
            | "ss"
    ) {
        return true;
    }
    numbered("x", 31)
        || numbered("w", 30)
        || numbered("r", 15)
        || numbered("a", 7)
        || numbered("t", 6)
        || numbered("s", 11)
        || numbered("f", 31)
        || numbered("v", 31)
        || numbered("q", 31)
        || numbered("d", 31)
        || numbered("fa", 7)
        || numbered("ft", 11)
        || numbered("fs", 11)
        || numbered("xmm", 31)
        || numbered("ymm", 31)
        || numbered("zmm", 31)
        || numbered("cr", 15)
        || numbered("dr", 7)
        || n.strip_prefix('r')
            .and_then(|r| r.strip_suffix(['d', 'w', 'b']))
            .and_then(|d| d.parse::<u32>().ok())
            .is_some_and(|v| (8..=15).contains(&v))
}

/// The symbol an operand names, if any: `foo`, `foo@PLT`, `=foo` (ARM
/// literal pool), `$foo` (AT&T immediate, only when `immediate`),
/// `foo(%rip)`, `[foo]`, `[rel foo]`, `%lo(foo)`. Registers, numbers,
/// numeric local-label references (`1f`), `.L` labels and `.` are not.
fn operand_symbol(op: &str, immediate: bool) -> Option<&str> {
    let mut s = op.trim();
    s = s.strip_prefix('=').unwrap_or(s).trim_start();
    if let Some(rest) = s.strip_prefix('$') {
        if !immediate {
            return None;
        }
        s = rest;
    }
    // Intel size and distance keywords: `call qword [rel f]`, `jmp near f`.
    loop {
        let Some(kw) = [
            "qword ", "dword ", "word ", "byte ", "tword ", "ptr ", "near ", "far ",
            "short ",
        ]
        .into_iter()
        .find(|kw| {
            s.get(..kw.len())
                .is_some_and(|w| w.eq_ignore_ascii_case(kw))
        }) else {
            break;
        };
        s = s[kw.len()..].trim_start();
    }
    if let Some(rest) = s.strip_prefix('[') {
        s = rest.trim_start();
        s = s.strip_prefix("rel ").unwrap_or(s).trim_start();
    }
    if let Some(inner) = unwrap_symbol_macro(s) {
        s = inner;
    }
    // RISC-V relocation operators: `%pcrel_hi(sym)`, `%lo(sym)`.
    if s.starts_with('%') {
        let open = s.find('(')?;
        if !s[1..open]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return None;
        }
        s = &s[open + 1..];
    }
    let end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$'))
        .unwrap_or(s.len());
    let sym = &s[..end];
    if sym.is_empty()
        || sym == "."
        || sym.starts_with(|c: char| c.is_ascii_digit())
        || sym.starts_with(".L")
        || is_register(sym)
    {
        return None;
    }
    Some(sym)
}

/// Split an operand list on top-level commas (`foo(%rip), %rax`).
fn split_operands(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Byte offset → 1-based line.
struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    fn new(source: &[u8]) -> Self {
        let newlines = source.iter().enumerate().filter(|(_, b)| **b == b'\n');
        Self {
            starts: std::iter::once(0)
                .chain(newlines.map(|(i, _)| i as u32 + 1))
                .collect(),
        }
    }

    fn line(&self, byte: u32) -> u32 {
        self.starts.partition_point(|&s| s <= byte) as u32
    }
}

/// One statement of the file.
struct Statement {
    byte: u32,
    kind: StatementKind,
}

#[derive(Clone)]
enum StatementKind {
    /// `name:`, or `CNAME(name):` for the `name` in it.
    Label(String),
    /// A mnemonic, directive or macro, and the text of its operands.
    Op { head: String, ops: String },
}

/// The words GAS writes after `@` in `.type`, `.section` and relocations,
/// where `@` begins no comment.
fn is_at_word(w: &[u8]) -> bool {
    matches!(
        w,
        b"function"
            | b"object"
            | b"progbits"
            | b"nobits"
            | b"note"
            | b"notype"
            | b"common"
            | b"tls_object"
            | b"unwind"
            | b"init_array"
            | b"fini_array"
            | b"preinit_array"
            | b"gnu_indirect_function"
            | b"gnu_unique_object"
    )
}

fn is_symbol_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(b, b'_' | b'.' | b'$' | b'@' | b'?')
        || b >= 0x80
}

/// The source with comments, preprocessor lines and the bodies of `#define`s
/// blanked and every statement separator turned into a newline. Every byte
/// keeps its offset.
///
/// `;` begins a comment in NASM, MASM and armasm and separates statements in
/// GAS. A `.asm` file, or one with a line that begins with `;`, is of the
/// first kind. `#` and `@` are comments only where the operand syntax of ARM
/// (`#16`) and GAS (`f@PLT`, `@function`) leaves no other reading.
fn blank_comments(path: &Path, source: &[u8]) -> Vec<u8> {
    let first_byte = |line: &[u8]| line.iter().copied().find(|b| !b" \t\r".contains(b));
    let semicolon_comments = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("asm"))
        || source
            .split(|&b| b == b'\n')
            .any(|l| first_byte(l) == Some(b';'));
    let mut out = source.to_vec();
    let n = source.len();
    let line_end = |from: usize| {
        source[from..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(n, |p| from + p)
    };
    let mut i = 0;
    // The end of the line `i` is on.
    let mut eol = line_end(0);
    // The last non-blank byte of the statement so far, and whether a second
    // word has begun.
    let (mut last, mut words) = (0u8, 0u32);
    // Set once a `/*` has no end, so that no later one looks for it.
    let mut no_block_end = false;
    while i < n {
        let b = source[i];
        if i > eol {
            eol = line_end(i);
        }
        let after_space = i == 0 || source[i - 1].is_ascii_whitespace();
        let comment = match b {
            b'\n' => {
                (last, words) = (0, 0);
                i += 1;
                continue;
            }
            b'/' if source.get(i + 1) == Some(&b'/') => true,
            b'/' if source.get(i + 1) == Some(&b'*') && !no_block_end => {
                match source[i + 2..].windows(2).position(|w| w == b"*/") {
                    Some(p) => {
                        let end = i + 2 + p + 2;
                        for c in &mut out[i..end] {
                            if *c != b'\n' {
                                *c = b' ';
                            }
                        }
                        i = end;
                    }
                    None => {
                        no_block_end = true;
                        i += 2;
                    }
                }
                continue;
            }
            b';' if semicolon_comments => true,
            b';' => {
                out[i] = b'\n';
                (last, words) = (0, 0);
                i += 1;
                continue;
            }
            b'#' if last == 0 => {
                // A preprocessor line, with the lines a `\` continues it by.
                let mut end = eol;
                while end < n && source[..end].trim_ascii_end().ends_with(b"\\") {
                    let next = line_end(end + 1);
                    if source[end..next].trim_ascii().is_empty() {
                        break;
                    }
                    end = next;
                }
                for c in &mut out[i..end] {
                    if *c != b'\n' {
                        *c = b' ';
                    }
                }
                i = end;
                continue;
            }
            b'#' => {
                let immediate = source
                    .get(i + 1)
                    .is_some_and(|c| !c.is_ascii_whitespace() && *c != b'#')
                    && (words < 2 || b",[({+-=".contains(&last));
                after_space && !immediate
            }
            b'@' if after_space => {
                let word = source[i + 1..]
                    .iter()
                    .position(|c| !c.is_ascii_alphanumeric() && *c != b'_')
                    .map_or(&source[i + 1..], |p| &source[i + 1..i + 1 + p]);
                !is_at_word(word)
            }
            b'"' | b'\'' => {
                let end = eol;
                // GAS writes a character as `'c`, with no closing quote.
                let close = source[i + 1..end]
                    .iter()
                    .position(|&c| c == b)
                    .filter(|&p| b == b'"' || semicolon_comments || p <= 2);
                last = b;
                i = match close {
                    Some(mut p) => {
                        // An escaped quote of a GAS string does not end it.
                        while !semicolon_comments
                            && source[i + 1..i + 1 + p]
                                .iter()
                                .rev()
                                .take_while(|&&c| c == b'\\')
                                .count()
                                % 2
                                == 1
                        {
                            match source[i + 2 + p..end].iter().position(|&c| c == b) {
                                Some(q) => p += 1 + q,
                                None => break,
                            }
                        }
                        i + 2 + p
                    }
                    None => i + 1,
                };
                continue;
            }
            _ => false,
        };
        if comment {
            out[i..eol].fill(b' ');
            i = eol;
            continue;
        }
        if !b.is_ascii_whitespace() {
            if after_space {
                words += 1;
            }
            last = b;
        }
        i += 1;
    }
    out
}

/// The name in `CNAME(name)`, `_C_LABEL(name)`, `EXT(name)`: a macro that
/// decorates a symbol. Not `sym(%rip)`, `sym(a0)` or `sym(PLT)`.
fn unwrap_symbol_macro(s: &str) -> Option<&str> {
    let (outer, rest) = s.split_once('(')?;
    let (inner, rest) = rest.split_once(')')?;
    let (outer, inner) = (outer.trim(), inner.trim());
    (rest.trim_start().is_empty()
        && is_symbol_name(outer)
        && !outer.starts_with('.')
        && outer.bytes().any(|b| b.is_ascii_uppercase())
        && !outer.bytes().any(|b| b.is_ascii_lowercase())
        && is_symbol_name(inner)
        && !is_register(inner)
        && !matches!(
            inner.to_ascii_uppercase().as_str(),
            "PLT" | "GOT" | "GOTOFF" | "GOTPCREL" | "TLSGD" | "TLSLDM" | "SB"
        ))
    .then_some(inner)
}

/// A whole symbol name, as opposed to a piece of a macro (`\name`, `%1`,
/// `a##b`) or a number.
fn is_symbol_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'?'))
}

/// The statements of a file, in order.
fn statements(path: &Path, source: &[u8]) -> Vec<Statement> {
    let text = blank_comments(path, source);
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split(|&b| b == b'\n') {
        let line_start = start;
        start += line.len() + 1;
        let mut at = 0;
        loop {
            at += line[at..]
                .iter()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
            let rest = &line[at..];
            if rest.is_empty() {
                break;
            }
            let byte = (line_start + at) as u32;
            if let Some((name, len)) = label_at(rest) {
                out.push(Statement {
                    byte,
                    kind: StatementKind::Label(name),
                });
                at += len;
                continue;
            }
            let head_len = rest
                .iter()
                .position(|&b| b.is_ascii_whitespace() || b == b'(')
                .unwrap_or(rest.len());
            out.push(Statement {
                byte,
                kind: StatementKind::Op {
                    head: String::from_utf8_lossy(&rest[..head_len]).into_owned(),
                    ops: String::from_utf8_lossy(&rest[head_len..])
                        .trim()
                        .to_string(),
                },
            });
            break;
        }
    }
    out
}

/// The label a statement begins with, and the bytes it takes. The name may
/// hold a macro parameter (`\name\()_end`, `%1`).
fn label_at(s: &[u8]) -> Option<(String, usize)> {
    let blanks =
        |from: usize| s[from..].iter().take_while(|b| b" \t".contains(b)).count();
    let mut i = 0;
    while i < s.len() {
        if s[i..].starts_with(b"\\()") {
            i += 3;
        } else if is_symbol_byte(s[i]) || matches!(s[i], b'\\' | b'%' | b'&') {
            i += 1;
        } else {
            break;
        }
    }
    if i == 0 {
        return None;
    }
    let mut name_end = i;
    let mut end = i + blanks(i);
    if s.get(end) == Some(&b'(') {
        name_end = end + s[end..].iter().position(|&b| b == b')')? + 1;
        end = name_end + blanks(name_end);
    }
    if s.get(end) != Some(&b':') || s.get(end + 1) == Some(&b'=') {
        return None;
    }
    let text = String::from_utf8_lossy(&s[..name_end]);
    let name = if name_end > i {
        // `CNAME(\name):` in a macro body.
        unwrap_symbol_macro(&text.replace('\\', ""))?;
        let inner = text.split_once('(')?.1;
        inner.trim_end_matches(')').trim().to_string()
    } else if name_end < end && s.get(end + 1).is_some_and(|b| !b.is_ascii_whitespace())
        || s.get(end + 1).is_some_and(u8::is_ascii_digit)
    {
        // ca65 `bcc :+`, a branch to an unnamed label; armasm `IF :DEF:X`;
        // Hexagon `r17:16 = memd(r0)`, a register pair.
        return None;
    } else {
        text.into_owned()
    };
    // MASM `name::`.
    let colons = s[end..].iter().take_while(|&&b| b == b':').count();
    Some((name, end + colons))
}

/// Macros that begin a function, by the project or library that defines
/// them, and the visibility each gives the symbol.
fn function_macro(head: &str) -> Option<&'static str> {
    Some(match head {
        // Linux
        "SYM_FUNC_START"
        | "SYM_FUNC_START_NOALIGN"
        | "SYM_FUNC_START_PI"
        | "SYM_TYPED_FUNC_START"
        | "SYM_CODE_START"
        | "SYM_CODE_START_NOALIGN"
        | "SYM_INNER_LABEL"
        | "SYM_INNER_LABEL_ALIGN"
        | "_GLOBAL"
        | "_GLOBAL_TOC" => "global",
        "SYM_FUNC_START_LOCAL"
        | "SYM_FUNC_START_LOCAL_NOALIGN"
        | "SYM_CODE_START_LOCAL"
        | "SYM_CODE_START_LOCAL_NOALIGN" => "local",
        "SYM_FUNC_START_WEAK" | "SYM_FUNC_START_WEAK_NOALIGN" => "weak",
        // Linux before 5.5, glibc, the BSDs, bionic, newlib, MIPS
        "ENTRY" | "ENTRY_NP" | "ENTRY_CFI" | "ENTRY_CHK" | "ENTRY_P2ALIGN"
        | "ENTRY_NO_DWARF" | "ENTRY_TOCLESS" | "NENTRY" | "EENTRY" | "ARM_ENTRY"
        | "THUMB_ENTRY" | "LEAF" | "NESTED" | "FEXPORT" | "FUNC_START" => "global",
        "ENTRY_PRIVATE" | "ENTRY_LOCAL" | "STATIC_ENTRY" => "local",
        "WEAK" | "WEAK_ENTRY" => "weak",
        // LK, Zephyr-style and Trusted Firmware
        "FUNCTION" | "func" => "global",
        "LOCAL_FUNCTION" => "local",
        "WEAK_FUNCTION" => "weak",
        // LLVM runtimes
        "DEFINE_COMPILERRT_FUNCTION"
        | "DEFINE_COMPILERRT_THUMB_FUNCTION"
        | "DEFINE_LIBUNWIND_FUNCTION" => "global",
        "DEFINE_COMPILERRT_PRIVATE_FUNCTION" => "local",
        // x86inc, FFmpeg's asm.S, Windows ksamd64/ksarm64
        "cglobal" | "cvisible" | "LEAF_ENTRY" | "NESTED_ENTRY" => "global",
        "function" => "local",
        _ => return None,
    })
}

/// The function a macro use or a MASM/armasm `name PROC` begins, and its
/// visibility.
fn function_begun<'s>(head: &'s str, ops: &'s str) -> Option<(&'s str, &'static str)> {
    let first_word = ops.split_whitespace().next().unwrap_or("");
    if first_word.eq_ignore_ascii_case("proc") && is_symbol_name(head) {
        return Some((head, "global"));
    }
    // ca65; in GAS for IA-64 the label follows.
    if head == ".proc" && is_symbol_name(first_word) {
        return Some((first_word, ""));
    }
    let token = function_macro(head)?;
    let args = match ops.strip_prefix('(') {
        Some(inner) => &inner[..inner.rfind(')')?],
        // These two are words of other languages and mnemonics' neighbours:
        // read them only as the macro calls they are.
        None if matches!(head, "WEAK" | "ENTRY") => return None,
        None => ops,
    };
    let mut args = args.split(',').map(str::trim);
    let name = args.next()?;
    let name = unwrap_symbol_macro(name).unwrap_or(name);
    if !is_symbol_name(name) || is_register(name) || name.starts_with(".L") {
        return None;
    }
    let token = match args.next() {
        Some("SYM_L_LOCAL") => "local",
        Some("SYM_L_WEAK") => "weak",
        Some("export=1") if head == "function" => "global",
        _ => token,
    };
    Some((name, token))
}

/// A `.macro` (GAS), `%macro` (NASM) or `name MACRO` (MASM) of the file.
#[derive(Default)]
struct AsmMacro {
    /// Parameter names, each with its default; empty for NASM, whose
    /// parameters are `%1`, `%2`, …
    params: Vec<(String, String)>,
    /// Labels and operations of the body that hold a call or another macro.
    labels: Vec<String>,
    ops: Vec<(String, String)>,
}

/// How deep macros used by macros are followed, and how many of their
/// operations one use may read.
const MACRO_DEPTH: usize = 6;
const MACRO_BUDGET: usize = 256;
/// The same for all the uses of a file.
const FILE_MACRO_BUDGET: usize = 200_000;

/// The longest label or operand list a macro may make, in bytes, and the most
/// parameters one may have. Macros that repeat a parameter and use each other
/// (`m1 \x\x\x`) multiply its length at every level.
const MACRO_TEXT: usize = 512;
const MACRO_PARAMS: usize = 64;

/// Replace each macro parameter in `text` by its argument. `None` when the
/// result is longer than [`MACRO_TEXT`], which is seen before it is built.
fn substitute(text: &str, args: &[(String, String)]) -> Option<String> {
    let fits = |out: &str, more: &str| out.len() + more.len() <= MACRO_TEXT;
    if !text.contains(['\\', '%']) {
        return fits("", text).then(|| text.to_string());
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(['\\', '%']) {
        if !fits(&out, &rest[..i]) {
            return None;
        }
        out.push_str(&rest[..i]);
        let sigil = &rest[i..i + 1];
        rest = &rest[i + 1..];
        if sigil == "\\" && rest.starts_with("()") {
            rest = &rest[2..];
            continue;
        }
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        match args.iter().find(|(p, _)| p == &rest[..len]) {
            Some((_, v)) if len > 0 => {
                if !fits(&out, v) {
                    return None;
                }
                out.push_str(v);
                rest = &rest[len..];
            }
            _ => out.push_str(sigil),
        }
    }
    fits(&out, rest).then(|| {
        out.push_str(rest);
        out
    })
}

/// The `#define`s of the file that lay down a label or make a call
/// (`#define SYSCALL(name) .globl name; name: …`), as macros whose
/// parameters are written `\name`.
fn c_macros(path: &Path, source: &[u8]) -> HashMap<String, AsmMacro> {
    let mut out: HashMap<String, AsmMacro> = HashMap::new();
    let text = String::from_utf8_lossy(source);
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line
            .trim_start()
            .strip_prefix('#')
            .and_then(|l| l.trim_start().strip_prefix("define"))
            .filter(|l| l.starts_with([' ', '\t']))
        else {
            continue;
        };
        let mut joined = rest.trim().to_string();
        while joined.ends_with('\\') {
            joined.pop();
            joined.push(' ');
            match lines.next() {
                Some(l) => joined.push_str(l.trim_end()),
                None => break,
            }
        }
        let name_len = joined
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(joined.len());
        let (name, rest) = joined.split_at(name_len);
        let (params, body) = match rest.strip_prefix('(').and_then(|r| r.split_once(')'))
        {
            Some((params, body)) => (params, body),
            None => ("", rest),
        };
        let mut def = AsmMacro {
            params: params
                .split(',')
                .map(|p| (p.trim().to_string(), String::new()))
                .filter(|(p, _)| !p.is_empty())
                .collect(),
            ..Default::default()
        };
        if def.params.len() > MACRO_PARAMS {
            continue;
        }
        // Mark the parameters as GAS does, and paste.
        let mut marked = String::new();
        let mut rest = body;
        while !rest.is_empty() {
            let word = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            if word > 0 {
                if def.params.iter().any(|(p, _)| p == &rest[..word]) {
                    marked.push('\\');
                }
                marked.push_str(&rest[..word]);
                rest = &rest[word..];
            } else if let Some(r) = rest.strip_prefix("##") {
                marked.truncate(marked.trim_end().len());
                // `\a##b` is the parameter `a`, then `b`.
                marked.push_str("\\()");
                rest = r.trim_start();
            } else {
                let c = rest.chars().next().map_or(1, char::len_utf8);
                marked.push_str(&rest[..c]);
                rest = &rest[c..];
            }
        }
        for s in statements(path, marked.as_bytes()) {
            def.add(s.kind, &out);
        }
        if !(name.is_empty() || def.labels.is_empty() && def.ops.is_empty()) {
            out.entry(name.to_string()).or_insert(def);
        }
    }
    out
}

impl AsmMacro {
    /// Keep a statement of the body if it lays down a label named by a
    /// parameter, makes a call, exports a symbol or uses another macro.
    fn add(&mut self, s: StatementKind, macros: &HashMap<String, AsmMacro>) {
        match s {
            StatementKind::Label(l) => {
                if l.contains(['\\', '%']) {
                    self.labels.push(l);
                }
            }
            StatementKind::Op { head, ops } => {
                if is_call_mnemonic(&head)
                    || macros.contains_key(&head)
                    || function_macro(&head).is_some()
                    || export_directive(&head).is_some()
                {
                    self.ops.push((head, ops));
                }
            }
        }
    }

    fn arguments(&self, ops: &str) -> Vec<(String, String)> {
        let ops = match ops.strip_prefix('(').and_then(|o| o.strip_suffix(')')) {
            Some(inner) => inner.trim(),
            None => ops,
        };
        let given: Vec<&str> = if ops.is_empty() {
            Vec::new()
        } else if ops.contains(',') {
            let all = split_operands(ops).into_iter().map(str::trim);
            all.take(MACRO_PARAMS).collect()
        } else {
            // GAS also separates arguments by blanks.
            ops.split_whitespace().take(MACRO_PARAMS).collect()
        };
        if self.params.is_empty() {
            return given
                .iter()
                .enumerate()
                .map(|(i, v)| ((i + 1).to_string(), v.to_string()))
                .collect();
        }
        let mut args = self.params.clone();
        let mut next = 0;
        for v in given {
            if let Some((k, v)) = v.split_once('=')
                && let Some(p) = args.iter_mut().find(|(p, _)| p == k.trim())
            {
                p.1 = v.trim().to_string();
                continue;
            }
            if let Some(p) = args.get_mut(next) {
                p.1 = v.to_string();
            }
            next += 1;
        }
        args
    }
}

struct AsmReader<'a> {
    lines: &'a LineIndex,
    facts: &'a mut FileFacts,
    reference_sites: bool,
    /// Byte offsets that end the previous label's range without being a
    /// callable: data labels, section switches and macro definitions.
    bounds: Vec<u32>,
    /// Exported symbol → its directive token (`global`, `weak`).
    globals: HashMap<String, String>,
    /// Inside `.data`/`.bss`/`.rodata` (or a `.section` of those).
    data_section: bool,
    /// Inside Go assembly, whose labels are all local to their `TEXT`.
    go: bool,
    macros: HashMap<String, AsmMacro>,
    macro_budget: usize,
    /// A macro definition of the file has no end.
    no_macro_end: bool,
    /// Branches to a name that reads as a register (`bl f1`): calls when the
    /// file has a label of that name.
    register_like: Vec<(u32, String)>,
}

impl AsmReader<'_> {
    fn read(&mut self, stmts: &[Statement]) {
        // Whether the next operation at or after each statement lays down
        // data.
        let mut data_next = vec![false; stmts.len() + 1];
        for (i, s) in stmts.iter().enumerate().rev() {
            data_next[i] = match &s.kind {
                StatementKind::Op { head, .. } => is_data_layout_directive(head),
                StatementKind::Label(_) => data_next[i + 1],
            };
        }
        self.go = stmts.iter().any(|s| {
            matches!(&s.kind, StatementKind::Op { head, ops }
                if head == "TEXT" && ops.contains("(SB)"))
        });
        // A name just defined, with no operation since: `SYM_FUNC_START(f)`
        // followed by `f:` is one function.
        let mut fresh: Option<String> = None;
        let mut i = 0;
        while i < stmts.len() {
            let s = &stmts[i];
            i += 1;
            match &s.kind {
                StatementKind::Label(name) => {
                    if is_local_label(name) || !is_symbol_name(name) || self.go {
                        continue;
                    }
                    if fresh.as_ref() != Some(name) {
                        self.define(s.byte, name, data_next[i]);
                    }
                }
                StatementKind::Op { head, ops } => {
                    if !self.no_macro_end
                        && let Some((name, def)) = macro_header(head, ops)
                    {
                        self.bounds.push(s.byte);
                        i = self.read_macro(stmts, i, name, def);
                        fresh = None;
                        continue;
                    }
                    if self.use_macro(s.byte, head, ops, data_next[i]) {
                        fresh = None;
                        continue;
                    }
                    if let Some((name, token)) = function_begun(head, ops) {
                        if !token.is_empty() {
                            self.globals
                                .entry(name.to_string())
                                .or_insert_with(|| token.to_string());
                        }
                        self.define(s.byte, name, data_next[i]);
                        fresh = Some(name.to_string());
                        continue;
                    }
                    if !head.starts_with('.') {
                        fresh = None;
                    }
                    self.operation(s.byte, head, ops);
                }
            }
        }
        let labels: std::collections::HashSet<&str> = self
            .facts
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        let calls: Vec<(u32, String)> = std::mem::take(&mut self.register_like)
            .into_iter()
            .filter(|(_, name)| labels.contains(name.as_str()))
            .collect();
        for (byte, name) in calls {
            self.push_ref(byte, &name, false);
        }
    }

    /// Read a macro's body, from the statement after its header, and return
    /// the index after its end. The calls of the body are recorded where
    /// they stand too: outside every function, they say that their targets
    /// are used.
    fn read_macro(
        &mut self,
        stmts: &[Statement],
        from: usize,
        name: String,
        mut def: AsmMacro,
    ) -> usize {
        let (refs, held) = (self.facts.references.len(), self.register_like.len());
        let mut depth = 1;
        let mut i = from;
        while i < stmts.len() {
            let s = &stmts[i];
            i += 1;
            match &s.kind {
                StatementKind::Label(_) if depth == 1 => {
                    def.add(s.kind.clone(), &self.macros)
                }
                StatementKind::Label(_) => {}
                StatementKind::Op { head, ops } => {
                    if macro_header(head, ops).is_some() {
                        depth += 1;
                    } else if is_macro_end(head) {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else if depth == 1 {
                        if is_call_mnemonic(head) {
                            self.operation(s.byte, head, ops);
                        }
                        def.add(s.kind.clone(), &self.macros);
                    }
                }
            }
        }
        if depth > 0 {
            // No end this knows: the lines after the header are code.
            self.no_macro_end = true;
            self.facts.references.truncate(refs);
            self.register_like.truncate(held);
            return from;
        }
        if def.params.len() <= MACRO_PARAMS {
            self.macros.insert(name, def);
        }
        i
    }

    /// `head ops` as a use of a macro of the file: define the labels its body
    /// lays down and record the calls it makes, at the use.
    fn use_macro(&mut self, byte: u32, head: &str, ops: &str, data: bool) -> bool {
        if !self.macros.contains_key(head) {
            return false;
        }
        let mut labels = Vec::new();
        let mut calls = Vec::new();
        let allowed = MACRO_BUDGET.min(self.macro_budget);
        let mut budget = allowed;
        self.expand(head, ops, 0, &mut budget, &mut labels, &mut calls);
        self.macro_budget -= allowed - budget;
        if labels.is_empty()
            && calls.is_empty()
            && let Some((name, token)) = function_begun(head, ops)
        {
            // The body hands the name to a directive this does not read.
            labels.push(name.to_string());
            self.globals
                .entry(name.to_string())
                .or_insert_with(|| token.to_string());
        }
        for l in labels {
            self.define(byte, &l, data);
        }
        for (head, ops) in calls {
            self.operation(byte, &head, &ops);
        }
        true
    }

    fn expand(
        &self,
        head: &str,
        ops: &str,
        depth: usize,
        budget: &mut usize,
        labels: &mut Vec<String>,
        calls: &mut Vec<(String, String)>,
    ) {
        let Some(def) = self.macros.get(head).filter(|_| depth < MACRO_DEPTH) else {
            return;
        };
        let args = def.arguments(ops);
        for l in &def.labels {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            let Some(l) = substitute(l, &args) else {
                continue;
            };
            if !is_local_label(&l) && is_symbol_name(&l) && !labels.contains(&l) {
                labels.push(l);
            }
        }
        for (h, o) in &def.ops {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            let Some(o) = substitute(o, &args) else {
                continue;
            };
            if self.macros.contains_key(h) {
                self.expand(h, &o, depth + 1, budget, labels, calls);
            } else if let Some((name, _)) = function_begun(h, &o) {
                if !labels.iter().any(|l| l == name) {
                    labels.push(name.to_string());
                }
            } else if !o.contains('\\') && !calls.iter().any(|(_, c)| *c == o) {
                calls.push((h.clone(), o));
            }
        }
    }

    fn define(&mut self, byte: u32, name: &str, data: bool) {
        // A label in a data section, or one laying down data, names a
        // datum: not a callable, but it ends the code label before it.
        if self.data_section || data {
            self.bounds.push(byte);
            return;
        }
        let line = self.lines.line(byte);
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: name.to_string(),
            variant: DefVariant::FreeFunction,
            start_line: line,
            end_line: line,
            start_byte: byte,
            end_byte: byte + name.len() as u32,
            signature_hint: format!("{name}:"),
            visibility: String::new(),
            attributes: vec!["label".into()],
            ..Default::default()
        });
    }

    fn push_ref(&mut self, byte: u32, name: &str, value: bool) {
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: String::new(),
            site_line: self.lines.line(byte),
            site_byte: byte,
            value_ref: value,
            ..Default::default()
        });
    }

    fn operation(&mut self, byte: u32, head: &str, ops: &str) {
        // x86 prefixes a branch may carry.
        let (head, ops) = match head {
            "notrack" | "bnd" => {
                let end = ops.find(char::is_whitespace).unwrap_or(ops.len());
                (&ops[..end], ops[end..].trim_start())
            }
            _ => (head, ops),
        };
        if let Some(data) = section_switch(head, ops) {
            self.data_section = data;
            self.bounds.push(byte);
            return;
        }
        if head.starts_with("SYM_DATA") {
            self.bounds.push(byte);
            return;
        }
        if let Some(token) = export_directive(head) {
            for op in split_operands(ops) {
                // NASM `global f:function`.
                let op = op.split(':').next().unwrap_or(op);
                if let Some(sym) = operand_symbol(op, false) {
                    self.globals
                        .entry(sym.to_string())
                        .or_insert_with(|| token.to_string());
                }
            }
            return;
        }
        if is_call_mnemonic(head) {
            if self.go {
                return;
            }
            // The target is the last symbol operand: RISC-V and ARM write
            // the compared registers first (`beq a0, a1, target`,
            // `jal ra, target`).
            let operands = split_operands(ops);
            let target = operands
                .iter()
                .rev()
                .find_map(|op| {
                    let op = op.trim();
                    // `call *f@GOTPCREL(%rip)` calls `f` through its slot.
                    if let Some((before, _)) = op.split_once("@GOTPCREL") {
                        let at = before
                            .trim_end_matches(|c: char| {
                                c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$')
                            })
                            .len();
                        return operand_symbol(&before[at..], false);
                    }
                    // `call *%rax` / `jmp *table(,%rax,8)` is indirect.
                    if op.starts_with('*') || op.starts_with('%') {
                        return None;
                    }
                    operand_symbol(op.split('@').next().unwrap_or(op), false)
                })
                .map(str::to_string);
            if let Some(t) = target {
                self.push_ref(byte, &t, false);
            } else if let Some(last) = operands.last().map(|o| o.trim())
                && is_symbol_name(last)
                && is_register(last)
            {
                self.register_like.push((byte, last.to_string()));
            }
            return;
        }
        // `ldr pc, =f` jumps to `f`.
        if head.eq_ignore_ascii_case("ldr")
            && let Some((dst, src)) = ops.split_once(',')
            && dst.trim().eq_ignore_ascii_case("pc")
            && src.trim_start().starts_with('=')
        {
            if let Some(t) = operand_symbol(src, false) {
                self.push_ref(byte, t, false);
            }
            return;
        }
        if !self.reference_sites {
            return;
        }
        let operands = split_operands(ops);
        let mut values: Vec<String> = Vec::new();
        // `movl $(V2P(table)), %eax` names the C macro `V2P`; `%lo(x)` is an
        // operator, `x(%rip)` and `x(t0)` are addresses.
        for (i, _) in ops.match_indices('(') {
            let start = ops[..i]
                .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_')
                .len();
            let word = &ops[start..i];
            // Only as far as a register's name goes.
            let after = ops[i + 1..].trim_start();
            let inside = after
                .bytes()
                .take(8)
                .position(|b| matches!(b, b')' | b',' | b' '))
                .map_or("", |end| &after[..end]);
            if is_symbol_name(word)
                && !is_register(word)
                && !ops[..start].ends_with(['%', '.', ':'])
                && !after.starts_with('%')
                && !is_register(inside)
            {
                values.push(word.to_string());
            }
        }
        if is_address_mnemonic(head) || is_data_directive(head) {
            for op in &operands {
                if let Some(sym) =
                    operand_symbol(op.split('@').next().unwrap_or(op), false)
                {
                    values.push(sym.to_string());
                }
            }
        } else if is_alias_directive(head) {
            if let Some(sym) = operands.get(1).and_then(|op| operand_symbol(op, false)) {
                values.push(sym.to_string());
            }
        } else if head.starts_with("SYM_FUNC_ALIAS") {
            // `SYM_FUNC_ALIAS(alias, f)`
            let args = ops.trim_start_matches('(').trim_end_matches(')');
            if let Some(sym) = args
                .split(',')
                .nth(1)
                .and_then(|op| operand_symbol(op, false))
            {
                values.push(sym.to_string());
            }
        } else if !head.starts_with('.') {
            // `ldr x0, =sym` (literal pool) and AT&T `mov $sym, %rax`.
            for op in &operands {
                let op = op.trim();
                if (op.starts_with('=') || op.starts_with('$'))
                    && let Some(sym) = operand_symbol(op, true)
                {
                    values.push(sym.to_string());
                }
            }
        }
        for v in values {
            self.push_ref(byte, &v, true);
        }
    }
}

/// The macro a statement begins to define.
fn macro_header(head: &str, ops: &str) -> Option<(String, AsmMacro)> {
    let word = head.to_ascii_lowercase();
    let params = |text: &str| {
        text.split([',', ' ', '\t'])
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (name, default) = p.split_once('=').unwrap_or((p, ""));
                // `name:req`, `rest:vararg`
                let name = name.split(':').next().unwrap_or(name);
                (name.to_string(), default.to_string())
            })
            .collect()
    };
    match word.as_str() {
        ".macro" => {
            let end = ops.find([',', ' ', '\t']).unwrap_or(ops.len());
            Some((
                ops[..end].to_string(),
                AsmMacro {
                    params: params(&ops[end..]),
                    ..Default::default()
                },
            ))
        }
        "%macro" | "%imacro" => {
            let name = ops.split_whitespace().next()?;
            Some((name.to_string(), AsmMacro::default()))
        }
        _ => {
            let mut words = ops.split_whitespace();
            (words.next()?.eq_ignore_ascii_case("macro") && is_symbol_name(head))
                .then(|| (head.to_string(), AsmMacro::default()))
        }
    }
}

fn is_macro_end(head: &str) -> bool {
    matches!(
        head.to_ascii_lowercase().as_str(),
        ".endm" | ".endmacro" | "%endmacro" | "endm" | "mend"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_asm::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        AsmPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.s"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn labels_are_callables() {
        let src = "main:\n    ret\ngreet:\n    ret\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"main"), "got: {names:?}");
        assert!(names.contains(&"greet"), "got: {names:?}");
    }

    #[test]
    fn call_and_jmp_captured() {
        let src = "main:\n    call greet\n    jmp other\n    ret\n";
        let f = extract(src);
        let targets: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(targets.contains(&"greet"), "got: {targets:?}");
        assert!(targets.contains(&"other"), "got: {targets:?}");
    }

    #[test]
    fn registers_are_not_calls() {
        let src = "main:\n    movq %rsp, %rbp\n    ret\n";
        let f = extract(src);
        assert!(
            f.references.is_empty(),
            "should not capture mov: {:?}",
            f.references
        );
    }

    #[test]
    fn arm_bl_captured() {
        let src = "main:\n    bl greet\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "greet"),
            "refs: {:?}",
            f.references
        );
    }

    fn extract_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_asm::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        AsmPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/x.S"),
            &tree,
            src.as_bytes(),
        )
    }

    fn names(f: &FileFacts) -> Vec<&str> {
        f.definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect()
    }

    fn calls(f: &FileFacts) -> Vec<&str> {
        f.references
            .iter()
            .filter(|r| !r.value_ref)
            .map(|r| r.name.as_str())
            .collect()
    }

    fn values(f: &FileFacts) -> Vec<&str> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| r.name.as_str())
            .collect()
    }

    // P1 assembly: RISC-V `j`/`tail`/branches were not control transfers,
    // and the branch's target is its last operand, after the registers.
    #[test]
    fn riscv_jumps_and_branches_reach_their_target() {
        let src = "_start:\n\tj _start_real\n\ttail tail_fn\n\tbeq a0, a1, _try\n\
                   \tbnez t0, 1f\n\tjal ra, linked\n\tjalr ra\n\tjr t0\n\tcall callee\n\
                   1:\n\tret\n";
        let f = extract(src);
        assert_eq!(
            calls(&f),
            vec!["_start_real", "tail_fn", "_try", "linked", "callee"]
        );
    }

    #[test]
    fn arm_and_x86_branch_forms() {
        let src = "f:\n\tcbz x0, armtgt\n\tb.ne cond\n\tbx lr\n\tb .\n\
                   \tjmp *%rax\n\tcall foo@PLT\n\tjne near_tgt\n\tcall qword [rel slot]\n";
        let f = extract(src);
        assert_eq!(calls(&f), vec!["armtgt", "cond", "foo", "near_tgt", "slot"]);
    }

    #[test]
    fn local_and_data_labels_are_not_callables() {
        let src = "f:\n\tbnez a0, 1f\n1:\n\tret\n.Lloc:\n\tret\n\
                   _hdr:\n\t.word 0x1234\n\
                   g:\n\tret\n\
                   .data\nbuf:\n\tnop\n\
                   .text\nh:\n\tret\n";
        let f = extract(src);
        assert_eq!(names(&f), vec!["f", "g", "h"]);
        // `f` owns its local labels; the data label ends it.
        let f_def = &f.definitions[0];
        let hdr = src.find("_hdr").unwrap() as u32;
        assert!(f_def.end_byte < hdr, "{f_def:?}");
        assert!(f_def.end_byte > src.find(".Lloc").unwrap() as u32);
        // `g` ends at the section switch.
        assert!(f.definitions[1].end_byte < src.find(".data").unwrap() as u32);
    }

    #[test]
    fn address_taking_tables_and_aliases_are_value_references() {
        let src = "f:\n\tlla a4, _trap_handler\n\tla t0, %lo(lo_sym)\n\
                   \tadr x0, armsym\n\tldr x2, =pool_sym\n\
                   \tlea rax, [nasm_sym]\n\tleaq rip_sym(%rip), %rax\n\
                   \tmovq $imm_sym, %rax\n\tmovq $0x10, %rax\n\
                   \t.set alias, set_target\n\
                   table:\n\t.word vec_a\n\t.quad vec_b, vec_c\n\t.4byte 7\n";
        let f = extract_refs(src);
        assert_eq!(
            values(&f),
            vec![
                "_trap_handler",
                "lo_sym",
                "armsym",
                "pool_sym",
                "nasm_sym",
                "rip_sym",
                "imm_sym",
                "set_target",
                "vec_a",
                "vec_b",
                "vec_c",
            ]
        );
        // Without reference sites, none.
        assert!(values(&extract(src)).is_empty());
    }

    #[test]
    fn export_directives_set_visibility() {
        let src =
            "\t.globl a, b\n\t.weak c\na:\n\tret\nb:\n\tret\nc:\n\tret\nd:\n\tret\n";
        let f = extract(src);
        let vis: Vec<(&str, &str, Vis)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.visibility.as_str(), d.vis))
            .collect();
        assert_eq!(
            vis,
            vec![
                ("a", "global", Vis::Public),
                ("b", "global", Vis::Public),
                ("c", "weak", Vis::Public),
                ("d", "local", Vis::Private),
            ]
        );
        // NASM `global`, and a file declaring no export leaves all unknown.
        let nasm = extract(
            "global _start\nsection .text\n_start:\n\tcall kmain\nisr0:\n\tiret\nidt_table:\n\tdd isr0\n",
        );
        assert_eq!(names(&nasm), vec!["_start", "isr0"]);
        assert_eq!(nasm.definitions[0].vis, Vis::Public);
        assert_eq!(nasm.definitions[1].vis, Vis::Private);
        let plain = extract("f:\n\tret\n");
        assert_eq!(plain.definitions[0].vis, Vis::Unknown);
    }

    #[test]
    fn function_macros_define_a_callable() {
        let f = extract(
            "#include <linux/linkage.h>\nSYM_FUNC_START(foo)\nfoo:\n\tcall bar\n\tret\n\
             SYM_FUNC_END(foo)\nSYM_FUNC_START_LOCAL(bar)\n\tret\nSYM_FUNC_END(bar)\n\
             ENTRY(old)\n\tjmp foo\nEND(old)\nWEAK(w)\n\tret\nFUNCTION(lk)\n\tbl foo\n\
             ENTRY(CNAME(wrapped))\n\tret\ncglobal px_add, 4, 5, 6, dst\n\tcall foo\n\
             SYM_DATA_START(tbl)\n\t.quad foo\nSYM_DATA_END(tbl)\n",
        );
        assert_eq!(
            names(&f),
            vec!["foo", "bar", "old", "w", "lk", "wrapped", "px_add"]
        );
        assert_eq!(calls(&f), vec!["bar", "foo", "foo", "foo"]);
        let vis: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.visibility.as_str())
            .collect();
        assert_eq!(
            vis,
            vec![
                "global", "local", "global", "weak", "global", "global", "global"
            ]
        );
        // Not a function: an end macro, a register, a piece of a macro.
        let f = extract("END(foo)\nENTRY(sp)\nENTRY(\\name)\nSYM_FUNC_END(x)\n");
        assert!(f.definitions.is_empty(), "{:?}", f.definitions);
    }

    #[test]
    fn macros_of_the_file_expand_at_their_use() {
        // GAS, with a named and a default argument.
        let f = extract(
            "main:\n\tcall first\n\tret\n.macro FN name, to=dflt\n.globl \\name\n\\name:\n\
             \tcall \\to\n.endm\nFN one\n\tret\nFN two, other\nFN three to=named\n",
        );
        assert_eq!(names(&f), vec!["main", "one", "two", "three"]);
        let main_end = f.definitions[0].end_byte;
        let body = f.references.iter().find(|r| r.name == "dflt").unwrap();
        assert!(body.site_byte > main_end, "the body is not `main`'s");
        assert_eq!(calls(&f), vec!["first", "dflt", "other", "named"]);
        assert_eq!(f.definitions[1].vis, Vis::Public);
        // The C preprocessor, over several lines, with a paste.
        let f = extract(
            "#define SYSCALL(name) \\\n  .globl name; \\\n  name: \\\n    movl $SYS_ ## name, %eax; \\\n    ret\n\
             #define R(n) n ## _ret: call done\nSYSCALL(fork)\nSYSCALL(exit)\nR(x)\n",
        );
        assert_eq!(names(&f), vec!["fork", "exit", "x_ret"]);
        assert_eq!(calls(&f), vec!["done"]);
        // A definition with no end hides nothing.
        let f = extract(".macro open x\nf:\n\tcall g\ng:\n\tret\n");
        assert_eq!(names(&f), vec!["f", "g"]);
        assert_eq!(calls(&f), vec!["g"]);
    }

    #[test]
    fn statements_share_lines_and_comments_hold_none() {
        let f = extract(
            "f: call g; call h // call x\n\tcall i # call x\n\t/* call x */ call j\n\
             \tsub sp, sp, #16\n\tbl k @ call x\n\t.type f, @function; g: ret\n",
        );
        assert_eq!(names(&f), vec!["f", "g"]);
        assert_eq!(calls(&f), vec!["g", "h", "i", "j", "k"]);
        // A line that begins with `;` makes `;` a comment.
        let f = extract("; NASM\nf:\n\tcall g ; call x\n");
        assert_eq!(calls(&f), vec!["g"]);
        // Labels: MASM and ca65 procedures, not ca65's `:+`, armasm's `:DEF:`
        // or a Hexagon register pair.
        let f = extract(
            "foo PROC\n\tcall g\nfoo ENDP\n.proc bar\n\tbcc :+\n@loc:\n:\n.endproc\n\
             \tIF :DEF:X\n\tr17:16 = memd(r0)\nBUF: DS 4\n",
        );
        assert_eq!(names(&f), vec!["foo", "bar"]);
    }

    #[test]
    fn branch_mnemonics_and_operands() {
        let f = extract(
            "m:\n\tbleq a1x\n\tb.w b1x\n\tblxne c1x\n\tbeq+ d1x\n\tcall *e1x@GOTPCREL(%rip)\n\
             \tldr pc, =f1x\n\tbl CNAME(g1x)\n\tbl f7\n\tjr t0\n\tcall *tbl(,%rax,8)\n\
             f7:\n\tret\n",
        );
        assert_eq!(
            calls(&f),
            vec!["a1x", "b1x", "c1x", "d1x", "e1x", "f1x", "g1x", "f7"]
        );
    }

    #[test]
    fn a_c_macro_in_an_operand_is_a_value() {
        let f = extract_refs("f:\n\tmovl $(V2P(tbl)), %eax\n\tmovl 4(%esp), %eax\n");
        let m: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(m, vec!["V2P"]);
    }

    #[test]
    fn multi_byte_text_is_read_whole() {
        // Go's middle dot, with and without the dead-code value sites.
        let src = "TEXT ·F(SB), NOSPLIT, $0\n\tCALL ·g(SB)\n\tMOVQ ·t(SB), AX\n";
        assert!(extract(src).definitions.is_empty());
        assert!(extract_refs(src).definitions.is_empty());
        let f = extract_refs(
            "f:\n\tcall *é@GOTPCREL(%rip)\n\tmov é(x), é·m(y) # é\n\tcall g\n",
        );
        assert!(f.references.iter().any(|r| r.name == "g"));
    }

    #[test]
    fn macro_text_does_not_grow_without_bound() {
        // Ten copies at each of five levels: 1,000,000 bytes from ten.
        let ten = "\\x".repeat(10);
        let mut gas = String::from(".macro m5 x\n call \\x\n.endm\n");
        let mut c = String::from("#define c5(x) call x\n");
        for i in (0..5).rev() {
            gas += &format!(".macro m{i} x\n m{} {ten}\n.endm\n", i + 1);
            let paste = ["x"; 10].join("##");
            c += &format!("#define c{i}(x) c{}({paste})\n", i + 1);
        }
        let f = extract(&format!(
            "{gas}{c}f:\n\tm0 aaaaaaaaaa\n\tc0(aaaaaaaaaa)\n\tm4 b\n\tc4(d)\n"
        ));
        assert!(f.references.iter().all(|r| r.name.len() <= MACRO_TEXT));
        // What fits is still read.
        for name in ["bbbbbbbbbb", "dddddddddd"] {
            assert!(calls(&f).contains(&name), "{:?}", calls(&f));
        }
        assert_eq!(substitute("\\x\\x", &[("x".into(), "a".repeat(300))]), None);
    }

    /// Each of these took time quadratic in the length of one line or list:
    /// minutes in a debug build, against well under a second.
    #[test]
    fn long_lines_are_read_in_linear_time() {
        const N: usize = 300_000;
        let start = std::time::Instant::now();
        for body in [
            "'".repeat(N),
            format!("mov {}", "a(".repeat(N)),
            format!("call {}f", "near ".repeat(N)),
            format!("call f{}", "@x ".repeat(N)),
            format!("#define A \\\n{} call g", " nop; \\\n".repeat(N / 4)),
        ] {
            // The reader alone: the grammar's own time is not measured.
            let src = format!("f:\n\t{body}\n\tcall last\n");
            let mut p = Parser::new();
            p.set_language(&tree_sitter_asm::LANGUAGE.into()).unwrap();
            let f = AsmPlugin.extract(
                &crate::ExtractCtx::plain().with_reference_sites(true),
                FileId::new(0),
                &PathBuf::from("/tmp/x.S"),
                &p.parse("", None).unwrap(),
                src.as_bytes(),
            );
            assert!(f.references.iter().any(|r| r.name == "last"));
        }
        assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
    }

    #[test]
    fn go_labels_are_local() {
        let f = extract(
            "#include \"textflag.h\"\nTEXT ·Foo(SB), NOSPLIT, $0-8\nloop:\n\tJMP loop\n\tRET\n",
        );
        assert!(f.definitions.is_empty() && f.references.is_empty());
    }
}
