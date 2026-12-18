//! Foreign-function declarations in the `--externals` inventory.
//!
//! A declaration's native exit belongs to the callable it declares
//! (`W.MessageBox → <native>::user32.dll::MessageBox`), so a caller
//! reaches the library through the ordinary in-tree edge. A declaration
//! the plugins record no callable for (Haskell `foreign import`, OCaml
//! `external`, F# `extern`, Dart `@Native`, Swift `@_silgen_name`, a
//! symbol table of a JS or Lua handle) is a name the calling code uses:
//! each call of that name in the declaring file that binds nothing in the
//! tree is the exit, from the callable making it. Only a declaration no
//! call of the file uses keeps an exit of its own, from where it is
//! written. Forms that are calls themselves (Julia `ccall`, R `.Call`,
//! LuaJIT `ffi.C.f`) are exits of the callable holding them.

use std::cell::OnceCell;
use std::collections::HashMap;

use cgg_core::FileFacts;
use cgg_core::audit::AuditUnresolvedCall;
use cgg_core::externals::{ExternalEvidence, ExternalKind, ExternalUse, ExternalUseKind};
use cgg_core::graph::{Confidence, Graph};
use cgg_core::ids::CallableId;

use super::Attributed;

/// Forms whose record is a call site (`cgg_lang::externals::ffi::SITE_FORMS`).
const SITE_FORMS: &[&str] = &["ccall", "@ccall", ".Call", "ffi.C"];

/// How far after a declaration's first byte (its attribute) the callable
/// it declares may start.
const DECL_REACH: u32 = 4096;

/// Run-wide lookups, built on first need.
#[derive(Default)]
pub(super) struct RunIndex {
    /// `(language, simple name)` → callables.
    by_simple: OnceCell<HashMap<(String, String), Vec<CallableId>>>,
    /// JVM `(owner's last segment)` → member callables.
    by_owner: OnceCell<HashMap<String, Vec<CallableId>>>,
}

impl RunIndex {
    fn by_simple(&self, graph: &Graph) -> &HashMap<(String, String), Vec<CallableId>> {
        self.by_simple.get_or_init(|| {
            let mut m: HashMap<(String, String), Vec<CallableId>> = HashMap::new();
            for c in graph.callables.values().filter(|c| !c.synthetic) {
                m.entry((c.language.clone(), c.simple_name.clone()))
                    .or_default()
                    .push(c.id);
            }
            for v in m.values_mut() {
                v.sort();
            }
            m
        })
    }

    fn by_owner(&self, graph: &Graph) -> &HashMap<String, Vec<CallableId>> {
        self.by_owner.get_or_init(|| {
            let mut m: HashMap<String, Vec<CallableId>> = HashMap::new();
            for c in graph.callables.values().filter(|c| {
                !c.synthetic
                    && matches!(
                        c.language.as_str(),
                        "java" | "kotlin" | "scala" | "groovy"
                    )
            }) {
                let qn = c.qualified_name.replace("::", ".");
                let Some(owner) = qn.strip_suffix(&format!(".{}", c.simple_name)) else {
                    continue;
                };
                let last = owner.rsplit('.').next().unwrap_or(owner);
                m.entry(last.to_string()).or_default().push(c.id);
            }
            for v in m.values_mut() {
                v.sort();
            }
            m
        })
    }
}

struct Pending {
    attributed: Attributed,
    line: u32,
    byte: u32,
    used: bool,
}

/// One file's foreign declarations.
#[derive(Default)]
pub(super) struct FileDecls {
    /// Exits to record as they are: `(attribution, caller, line, byte)`.
    ready: Vec<(Attributed, Option<CallableId>, u32, u32)>,
    /// Declarations with no callable, by the call key that uses them.
    pending: Vec<Pending>,
    by_key: HashMap<String, usize>,
    /// Match a call by its name alone, whatever its receiver
    /// (PowerShell `[Ns.T]::F()` of an `Add-Type` declaration).
    name_only: bool,
}

fn attributed(lang: &str, kind: ExternalKind, lib: &str, symbol: &str) -> Attributed {
    let library = if lib.is_empty() { "<dynamic>" } else { lib };
    Attributed {
        kind,
        language: lang.to_string(),
        library: library.to_string(),
        module: library.to_string(),
        symbol: symbol.to_string(),
        evidence: ExternalEvidence::ForeignDeclaration,
        confidence: ExternalEvidence::ForeignDeclaration.confidence(),
    }
}

/// A call's key: its name, or `receiver.name` with the receiver as
/// written (`$x->`, `::` and `[T]` read as dots).
fn call_key(c: &AuditUnresolvedCall) -> String {
    let r = c
        .receiver_hint
        .trim()
        .trim_start_matches('$')
        .replace("->", ".")
        .replace("::", ".")
        .replace(['[', ']'], "");
    let r = r.trim_matches('.');
    if r.is_empty() {
        c.name.clone()
    } else {
        format!("{r}.{}", c.name)
    }
}

impl FileDecls {
    /// Read `f`'s foreign declarations. `classify` names the kind of a
    /// Go `//go:linkname` target package (`None`: the tree's own).
    pub(super) fn build(
        graph: &Graph,
        f: &FileFacts,
        file_spans: &[(u32, u32, CallableId)],
        run: &RunIndex,
        classify: &dyn Fn(&str) -> Option<ExternalKind>,
    ) -> Self {
        let mut me = FileDecls {
            name_only: f.language == "powershell",
            ..Default::default()
        };
        let lang = f.language.as_str();
        let decls: Vec<&ExternalUse> = f
            .external_uses
            .iter()
            .filter(|u| u.kind == ExternalUseKind::ForeignDecl)
            .collect();
        if decls.is_empty() {
            return me;
        }
        for u in decls {
            let a = |kind| attributed(lang, kind, &u.module, &u.symbol);
            if SITE_FORMS.contains(&u.form.as_str()) {
                let caller = super::enclosing(file_spans, u.site_byte);
                me.ready.push((
                    a(ExternalKind::Native),
                    caller,
                    u.site_line,
                    u.site_byte,
                ));
                continue;
            }
            if u.form == "jna-interface" {
                // Every method of the interface, wherever it is declared.
                let Some(ids) = run.by_owner(graph).get(&u.alias) else {
                    continue;
                };
                for id in ids {
                    let Some(c) = graph.callables.get(id) else {
                        continue;
                    };
                    if c.simple_name.starts_with('<') {
                        continue;
                    }
                    me.ready.push((
                        attributed(lang, ExternalKind::Native, &u.module, &c.simple_name),
                        Some(c.id),
                        c.start_line,
                        c.start_byte,
                    ));
                }
                continue;
            }
            let kind = if u.form == "go:linkname" {
                match classify(&u.module) {
                    Some(k) => k,
                    None => continue,
                }
            } else {
                ExternalKind::Native
            };
            if u.form == "dllimport" {
                // A body the tree writes for the name (the macro-free
                // `dllimport` header of a DLL the tree builds itself)
                // makes it the tree's.
                let others = run
                    .by_simple(graph)
                    .get(&(lang.to_string(), u.alias.clone()))
                    .map_or(0, Vec::len);
                if others > 1 {
                    continue;
                }
            }
            match declared_callable(graph, file_spans, lang, u) {
                Some(id) => {
                    let c = &graph.callables[&id];
                    me.ready
                        .push((a(kind), Some(id), c.start_line, c.start_byte));
                }
                None => {
                    let key = if lang == "fortran" {
                        u.alias.to_ascii_lowercase()
                    } else {
                        u.alias.clone()
                    };
                    if key.is_empty() {
                        me.ready.push((
                            a(kind),
                            super::enclosing(file_spans, u.site_byte),
                            u.site_line,
                            u.site_byte,
                        ));
                        continue;
                    }
                    let n = me.pending.len();
                    me.pending.push(Pending {
                        attributed: a(kind),
                        line: u.site_line,
                        byte: u.site_byte,
                        used: false,
                    });
                    me.by_key.entry(key).or_insert(n);
                }
            }
        }
        me
    }

    /// The attribution of a bucket call that uses a declaration of the
    /// file, if it does.
    pub(super) fn attribute_call(
        &mut self,
        c: &AuditUnresolvedCall,
    ) -> Option<Attributed> {
        if self.pending.is_empty() {
            return None;
        }
        let key = call_key(c);
        let n = *self
            .by_key
            .get(&key)
            .or_else(|| self.name_only.then(|| self.by_key.get(&c.name)).flatten())?;
        let p = &mut self.pending[n];
        p.used = true;
        let mut a = p.attributed.clone();
        if !c.receiver_hint.is_empty() && !self.name_only {
            // Through a handle the declaration names: the handle may be
            // rebound, so the reading is not certain.
            a.confidence = Confidence::Medium;
        }
        Some(a)
    }

    /// Exits to record after the file's calls: the declared callables',
    /// the call-shaped forms', and those of declarations no call used.
    pub(super) fn into_records(
        self,
        file_spans: &[(u32, u32, CallableId)],
    ) -> Vec<(Attributed, Option<CallableId>, u32, u32)> {
        let mut out = self.ready;
        for p in self.pending.into_iter().filter(|p| !p.used) {
            out.push((
                p.attributed,
                super::enclosing(file_spans, p.byte),
                p.line,
                p.byte,
            ));
        }
        out
    }
}

/// The callable a declaration declares: one named `alias` whose span
/// holds the declaration's first byte, else the nearest one starting
/// after it (an attribute line above it).
fn declared_callable(
    graph: &Graph,
    file_spans: &[(u32, u32, CallableId)],
    lang: &str,
    u: &ExternalUse,
) -> Option<CallableId> {
    if u.alias.is_empty() || u.alias.contains('.') {
        return None;
    }
    let named = |id: &CallableId| {
        graph.callables.get(id).is_some_and(|c| {
            if lang == "fortran" {
                c.simple_name.eq_ignore_ascii_case(&u.alias)
            } else {
                c.simple_name == u.alias
            }
        })
    };
    let b = u.site_byte;
    file_spans
        .iter()
        .filter(|(s, e, id)| *s <= b && b < *e && named(id))
        .min_by_key(|(s, e, _)| e - s)
        .or_else(|| {
            file_spans
                .iter()
                .filter(|(s, _, id)| *s >= b && *s - b <= DECL_REACH && named(id))
                .min_by_key(|(s, _, _)| *s)
        })
        .map(|(_, _, id)| *id)
}

/// The library a JVM file's `native`/`external` methods are in: the one
/// literal its `System.loadLibrary`/`System.load` calls name, else
/// `<jni>`.
pub(super) fn jni_library(f: &FileFacts) -> String {
    let mut libs: Vec<&str> = f
        .external_uses
        .iter()
        .filter(|u| {
            u.kind == ExternalUseKind::LibraryLoad
                && (u.form.ends_with("loadLibrary") || u.form.ends_with("System.load"))
                && !u.form.starts_with("Native.")
                && !u.module.trim().is_empty()
        })
        .map(|u| u.module.as_str())
        .collect();
    libs.sort_unstable();
    libs.dedup();
    match libs.as_slice() {
        [one] => one.to_string(),
        _ => "<jni>".to_string(),
    }
}

/// A JVM method implemented natively: Java `native`, Scala `@native`,
/// Kotlin `external fun` (which the Kotlin plugin keeps in the
/// signature). Kotlin/JS and Kotlin/Wasm write `external` too, for
/// JavaScript declarations, so a Kotlin one counts only in a file that
/// loads a native library itself (`jni` is the file's [`jni_library`]).
pub(super) fn is_jvm_native(
    lang: &str,
    attributes: &[String],
    signature: &str,
    jni: &str,
) -> bool {
    if lang == "kotlin" {
        let words: Vec<&str> = signature
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let Some(fun) = words.iter().position(|w| *w == "fun") else {
            return false;
        };
        return jni != "<jni>" && words[..fun].contains(&"external");
    }
    attributes
        .iter()
        .any(|a| a == "native" || a == "external" || a == "@native")
}
