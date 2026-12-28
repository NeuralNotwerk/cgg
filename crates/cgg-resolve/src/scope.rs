//! Value bindings in scope at a call site (WS14, FINDINGS A1/A4
//! generalisation).
//!
//! The plugins record every parameter and local variable with the span it
//! is in scope over (`FileFacts::locals`, see `cgg_lang::locals`). A bare
//! call through such a name calls the value it holds: neither a same-named
//! function in another file nor one declared further out in this file is
//! the callee. A receiver headed by one (`c.json()` with a parameter `c`)
//! is that value, not an import of the same name.

use std::collections::HashMap;

use cgg_core::{FileFacts, RefRecord};

/// A binding's span, the index of its innermost enclosing span of the
/// same name, where its declaration starts, and whether it is a
/// parameter ([`cgg_core::LocalBinding::param`]).
type Span = (u32, u32, Option<usize>, u32, bool);

/// The binding of a name in scope at a site (see
/// [`FileLocals::binding_decl_at`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub(crate) start: u32,
    pub(crate) end: u32,
    /// Where its declaration starts.
    pub(crate) decl: u32,
    /// A parameter (of a function, lambda or closure), not a local.
    pub(crate) param: bool,
}

/// One file's value bindings, by name.
#[derive(Debug, Default)]
pub(crate) struct FileLocals {
    /// Per name: binding spans sorted by start (outermost first at equal
    /// starts), each with the index of its innermost enclosing span of
    /// the same name — a minified bundle binds one short name thousands
    /// of times, so a lookup climbs this chain instead of scanning.
    spans: HashMap<String, Vec<Span>>,
    /// The language's names are case-insensitive
    /// ([`crate::case_fold`]): the plugin records bindings lowercased,
    /// and a name is looked up so.
    fold_case: bool,
    /// Names the file's imports bind, kept only in a language whose
    /// calls look functions up apart from values
    /// ([`SEPARATE_CALL_NAMESPACE_LANGS`]): there a local named like an
    /// import leaves a bare call to the import.
    imported: std::collections::HashSet<String>,
    /// In those languages, the parameters (by name and binding start)
    /// whose declared type is a function (Kotlin `f: (T) -> R`, Groovy
    /// `Closure f` or an untyped `f`): the only bindings a bare call
    /// names there.
    callable_params: std::collections::HashSet<(String, u32)>,
    /// A bare call never names a value binding (Java: `data = data();`
    /// calls the method `data`; a local or parameter can only be called
    /// through a member, `f.apply(x)`).
    calls_never_values: bool,
    /// C#: the calls of a method by its type arguments.
    generic_calls: std::collections::HashSet<u32>,
}

/// Languages in which a bare call `f(…)` names a function even where a
/// local value `f` is in scope (Kotlin and Groovy unless the value is
/// invocable, Ruby's parenthesized call, Elixir/Erlang function names,
/// PHP and Perl sigils, Java's method namespace): a local named like an
/// import does not take the call from the import. A parameter of a
/// function type does (`fun f(readFile: Decoder.() -> File)` calls the
/// parameter); one of another type (`fun g(varargType: KType)` calling
/// `varargType(varargType)`) does not.
const SEPARATE_CALL_NAMESPACE_LANGS: &[&str] = &[
    "kotlin", "groovy", "ruby", "elixir", "erlang", "php", "perl", "java", "apex",
];

/// Whether the parameter `name` declared at `decl` has a function type,
/// read from the signature of the innermost definition holding `decl`:
/// Kotlin `name: (A) -> B` / `name: T.() -> B` or a lambda parameter
/// (which that signature does not declare), Groovy `Closure name` or an
/// untyped `name`. Other languages of
/// [`SEPARATE_CALL_NAMESPACE_LANGS`] never call a parameter by name.
fn callable_param(facts: &FileFacts, name: &str, decl: u32) -> bool {
    let lang = facts.language.as_str();
    if !matches!(lang, "kotlin" | "groovy") {
        return false;
    }
    let Some(def) = facts
        .definitions
        .iter()
        .filter(|d| d.start_byte <= decl && decl < d.end_byte)
        .min_by_key(|d| d.end_byte - d.start_byte)
    else {
        return false;
    };
    let sig = def.signature_hint.as_str();
    let Some(open) = sig.find('(') else {
        return false;
    };
    // The parameter list, split at depth-0 commas.
    let mut depth = 0i32;
    let mut parts: Vec<&str> = Vec::new();
    let mut from = open + 1;
    for (i, c) in sig[open + 1..]
        .char_indices()
        .map(|(i, c)| (i + open + 1, c))
    {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' if depth > 0 => {
                // `->` is no closer.
                if c == '>' && sig[..i].ends_with('-') {
                    continue;
                }
                depth -= 1;
            }
            ')' => {
                parts.push(&sig[from..i]);
                break;
            }
            ',' if depth == 0 => {
                parts.push(&sig[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    let is_word = |t: &str| t == name;
    // Kotlin: a parameter the innermost definition does not declare is a
    // lambda's or an anonymous function's (`items.map { f -> f(x) }`),
    // whose type is seldom written: it may hold a function, so a bare
    // call through it is not the import's.
    if lang == "kotlin"
        && !parts.iter().any(|p| {
            p.split_once(':')
                .map_or(p.trim(), |(lhs, _)| lhs)
                .split_whitespace()
                .last()
                .is_some_and(is_word)
        })
    {
        return true;
    }
    parts.iter().any(|p| {
        let p = p.trim();
        if lang == "kotlin" {
            let Some((lhs, ty)) = p.split_once(':') else {
                return false;
            };
            lhs.split_whitespace().last().is_some_and(is_word) && ty.contains("->")
        } else {
            let words: Vec<&str> = p
                .split('=')
                .next()
                .unwrap_or(p)
                .split_whitespace()
                .collect();
            match words.as_slice() {
                [n] => is_word(n),
                [.., t, n] => is_word(n) && (*t == "def" || t.starts_with("Closure")),
                _ => false,
            }
        }
    })
}

/// Whether `r` calls a Kotlin property of a function type
/// ([`cgg_core::kotlin::KtSite::calls_value`]).
pub(crate) fn calls_kotlin_value(r: &RefRecord) -> bool {
    r.kotlin.as_ref().is_some_and(|k| k.calls_value)
}

impl FileLocals {
    pub(crate) fn build(facts: &FileFacts) -> Self {
        // An import the declaration itself makes (`const m =
        // require('./m')` inside a function) is that import's binding,
        // which the module resolver follows: not a shadow of it,
        // So is one scoped to exactly the local's binding span: a
        // `let m; … m = require('./m')` assignment, which writes the
        // local (`cgg_lang` scopes it so).
        let mut import_sites: HashMap<&str, Vec<u32>> = HashMap::new();
        let mut import_scopes: HashMap<&str, Vec<(u32, u32)>> = HashMap::new();
        for imp in &facts.imports {
            for item in imp.alias.split(',') {
                let item = item.trim();
                let local = item
                    .rsplit_once(" as ")
                    .map_or(item, |(_, a)| a.trim())
                    .trim();
                if !local.is_empty() {
                    import_sites.entry(local).or_default().push(imp.site_byte);
                    if let Some(span) = imp.scope {
                        import_scopes.entry(local).or_default().push(span);
                    }
                }
            }
        }
        // Nix binds a `let`'s names over the whole `let`, so an `inherit
        // (helpers) x;` the plugin records as an import of `x` sits inside
        // the binding's span rather than before it.
        let whole_scope_bindings = facts.language == "nix";
        let mut raw: HashMap<String, Vec<(u32, u32, u32, bool)>> = HashMap::new();
        for l in &facts.locals {
            let is_the_import = import_sites.get(l.name.as_str()).is_some_and(|sites| {
                sites.iter().any(|b| {
                    (l.decl_byte <= *b && *b < l.start_byte)
                        || (whole_scope_bindings && l.start_byte <= *b && *b < l.end_byte)
                })
            }) || import_scopes
                .get(l.name.as_str())
                .is_some_and(|v| v.contains(&(l.start_byte, l.end_byte)));
            if is_the_import {
                continue;
            }
            raw.entry(l.name.clone()).or_default().push((
                l.start_byte,
                l.end_byte,
                l.decl_byte,
                l.param,
            ));
        }
        let mut spans: HashMap<String, Vec<Span>> = HashMap::new();
        for (name, mut v) in raw {
            v.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then(b.1.cmp(&a.1))
                    .then(a.2.cmp(&b.2))
                    .then(a.3.cmp(&b.3))
            });
            v.dedup();
            let mut out: Vec<Span> = Vec::with_capacity(v.len());
            let mut open: Vec<usize> = Vec::new();
            for (s, e, d, p) in v {
                while open
                    .last()
                    .is_some_and(|&o| !(out[o].0 <= s && e <= out[o].1))
                {
                    open.pop();
                }
                out.push((s, e, open.last().copied(), d, p));
                open.push(out.len() - 1);
            }
            spans.insert(name, out);
        }
        let separate = SEPARATE_CALL_NAMESPACE_LANGS.contains(&facts.language.as_str());
        let imported: std::collections::HashSet<String> = if separate {
            import_sites.keys().map(|k| (*k).to_string()).collect()
        } else {
            Default::default()
        };
        let callable_params = if separate {
            facts
                .locals
                .iter()
                .filter(|l| l.param && imported.contains(&l.name))
                .filter(|l| callable_param(facts, &l.name, l.decl_byte))
                .map(|l| (l.name.clone(), l.start_byte))
                .collect()
        } else {
            Default::default()
        };
        FileLocals {
            spans,
            fold_case: crate::case_fold::CASE_INSENSITIVE_LANGS
                .contains(&facts.language.as_str()),
            imported,
            callable_params,
            generic_calls: facts
                .csharp
                .iter()
                .flat_map(|c| c.generic_calls.iter().copied())
                .collect(),
            calls_never_values: matches!(facts.language.as_str(), "java" | "apex"),
        }
    }

    /// The innermost binding of `name` in scope at `site`, as its span.
    pub(crate) fn binding_at(&self, name: &str, site: u32) -> Option<(u32, u32)> {
        self.binding_decl_at(name, site).map(|b| (b.start, b.end))
    }

    /// [`Self::binding_at`] with where the binding's declaration starts.
    pub(crate) fn binding_decl_at(&self, name: &str, site: u32) -> Option<Binding> {
        let folded;
        let name = if self.fold_case {
            folded = name.to_ascii_lowercase();
            folded.as_str()
        } else {
            name
        };
        let v = self.spans.get(name)?;
        let pos = v.partition_point(|(s, _, _, _, _)| *s <= site);
        let mut cur = pos.checked_sub(1);
        while let Some(i) = cur {
            let (s, e, parent, d, p) = v[i];
            if s <= site && site < e {
                return Some(Binding {
                    start: s,
                    end: e,
                    decl: d,
                    param: p,
                });
            }
            cur = parent;
        }
        None
    }

    /// Whether `name` is a value binding in scope at `site`.
    pub(crate) fn binds(&self, name: &str, site: u32) -> bool {
        self.binding_at(name, site).is_some()
    }

    /// A bare call (`f()`, no receiver and no dot) through a value
    /// binding, which no other file's function can be the callee of. A
    /// parameter or local in scope beats an import of the same name
    /// (`import { save } from './a'; function g(save) { save(); }` calls
    /// the parameter): the value a parameter holds is not read, so a
    /// component's prop named like the action creator the file imports
    /// is not that creator either. A local the import itself declares
    /// (`const m = require('./m')`) is not a binding here (see
    /// [`Self::build`]).
    pub(crate) fn shadows_bare_call(&self, r: &RefRecord) -> bool {
        if calls_kotlin_value(r) {
            return true;
        }
        !self.calls_never_values
            && r.receiver_hint.is_empty()
            && !r.dot_call
            && !r.macro_call
            && !self.generic_calls.contains(&r.site_byte)
            && self.binding_decl_at(&r.name, r.site_byte).is_some_and(|b| {
                !self.imported.contains(r.name.as_str())
                    || (b.param
                        && self.callable_params.contains(&(r.name.clone(), b.start)))
            })
    }

    /// [`Self::shadows_bare_call`] for a value handed over: a parameter
    /// or local in scope at the site is the value named, whatever the
    /// file imports (a pytest fixture the file imports and takes as a
    /// parameter is the fixture's value).
    pub(crate) fn shadows_bare_value(&self, r: &RefRecord) -> bool {
        r.receiver_hint.is_empty()
            && !r.dot_call
            && !r.macro_call
            && self.binds(&r.name, r.site_byte)
    }

    /// Whether the leading identifier of the call's receiver is a value
    /// binding at the site — then it is not a module or import of that
    /// name. A Go receiver type propagation rewrote to a declared type
    /// (`pubsub.PublishSubscriber`, the type of a parameter `pubsub`) is
    /// headed by the type's package, not a local.
    pub(crate) fn shadows_receiver_head(&self, r: &RefRecord) -> bool {
        if r.retyped_receiver {
            return false;
        }
        let rh = r.receiver_hint.trim();
        let rh = rh.strip_prefix("new ").unwrap_or(rh);
        let end = rh
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
            .map_or(rh.len(), |(i, _)| i);
        let head = &rh[..end];
        !head.is_empty() && self.binds(head, r.site_byte)
    }
}

/// The types a file's variables hold, for calling one (`agent("x")` enters
/// `Agent.__call__`). A name bound in a function is read from that
/// function's own bindings and annotations, any other from the module's; a
/// name bound to two different types is dropped rather than guessed at.
#[derive(Debug, Default)]
pub(crate) struct InstanceTypes {
    /// By name and the end of the binding's scope.
    local: HashMap<(String, u32), Option<String>>,
    outside: HashMap<String, Option<String>>,
    /// Annotated parameters: the function's span and the type, by name.
    params: HashMap<String, Vec<(u32, u32, String)>>,
    /// Python: the plugin records each binding with its declaration.
    scoped: bool,
}

impl InstanceTypes {
    pub(crate) fn build(facts: &FileFacts) -> Self {
        let mut out = InstanceTypes {
            scoped: facts.language == "python",
            ..Default::default()
        };
        fn add<K: std::hash::Hash + Eq>(
            map: &mut HashMap<K, Option<String>>,
            key: K,
            ty: &str,
        ) {
            map.entry(key)
                .and_modify(|t| {
                    if t.as_deref() != Some(ty) {
                        *t = None;
                    }
                })
                .or_insert_with(|| Some(ty.to_string()));
        }
        let mut ends: HashMap<(&str, u32), u32> = HashMap::new();
        let globals: &[String] = facts.py.as_ref().map_or(&[], |p| &p.globals);
        if out.scoped {
            for b in facts.locals.iter().filter(|b| !globals.contains(&b.name)) {
                ends.insert((&b.name, b.decl_byte), b.end_byte);
            }
            for d in &facts.definitions {
                if !d.signature_hint.contains(':') {
                    continue;
                }
                for (_, name, ty) in crate::type_hints::collect_param_types(d, "python") {
                    if cgg_core::stdlib::PY_OPEN_TYPES.contains(&ty.as_str()) {
                        continue;
                    }
                    out.params.entry(name).or_default().push((
                        d.start_byte,
                        d.end_byte,
                        ty,
                    ));
                }
            }
        }
        for t in &facts.local_types {
            // An untyped entry only ends a Go variable's scope; a
            // `<local>` one only marks a shadowed package name.
            if t.type_name.is_empty() || t.type_name.starts_with('<') {
                continue;
            }
            match ends.get(&(t.var_name.as_str(), t.scope_byte)) {
                Some(end) => {
                    add(&mut out.local, (t.var_name.clone(), *end), &t.type_name)
                }
                None => add(&mut out.outside, t.var_name.clone(), &t.type_name),
            }
        }
        out
    }

    /// The type `name` holds at `site`.
    pub(crate) fn at(&self, name: &str, site: u32, locals: &FileLocals) -> Option<&str> {
        if self.scoped
            && let Some(b) = locals.binding_decl_at(name, site)
        {
            if let Some(t) = self.local.get(&(name.to_string(), b.end)) {
                return t.as_deref();
            }
            if b.param {
                return self
                    .params
                    .get(name)?
                    .iter()
                    .filter(|(s, e, _)| *s <= b.decl && b.decl < *e)
                    .min_by_key(|(s, e, _)| e - s)
                    .map(|(_, _, t)| t.rsplit('.').next().unwrap_or(t));
            }
        }
        self.outside.get(name)?.as_deref()
    }
}

/// For each unresolved call of `facts`'s file, whether its receiver is
/// headed by a parameter or local in scope at the site
/// ([`FileLocals::shadows_receiver_head`] on the reference behind it):
/// read by the external classifier, which must not take such a value for
/// the module it is named like. Only built when some call has a receiver.
pub fn local_receiver_heads(
    facts: &FileFacts,
    calls: &[cgg_core::AuditUnresolvedCall],
) -> Vec<bool> {
    if facts.locals.is_empty() || calls.iter().all(|c| c.receiver_hint.is_empty()) {
        return Vec::new();
    }
    let locals = FileLocals::build(facts);
    let by_site: std::collections::HashMap<(u32, &str), &RefRecord> = facts
        .references
        .iter()
        .map(|r| ((r.site_byte, r.name.as_str()), r))
        .collect();
    calls
        .iter()
        .map(|c| {
            !c.receiver_hint.is_empty()
                && by_site
                    .get(&(c.site_byte, c.name.as_str()))
                    .is_some_and(|r| {
                        r.receiver_hint == c.receiver_hint
                            && locals.shadows_receiver_head(r)
                    })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::{LocalBinding, ids::FileId};

    fn facts() -> FileFacts {
        let mut f = FileFacts::new(FileId::new(0), "a.js".into(), "javascript");
        f.locals = vec![
            LocalBinding {
                name: "cb".into(),
                start_byte: 10,
                end_byte: 50,
                decl_byte: 10,
                param: false,
            },
            LocalBinding {
                name: "c".into(),
                start_byte: 10,
                end_byte: 50,
                decl_byte: 10,
                param: false,
            },
        ];
        f
    }

    fn call(name: &str, recv: &str, at: u32) -> RefRecord {
        RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            site_byte: at,
            ..Default::default()
        }
    }

    #[test]
    fn a_bare_call_through_a_binding_in_scope_is_shadowed() {
        let l = FileLocals::build(&facts());
        assert!(l.shadows_bare_call(&call("cb", "", 20)));
        // Out of the binding's scope, or with a receiver: not shadowed.
        assert!(!l.shadows_bare_call(&call("cb", "", 60)));
        assert!(!l.shadows_bare_call(&call("cb", "x", 20)));
        assert!(l.shadows_receiver_head(&call("json", "c", 20)));
        assert!(l.shadows_receiver_head(&call("json", "c.res", 20)));
        assert!(!l.shadows_receiver_head(&call("json", "cx", 20)));
    }

    /// WS27: a receiver type propagation rewrote (`c` → `c.Client`, the
    /// type of a parameter `c c.Client`) heads with the type's package,
    /// not the parameter.
    #[test]
    fn a_retyped_receiver_head_is_not_the_local() {
        let l = FileLocals::build(&facts());
        let mut r = call("Get", "c.Client", 20);
        assert!(l.shadows_receiver_head(&r));
        r.retyped_receiver = true;
        assert!(!l.shadows_receiver_head(&r));
    }

    /// `Err(cb) => cb!(…)`: a macro is not a value, so a binding of the
    /// same name does not shadow it.
    /// WS27: Fortran names are case-insensitive. Its locals are recorded
    /// lowercased, and a call written in any case finds them; another
    /// language still matches exactly.
    #[test]
    fn fortran_names_fold_case() {
        let mut f = facts();
        f.language = "fortran".into();
        let l = FileLocals::build(&f);
        assert!(l.shadows_bare_call(&call("CB", "", 20)));
        assert!(l.shadows_bare_call(&call("Cb", "", 20)));
        let js = FileLocals::build(&facts());
        assert!(!js.shadows_bare_call(&call("CB", "", 20)));
    }

    #[test]
    fn a_macro_invocation_is_not_shadowed_by_a_value() {
        let l = FileLocals::build(&facts());
        let mut m = call("cb", "", 20);
        m.macro_call = true;
        assert!(!l.shadows_bare_call(&m));
        assert!(l.shadows_bare_call(&call("cb", "", 20)));
    }

    #[test]
    fn a_local_that_holds_an_import_is_left_to_the_module_resolver() {
        // `const cb = require('./cb')`: the declaration (from byte 5) makes
        // the import (at byte 7); its scope starts after it (byte 10).
        let mut f = facts();
        f.locals[0].decl_byte = 5;
        f.imports.push(cgg_core::ImportRecord {
            scope: None,
            kind: "import".into(),
            path: "./cb".into(),
            alias: "cb".into(),
            site_line: 1,
            site_byte: 7,
        });
        let l = FileLocals::build(&f);
        assert!(!l.shadows_bare_call(&call("cb", "", 20)));
        // Near miss: a parameter named like a file-level import still
        // shadows it (the import is outside its declaration).
        let mut f = facts();
        f.imports.push(cgg_core::ImportRecord {
            scope: None,
            kind: "import".into(),
            path: "./c".into(),
            alias: "c".into(),
            site_line: 1,
            site_byte: 0,
        });
        let l = FileLocals::build(&f);
        assert!(l.shadows_receiver_head(&call("json", "c", 20)));
    }

    /// A parameter or local named like a file-level import is the value
    /// it holds: a bare call through it is shadowed, never the import's.
    #[test]
    fn a_binding_named_like_an_import_shadows_it() {
        let mut f = facts();
        f.locals[0].param = true;
        f.imports.push(cgg_core::ImportRecord {
            scope: None,
            kind: "import".into(),
            path: "./actions".into(),
            alias: "cb, other".into(),
            site_line: 1,
            site_byte: 0,
        });
        let l = FileLocals::build(&f);
        assert!(l.shadows_bare_call(&call("cb", "", 20)));
        // Outside the binding the import reading stands.
        assert!(!l.shadows_bare_call(&call("cb", "", 60)));
        assert!(!l.shadows_bare_call(&call("other", "", 20)));
    }
}
