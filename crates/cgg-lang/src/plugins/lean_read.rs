//! Reads the commands of a Lean 4 file: its declarations, and every name
//! their terms and tactics use with what is known of its scope.
//!
//! Locals are followed by layout, as Lean's own parser does: a `let`, an
//! `intro` or a `fun` binds until its bracket closes or its block ends. A
//! name bound that way is never a declaration elsewhere.
//! `cgg_resolve::lean_names` looks the others up.

use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, LeanDecl, LeanDeclKind, LeanExpr,
    LeanFacts, LeanHead, LeanOpen, LeanScope, LeanSite, LeanType, LeanUse, RefRecord,
};

use super::lean_tokens::{Kind, Token, tokens};
use crate::MAX_NESTING;

/// Words of the syntax itself, never the name of a declaration.
const KEYWORDS: &[&str] = &[
    "_",
    "abbrev",
    "at",
    "axiom",
    "break",
    "by",
    "calc",
    "catch",
    "class",
    "continue",
    "decreasing_by",
    "def",
    "deriving",
    "do",
    "else",
    "end",
    "example",
    "extends",
    "finally",
    "for",
    "forall",
    "from",
    "fun",
    "generalizing",
    "have",
    "haveI",
    "if",
    "in",
    "inductive",
    "instance",
    "let",
    "letI",
    "local",
    "match",
    "matches",
    "mut",
    "nomatch",
    "nofun",
    "only",
    "opaque",
    "open",
    "partial",
    "private",
    "protected",
    "rec",
    "return",
    "scoped",
    "set_option",
    "show",
    "structure",
    "suffices",
    "termination_by",
    "then",
    "this",
    "throw",
    "try",
    "unless",
    "unsafe",
    "using",
    "where",
    "while",
    "with",
    "Prop",
    "Sort",
    "Type",
    "true",
    "false",
];

/// Words that open no command although they start a line.
const CONTINUES: &[&str] = &[
    "at",
    "by",
    "calc",
    "catch",
    "decreasing_by",
    "deriving",
    "do",
    "else",
    "exact",
    "extends",
    "for",
    "from",
    "fun",
    "have",
    "if",
    "in",
    "intro",
    "let",
    "match",
    "return",
    "show",
    "simp",
    "termination_by",
    "then",
    "using",
    "where",
    "with",
];

const MODIFIERS: &[&str] = &[
    "private",
    "protected",
    "public",
    "noncomputable",
    "unsafe",
    "partial",
    "nonrec",
    "local",
    "scoped",
    "meta",
];

/// Tactics whose arguments are new names.
const INTRODUCE: &[&str] = &[
    "intro",
    "intros",
    "introv",
    "rintro",
    "ext",
    "ext1",
    "funext",
    "rename_i",
    "by_contra",
    "by_contra!",
];

/// What a tactic may directly follow.
const BEFORE_TACTIC: &[&str] = &[
    "by",
    ";",
    "<;>",
    "·",
    ".",
    "=>",
    "then",
    "else",
    "(",
    "|",
    "try",
    "repeat",
    "all_goals",
    "any_goals",
    "focus",
    "first",
    "repeat'",
];

/// Symbols that bind the names after them up to a comma.
const BINDERS: &[&str] = &[
    "∀", "∃", "Σ", "Π", "⨆", "⨅", "⋃", "⋂", "∑", "∏", "∫", "∐", "⨁", "⨂",
];

/// The declarations whose type an infix symbol applies.
const RELATIONS: &[(&str, &str)] = &[
    ("↔", "Iff"),
    ("∧", "And"),
    ("∨", "Or"),
    ("=", "Eq"),
    ("≠", "Ne"),
    ("×", "Prod"),
];

fn opens(t: &Token) -> bool {
    t.kind == Kind::Symbol && matches!(t.text, "(" | "[" | "{" | "⟨" | "⦃")
}

fn closes(t: &Token) -> bool {
    t.kind == Kind::Symbol && matches!(t.text, ")" | "]" | "}" | "⟩" | "⦄")
}

fn word(t: &Token) -> bool {
    t.kind == Kind::Word && !KEYWORDS.contains(&t.text)
}

/// A name in scope that is no declaration.
#[derive(Clone, Debug)]
struct Local {
    name: String,
    ty: LeanType,
    /// The definition it is, for a `where` or `let rec` function.
    def: Option<u32>,
    /// It ends with the bracket it is written in, …
    depth: usize,
    /// … at a line that starts left of `col` (or at it, if `strict`), …
    col: u32,
    strict: bool,
    /// … and with the match arm it is written in.
    arms: usize,
    /// Bound by a `∀`: over at the `:=`.
    quantified: bool,
}

#[derive(Clone, Copy, Debug)]
struct Arm {
    depth: usize,
    col: u32,
    first: bool,
    tactic: bool,
    /// Named by a constructor, which need not be in scope.
    case: bool,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    depth: usize,
    col: u32,
    tactic: bool,
}

/// A `let` whose value is still being read.
#[derive(Clone, Debug)]
struct Pending {
    depth: usize,
    col: u32,
    then: bool,
    locals: Vec<Local>,
}

/// Where the reader stands inside one declaration.
#[derive(Clone, Debug, Default)]
struct Ctx {
    owner: Option<u32>,
    scope: u32,
    group: u32,
    signature: bool,
    depth: usize,
    /// The first column of the current line.
    line_col: u32,
    locals: Vec<Local>,
    arms: Vec<Arm>,
    blocks: Vec<Block>,
    pending: Vec<Pending>,
    /// Whether the arms to come belong to a tactic.
    arms_tactic: bool,
    /// Whether those are the cases of an `induction` or `cases`, …
    arms_cases: bool,
    /// … whose `with` is still to come.
    cases: bool,
    /// The `match`es whose `with` is still to come.
    matches: usize,
    quotes: usize,
}

impl Ctx {
    fn local(&self, name: &str) -> Option<&Local> {
        self.locals.iter().rev().find(|l| l.name == name)
    }

    /// Leave every bracket deeper than `depth`.
    fn close(&mut self, depth: usize) {
        self.depth = depth;
        self.blocks.retain(|b| b.depth <= depth);
        self.pending.retain(|p| p.depth <= depth);
        while self.arms.last().is_some_and(|a| a.depth > depth) {
            self.arms.pop();
        }
        let arms = self.arms.len();
        self.locals.retain(|l| l.depth <= depth && l.arms <= arms);
    }

    fn pop_arms(&mut self, keep: usize) {
        self.arms.truncate(keep);
        self.locals.retain(|l| l.arms <= keep);
    }

    fn bind(&mut self, name: &str, ty: LeanType, life: (u32, bool)) {
        if name != "_" {
            self.locals.push(self.make(name, ty, life));
        }
    }

    fn make(&self, name: &str, ty: LeanType, (col, strict): (u32, bool)) -> Local {
        Local {
            name: name.to_string(),
            ty,
            def: None,
            depth: self.depth,
            col,
            strict,
            arms: self.arms.len(),
            quantified: false,
        }
    }

    fn how(&self) -> LeanUse {
        if self.signature {
            LeanUse::Signature
        } else {
            LeanUse::Value
        }
    }

    fn tactic(&self) -> bool {
        self.blocks
            .last()
            .is_some_and(|b| b.tactic && b.depth == self.depth)
    }
}

struct Frame {
    /// The parts of a `namespace`; one (empty) for a `section`.
    names: Vec<String>,
    opens: usize,
    vars: usize,
    /// The `open` records to end with it.
    imports: Vec<usize>,
    mutual: bool,
}

pub(super) struct Reader<'a, 'f> {
    t: Vec<Token<'a>>,
    src: &'a str,
    facts: &'f mut FileFacts,
    out: LeanFacts,
    reference_sites: bool,
    frames: Vec<Frame>,
    opens: Vec<LeanOpen>,
    /// The names `variable` declares, in force in every declaration.
    vars: Vec<Local>,
    group: u32,
    mutual: Option<u32>,
    /// How many `open … in` and the like stand before this command.
    after: usize,
}

/// How many `open`s and namespaces may be in force at once. Every
/// declaration's scope lists them, and hand-written files stay under 30.
const MAX_AROUND: usize = 256;

/// Read `src` into `facts`, or say that it nests too deep.
pub(super) fn read(src: &str, reference_sites: bool, facts: &mut FileFacts) {
    let mut r = Reader {
        t: tokens(src),
        src,
        facts,
        out: LeanFacts::default(),
        reference_sites,
        frames: Vec::new(),
        opens: Vec::new(),
        vars: Vec::new(),
        group: 0,
        mutual: None,
        after: 0,
    };
    let mut i = 0;
    while i < r.t.len() && !r.facts.too_deep {
        i = r.command(i).max(i + 1);
        let names: usize = r.frames.iter().map(|f| f.names.len()).sum();
        if r.opens.len() > MAX_AROUND || names > MAX_AROUND {
            r.facts.too_deep = true;
        }
    }
    let out = r.out;
    facts.lean = Some(Box::new(out));
}

/// What stands before a declaration's keyword.
#[derive(Clone, Debug, Default)]
struct Preamble {
    attributes: Vec<String>,
    visibility: String,
    /// `local notation`, which ends with its section.
    local: bool,
}

impl Reader<'_, '_> {
    fn is(&self, i: usize, text: &str) -> bool {
        self.t.get(i).is_some_and(|t| t.is(text))
    }

    /// The token after the bracket that closes the one at `open`, at most
    /// `end`.
    fn after_group(&self, open: usize, end: usize) -> usize {
        let mut depth = 0usize;
        for i in open..end {
            if opens(&self.t[i]) {
                depth += 1;
            } else if closes(&self.t[i]) {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
        }
        end
    }

    /// The first token of `a..b`, outside brackets, that `f` accepts.
    fn find(&self, a: usize, b: usize, f: impl Fn(&Token) -> bool) -> Option<usize> {
        let mut depth = 0usize;
        for i in a..b {
            let t = &self.t[i];
            if depth == 0 && f(t) {
                return Some(i);
            }
            if opens(t) {
                depth += 1;
            } else if closes(t) {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
        }
        None
    }

    /// `A.b.c` from token `i`: its parts, and the token after it.
    fn path(&self, i: usize, end: usize) -> (Vec<(String, u32)>, usize) {
        let mut parts = vec![(self.t[i].name().to_string(), self.t[i].start)];
        let mut at = i + 1;
        while at + 1 < end
            && self.t[at].is(".")
            && self.t[at].glued
            && self.t[at + 1].glued
            && self.t[at + 1].kind == Kind::Word
        {
            parts.push((self.t[at + 1].name().to_string(), self.t[at + 1].start));
            at += 2;
        }
        (parts, at)
    }

    fn namespace(&self) -> String {
        let parts: Vec<&str> = self
            .frames
            .iter()
            .flat_map(|f| &f.names)
            .filter(|n| !n.is_empty())
            .map(String::as_str)
            .collect();
        parts.join(".")
    }

    /// The scope of a declaration of namespace `ns`.
    fn scope(&mut self, ns: String) -> u32 {
        let scope = LeanScope {
            namespace: ns,
            opens: self.opens.clone(),
        };
        // A run of declarations shares one.
        let from = self.out.scopes.len().saturating_sub(4);
        if let Some(i) =
            (from..self.out.scopes.len()).find(|i| self.out.scopes[*i] == scope)
        {
            return i as u32;
        }
        self.out.scopes.push(scope);
        self.out.scopes.len() as u32 - 1
    }

    /// Where the command whose keyword is before `i` ends: at the next line
    /// that starts no further right than `col` with a word that can open a
    /// command.
    fn command_end(&self, i: usize, col: u32) -> usize {
        (i..self.t.len())
            .find(|k| {
                let t = &self.t[*k];
                t.first
                    && t.col <= col
                    && (t.is("@") && self.is(k + 1, "[")
                        || t.kind == Kind::Word && !CONTINUES.contains(&t.text))
            })
            .unwrap_or(self.t.len())
    }

    /// Read the command at `i`; the token after it.
    fn command(&mut self, start: usize) -> usize {
        let col = self.t[start].col;
        let mut i = start;
        let mut pre = Preamble::default();
        let mut attribute_sites: Vec<(usize, usize)> = Vec::new();
        while i < self.t.len() {
            if self.is(i, "@") && self.is(i + 1, "[") {
                let end = self.after_group(i + 1, self.t.len());
                self.attributes(i + 2, end - 1, &mut pre, &mut attribute_sites);
                i = end;
            } else if self.t[i].kind == Kind::Word && MODIFIERS.contains(&self.t[i].text)
            {
                match self.t[i].text {
                    "private" | "protected" => {
                        pre.visibility = self.t[i].text.to_string();
                    }
                    "local" => pre.local = true,
                    _ => {}
                }
                i += 1;
            } else {
                break;
            }
        }
        let Some(kw) = self.t.get(i).copied() else {
            return self.t.len();
        };
        self.group += 1;
        let same_line = |r: &Self, k: usize| r.t.get(k).is_some_and(|t| !t.first);
        let end = self.command_end(i + 1, col);
        match kw.text {
            "import" => {
                let mut k = i + 1;
                while same_line(self, k) && matches!(self.t[k].text, "all" | "meta") {
                    k += 1;
                }
                if same_line(self, k) && self.t[k].kind == Kind::Word {
                    let (parts, _) = self.path(k, end);
                    self.import("import", &joined(&parts), &kw, None);
                }
                (k..self.t.len())
                    .find(|k| self.t[*k].first)
                    .unwrap_or(self.t.len())
            }
            "module" | "prelude" => i + 1,
            "namespace" => {
                let names = if i + 1 < self.t.len() {
                    self.path(i + 1, self.t.len()).0
                } else {
                    Vec::new()
                };
                let next = i + 2 * names.len();
                self.push_frame(names.into_iter().map(|(n, _)| n).collect(), false);
                next.max(i + 1)
            }
            "section" => {
                let names = if same_line(self, i + 1) && self.t[i + 1].kind == Kind::Word
                {
                    self.path(i + 1, self.t.len()).0.len()
                } else {
                    0
                };
                self.push_frame(vec![String::new(); names.max(1)], false);
                i + 1 + (2 * names).saturating_sub(1)
            }
            "mutual" => {
                self.push_frame(vec![String::new()], true);
                self.mutual = Some(self.group);
                i + 1
            }
            "end" => {
                let named = same_line(self, i + 1) && self.t[i + 1].kind == Kind::Word;
                let names = if named {
                    self.path(i + 1, self.t.len()).0.len()
                } else {
                    1
                };
                self.pop_frames(names, kw.end());
                i + 1 + if named { 2 * names - 1 } else { 0 }
            }
            "open" => {
                let stop = self.find(i + 1, end, |t| t.is("in"));
                let before = self.opens.len();
                let imports = self.open(i, stop.unwrap_or(end));
                match stop {
                    Some(at) if at + 1 < self.t.len() => {
                        let next = self.command_after(at + 1, col);
                        let last = self.t[next - 1].end();
                        for k in imports {
                            self.facts.imports[k].scope = Some((kw.start, last));
                        }
                        self.opens.truncate(before);
                        next
                    }
                    _ => {
                        if let Some(f) = self.frames.last_mut() {
                            f.imports.extend(imports);
                        }
                        stop.unwrap_or(end)
                    }
                }
            }
            "variable" => {
                let stop = self.find(i + 1, end, |t| t.is("in"));
                let before = self.vars.len();
                let mut ctx = self.ctx(None, String::new());
                let known = ctx.locals.len();
                self.binders(i + 1, stop.unwrap_or(end), &mut ctx, (0, false));
                // `variable (p)` changes how a known `p` is given, not its
                // type.
                let new: Vec<Local> = ctx.locals.drain(known..).collect();
                self.vars.extend(new.into_iter().filter(|l| {
                    l.ty != LeanType::Unknown || ctx.local(&l.name).is_none()
                }));
                match stop {
                    Some(at) if at + 1 < self.t.len() => {
                        let next = self.command_after(at + 1, col);
                        self.vars.truncate(before);
                        next
                    }
                    _ => end,
                }
            }
            "set_option" | "omit" | "include" | "attribute" => {
                let stop = self.find(i + 1, end, |t| t.is("in"));
                if kw.text == "attribute" && self.is(i + 1, "[") {
                    let list = self.after_group(i + 1, end);
                    if !self.is(i + 2, "-") {
                        // `attribute [simp] a`: the tactic uses `a`.
                        let ctx = &mut self.ctx(None, String::new());
                        self.terms(list, stop.unwrap_or(end), ctx);
                    }
                }
                match stop {
                    Some(at) if at + 1 < self.t.len() => self.command_after(at + 1, col),
                    _ => end,
                }
            }
            "export" => {
                if i + 1 < end && self.t[i + 1].kind == Kind::Word {
                    let (parts, k) = self.path(i + 1, end);
                    let ns = self.namespace();
                    let scope = self.scope(ns.clone());
                    for t in &self.t[k..end] {
                        if t.kind == Kind::Word {
                            let name = t.name();
                            self.out.exports.push((
                                under(&ns, name),
                                format!("{}.{name}", joined(&parts)),
                                scope,
                            ));
                        }
                    }
                }
                end
            }
            "universe" | "deriving" | "library_note" | "syntax"
            | "declare_syntax_cat" => end,
            "def" | "theorem" | "lemma" | "abbrev" | "instance" | "axiom" | "opaque"
            | "constant" | "example" | "irreducible_def" => {
                let owner = self.declaration(i, end, pre);
                self.attribute_uses(&attribute_sites, owner);
                end
            }
            "structure" | "class" | "inductive" | "coinductive" => {
                if self.is(i + 1, "abbrev") {
                    self.declaration(i + 1, end, pre);
                } else {
                    let k = i + usize::from(self.is(i + 1, "inductive"));
                    self.type_declaration(i, k, end, pre);
                }
                end
            }
            "alias" => {
                self.alias(i, end, pre);
                end
            }
            "initialize" | "builtin_initialize" => {
                pre.attributes.push("@[init]".to_string());
                if self.t.get(i + 1).is_some_and(word)
                    && self
                        .find(i + 1, end, |t| t.is("←") || t.is("<-") || t.is(":="))
                        .is_some()
                {
                    self.declaration(i, end, pre);
                } else {
                    self.loose(i + 1, end, None);
                }
                end
            }
            "macro" | "elab" | "notation" | "notation3" | "infix" | "infixl"
            | "infixr" | "prefix" | "postfix" | "simproc" | "dsimproc" => {
                self.syntax(i, end, pre);
                end
            }
            "macro_rules" | "elab_rules" => {
                self.loose(i + 1, end, None);
                end
            }
            _ => {
                // `#guard_msgs in def f …`.
                let stop = kw
                    .text
                    .starts_with('#')
                    .then(|| self.find(i + 1, end, |t| t.is("in")));
                match stop.flatten() {
                    Some(at) if at + 1 < self.t.len() => self.command_after(at + 1, col),
                    _ => {
                        self.loose(i + 1, end, None);
                        end
                    }
                }
            }
        }
    }

    /// The command after an `… in`, whose lines still start at `col`.
    fn command_after(&mut self, i: usize, col: u32) -> usize {
        let own = self.t[i].col;
        self.t[i].col = own.min(col).max(if self.t[i].first { 0 } else { col });
        self.after += 1;
        self.facts.too_deep |= self.after > MAX_AROUND;
        let next = if self.facts.too_deep {
            self.t.len()
        } else {
            self.command(i).max(i + 1)
        };
        self.after -= 1;
        next
    }

    fn push_frame(&mut self, names: Vec<String>, mutual: bool) {
        self.frames.push(Frame {
            names,
            opens: self.opens.len(),
            vars: self.vars.len(),
            imports: Vec::new(),
            mutual,
        });
    }

    /// `end A.B` closes as many parts as it names.
    fn pop_frames(&mut self, mut parts: usize, at: u32) {
        while parts > 0 {
            let Some(mut f) = self.frames.pop() else {
                return;
            };
            if f.names.len() > parts {
                f.names.truncate(f.names.len() - parts);
                self.frames.push(f);
                return;
            }
            parts -= f.names.len();
            self.opens.truncate(f.opens);
            self.vars.truncate(f.vars);
            for k in f.imports {
                let imp = &mut self.facts.imports[k];
                imp.scope = Some((imp.site_byte, at));
            }
            if f.mutual {
                self.mutual = None;
            }
        }
    }

    fn import(&mut self, kind: &str, path: &str, at: &Token, scope: Option<(u32, u32)>) {
        self.facts.imports.push(ImportRecord {
            scope,
            kind: kind.to_string(),
            path: path.to_string(),
            alias: String::new(),
            site_line: at.line,
            site_byte: at.start,
        });
    }

    /// `open A B`, `open A (x)`, `open A hiding x`, `open A renaming x → y`;
    /// the import records made.
    fn open(&mut self, at: usize, end: usize) -> Vec<usize> {
        let kw = self.t[at];
        let mut i = at + 1;
        // `open scoped A` opens its notations only.
        if self.is(i, "scoped") {
            return Vec::new();
        }
        let from = self.facts.imports.len();
        while i < end {
            if self.t[i].kind != Kind::Word {
                i += 1;
                continue;
            }
            let (parts, next) = self.path(i, end);
            i = next;
            let mut open = LeanOpen {
                namespace: joined(&parts),
                ..LeanOpen::default()
            };
            let names = |r: &Self, a: usize, b: usize| -> Vec<String> {
                r.t[a..b]
                    .iter()
                    .filter(|t| t.kind == Kind::Word)
                    .map(|t| t.name().to_string())
                    .collect()
            };
            if self.is(i, "(") {
                let close = self.after_group(i, end);
                open.partial = true;
                open.names = names(self, i, close)
                    .into_iter()
                    .map(|n| (n.clone(), n))
                    .collect();
                i = close;
            } else if self.is(i, "hiding") {
                open.hiding = names(self, i + 1, end);
                i = end;
            } else if self.is(i, "renaming") {
                let all = names(self, i + 1, end);
                for pair in all.chunks_exact(2) {
                    open.names.push((pair[0].clone(), pair[1].clone()));
                    open.hiding.push(pair[0].clone());
                }
                i = end;
            }
            self.import("open", &open.namespace, &kw, None);
            self.opens.push(open);
        }
        (from..self.facts.imports.len()).collect()
    }

    /// `simp, ext foo, implemented_by f` between `@[` and `]`.
    fn attributes(
        &mut self,
        a: usize,
        b: usize,
        pre: &mut Preamble,
        sites: &mut Vec<(usize, usize)>,
    ) {
        let mut i = a;
        while i < b {
            let stop = self.find(i, b, |t| t.is(",")).unwrap_or(b);
            while i < stop && matches!(self.t[i].text, "local" | "scoped" | "↓" | "←")
            {
                i += 1;
            }
            if i < stop && self.t[i].kind == Kind::Word {
                let (parts, next) = self.path(i, stop);
                let name = joined(&parts);
                if name == "implemented_by" && next < stop && word(&self.t[next]) {
                    sites.push((next, stop));
                }
                pre.attributes.push(format!("@[{name}]"));
            }
            i = stop + 1;
        }
    }

    /// `@[implemented_by f]`: the compiler runs `f` in place of the
    /// declaration, so `f` is used although nothing calls it by name.
    fn attribute_uses(&mut self, sites: &[(usize, usize)], owner: Option<u32>) {
        if !self.reference_sites {
            return;
        }
        for (i, end) in sites {
            let (parts, _) = self.path(*i, *end);
            let ns = self.namespace();
            let scope = self.scope(ns);
            let (name, receiver) = split_last(&parts);
            self.facts.references.push(RefRecord {
                name,
                receiver_hint: receiver,
                site_line: self.t[*i].line,
                site_byte: parts.last().map_or(0, |(_, b)| *b),
                value_ref: true,
                ..Default::default()
            });
            self.out.sites.push(LeanSite {
                owner,
                scope,
                // Whatever the file declares, before or after.
                group: u32::MAX,
                line: self.t[*i].line,
                how: LeanUse::Attribute,
                head: LeanHead::Global,
                parts,
            });
        }
    }

    fn ctx(&mut self, owner: Option<u32>, namespace: String) -> Ctx {
        let scope = self.scope(namespace);
        Ctx {
            owner,
            scope,
            group: self.mutual.unwrap_or(self.group),
            locals: self.vars.clone(),
            ..Ctx::default()
        }
    }

    /// A definition over the tokens `a..b`.
    #[allow(clippy::too_many_arguments)]
    fn define(
        &mut self,
        qualified: String,
        variant: DefVariant,
        (a, b): (usize, usize),
        signature: String,
        pre: &Preamble,
        decl: LeanDecl,
    ) -> u32 {
        let (first, last) = (self.t[a], self.t[b.max(a + 1) - 1]);
        let lines = last.text.matches('\n').count() as u32;
        self.facts.definitions.push(DefRecord {
            simple_name: last_part(&qualified).to_string(),
            qualified_name: qualified,
            variant,
            start_line: first.line,
            end_line: last.line + lines,
            start_byte: first.start,
            end_byte: last.end(),
            signature_hint: signature,
            visibility: pre.visibility.clone(),
            attributes: pre.attributes.clone(),
            ..Default::default()
        });
        self.out.decls.push(decl);
        self.facts.definitions.len() as u32 - 1
    }

    fn signature(&self, a: usize, b: usize) -> String {
        if b <= a {
            return String::new();
        }
        let text = &self.src[self.t[a].start as usize..self.t[b - 1].end() as usize];
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Where the signature that starts at `a` ends, and whether a structure
    /// instance's fields (`where`) follow it.
    fn header_end(&self, a: usize, end: usize) -> (usize, bool) {
        let mut i = a;
        while let Some(k) = self.find(i, end, |t| {
            t.is(":=") || t.is("where") || t.is("|") || t.is("←") || t.is("<-")
        }) {
            if !self.is(k, "|") || self.arm_end(k, end).is_some() {
                return (k, self.is(k, "where"));
            }
            i = k + 1;
        }
        (end, false)
    }

    /// `def`, `theorem`, `instance`, `example`, … at `i`; its definition.
    fn declaration(&mut self, i: usize, end: usize, mut pre: Preamble) -> Option<u32> {
        let instance = self.is(i, "instance");
        if instance {
            pre.attributes.push("instance".to_string());
        }
        let mut k = i + 1;
        // `instance (priority := low) foo : …`.
        if instance && self.is(k, "(") && self.is(k + 1, "priority") {
            k = self.after_group(k, end);
        }
        let mut name = None;
        if k < end && self.t[k].kind == Kind::Word && !self.is(i, "example") {
            let (parts, next) = self.path(k, end);
            name = Some(joined(&parts));
            k = next;
            // Universe parameters: `foo.{u}`.
            if self.is(k, ".") && self.is(k + 1, "{") {
                k = self.after_group(k + 1, end);
            }
        }
        let (mut stop, fields) = self.header_end(k, end);
        if let Some(d) = self.find(k, stop, |t| t.is("deriving")) {
            stop = d;
        }
        let colon = self.find(k, stop, |t| t.is(":"));
        if instance && name.is_none() {
            name = colon.and_then(|c| self.instance_name(c + 1, stop));
        }
        let ns = self.namespace();
        let (full, inner) = match name.as_deref() {
            Some(n) => match n.strip_prefix("_root_.") {
                Some(rest) => (Some(rest.to_string()), owner_of(rest).to_string()),
                None => {
                    let full = under(&ns, n);
                    let inner = owner_of(&full).to_string();
                    (Some(full), inner)
                }
            },
            None => (None, ns),
        };
        let mut ctx = self.ctx(None, inner);
        let result =
            colon.map_or(LeanType::Unknown, |c| self.result_type(c + 1, stop, &ctx));
        // Member lookup goes through a `def` too: `def Trie := Tree Nat`.
        let named = (self.is(i, "abbrev") || self.is(i, "def")) && self.is(stop, ":=");
        let owner = full.map(|full| {
            let decl = LeanDecl {
                kind: LeanDeclKind::Value,
                scope: ctx.scope,
                group: ctx.group,
                result: result.clone(),
                parents: Vec::new(),
                unfolds: match named.then(|| self.type_of(stop + 1, end, &ctx)) {
                    Some(LeanType::Named(n)) => Some(n),
                    _ => None,
                },
            };
            let signature = self.signature(i, stop);
            self.define(
                full,
                DefVariant::FreeFunction,
                (i, end),
                signature,
                &pre,
                decl,
            )
        });
        ctx.owner = owner;
        self.function(k, colon, stop, end, fields, &mut ctx);
        owner
    }

    /// The parameters, type and body of a function: `k..stop` is its
    /// signature, whose result type follows `colon`.
    fn function(
        &mut self,
        k: usize,
        colon: Option<usize>,
        stop: usize,
        end: usize,
        fields: bool,
        ctx: &mut Ctx,
    ) {
        ctx.signature = true;
        self.binders(k, colon.unwrap_or(stop), ctx, (0, false));
        let mut dot = LeanType::Unknown;
        if let Some(c) = colon {
            self.terms(c + 1, stop, ctx);
            dot = self.result_type(c + 1, stop, ctx);
        }
        ctx.signature = false;
        if fields {
            self.fields(stop + 1, end, ctx);
            return;
        }
        // `where` functions are in scope in the whole body.
        let mut body = end;
        if let Some(w) = self.find(stop, end, |t| t.is("where")) {
            body = w;
            for (a, b) in self.items(w + 1, end) {
                if let Some(d) = self.helper_name(a, b, ctx) {
                    ctx.locals.push(d);
                }
                if ctx.locals.len() > MAX_NESTING {
                    self.facts.too_deep = true;
                    return;
                }
            }
        }
        let mut start = stop;
        if self
            .t
            .get(stop)
            .is_some_and(|t| t.is(":=") || t.is("←") || t.is("<-"))
        {
            start += 1;
        }
        // `def f : C := .red`: the type expected is written.
        if start < body
            && self.is(start, ".")
            && self.t.get(start + 1).is_some_and(|t| word(t) && t.glued)
            && matches!(dot, LeanType::Named(_))
        {
            self.member(start + 1, LeanHead::Member(dot), ctx);
            start = self.path(start + 1, body).1;
        }
        self.read(start, body, ctx);
        if body < end {
            ctx.close(0);
            ctx.pop_arms(0);
            for (a, b) in self.items(body + 1, end) {
                let own = ctx
                    .local(self.t[a].name())
                    .and_then(|l| l.def)
                    .filter(|_| self.t[a].kind == Kind::Word);
                self.helper(a, b, own, ctx);
            }
        }
    }

    /// The entries of a `where` block: each starts a line at the column of
    /// the first.
    fn items(&self, a: usize, end: usize) -> Vec<(usize, usize)> {
        let Some(first) = self.t.get(a).filter(|_| a < end) else {
            return Vec::new();
        };
        let col = first.col;
        let starts: Vec<usize> = (a..end)
            .filter(|k| {
                let t = &self.t[*k];
                *k == a
                    || t.first
                        && t.col <= col
                        && (t.kind == Kind::Word || t.is("@"))
                        && !matches!(t.text, "termination_by" | "decreasing_by")
            })
            .collect();
        starts
            .iter()
            .enumerate()
            .map(|(n, s)| {
                let mut s = *s;
                let e = starts.get(n + 1).copied().unwrap_or(end);
                // `@[simp] private go`.
                while s + 1 < e {
                    if self.is(s, "@") && self.is(s + 1, "[") {
                        s = self.after_group(s + 1, e).min(e - 1);
                    } else if MODIFIERS.contains(&self.t[s].text) {
                        s += 1;
                    } else {
                        break;
                    }
                }
                (s, e)
            })
            .collect()
    }

    /// Define the `where` or `let rec` function at `a`, as a local name.
    fn helper_name(&mut self, a: usize, b: usize, ctx: &Ctx) -> Option<Local> {
        if self.t.get(a)?.kind != Kind::Word || KEYWORDS.contains(&self.t[a].text) {
            return None;
        }
        let name = self.t[a].name().to_string();
        let parent = self
            .facts
            .definitions
            .get(ctx.owner? as usize)?
            .qualified_name
            .clone();
        let (stop, _) = self.header_end(a + 1, b);
        let result = match self.find(a + 1, stop, |t| t.is(":")) {
            Some(c) => self.result_type(c + 1, stop, ctx),
            None => LeanType::Unknown,
        };
        let decl = LeanDecl {
            kind: LeanDeclKind::Local,
            scope: ctx.scope,
            group: ctx.group,
            result: result.clone(),
            ..LeanDecl::default()
        };
        let signature = self.signature(a, stop);
        let def = self.define(
            format!("{parent}.{name}"),
            DefVariant::FreeFunction,
            (a, b),
            signature,
            &Preamble::default(),
            decl,
        );
        let mut local = ctx.make(&name, result, (0, false));
        local.def = Some(def);
        Some(local)
    }

    /// Read the function `name binders : type := body` at `a`; `own` is its
    /// definition, when it has one.
    fn helper(&mut self, a: usize, b: usize, own: Option<u32>, ctx: &Ctx) {
        let (stop, fields) = self.header_end(a + 1, b);
        let colon = self.find(a + 1, stop, |t| t.is(":"));
        let mut inner = ctx.clone();
        inner.owner = own.or(ctx.owner);
        inner.depth = 0;
        inner.arms.clear();
        inner.blocks.clear();
        inner.pending.clear();
        for l in &mut inner.locals {
            (l.depth, l.arms, l.col, l.strict, l.quantified) = (0, 0, 0, false, false);
        }
        self.function(a + 1, colon, stop, b, fields, &mut inner);
    }

    /// The fields an instance's `where` gives: `add x y := …`.
    fn fields(&mut self, a: usize, end: usize, ctx: &mut Ctx) {
        for (s, e) in self.items(a, end) {
            if self.t[s].kind == Kind::Word {
                let (_, after) = self.path(s, e);
                self.helper(after - 1, e, None, ctx);
            } else {
                self.terms(s, e, ctx);
            }
        }
    }

    /// The name Lean gives `instance : Shape (List Nat)`:
    /// `instShapeListNat`.
    fn instance_name(&self, a: usize, stop: usize) -> Option<String> {
        let mut out = String::from("inst");
        let mut i = a;
        while i < stop {
            if word(&self.t[i]) {
                let (parts, next) = self.path(i, stop);
                let last = &parts.last()?.0;
                // Types are capitalized; `α` and `cmp` are variables.
                let bound = self.vars.iter().any(|l| l.name == *last);
                let named = last.chars().count() > 1
                    && last.starts_with(char::is_uppercase)
                    && !bound;
                if named || out.len() == 4 {
                    let mut c = last.chars();
                    out.extend(c.next().into_iter().flat_map(char::to_uppercase));
                    out.push_str(c.as_str());
                }
                i = next;
            } else {
                i += 1;
            }
        }
        (out.len() > 4).then_some(out)
    }

    /// `structure`, `class` or `inductive`, whose name follows `k`.
    fn type_declaration(&mut self, i: usize, k: usize, end: usize, pre: Preamble) {
        if k + 1 >= end || self.t[k + 1].kind != Kind::Word {
            return;
        }
        let (parts, mut at) = self.path(k + 1, end);
        let name = joined(&parts);
        let full = match name.strip_prefix("_root_.") {
            Some(rest) => rest.to_string(),
            None => under(&self.namespace(), &name),
        };
        if self.is(at, ".") && self.is(at + 1, "{") {
            at = self.after_group(at + 1, end);
        }
        let inductive = self.is(k, "inductive") || self.is(k, "coinductive");
        let mut ctx = self.ctx(None, full.clone());
        let body = self
            .find(at, end, |t| t.is("where") || t.is(":=") || t.is("|"))
            .unwrap_or(end);
        let extends = self.find(at, body, |t| t.is("extends")).unwrap_or(body);
        let last = self
            .find(body, end, |t| t.first && t.is("deriving"))
            .unwrap_or(end);
        // `extends A, B α`; its parent projections may be named.
        let mut parents = Vec::new();
        let mut from = extends + 1;
        while from < body {
            let to = self.find(from, body, |t| t.is(",")).unwrap_or(body);
            let ty = match self.find(from, to, |t| t.is(":")) {
                Some(c) if c == from + 1 => c + 1,
                _ => from,
            };
            let to_type = self.find(ty, to, |t| t.is(":")).unwrap_or(to);
            if let LeanType::Named(n) = self.type_of(ty, to_type, &ctx) {
                parents.push(n);
            }
            from = to + 1;
        }
        let decl = LeanDecl {
            kind: LeanDeclKind::Type,
            scope: ctx.scope,
            group: ctx.group,
            result: LeanType::Other,
            parents,
            unfolds: None,
        };
        let signature = self.signature(i, body);
        let own = self.define(
            full.clone(),
            DefVariant::FreeFunction,
            (i, end),
            signature,
            &pre,
            decl,
        );
        ctx.owner = Some(own);
        ctx.signature = true;
        let colon = self.find(at, extends, |t| t.is(":"));
        self.binders(at, colon.unwrap_or(extends), &mut ctx, (0, false));
        if let Some(c) = colon {
            self.terms(c + 1, extends, &mut ctx);
        }
        ctx.signature = false;
        if extends < body {
            self.terms(extends + 1, body, &mut ctx);
        }
        ctx.signature = true;
        if inductive {
            self.constructors(body, last, &full, &pre, &mut ctx);
        } else if body < last {
            self.structure_fields(body + 1, last, &full, &pre, &mut ctx);
        }
    }

    fn part(
        &mut self,
        at: usize,
        owner: &str,
        kind: LeanDeclKind,
        result: LeanType,
        pre: &Preamble,
        ctx: &Ctx,
    ) {
        let variant = match kind {
            LeanDeclKind::Field => DefVariant::Property,
            _ => DefVariant::Constructor,
        };
        let decl = LeanDecl {
            kind,
            scope: ctx.scope,
            group: ctx.group,
            result,
            ..LeanDecl::default()
        };
        let name = format!("{owner}.{}", self.t[at].name());
        self.define(name, variant, (at, at + 1), String::new(), pre, decl);
    }

    /// `| red | blue (n : Nat) : C`.
    fn constructors(
        &mut self,
        a: usize,
        end: usize,
        full: &str,
        pre: &Preamble,
        ctx: &mut Ctx,
    ) {
        let mut i = a;
        while let Some(bar) = self.find(i, end, |t| t.is("|")) {
            i = bar + 1;
            let next = self.find(i, end, |t| t.is("|")).unwrap_or(end);
            while i < next {
                if self.is(i, "@") && self.is(i + 1, "[") {
                    i = self.after_group(i + 1, next);
                } else if MODIFIERS.contains(&self.t[i].text) {
                    i += 1;
                } else {
                    break;
                }
            }
            if i >= next || self.t[i].kind != Kind::Word {
                i = next;
                continue;
            }
            let result = LeanType::Named(format!("_root_.{full}"));
            self.part(i, full, LeanDeclKind::Constructor, result, pre, ctx);
            let kept = ctx.locals.len();
            let colon = self.find(i + 1, next, |t| t.is(":"));
            self.binders(i + 1, colon.unwrap_or(next), ctx, (0, false));
            if let Some(c) = colon {
                self.terms(c + 1, next, ctx);
            }
            ctx.locals.truncate(kept);
            i = next;
        }
    }

    /// `x y : Nat := 0`, `(z : Nat)`, `[inst : C]`; `make ::` names the
    /// constructor.
    fn structure_fields(
        &mut self,
        a: usize,
        end: usize,
        full: &str,
        pre: &Preamble,
        ctx: &mut Ctx,
    ) {
        let mut a = a;
        if a + 1 < end && self.t[a].kind == Kind::Word && self.is(a + 1, "::") {
            let result = LeanType::Named(format!("_root_.{full}"));
            self.part(a, full, LeanDeclKind::Constructor, result, pre, ctx);
            a += 2;
        }
        let Some(col) = self.t.get(a).filter(|_| a < end).map(|t| t.col) else {
            return;
        };
        let mut i = a;
        while i < end {
            let next = (i + 1..end)
                .find(|k| self.t[*k].first && self.t[*k].col <= col)
                .unwrap_or(end);
            while i < next {
                if self.is(i, "@") && self.is(i + 1, "[") {
                    i = self.after_group(i + 1, next);
                } else if MODIFIERS.contains(&self.t[i].text) {
                    i += 1;
                } else {
                    break;
                }
            }
            // `(x : Nat) (y : Nat)` on one line, or `x y : Nat`.
            let mut groups = Vec::new();
            if i < next && opens(&self.t[i]) {
                while i < next && opens(&self.t[i]) {
                    let close = self.after_group(i, next);
                    groups.push((i + 1, close - 1));
                    i = close;
                }
            } else {
                groups.push((i, next));
            }
            for (a, b) in groups {
                let value = self.find(a, b, |t| t.is(":=")).unwrap_or(b);
                let colon = self.find(a, value, |t| t.is(":")).unwrap_or(value);
                let result = self.result_type((colon + 1).min(value), value, ctx);
                let kept = ctx.locals.len();
                let mut names = Vec::new();
                for k in a..colon {
                    if self.t[k].kind != Kind::Word {
                        self.binders(k, colon, ctx, (0, false));
                        break;
                    }
                    names.push(k);
                    let kind = LeanDeclKind::Field;
                    self.part(k, full, kind, result.clone(), pre, ctx);
                }
                self.terms((colon + 1).min(value), value, ctx);
                ctx.signature = false;
                self.terms((value + 1).min(b), b, ctx);
                ctx.signature = true;
                ctx.locals.truncate(kept);
                // The fields after it may name it.
                for k in names {
                    let name = self.t[k].name().to_string();
                    ctx.bind(&name, result.clone(), (0, false));
                }
            }
            i = next;
        }
    }

    /// `alias a := b`, `alias ⟨a, b⟩ := c`.
    fn alias(&mut self, i: usize, end: usize, pre: Preamble) {
        let Some(eq) = self.find(i + 1, end, |t| t.is(":=")) else {
            return;
        };
        let ns = self.namespace();
        let mut k = i + 1;
        while k < eq {
            if !word(&self.t[k]) {
                k += 1;
                continue;
            }
            let (parts, next) = self.path(k, eq);
            let mut ctx = self.ctx(None, ns.clone());
            let decl = LeanDecl {
                scope: ctx.scope,
                group: ctx.group,
                ..LeanDecl::default()
            };
            let signature = self.signature(i, eq);
            let own = self.define(
                under(&ns, &joined(&parts)),
                DefVariant::FreeFunction,
                (if k == i + 1 { i } else { k }, end),
                signature,
                &pre,
                decl,
            );
            ctx.owner = Some(own);
            self.read(eq + 1, end, &mut ctx);
            k = next;
        }
    }

    /// `macro "word" …`, `elab "word" …`, `infixl:65 " + " => f`. The word
    /// is what uses are written with; an operator's symbol has no
    /// definition, only what it stands for.
    fn syntax(&mut self, i: usize, end: usize, mut pre: Preamble) {
        let first = self.find(i + 1, end, |t| t.kind == Kind::Str);
        let arrow = self.find(i + 1, end, |t| t.is("=>")).unwrap_or(end);
        let name = first
            .filter(|k| *k < arrow)
            .map(|k| self.t[k].text.trim_matches('"').trim().to_string())
            .filter(|n| {
                let bare = n.strip_prefix('#').unwrap_or(n);
                bare.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && matches!(tokens(n)[..], [ref t] if t.kind == Kind::Word)
                    && !KEYWORDS.contains(&n.as_str())
            });
        // `… : tactic`: where the word can be written.
        let category = match arrow.checked_sub(2) {
            Some(k) if k > i && self.is(k, ":") && word(&self.t[k + 1]) => {
                LeanType::Named(self.t[k + 1].name().to_string())
            }
            _ => LeanType::Unknown,
        };
        let owner = name.map(|name| {
            let ns = self.namespace();
            let scope = self.scope(ns);
            let decl = LeanDecl {
                kind: LeanDeclKind::Token,
                scope,
                group: self.group,
                result: category.clone(),
                ..LeanDecl::default()
            };
            let signature = self.signature(i, arrow);
            pre.attributes.push(cgg_core::LEAN_SYNTAX_ATTR.to_string());
            if pre.local {
                pre.visibility = "private".to_string();
            }
            self.define(
                name,
                DefVariant::FreeFunction,
                (i, end),
                signature,
                &pre,
                decl,
            )
        });
        // `macro "w" x:term` binds `x`; so does `notation x " + " y`.
        let ns = self.namespace();
        let mut ctx = self.ctx(owner, ns);
        let mut depth = 0usize;
        for k in i + 1..arrow {
            let t = self.t[k];
            depth = (depth + usize::from(opens(&t))).saturating_sub(closes(&t).into());
            if word(&t) && !(self.is(k - 1, ":") && t.glued) {
                ctx.bind(t.name(), LeanType::Unknown, (0, false));
            }
        }
        self.read((arrow + 1).min(end), end, &mut ctx);
    }

    /// The names of a command that declares nothing.
    fn loose(&mut self, a: usize, end: usize, owner: Option<u32>) {
        let ns = self.namespace();
        let mut ctx = self.ctx(owner, ns);
        self.read(a, end, &mut ctx);
    }

    // --- types -------------------------------------------------------------

    /// The type written in `a..b`.
    fn type_of(&self, a: usize, b: usize, ctx: &Ctx) -> LeanType {
        if a >= b || b - a > 400 {
            return LeanType::Unknown;
        }
        if self.is(a, "(") && self.after_group(a, b) == b {
            return self.type_of(a + 1, b - 1, ctx);
        }
        if self
            .find(a, b, |t| {
                t.is("→") || t.is("->") || BINDERS.contains(&t.text) || t.is("|")
            })
            .is_some()
        {
            return LeanType::Other;
        }
        for (symbol, name) in RELATIONS {
            if self.find(a, b, |t| t.is(symbol)).is_some() {
                return LeanType::Named((*name).to_string());
            }
        }
        let head = self.t[a];
        if !word(&head) {
            return LeanType::Other;
        }
        let (parts, next) = self.path(a, b);
        // Anything but arguments makes it some operator's type.
        if self
            .find(next, b, |t| {
                t.kind == Kind::Symbol && !opens(t) && !matches!(t.text, "." | "@" | "::")
            })
            .is_some()
            || parts.len() == 1 && ctx.local(&parts[0].0).is_some()
        {
            return LeanType::Other;
        }
        if parts.len() > 1 && parts[0].0.starts_with(char::is_lowercase) {
            // `h : t.Balanced n`: a member of the type of `t`.
            return LeanType::Unknown;
        }
        LeanType::Named(joined(&parts))
    }

    /// The type a function of the type in `a..b` gives.
    fn result_type(&self, a: usize, b: usize, ctx: &Ctx) -> LeanType {
        let mut from = a;
        // `∀ x, …` and `(x : A) → …`.
        while from < b && BINDERS.contains(&self.t[from].text) {
            match self.find(from + 1, b, |t| t.is(",")) {
                Some(c) => from = c + 1,
                None => return LeanType::Other,
            }
        }
        while let Some(k) = self.find(from, b, |t| t.is("→") || t.is("->")) {
            from = k + 1;
        }
        self.type_of(from, b, ctx)
    }

    /// The type of the value written in `a..b`.
    fn value_type(&self, a: usize, b: usize, ctx: &Ctx) -> LeanType {
        if a >= b || b - a > 200 {
            return LeanType::Unknown;
        }
        if self.is(a, "(") && self.after_group(a, b) == b {
            if let Some(c) = self.find(a + 1, b - 1, |t| t.is(":")) {
                return self.type_of(c + 1, b - 1, ctx);
            }
            return self.value_type(a + 1, b - 1, ctx);
        }
        // `x |>.f |>.g`: the last member read.
        let mut last = None;
        let mut from = a;
        while let Some(k) = self.find(from, b, |t| t.is("|>.")) {
            last = Some(k);
            from = k + 1;
        }
        if let Some(k) = last {
            if k + 1 >= b || self.t[k + 1].kind != Kind::Word {
                return LeanType::Unknown;
            }
            let (parts, _) = self.path(k + 1, b);
            return LeanType::Of(Box::new(LeanExpr {
                head: LeanHead::Member(self.value_type(a, k, ctx)),
                parts: parts.into_iter().map(|(n, _)| n).collect(),
            }));
        }
        let head = self.t[a];
        if head.kind == Kind::Str {
            let text = !head.text.starts_with('\'') && b == a + 1;
            return if text {
                LeanType::Named("String".to_string())
            } else {
                LeanType::Unknown
            };
        }
        // `(f x).g`.
        if self.is(a, "(") {
            let close = self.after_group(a, b);
            if close + 1 < b
                && self.is(close, ".")
                && self.t[close + 1].kind == Kind::Word
            {
                let (parts, next) = self.path(close + 1, b);
                if next == b || !self.t[next].is(".") {
                    return LeanType::Of(Box::new(LeanExpr {
                        head: LeanHead::Member(self.value_type(a, close, ctx)),
                        parts: parts.into_iter().map(|(n, _)| n).collect(),
                    }));
                }
            }
            return LeanType::Unknown;
        }
        if !word(&head) {
            return LeanType::Unknown;
        }
        let (parts, next) = self.path(a, b);
        if self
            .find(next, b, |t| {
                t.kind == Kind::Symbol && !opens(t) && !matches!(t.text, "@" | "..")
                    || t.kind == Kind::Word && KEYWORDS.contains(&t.text) && t.text != "_"
            })
            .is_some()
        {
            return LeanType::Unknown;
        }
        let mut names: Vec<String> = parts.into_iter().map(|(n, _)| n).collect();
        let head = match ctx.local(&names[0]) {
            Some(l) => {
                names.remove(0);
                if names.is_empty() {
                    return l.ty.clone();
                }
                LeanHead::Member(l.ty.clone())
            }
            None => LeanHead::Global,
        };
        LeanType::Of(Box::new(LeanExpr { head, parts: names }))
    }

    /// The type of what `|>.` at `at` is applied to.
    fn pipe_type(&self, at: usize, from: usize, ctx: &Ctx) -> LeanType {
        let mut depth = 0usize;
        let mut a = at;
        while a > from {
            let t = &self.t[a - 1];
            if closes(t) {
                depth += 1;
            } else if opens(t) {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if depth == 0
                && (matches!(t.text, ":=" | "←" | "<-" | "=>" | "<|" | "$" | "," | ";")
                    || t.kind == Kind::Word
                        && KEYWORDS.contains(&t.text)
                        && t.text != "_"
                    || self.t[a..=at].iter().any(|t| t.first)
                        && !self.t[a].is("|>.")
                        && self.t[a].first
                        && self.t[a].col < self.t[at].col)
            {
                break;
            }
            a -= 1;
            if at - a > 200 {
                return LeanType::Unknown;
            }
        }
        self.value_type(a, at, ctx)
    }

    // --- terms and tactics ---------------------------------------------------

    /// Read `a..b` as one bracketed term: what it binds ends with it.
    fn terms(&mut self, a: usize, b: usize, ctx: &mut Ctx) {
        if a >= b {
            return;
        }
        let depth = ctx.depth;
        ctx.depth += 1;
        let line_col = ctx.line_col;
        self.read(a, b, ctx);
        ctx.line_col = line_col;
        ctx.close(depth);
    }

    /// `x (y : A) {z} [C z] ⟨u, v⟩`: bind the names, read the types.
    fn binders(&mut self, a: usize, b: usize, ctx: &mut Ctx, life: (u32, bool)) {
        let mut i = a;
        while i < b {
            let t = self.t[i];
            if !opens(&t) {
                if word(&t) {
                    ctx.bind(t.name(), LeanType::Unknown, life);
                }
                i += 1;
                continue;
            }
            let close = self.after_group(i, b);
            let inner = (i + 1, close.max(i + 2) - 1);
            let value = self
                .find(inner.0, inner.1, |t| t.is(":="))
                .unwrap_or(inner.1);
            match self.find(inner.0, value, |t| t.is(":")) {
                Some(c) if t.text != "⟨" => {
                    let ty = self.type_of(c + 1, value, ctx);
                    let was = std::mem::replace(&mut ctx.signature, true);
                    self.terms(c + 1, value, ctx);
                    ctx.signature = was;
                    if value < inner.1 {
                        self.terms(value + 1, inner.1, ctx);
                    }
                    for k in inner.0..c {
                        if word(&self.t[k]) {
                            let name = self.t[k].name().to_string();
                            ctx.bind(&name, ty.clone(), life);
                        }
                    }
                }
                _ if t.text == "[" => {
                    let was = std::mem::replace(&mut ctx.signature, true);
                    self.terms(inner.0, inner.1, ctx);
                    ctx.signature = was;
                }
                _ => self.pattern(inner.0, inner.1, ctx, life, false),
            }
            i = close;
        }
    }

    /// Whether the token at `i` starts an argument of the one before it.
    fn argument(&self, i: usize, b: usize, ctx: &Ctx) -> bool {
        let Some(t) = self.t.get(i).filter(|_| i < b) else {
            return false;
        };
        // A new line at the block's own column is a new statement.
        if t.first && t.col <= ctx.line_col {
            return false;
        }
        match t.kind {
            Kind::Word => {
                !KEYWORDS.contains(&t.text)
                    || matches!(t.text, "_" | "fun" | "by" | "do" | "true" | "false")
            }
            Kind::Number | Kind::Str | Kind::NameLit => true,
            Kind::Symbol => {
                opens(t)
                    || matches!(t.text, "@" | "λ" | "#" | "<|" | "$" | "?_" | "·")
                    || t.text == "."
                        && !t.glued
                        && self.t.get(i + 1).is_some_and(|n| n.glued)
            }
        }
    }

    /// Bind the variables of the pattern `a..b`. A name that has arguments
    /// is a constructor; one that has none may be, unless `new` says every
    /// name is new.
    fn pattern(
        &mut self,
        a: usize,
        b: usize,
        ctx: &mut Ctx,
        life: (u32, bool),
        new: bool,
    ) {
        let mut quoted = false;
        let mut i = a;
        while i < b {
            let t = self.t[i];
            if t.is("`") {
                quoted = true;
            }
            if quoted {
                // `` `(foo $x) `` binds `x` alone.
                if t.is("$") && self.t.get(i + 1).is_some_and(|n| word(n) && n.glued) {
                    let name = self.t[i + 1].name().to_string();
                    ctx.bind(&name, LeanType::Other, life);
                    i += 1;
                }
                i += 1;
                continue;
            }
            if t.is(":") {
                // The type of a pattern, up to the end of its bracket.
                let stop = self
                    .find(i, b, |t| t.is(","))
                    .unwrap_or_else(|| (i..b).find(|k| closes(&self.t[*k])).unwrap_or(b));
                self.terms(i + 1, stop, ctx);
                i = stop.max(i + 1);
                continue;
            }
            if t.is(".")
                && self.t.get(i + 1).is_some_and(|n| word(n) && n.glued)
                && i + 1 < b
            {
                let (parts, next) = self.path(i + 1, b);
                self.site(i + 1, parts, LeanUse::Dot, LeanHead::Global, ctx, false);
                i = next;
                continue;
            }
            if !word(&t) {
                i += 1;
                continue;
            }
            let (parts, next) = self.path(i, b);
            let before = i.checked_sub(1).filter(|k| *k >= a).map(|k| self.t[k]);
            let heads = before.is_none_or(|p| p.kind == Kind::Symbol && !closes(&p));
            let applied = heads
                && next < b
                && !self.is(next, "@")
                && self.argument(next, b, &Ctx::default());
            let name = parts[0].0.clone();
            if parts.len() > 1 || applied {
                self.site(i, parts, LeanUse::Pattern, LeanHead::Global, ctx, false);
            } else {
                if !new {
                    self.site(i, parts, LeanUse::Pattern, LeanHead::Global, ctx, false);
                }
                ctx.bind(&name, LeanType::Unknown, life);
            }
            i = next;
        }
    }

    /// The `=>` of the match arm that `|` at `bar` starts.
    fn arm_end(&self, bar: usize, b: usize) -> Option<usize> {
        // `let some x := e\n  | return y` has none; the next line's is its own.
        let from = self.t[bar];
        self.find(bar + 1, b.min(bar + 400), |t| {
            from.first && t.first && (t.col < from.col || t.col == from.col && !t.is("|"))
                || matches!(
                    t.text,
                    "=>" | ":="
                        | "|>"
                        | "<|"
                        | "←"
                        | "by"
                        | "fun"
                        | "λ"
                        | "do"
                        | "then"
                        | "else"
                        | "let"
                        | "have"
                        | "match"
                        | "with"
                        | "exact"
                        | "return"
                        | "where"
                ) && t.kind != Kind::Str
        })
        .filter(|k| self.is(*k, "=>"))
    }

    /// How long a name bound at token `i` lives.
    fn life(&self, i: usize, ctx: &Ctx) -> (u32, bool) {
        let t = &self.t[i];
        if t.first || i > 0 && self.t[i - 1].is("·") {
            (t.col, false)
        } else if i > 0 && matches!(self.t[i - 1].text, ";" | "<;>") {
            (ctx.line_col, false)
        } else {
            (ctx.line_col, true)
        }
    }

    /// The end of the statement at `i`: `;`, a closing bracket, or a line
    /// that starts no further right.
    fn statement_end(&self, i: usize, col: u32, b: usize) -> usize {
        let mut depth = 0usize;
        for k in i..b {
            let t = &self.t[k];
            if depth == 0 && (matches!(t.text, ";" | "<;>") || t.first && t.col <= col) {
                return k;
            }
            if opens(t) {
                depth += 1;
            } else if closes(t) {
                if depth == 0 {
                    return k;
                }
                depth -= 1;
            }
        }
        b
    }

    fn push_block(&self, next: usize, b: usize, tactic: bool, ctx: &mut Ctx) {
        if let Some(t) = self.t.get(next).filter(|_| next < b) {
            ctx.blocks.push(Block {
                depth: ctx.depth,
                col: t.col,
                tactic,
            });
        }
    }

    /// Read the terms, `do` blocks and tactics of `a..b`.
    fn read(&mut self, a: usize, b: usize, ctx: &mut Ctx) {
        let base = ctx.depth;
        // The kind and depth of each open bracket.
        let mut brackets: Vec<&str> = Vec::new();
        let mut i = a;
        while i < b && !self.facts.too_deep {
            self.facts.too_deep = ctx.locals.len() > MAX_NESTING;
            let t = self.t[i];
            if t.first {
                self.new_line(&t, ctx);
            }
            let prev = i.checked_sub(1).filter(|k| *k >= a).map(|k| self.t[k]);
            let at_tactic = ctx.tactic()
                && (t.first && ctx.blocks.last().is_some_and(|x| x.col == t.col)
                    || prev.is_some_and(|p| BEFORE_TACTIC.contains(&p.text)));
            if opens(&t) {
                let quote = prev.is_some_and(|p| p.is("`") || p.is("``"));
                ctx.depth += 1;
                ctx.quotes += usize::from(quote);
                brackets.push(if quote { "`" } else { t.text });
                i += 1;
                if quote && self.t.get(i).is_some_and(word) && self.is(i + 1, "|") {
                    // `` `(tactic| … ) ``
                    let tactic =
                        matches!(self.t[i].text, "tactic" | "tacticSeq" | "conv");
                    i += 2;
                    self.push_block(i, b, tactic, ctx);
                } else if t.text == "(" && at_tactic {
                    self.push_block(i, b, true, ctx);
                } else if t.text == "{" {
                    self.set_builder(i, b, ctx);
                }
                continue;
            }
            if closes(&t) {
                if brackets.pop() == Some("`") {
                    ctx.quotes -= 1;
                }
                if ctx.depth > base {
                    let depth = ctx.depth - 1;
                    ctx.close(depth);
                }
                i += 1;
                continue;
            }
            i = match t.kind {
                Kind::Symbol => self.symbol(i, a, b, ctx),
                Kind::Word => {
                    let bracket = brackets.last().copied().unwrap_or("");
                    self.word(i, b, at_tactic, bracket, ctx)
                }
                Kind::NameLit => {
                    // ``` ``f ```: the name of a declaration, checked.
                    if let Some(name) = t.text.strip_prefix("``")
                        && !name.starts_with('`')
                    {
                        let parts: Vec<(String, u32)> = name
                            .split('.')
                            .map(|p| (p.trim_matches(['«', '»']).to_string(), t.start))
                            .collect();
                        self.site(i, parts, LeanUse::Value, LeanHead::Global, ctx, false);
                    }
                    i + 1
                }
                Kind::Number | Kind::Str => i + 1,
            };
        }
        if ctx.depth > base {
            ctx.close(base);
        }
    }

    /// A line starts at `t`: end what its column ends.
    fn new_line(&self, t: &Token, ctx: &mut Ctx) {
        let depth = ctx.depth;
        let mut ready = Vec::new();
        ctx.pending.retain_mut(|p| {
            let over = p.depth == depth && t.col <= p.col && !p.then;
            if over {
                ready.append(&mut p.locals);
            }
            !over
        });
        ctx.locals.append(&mut ready);
        ctx.locals.retain(|l| {
            l.depth < depth
                || if l.strict {
                    t.col > l.col
                } else {
                    t.col >= l.col
                }
        });
        ctx.blocks.retain(|x| x.depth < depth || t.col >= x.col);
        let keep = ctx
            .arms
            .iter()
            .position(|x| x.depth == depth && x.first && t.col < x.col)
            .unwrap_or(ctx.arms.len());
        ctx.pop_arms(keep);
        ctx.line_col = t.col;
    }

    /// `{x | p}`, `{x : A // p}`, `{x ∈ s | p}` bind `x`.
    fn set_builder(&mut self, i: usize, b: usize, ctx: &mut Ctx) {
        if !self.t.get(i).is_some_and(word) || i >= b {
            return;
        }
        let Some(bar) = self.find(i, b, |t| t.is("|") || t.is("//") || t.is(":=")) else {
            return;
        };
        if self.is(bar, ":=") || !matches!(self.t[i + 1].text, "|" | "//" | ":" | "∈") {
            return;
        }
        let name = self.t[i].name().to_string();
        let ty = if self.is(i + 1, ":") {
            self.type_of(i + 2, bar, ctx)
        } else {
            LeanType::Unknown
        };
        ctx.bind(&name, ty, (0, false));
    }

    fn symbol(&mut self, i: usize, a: usize, b: usize, ctx: &mut Ctx) -> usize {
        let t = self.t[i];
        match t.text {
            "λ" => self.function_binders(i, b, ctx),
            "|" => {
                let Some(arrow) = self.arm_end(i, b) else {
                    return i + 1;
                };
                self.arm(i, arrow, b, ctx)
            }
            ";" => {
                let depth = ctx.depth;
                let mut ready = Vec::new();
                ctx.pending.retain_mut(|p| {
                    let over = p.depth == depth && !p.then;
                    if over {
                        ready.append(&mut p.locals);
                    }
                    !over
                });
                ctx.locals.append(&mut ready);
                i + 1
            }
            ":=" => {
                let depth = ctx.depth;
                ctx.locals.retain(|l| !l.quantified || l.depth < depth);
                i + 1
            }
            "·" if ctx.tactic() => {
                self.push_block(i + 1, b, true, ctx);
                i + 1
            }
            "=>" => {
                if ctx.arms.last().is_some_and(|x| x.tactic) || ctx.tactic() {
                    self.push_block(i + 1, b, true, ctx);
                }
                i + 1
            }
            "|>." => {
                if self.t.get(i + 1).is_some_and(|n| word(n) && n.glued) && i + 1 < b {
                    let ty = self.pipe_type(i, a, ctx);
                    return self.member(i + 1, LeanHead::Member(ty), ctx);
                }
                i + 1
            }
            "." => {
                let Some(n) = self.t.get(i + 1).filter(|n| n.glued && i + 1 < b) else {
                    return i + 1;
                };
                if !word(n) {
                    return i + 1;
                }
                let prev = i.checked_sub(1).map(|k| self.t[k]);
                if t.glued && prev.is_some_and(|p| closes(&p) || p.kind != Kind::Symbol) {
                    // `(f x).g`, `x.1.g`, `xs[i].g`.
                    let ty = match prev {
                        Some(p) if p.is(")") => self.group_type(i, a, ctx),
                        _ => LeanType::Unknown,
                    };
                    return self.member(i + 1, LeanHead::Member(ty), ctx);
                }
                let (parts, next) = self.path(i + 1, b);
                let call = self.argument(next, b, ctx);
                self.site(i + 1, parts, LeanUse::Dot, LeanHead::Global, ctx, call);
                next
            }
            s if BINDERS.contains(&s) => {
                let mut k = i + 1;
                while k < b && self.t[k].kind == Kind::Symbol && !opens(&self.t[k]) {
                    k += 1;
                }
                let Some(comma) = self.find(k, b.min(i + 400), |t| t.is(",")) else {
                    return i + 1;
                };
                let life = self.life(i, ctx);
                let known = ctx.locals.len();
                // `∀ x y : A,`, `∑ i ∈ s,`, `∃ x > 0,`: the names, then a term.
                let names = self
                    .find(k, comma, |t| {
                        let name = t.kind == Kind::Word && t.text != "in";
                        !(opens(t) || closes(t) || name)
                    })
                    .unwrap_or(comma);
                let ty = if self.is(names, ":") {
                    self.type_of(names + 1, comma, ctx)
                } else {
                    LeanType::Unknown
                };
                if names < comma {
                    let was = ctx.signature;
                    ctx.signature = was || self.is(names, ":");
                    self.terms(names + 1, comma, ctx);
                    ctx.signature = was;
                }
                self.binders(k, names, ctx, life);
                for l in &mut ctx.locals[known..] {
                    l.quantified = true;
                    if l.ty == LeanType::Unknown {
                        l.ty = ty.clone();
                    }
                }
                comma + 1
            }
            _ => i + 1,
        }
    }

    /// The type of the parenthesis that ends before `end`.
    fn group_type(&self, end: usize, from: usize, ctx: &Ctx) -> LeanType {
        let mut depth = 0usize;
        for k in (from..end).rev() {
            if closes(&self.t[k]) {
                depth += 1;
            } else if opens(&self.t[k]) {
                depth -= 1;
                if depth == 0 {
                    return self.value_type(k, end, ctx);
                }
            }
            if end - k > 200 {
                break;
            }
        }
        LeanType::Unknown
    }

    /// The match arm `| pattern =>` at `i`.
    fn arm(&mut self, i: usize, arrow: usize, b: usize, ctx: &mut Ctx) -> usize {
        let t = self.t[i];
        let (depth, col, first) = (ctx.depth, t.col, t.first);
        let sibling = if first {
            ctx.arms
                .iter()
                .position(|x| x.depth == depth && (!x.first || x.col >= col))
        } else {
            ctx.arms
                .last()
                .filter(|x| x.depth == depth)
                .map(|_| ctx.arms.len() - 1)
        };
        let (tactic, case) = match sibling {
            Some(k) => {
                let (tactic, case) = (ctx.arms[k].tactic, ctx.arms[k].case);
                ctx.pop_arms(k);
                (tactic, case)
            }
            None => (ctx.arms_tactic, ctx.arms_cases),
        };
        // Blocks the last arm opened are over.
        ctx.blocks
            .retain(|x| x.depth < depth || !first || x.col < col);
        ctx.arms.push(Arm {
            depth,
            col,
            first,
            tactic,
            case,
        });
        ctx.arms_tactic = false;
        ctx.arms_cases = false;
        let mut from = i + 1;
        if case && self.t.get(from).is_some_and(word) {
            // `| cons x xs ih =>`.
            let (parts, next) = self.path(from, arrow);
            self.site(from, parts, LeanUse::Dot, LeanHead::Global, ctx, false);
            from = next;
        }
        self.pattern(from, arrow, ctx, (0, false), tactic);
        if tactic {
            self.push_block(arrow + 1, b, true, ctx);
        } else {
            self.push_block(arrow + 1, b, false, ctx);
        }
        arrow + 1
    }

    /// `fun x (y : A) => …`.
    fn function_binders(&mut self, i: usize, b: usize, ctx: &mut Ctx) -> usize {
        if self.is(i + 1, "|") {
            ctx.arms_tactic = false;
            return i + 1;
        }
        let Some(arrow) = self.find(i + 1, b.min(i + 400), |t| {
            t.is("=>") || t.is("↦") || t.is(",")
        }) else {
            return i + 1;
        };
        let life = self.life(i, ctx);
        // `fun x : A => …`.
        let colon = self.find(i + 1, arrow, |t| t.is(":")).unwrap_or(arrow);
        let known = ctx.locals.len();
        self.binders(i + 1, colon, ctx, life);
        if colon < arrow {
            let ty = self.type_of(colon + 1, arrow, ctx);
            self.terms(colon + 1, arrow, ctx);
            for l in &mut ctx.locals[known..] {
                l.ty = ty.clone();
            }
        }
        self.push_block(arrow + 1, b, false, ctx);
        arrow + 1
    }

    /// `let`/`have` at `i`.
    fn binding(&mut self, i: usize, b: usize, ctx: &mut Ctx) -> usize {
        let life = self.life(i, ctx);
        let col = self.t[i].col;
        let mut k = i + 1;
        while k < b && matches!(self.t[k].text, "mut" | "private" | "noncomputable") {
            k += 1;
        }
        if self.is(k, "rec") {
            k += 1;
            while self.is(k, "@") && self.is(k + 1, "[") {
                k = self.after_group(k + 1, b);
            }
            let end = self.statement_end(k, col, b);
            if k >= end {
                return end.max(i + 1);
            }
            let Some(mut own) = self.helper_name(k, end, ctx) else {
                return k;
            };
            (own.col, own.strict) = life;
            own.depth = ctx.depth;
            own.arms = ctx.arms.len();
            let def = own.def;
            ctx.locals.push(own);
            self.helper(k, end, def, ctx);
            return end;
        }
        if k >= b {
            return b;
        }
        let then = i > 0 && matches!(self.t[i - 1].text, "if" | "while");
        let name = self.t[k];
        let eq = self.find(k, b, |t| {
            matches!(t.text, ":=" | "←" | "<-" | "|" | ";" | "from" | "by")
                && t.kind != Kind::Str
        });
        let named = word(&name)
            && self
                .t
                .get(k + 1)
                .is_some_and(|n| !n.is(".") && (!n.first || n.is(":")));
        let Some(eq) = eq else {
            // `have h : T` with nothing after: `h` is known from here.
            if named {
                let known = name.name().to_string();
                ctx.bind(&known, LeanType::Unknown, life);
                return k + 1;
            }
            return k;
        };
        let value_end = self.statement_end(eq + 1, col, b);
        let mut pending = Vec::new();
        if word(&name) && !name.first && !self.t.get(k + 1).is_some_and(|n| n.is(".")) {
            // `x := e`, `x : T := e`, or `f (y : A) : T := e`; `some x ← e`
            // is a pattern.
            let colon = self.find(k + 1, eq, |t| t.is(":")).unwrap_or(eq);
            let params = k + 1 < colon;
            let is_pattern =
                params && word(&self.t[k + 1]) && self.constructor_like(&name);
            if is_pattern {
                let known = ctx.locals.len();
                self.pattern(k, eq, ctx, life, false);
                pending.extend(ctx.locals.drain(known..));
            } else {
                let monadic = !self.is(eq, ":=");
                let ty = if colon < eq {
                    if params {
                        self.result_type(colon + 1, eq, ctx)
                    } else {
                        self.type_of(colon + 1, eq, ctx)
                    }
                } else if monadic || params || !self.is(eq, ":=") {
                    LeanType::Unknown
                } else {
                    self.value_type(eq + 1, value_end, ctx)
                };
                self.binders(k + 1, colon, ctx, (col, true));
                self.terms((colon + 1).min(eq), eq, ctx);
                pending.push(ctx.make(name.name(), ty, life));
            }
        } else if name.is(":") {
            // `have : T := e`.
            self.terms(k + 1, eq, ctx);
        } else {
            let known = ctx.locals.len();
            self.pattern(k, eq, ctx, life, false);
            pending.extend(ctx.locals.drain(known..));
        }
        ctx.pending.push(Pending {
            depth: ctx.depth,
            col,
            then,
            locals: pending,
        });
        // `by`, `|` and `;` are read where they stand.
        if matches!(self.t[eq].text, ":=" | "←" | "<-" | "from") {
            eq + 1
        } else {
            eq
        }
    }

    /// Whether `t` looks like a constructor applied in a `let` pattern
    /// (`let some x := e`), which `let f x := e` does not.
    fn constructor_like(&self, t: &Token) -> bool {
        matches!(t.text, "some" | "ok" | "error" | "inl" | "inr")
            || t.text.starts_with(char::is_uppercase)
    }

    /// The keyword or name at `i`.
    fn word(
        &mut self,
        i: usize,
        b: usize,
        at_tactic: bool,
        bracket: &str,
        ctx: &mut Ctx,
    ) -> usize {
        let t = self.t[i];
        match t.text {
            "fun" => return self.function_binders(i, b, ctx),
            "let" | "have" | "haveI" | "letI" | "replace" | "set" | "obtain"
            | "suffices"
                if !matches!(t.text, "replace" | "set" | "obtain") || at_tactic =>
            {
                if t.text == "suffices" {
                    // `suffices h : T by …`: `h` is known in the `by`.
                    if self.t.get(i + 1).is_some_and(word) && self.is(i + 2, ":") {
                        let name = self.t[i + 1].name().to_string();
                        let life = self.life(i, ctx);
                        ctx.bind(&name, LeanType::Unknown, life);
                        return i + 3;
                    }
                    return i + 1;
                }
                if t.text == "set" {
                    // `set x := e with h`.
                    let end = self.statement_end(i + 1, t.col, b);
                    if let Some(w) = self.find(i + 1, end, |t| t.is("with")) {
                        let life = self.life(i, ctx);
                        self.pattern(w + 1, end, ctx, life, true);
                    }
                }
                return self.binding(i, b, ctx);
            }
            "if" | "match" | "for" => {
                if t.text == "match" {
                    ctx.matches += 1;
                    ctx.arms_tactic = at_tactic;
                    ctx.arms_cases = false;
                }
                let life = self.life(i, ctx);
                let mut k = i + 1;
                // `if h : p`, `match h : e with`, `for h : x in xs`.
                if self.t.get(k).is_some_and(word) && self.is(k + 1, ":") {
                    let name = self.t[k].name().to_string();
                    ctx.bind(&name, LeanType::Unknown, life);
                    k += 2;
                }
                if t.text == "for"
                    && let Some(inn) = self.find(k, b.min(k + 60), |t| t.is("in"))
                {
                    let known = ctx.locals.len();
                    self.pattern(k, inn, ctx, life, true);
                    let bound: Vec<Local> = ctx.locals.drain(known..).collect();
                    // The names are not known in the collection.
                    let stop = self.find(inn + 1, b, |t| t.is("do")).unwrap_or(inn + 1);
                    self.terms(inn + 1, stop, ctx);
                    ctx.locals.extend(bound);
                    return stop.max(inn + 1);
                }
                return k;
            }
            "then" => {
                // The names of `if let p := e then`.
                let depth = ctx.depth;
                if let Some(k) =
                    ctx.pending.iter().rposition(|p| p.then && p.depth == depth)
                {
                    let p = ctx.pending.remove(k);
                    ctx.locals.extend(p.locals);
                }
                if ctx.tactic() {
                    self.push_block(i + 1, b, true, ctx);
                }
                return i + 1;
            }
            "else" => {
                if ctx.tactic() {
                    self.push_block(i + 1, b, true, ctx);
                }
                return i + 1;
            }
            "with" => {
                if ctx.matches > 0 {
                    ctx.matches -= 1;
                } else if std::mem::take(&mut ctx.cases) {
                    // `induction n with simp | zero => …`: run on each case.
                    if !self.is(i + 1, "|") {
                        self.push_block(i + 1, b, true, ctx);
                    }
                } else if ctx.tactic() && !self.is(i + 1, "|") {
                    // `rcases e with p`, `cases' e with x y`.
                    let col = ctx.blocks.last().map_or(0, |x| x.col);
                    let end = self.statement_end(i + 1, col, b);
                    self.pattern(i + 1, end, ctx, (col, false), true);
                    return end.max(i + 1);
                }
                return i + 1;
            }
            "by" | "decreasing_by" => {
                self.push_block(i + 1, b, true, ctx);
                return i + 1;
            }
            "do" => {
                self.push_block(i + 1, b, false, ctx);
                // `while let p := e do`.
                let depth = ctx.depth;
                if let Some(k) =
                    ctx.pending.iter().rposition(|p| p.then && p.depth == depth)
                {
                    let p = ctx.pending.remove(k);
                    ctx.locals.extend(p.locals);
                }
                return i + 1;
            }
            "catch" | "termination_by" => {
                // `catch e => …`, `termination_by x => …`.
                let end = self.statement_end(i + 1, 0, b);
                if let Some(arrow) = self.find(i + 1, end, |t| t.is("=>")) {
                    if self.t[arrow].line == t.line {
                        let life = self.life(i, ctx);
                        self.pattern(i + 1, arrow, ctx, life, true);
                        return arrow + 1;
                    }
                }
                return i + 1;
            }
            "at" if ctx.tactic() => {
                // Hypotheses.
                let mut k = i + 1;
                while k < b && !self.t[k].first && (word(&self.t[k]) || self.is(k, "⊢"))
                {
                    k += 1;
                }
                return k;
            }
            "open" | "set_option" => {
                return self.find(i, b, |t| t.is("in")).map_or(i + 1, |k| k + 1);
            }
            "deriving" => return b,
            "trace" | "Trace" if self.is(i + 1, "[") => {
                return self.after_group(i + 1, b);
            }
            _ => {}
        }
        if !word(&t) {
            return i + 1;
        }
        let (parts, next) = self.path(i, b);
        // A field given a value, or an argument given by name.
        if self.is(next, ":=")
            && (bracket == "{" || bracket == "(" && i > 0 && self.is(i - 1, "("))
        {
            return next;
        }
        if at_tactic && parts.len() == 1 {
            return self.tactic(i, b, ctx);
        }
        // `$x` in a quotation is the macro's own variable.
        if ctx.quotes > 0 && t.glued && i > 0 && self.is(i - 1, "$") {
            return next;
        }
        if let Some(l) = ctx.local(&parts[0].0) {
            let (ty, def) = (l.ty.clone(), l.def);
            if let Some(def) = def {
                let call = self.argument(next, b, ctx);
                self.site(i, parts, LeanUse::Value, LeanHead::Def(def), ctx, call);
            } else if parts.len() > 1 {
                return self.member_parts(i, parts, LeanHead::Member(ty), ctx, next);
            }
            return next;
        }
        let piped = i > 0 && matches!(self.t[i - 1].text, "|>" | "<$>" | "∘");
        let call = parts.len() > 1
            || piped
            || ctx.tactic()
            || bracket == "[" && {
                // The lemmas of `simp [a, b]`.
                ctx.blocks.last().is_some_and(|x| x.tactic)
            }
            || self.argument(next, b, ctx);
        self.site(i, parts, ctx.how(), LeanHead::Global, ctx, call);
        next
    }

    /// The tactic named at `i`.
    fn tactic(&mut self, i: usize, b: usize, ctx: &mut Ctx) -> usize {
        let t = self.t[i];
        let life = self.life(i, ctx);
        // `· intro x`, `by intro x`: a line below starts where it does.
        let chained = i > 0 && matches!(self.t[i - 1].text, ";" | "<;>");
        let col = if chained { ctx.line_col } else { t.col };
        let end = self.statement_end(i + 1, col, b);
        if INTRODUCE.contains(&t.text) {
            let stop = self
                .find(i + 1, end, |t| {
                    t.is(":") || t.is("|") || t.is("using") || t.is("at")
                })
                .unwrap_or(end);
            self.pattern(i + 1, stop, ctx, life, true);
            return stop;
        }
        match t.text {
            "by_cases" | "generalize" | "cases" | "induction" | "rcases" | "cases'"
            | "induction'" => {
                ctx.arms_tactic = true;
                ctx.arms_cases = matches!(t.text, "cases" | "induction");
                ctx.cases = ctx.arms_cases;
                // `by_cases h : p`, `cases h : e with`.
                if self.t.get(i + 1).is_some_and(word) && self.is(i + 2, ":") {
                    let name = self.t[i + 1].name().to_string();
                    ctx.bind(&name, LeanType::Unknown, life);
                    return i + 3;
                }
                return i + 1;
            }
            "next" | "case" | "case'" | "rename" => {
                if let Some(arrow) = self.find(i + 1, end, |t| t.is("=>")) {
                    let to = if t.text == "rename" { end } else { arrow };
                    self.pattern(i + 1, to, ctx, life, true);
                    return to;
                }
                return i + 1;
            }
            "choose" => {
                let stop = self.find(i + 1, end, |t| t.is("using")).unwrap_or(end);
                self.pattern(i + 1, stop, ctx, life, true);
                return stop;
            }
            "clear" | "subst" | "revert" | "assumption" => return end.max(i + 1),
            _ => {}
        }
        let (parts, next) = self.path(i, b);
        self.site(i, parts, LeanUse::Tactic, LeanHead::Global, ctx, false);
        next
    }

    /// Members read from `head`, the first at `i`; the token after them.
    fn member(&mut self, i: usize, head: LeanHead, ctx: &mut Ctx) -> usize {
        let (parts, next) = self.path(i, self.t.len());
        self.site(i, parts, LeanUse::Value, head, ctx, true);
        next
    }

    /// `x.a.b`, where `x` is a local.
    fn member_parts(
        &mut self,
        i: usize,
        mut parts: Vec<(String, u32)>,
        head: LeanHead,
        ctx: &mut Ctx,
        next: usize,
    ) -> usize {
        let local = parts.remove(0).0;
        let (name, mut receiver) = split_last(&parts);
        receiver = if receiver.is_empty() {
            local
        } else {
            format!("{local}.{receiver}")
        };
        self.reference(name, receiver, i, &parts);
        self.push_site(i, parts, ctx.how(), head, ctx);
        next
    }

    /// A name, or a path of them. `call` records a call site as well, which
    /// is reported when nothing answers it.
    fn site(
        &mut self,
        i: usize,
        parts: Vec<(String, u32)>,
        how: LeanUse,
        head: LeanHead,
        ctx: &Ctx,
        call: bool,
    ) {
        if call {
            let (name, receiver) = split_last(&parts);
            self.reference(name, receiver, i, &parts);
        }
        self.push_site(i, parts, how, head, ctx);
    }

    fn reference(
        &mut self,
        name: String,
        receiver: String,
        i: usize,
        parts: &[(String, u32)],
    ) {
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: self.t[i].line,
            site_byte: parts.last().map_or(self.t[i].start, |(_, b)| *b),
            ..Default::default()
        });
    }

    fn push_site(
        &mut self,
        i: usize,
        parts: Vec<(String, u32)>,
        how: LeanUse,
        head: LeanHead,
        ctx: &Ctx,
    ) {
        self.out.sites.push(LeanSite {
            owner: ctx.owner,
            scope: ctx.scope,
            group: ctx.group,
            line: self.t[i].line,
            how,
            head,
            parts,
        });
    }
}

fn joined(parts: &[(String, u32)]) -> String {
    let names: Vec<&str> = parts.iter().map(|(n, _)| n.as_str()).collect();
    names.join(".")
}

/// `a.b.c` as `c` and `a.b`.
fn split_last(parts: &[(String, u32)]) -> (String, String) {
    match parts.split_last() {
        Some((last, rest)) => (last.0.clone(), joined(rest)),
        None => (String::new(), String::new()),
    }
}

fn under(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}.{name}")
    }
}

fn owner_of(full: &str) -> &str {
    full.rsplit_once('.').map_or("", |(o, _)| o)
}

fn last_part(full: &str) -> &str {
    full.rsplit('.').next().unwrap_or(full)
}
