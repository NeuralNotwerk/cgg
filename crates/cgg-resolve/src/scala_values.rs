//! Types of Scala values that no declaration of theirs writes: what a
//! pattern takes out of a case class, what a `type` alias stands for, and
//! which chains of members lead outside the tree.

use crate::member_types::{last_segment, owner_of};
use crate::spans::SpanIndex;
use cgg_core::{DefVariant, FileFacts, FileId, Graph};
use cgg_lang::closure_types::CONSTRUCTOR_PATTERN;
use std::collections::{HashMap, HashSet};

/// A `type A = Foo[…]` whose `Foo` is a class of the tree.
struct Alias<'a> {
    file: FileId,
    /// The object, package object or class it is a member of, with the
    /// packages around it; the package for one at the top of a file.
    owner: String,
    /// The class or trait it is a member of: what sees it by its bare name.
    class: Option<(u32, u32)>,
    target: &'a str,
}

/// The type aliases of the tree's Scala files, by name.
#[derive(Default)]
pub(crate) struct Aliases<'a> {
    by_name: HashMap<&'a str, Vec<Alias<'a>>>,
}

/// The packages the Scala file `f` is in, the full one first.
fn package_of(f: &FileFacts) -> &str {
    let spans = f.type_spans.iter().map(|t| t.package.as_str());
    let clauses = f.imports.iter().filter(|i| i.kind == "scala-package");
    spans
        .chain(clauses.map(|i| i.path.as_str()))
        .max_by_key(|p| p.len())
        .unwrap_or("")
}

fn joined(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{a}.{b}"),
    }
}

impl<'a> Aliases<'a> {
    pub(crate) fn build(facts: &'a [FileFacts]) -> Self {
        let mut out = Self::default();
        let kind = cgg_lang::plugins::scala::TYPE_ALIAS_KIND;
        let scala = || facts.iter().filter(|f| f.language == "scala");
        if !scala().any(|f| f.view_refs.iter().any(|v| v.kind == kind)) {
            return out;
        }
        let types: HashSet<&str> = facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "scala" | "java" | "kotlin"))
            .flat_map(|f| {
                let owners = f.definitions.iter().filter_map(owner_of);
                crate::member_types::declared_types(f).chain(owners)
            })
            .collect();
        for f in scala() {
            for v in f.view_refs.iter().filter(|v| v.kind == kind) {
                let name = v.name.as_str();
                // `T` and the like are type parameters' names.
                if name.chars().count() < 2 || types.contains(name) {
                    continue;
                }
                let around = f
                    .type_spans
                    .iter()
                    .filter(|t| t.start_byte <= v.site_byte && v.site_byte < t.end_byte)
                    .min_by_key(|t| t.end_byte - t.start_byte);
                let (target, object) = match v.detail.split_once(" in ") {
                    Some((t, o)) => (t, Some(o)),
                    None => (v.detail.as_str(), None),
                };
                let (owner, class) = match around {
                    Some(t) => (
                        joined(&t.package, &t.name.replace("::", ".")),
                        (t.kind != "object").then_some((t.start_byte, t.end_byte)),
                    ),
                    None => (object.unwrap_or(package_of(f)).to_string(), None),
                };
                out.by_name.entry(name).or_default().push(Alias {
                    file: f.file,
                    owner,
                    class,
                    target,
                });
            }
        }
        // One of an outside class says nothing here; one of another alias
        // is followed.
        let named: HashSet<&str> = out.by_name.keys().copied().collect();
        out.by_name.retain(|_, all| {
            all.retain(|a| {
                let t = last_segment(a.target);
                types.contains(t) || named.contains(t)
            });
            !all.is_empty()
        });
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// The class the type `ty` names in `f`, where that is an alias in scope at
    /// `site`, or somewhere in the file; and the file that writes it so.
    pub(crate) fn target(
        &self,
        f: &FileFacts,
        site: Option<u32>,
        ty: &str,
    ) -> Option<(&'a str, FileId)> {
        let mut found = self.one(f, site, ty)?;
        for _ in 0..4 {
            // The aliases beside this one.
            match self.beside(found) {
                Some(next) => found = next,
                None => break,
            }
        }
        (!self.by_name.contains_key(last_segment(found.0))).then_some(found)
    }

    fn one(
        &self,
        f: &FileFacts,
        site: Option<u32>,
        ty: &str,
    ) -> Option<(&'a str, FileId)> {
        let (path, name) = match ty.rsplit_once('.') {
            Some((p, n)) => (Some(p), n),
            None => (None, ty),
        };
        let all = self.by_name.get(name)?;
        let imported: Vec<&str> = f
            .imports
            .iter()
            .filter(|i| i.kind == "import" && (i.alias == name || i.alias.is_empty()))
            .filter(|i| i.alias == name || last_segment(&i.path) == name)
            .filter(|i| site.is_none_or(|s| i.visible_at(s)))
            .filter_map(|i| i.path.rsplit_once('.').map(|(o, _)| o))
            .collect();
        let package = package_of(f);
        let tail = |full: &str, end: &str| {
            full.strip_suffix(end)
                .is_some_and(|h| h.is_empty() || h.ends_with('.'))
        };
        let sees = |a: &&Alias| {
            if let Some(path) = path {
                return a.class.is_none() && tail(&a.owner, path);
            }
            if a.file == f.file
                && a.class
                    .is_none_or(|(s, e)| site.is_none_or(|site| s <= site && site < e))
            {
                return true;
            }
            if a.class.is_some() {
                return false;
            }
            if !imported.is_empty() {
                return imported.iter().any(|o| tail(&a.owner, o));
            }
            // A package's own, and those of the packages around it.
            package == a.owner
                || package
                    .strip_prefix(a.owner.as_str())
                    .is_some_and(|r| r.starts_with('.') && !a.owner.is_empty())
                || f.imports.iter().any(|i| {
                    i.kind == "import"
                        && site.is_none_or(|s| i.visible_at(s))
                        && i.path
                            .strip_suffix("._")
                            .or_else(|| i.path.strip_suffix(".*"))
                            .is_some_and(|p| tail(&a.owner, p))
                })
        };
        let mut seen = all.iter().filter(sees);
        let first = seen.next()?;
        seen.all(|a| last_segment(a.target) == last_segment(first.target))
            .then_some((first.target, first.file))
    }

    /// What the alias named in the file of another one, `(name, file)`, is.
    fn beside(&self, (name, file): (&str, FileId)) -> Option<(&'a str, FileId)> {
        let all = self.by_name.get(last_segment(name))?;
        let mut here = all.iter().filter(|a| a.file == file);
        let one = here.next().filter(|_| here.next().is_none());
        let one = one.or_else(|| all.first().filter(|_| all.len() == 1))?;
        Some((one.target, one.file))
    }
}

/// Reads each receiver typed as a `type` alias as the class it stands for.
pub fn settle_aliases(graph: &Graph, facts: &mut [FileFacts]) {
    let edits: Vec<(usize, Vec<(usize, String)>)> = {
        let aliases = Aliases::build(facts);
        if aliases.is_empty() {
            return;
        }
        let lib = crate::libscope::LibIndex::of_types(graph, facts);
        let scala = facts.iter().enumerate();
        scala
            .filter(|(_, f)| f.language == "scala")
            .map(|(i, f)| {
                let refs = f.references.iter().enumerate();
                let typed = refs.filter(|(_, r)| r.typed_receiver || r.retyped_receiver);
                let read = typed.filter_map(|(j, r)| {
                    let (t, file) =
                        aliases.target(f, Some(r.site_byte), &r.receiver_hint)?;
                    // Of several classes of the name, any.
                    let ty = match lib.scala_type_path(file, "", t) {
                        Some(path) => lib.scala_name_in(f.file, path),
                        None => last_segment(t).to_string(),
                    };
                    Some((j, ty))
                });
                (i, read.collect())
            })
            .collect()
    };
    for (i, refs) in edits {
        for (j, ty) in refs {
            let r = &mut facts[i].references[j];
            r.receiver_hint = ty;
            r.typed_receiver = true;
        }
    }
}

/// A case class: its parameters, each with the class its type names.
struct CaseClass<'a> {
    file: FileId,
    path: &'a str,
    at: u32,
    params: Vec<Option<String>>,
}

/// The parameters of the first list of `sig` (`case class Two[T](a: Plan, b:
/// T)`), each with the class its type names; `None` for one whose type is a
/// type parameter or no class's.
fn class_params(sig: &str) -> Option<Vec<Option<String>>> {
    let at = sig.find("class ")? + "class ".len();
    let rest = &sig[at..];
    let head_end = rest.find(['(', '['])?;
    let mut depth = 0i32;
    let mut type_params = "";
    let mut open = None;
    for (i, c) in rest.char_indices().skip_while(|(i, _)| *i < head_end) {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 && type_params.is_empty() {
                    type_params = &rest[head_end..i];
                }
            }
            '(' if depth == 0 => {
                open = Some(i + 1);
                break;
            }
            _ => {}
        }
    }
    let list = &rest[open?..];
    let (mut depth, mut from, mut parts) = (0i32, 0, Vec::new());
    let mut closed = false;
    for (i, c) in list.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                parts.push(&list[from..i]);
                closed = true;
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&list[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    if !closed {
        return None;
    }
    let is_param = |ty: &str| {
        type_params
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|w| w == ty)
    };
    let typed = |p: &str| {
        let (_, ty) = p.split_once(':')?;
        let ty = ty.split(" = ").next().unwrap_or(ty).trim();
        // `T*` is a sequence, `=> T` no class's here.
        if ty.ends_with('*') || ty.starts_with("=>") {
            return None;
        }
        let ty = cgg_lang::closure_types::nominal("scala", ty)?;
        (!is_param(ty)).then(|| ty.to_string())
    };
    let parts = parts.into_iter().filter(|p| !p.trim().is_empty());
    Some(parts.map(typed).collect())
}

/// Gives the variables of Scala's constructor patterns their types: `c` of
/// `case Cast(c, _)` that of the first parameter of the case class `Cast`,
/// and `x` of `case x @ Cast(…)` the class. An object of the name with an
/// `unapply` of its own says neither.
pub fn settle_patterns(graph: &Graph, facts: &mut [FileFacts]) {
    let pattern = |f: &FileFacts| {
        f.language == "scala" && f.scoped_types.iter().any(|t| t.type_name.ends_with(')'))
    };
    if !facts.iter().any(pattern) {
        return;
    }
    let edits: Vec<(usize, Vec<Option<String>>)> = {
        let (mut classes, mut extractors) = (HashSet::new(), HashSet::new());
        let mut declared: HashMap<&str, Vec<CaseClass>> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "scala") {
            for d in &f.definitions {
                if matches!(d.simple_name.as_str(), "unapply" | "unapplySeq") {
                    let derived = d.attributes.iter().any(|a| a.starts_with("derive:"));
                    let into = if derived {
                        &mut classes
                    } else {
                        &mut extractors
                    };
                    into.extend(owner_of(d));
                }
                if d.variant == DefVariant::Constructor
                    && d.signature_hint
                        .split_once("class ")
                        .is_some_and(|(m, _)| m.split_whitespace().any(|w| w == "case"))
                    && let Some(params) = class_params(&d.signature_hint)
                {
                    declared.entry(&d.simple_name).or_default().push(CaseClass {
                        file: f.file,
                        at: d.start_byte,
                        path: &d.qualified_name,
                        params,
                    });
                }
            }
        }
        let lib = crate::libscope::LibIndex::of_types(graph, facts);
        let part = |f: &FileFacts, class: &str, at: usize, count: usize| {
            let name = last_segment(class);
            let all = declared.get(name)?;
            let places = lib.scala_class_places(f.file, class)?;
            let meant = all.iter().filter(|c| {
                places
                    .iter()
                    .any(|(file, (s, e))| *file == c.file && *s <= c.at && c.at < *e)
            });
            let mut types = meant.map(|c| {
                let ty = (c.params.len() == count)
                    .then(|| c.params.get(at).cloned().flatten())
                    .flatten()
                    .filter(|ty| !lib.type_outside(c.file, "scala", ty))?;
                lib.scala_type_path(c.file, c.path, &ty)
            });
            let first = types.next()??;
            types.all(|t| t.as_ref() == Some(&first)).then_some(first)
        };
        let read = |f: &FileFacts, ty: &str| {
            if !ty.ends_with(')') {
                return Some(ty.to_string());
            }
            let place = cgg_lang::scala_patterns::read_part(ty);
            let class = place
                .map(|(c, ..)| c)
                .or_else(|| ty.strip_suffix(CONSTRUCTOR_PATTERN))?;
            let name = last_segment(class);
            if !classes.contains(name) || extractors.contains(name) {
                return None;
            }
            match place {
                Some((class, at, count)) => {
                    let ty = part(f, class, at, count)?;
                    Some(lib.scala_name_in(f.file, ty))
                }
                None => Some(class.to_string()),
            }
        };
        let files = facts.iter().enumerate().filter(|(_, f)| pattern(f));
        files
            .map(|(i, f)| {
                let types = f.scoped_types.iter().map(|t| read(f, &t.type_name));
                (i, types.collect())
            })
            .collect()
    };
    for (i, types) in edits {
        let mut types = types.into_iter();
        facts[i]
            .scoped_types
            .retain_mut(|t| match types.next().flatten() {
                Some(ty) => {
                    t.type_name = ty;
                    true
                }
                None => false,
            });
    }
}

/// The Scala locals of a file that a chain of members is copied into (`val x
/// = a.store.log`), or another local.
pub(crate) struct Copies<'a> {
    /// By name and the start of its binding's scope.
    of: HashMap<(&'a str, u32), &'a cgg_core::ValueCopy>,
    locals: crate::scope::FileLocals,
}

impl<'a> Copies<'a> {
    pub(crate) fn build(f: &'a FileFacts) -> Option<Self> {
        if f.value_copies.is_empty() {
            return None;
        }
        let of = f.value_copies.iter();
        Some(Self {
            of: of.map(|c| ((c.name.as_str(), c.start_byte), c)).collect(),
            locals: crate::scope::FileLocals::build(f),
        })
    }

    /// `chain`, headed by such a local at `site`, written with what it
    /// holds, and where the head of that is read.
    pub(crate) fn through(
        &self,
        f: &FileFacts,
        spans: &SpanIndex,
        chain: &str,
        site: u32,
    ) -> Option<(String, u32)> {
        let function = |at: u32| {
            crate::type_hints::enclosing_def(f, spans, at).map(|d| d.start_byte)
        };
        let (mut chain, mut at) = (chain.to_string(), site);
        let mut read = false;
        for _ in 0..4 {
            let end = chain.find('.').unwrap_or(chain.len());
            let copy = self
                .locals
                .binding_decl_at(&chain[..end], at)
                .and_then(|b| {
                    let c = self.of.get(&(&chain[..end], b.start))?;
                    (c.decl_byte == b.decl).then_some(*c)
                });
            let Some(copy) = copy else { break };
            if function(copy.value_byte) != function(site) {
                break;
            }
            chain = format!("{}{}", copy.source, &chain[end..]);
            at = copy.value_byte;
            read = true;
        }
        (read && chain.contains('.')).then_some((chain, at))
    }
}

/// What tells that a chain of members leads outside the tree.
pub(crate) struct Outside<'a> {
    /// Outside types the tree writes with type arguments: what such a value
    /// hands out may be the program's.
    generic: HashSet<&'a str>,
    /// Method → the paths of the outside types the classes that declare it
    /// may inherit from; `None` for one the tree does not import.
    beyond: HashMap<&'a str, HashSet<Option<&'a str>>>,
}

impl<'a> Outside<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        in_tree: impl Fn(&str) -> bool,
        bases_of: impl Fn(&str) -> Vec<String>,
    ) -> Self {
        let scala = || facts.iter().filter(|f| f.language == "scala");
        let kind = cgg_lang::plugins::scala::GENERIC_TYPES_KIND;
        let generic = scala()
            .flat_map(|f| &f.view_refs)
            .filter(|v| v.kind == kind)
            .flat_map(|v| v.detail.split('\n'))
            .collect();
        let mut paths: HashMap<&str, HashSet<&str>> = HashMap::new();
        for i in scala()
            .flat_map(|f| &f.imports)
            .filter(|i| i.kind == "import")
        {
            paths
                .entry(last_segment(&i.path))
                .or_default()
                .insert(i.path.as_str());
        }
        let mut above: HashMap<&str, HashSet<Option<&str>>> = HashMap::new();
        let mut beyond: HashMap<&str, HashSet<Option<&str>>> = HashMap::new();
        for d in scala().flat_map(|f| &f.definitions) {
            let Some(owner) = owner_of(d) else { continue };
            let of = above.entry(owner).or_insert_with(|| {
                let mut out = HashSet::new();
                let mut seen: HashSet<String> = HashSet::new();
                let mut todo = bases_of(owner);
                while let Some(b) = todo.pop() {
                    if seen.len() > 64 || !seen.insert(b.clone()) {
                        continue;
                    }
                    if in_tree(&b) {
                        todo.extend(bases_of(&b));
                    } else if let Some(p) = paths.get(b.as_str()) {
                        out.extend(p.iter().copied().map(Some));
                    } else if !is_common_base(&b) {
                        out.insert(None);
                    }
                }
                out
            });
            if !of.is_empty() {
                beyond
                    .entry(&d.simple_name)
                    .or_default()
                    .extend(of.iter().copied());
            }
        }
        Self { generic, beyond }
    }

    /// Whether `value.members` is an object the outside type at `path` made,
    /// as `written`, and none of the tree's that has `method`. One with
    /// arguments, or of a member that hands out what it holds, may be.
    pub(crate) fn leads_out(
        &self,
        path: &str,
        members: &str,
        written: &str,
        method: &str,
    ) -> bool {
        let segments = || members.split('.').map(|s| s.trim_end_matches("()"));
        let calls = written.matches('(').count();
        if self.generic.contains(last_segment(path))
            || segments().any(|s| self.generic.contains(s))
            || calls != written.matches("()").count()
            || segments().any(cgg_core::stdlib::hands_out_held)
        {
            return false;
        }
        let library = |p: &str| {
            let mut s = p.split('.');
            (s.next().map(str::to_string), s.next().map(str::to_string))
        };
        let own = library(path);
        self.beyond
            .get(method)
            .is_none_or(|of| of.iter().all(|b| b.is_some_and(|b| library(b) != own)))
    }
}

/// Bases every Scala file knows without an import.
fn is_common_base(name: &str) -> bool {
    matches!(
        name,
        "AnyRef"
            | "AnyVal"
            | "App"
            | "Cloneable"
            | "Enumeration"
            | "Equals"
            | "Object"
            | "Product"
            | "Runnable"
            | "Serializable"
    )
}

/// The path the import of `ty` in `f` names.
pub(crate) fn imported_path<'f>(f: &'f FileFacts, ty: &str) -> Option<&'f str> {
    let mut paths = f
        .imports
        .iter()
        .filter(|i| i.kind == "import")
        .filter(|i| i.alias == ty || i.alias.is_empty() && last_segment(&i.path) == ty)
        .map(|i| i.path.as_str());
    let first = paths.next()?;
    paths.all(|p| p == first).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::class_params;

    #[test]
    fn a_case_class_names_the_types_of_its_parameters() {
        let of = |s: &str| {
            class_params(s).map(|v| {
                v.into_iter()
                    .map(|t| t.unwrap_or_else(|| "-".into()))
                    .collect::<Vec<_>>()
                    .join(",")
            })
        };
        let cases = [
            ("case class A(p: Plan, n: Int = f(1, 2))", Some("Plan,Int")),
            (
                "case class A[T <: B[X]](v: T, w: Box[T])(z: C)",
                Some("-,Box"),
            ),
            (
                "case class A(f: (Int, Int) => Plan, g: b.C, xs: D*)",
                Some("-,b.C,-"),
            ),
            ("case class A()", Some("")),
            ("case class A(p: Plan,", None),
        ];
        for (sig, want) in cases {
            assert_eq!(of(sig).as_deref(), want, "{sig}");
        }
    }
}
