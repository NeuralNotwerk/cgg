//! What a bare Kotlin name can mean before the package is asked.
//!
//! Kotlin looks a bare `f()` up in the implicit receivers around the call
//! (an extension's receiver, the enclosing classes and all they inherit),
//! then among explicit imports, the file's package, star imports and the
//! default imports. A same-package function is therefore the callee only
//! when no implicit receiver supplies the name, which takes the class
//! chain, read here by qualified name: a base the tree does not declare
//! leaves the question open ([`Reach::Open`]) and the binding a guess.

use std::collections::{HashMap, HashSet};

use cgg_core::graph::{CallableKind, CallableNode, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, facts::Vis};

/// What the implicit receivers at a call say about a name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// The nearest class that declares the name, and its members of it.
    /// `certain`: no nearer class or base is outside the tree, one class
    /// declares it and it is the calling class's own chain.
    Declares {
        class: String,
        members: Vec<CallableId>,
        certain: bool,
    },
    /// None is found, but a base outside the tree, or a property of the
    /// name, may supply it.
    Open,
    /// No implicit receiver has the name.
    Closed,
}

/// The type a written name denotes in a file.
#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) enum Named {
    /// A class of the tree, by qualified name.
    Class(String),
    /// A type every Kotlin file sees without an import (`String`).
    Std(String),
    Unknown,
}

#[derive(Debug, Default)]
struct FileNames {
    package: String,
    /// Bound name → path, for imports of one name.
    singles: HashMap<String, String>,
    /// Every import path: a star import is recorded as its package.
    paths: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct KotlinScopes {
    /// Class path → (declaring file, bases as written), one per copy.
    classes: HashMap<String, Vec<(FileId, Vec<String>)>>,
    /// Class path → member name → the callables of it.
    members: HashMap<String, HashMap<String, Vec<CallableId>>>,
    /// Class path → its properties and constructor parameters: a value of
    /// a function type is called like a function.
    values: HashMap<String, HashSet<String>>,
    /// Names some class of the tree declares as a member.
    member_names: HashSet<String>,
    /// `typealias` path → (declaring file, the aliased type's name).
    aliases: HashMap<String, (FileId, String)>,
    /// The supertypes a definition's own record names when they are not
    /// its class's: a member of an object expression.
    expression_bases: HashMap<(FileId, u32), Vec<String>>,
    files: HashMap<FileId, FileNames>,
}

/// Whether some overload of a set can take the call's arguments.
type Fits<'a> = &'a dyn Fn(&[CallableId]) -> bool;

/// A written type without its arguments and nullability.
fn bare(ty: &str) -> &str {
    ty.split(['<', '(', '?', ' ']).next().unwrap_or(ty).trim()
}

impl KotlinScopes {
    /// Empty when the tree holds no Kotlin.
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut s = Self::default();
        if !facts.iter().any(|f| f.language == "kotlin") {
            return s;
        }
        for f in facts {
            if !matches!(f.language.as_str(), "kotlin" | "java") {
                continue;
            }
            let package = f.packages.first().cloned().unwrap_or_default();
            for c in &f.classes {
                s.classes
                    .entry(c.class_qn.clone())
                    .or_default()
                    .push((f.file, c.base_types.clone()));
            }
            for a in &f.type_aliases {
                let path = if package.is_empty() {
                    a.name.clone()
                } else {
                    format!("{package}.{}", a.name)
                };
                s.aliases
                    .insert(path, (f.file, bare(&a.replacement).to_string()));
            }
            if f.language == "kotlin" {
                for d in f.definitions.iter().filter(|d| !d.base_types.is_empty()) {
                    let own = s
                        .class_above(&d.qualified_name)
                        .and_then(|c| s.classes[c].iter().find(|(x, _)| *x == f.file));
                    if own.is_none_or(|(_, b)| *b != d.base_types) {
                        s.expression_bases
                            .insert((f.file, d.start_byte), d.base_types.clone());
                    }
                }
                let spans = crate::spans::SpanIndex::build(&f.definitions);
                for l in &f.locals {
                    if let Some(d) = spans.enclosing(&f.definitions, l.decl_byte)
                        && f.definitions[d].variant == cgg_core::DefVariant::Constructor
                    {
                        s.values
                            .entry(f.definitions[d].qualified_name.clone())
                            .or_default()
                            .insert(l.name.clone());
                    }
                }
            }
            let mut names = FileNames {
                package,
                ..Default::default()
            };
            for i in &f.imports {
                let path = i.path.trim().trim_end_matches(".*").to_string();
                let last = path.rsplit('.').next().unwrap_or(&path);
                let bound = if i.alias.trim().is_empty() {
                    last
                } else {
                    i.alias.trim()
                };
                names.singles.insert(bound.to_string(), path.clone());
                names.paths.push(path);
            }
            s.files.insert(f.file, names);
        }
        for c in graph.callables.values() {
            if c.synthetic || !matches!(c.language.as_str(), "kotlin" | "java") {
                continue;
            }
            let Some((owner, _)) = c.qualified_name.rsplit_once('.') else {
                continue;
            };
            // An object expression's member is not its class's.
            if s.expression_bases.contains_key(&(c.file, c.start_byte)) {
                continue;
            }
            if s.classes.contains_key(owner) {
                s.member_names.insert(c.simple_name.clone());
                s.members
                    .entry(owner.to_string())
                    .or_default()
                    .entry(c.simple_name.clone())
                    .or_default()
                    .push(c.id);
            }
        }
        for m in s.members.values_mut() {
            for v in m.values_mut() {
                v.sort_by_key(|c| c.as_u64());
            }
        }
        s
    }

    /// Whether some class of the tree has a member named `name`: a lambda
    /// with receiver around a call may supply it.
    pub(crate) fn some_member(&self, name: &str) -> bool {
        self.member_names.contains(name)
    }

    /// The type `written` names inside class `around` (its path, or empty)
    /// of `file`, with aliases followed.
    pub(crate) fn named(&self, file: FileId, around: &str, written: &str) -> Named {
        let (mut file, mut around, mut ty) =
            (file, around.to_string(), bare(written).to_string());
        for _ in 0..4 {
            match self.path_of(file, &around, &ty) {
                Some(p) if self.classes.contains_key(&p) => return Named::Class(p),
                Some(p) => {
                    let (f, target) = &self.aliases[&p];
                    (file, around, ty) = (*f, String::new(), target.clone());
                }
                None => {
                    let shadowed = self
                        .files
                        .get(&file)
                        .is_some_and(|n| n.singles.contains_key(&ty));
                    return if !shadowed && cgg_core::stdlib::kotlin_default_type(&ty) {
                        Named::Std(ty)
                    } else {
                        Named::Unknown
                    };
                }
            }
        }
        Named::Unknown
    }

    /// The path of the class or alias `ty` names.
    fn path_of(&self, file: FileId, around: &str, ty: &str) -> Option<String> {
        if ty.is_empty() {
            return None;
        }
        let known =
            |p: &String| self.classes.contains_key(p) || self.aliases.contains_key(p);
        let names = self.files.get(&file)?;
        let mut scope = around;
        while scope.len() > names.package.len() {
            let p = format!("{scope}.{ty}");
            if known(&p) {
                return Some(p);
            }
            scope = scope.rsplit_once('.').map_or("", |(p, _)| p);
        }
        let (head, rest) = match ty.split_once('.') {
            Some((h, r)) => (h, Some(r)),
            None => (ty, None),
        };
        if let Some(path) = names.singles.get(head) {
            let p = match rest {
                Some(r) => format!("{path}.{r}"),
                None => path.clone(),
            };
            // A package imported whole binds its last segment here too.
            if known(&p) {
                return Some(p);
            }
            if head.starts_with(char::is_uppercase) {
                return None;
            }
        }
        let own = if names.package.is_empty() {
            ty.to_string()
        } else {
            format!("{}.{ty}", names.package)
        };
        std::iter::once(own)
            .chain(names.paths.iter().map(|p| format!("{p}.{ty}")))
            .chain(rest.map(|_| ty.to_string()))
            .find(known)
    }

    /// The members of `name` class `class` declares or inherits, nearest
    /// first, passing over a class none of whose overloads `fits` takes.
    pub(crate) fn member(&self, class: &str, name: &str, fits: Fits<'_>) -> Reach {
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = vec![class.to_string()];
        let mut open = false;
        let mut found: Option<(String, Vec<CallableId>)> = None;
        while !frontier.is_empty() {
            let mut next = Vec::new();
            for c in frontier {
                if !seen.insert(c.clone()) {
                    continue;
                }
                let ids = self.members.get(&c).and_then(|m| m.get(name));
                open |= ids.is_some_and(|ids| !fits(ids));
                if let Some(ids) = ids.filter(|ids| fits(ids)) {
                    if found.is_some() {
                        // Two ancestors declare it: which one runs is the
                        // linearization's.
                        open = true;
                    } else {
                        found = Some((c.clone(), ids.clone()));
                    }
                    continue;
                }
                if self.values.get(&c).is_some_and(|v| v.contains(name)) {
                    open = true;
                }
                let copies = self.classes.get(&c).map(Vec::as_slice).unwrap_or(&[]);
                open |= copies.len() != 1;
                for (file, bases) in copies {
                    for b in bases {
                        match self.named(*file, &c, b) {
                            Named::Class(p) => next.push(p),
                            Named::Std(_) => open |= is_std_name(name),
                            Named::Unknown => open = true,
                        }
                    }
                }
            }
            if found.is_some() {
                break;
            }
            frontier = next;
        }
        match found {
            Some((class, members)) => Reach::Declares {
                class,
                members,
                certain: !open,
            },
            None if open => Reach::Open,
            None => Reach::Closed,
        }
    }

    /// The types whose members the body of `caller` names bare, nearest
    /// first: an extension's receiver, the supertypes of an object
    /// expression, then the enclosing classes. The flag says the type is
    /// the innermost of its kind (an outer class's member is only reached
    /// from an `inner` class).
    fn implicit(&self, caller: &CallableNode) -> Vec<(Named, bool)> {
        let mut out = Vec::new();
        let around = self.class_around(caller);
        if let Some(recv) = crate::intra_file::kotlin_extension_receiver_path(
            &caller.signature_hint,
            &caller.simple_name,
        ) {
            let recv = if crate::type_hints::kotlin_type_params(&caller.signature_hint)
                .contains(&recv)
            {
                Named::Std("Any".to_string())
            } else {
                self.named(caller.file, around.unwrap_or(""), recv)
            };
            out.push((recv, true));
        }
        if let Some(bases) = self.expression_bases.get(&(caller.file, caller.start_byte))
        {
            out.extend(
                bases
                    .iter()
                    .map(|b| (self.named(caller.file, around.unwrap_or(""), b), false)),
            );
        }
        let mut cur = around;
        let mut innermost = true;
        while let Some(c) = cur {
            out.push((Named::Class(c.to_string()), innermost));
            innermost = false;
            cur = self.class_above(c);
        }
        out
    }

    /// The path of the innermost class `caller` sits in, itself when it is
    /// a class.
    fn class_around<'a>(&'a self, caller: &'a CallableNode) -> Option<&'a str> {
        let qn = caller.qualified_name.as_str();
        if caller.kind == CallableKind::Constructor && self.classes.contains_key(qn) {
            return Some(qn);
        }
        self.class_above(qn)
    }

    fn class_above<'a>(&self, path: &'a str) -> Option<&'a str> {
        let mut cur = path;
        while let Some((p, _)) = cur.rsplit_once('.') {
            if self.classes.contains_key(p) {
                return Some(p);
            }
            cur = p;
        }
        None
    }

    /// What the implicit receivers at a bare call in `caller` say about
    /// `name`.
    pub(crate) fn implicit_member(
        &self,
        caller: &CallableNode,
        name: &str,
        fits: Fits<'_>,
    ) -> Reach {
        let mut open = false;
        // Every type has these: they are the nearest receiver's.
        let universal = matches!(name, "toString" | "hashCode" | "equals");
        for (ty, innermost) in self.implicit(caller) {
            if universal && !matches!(ty, Named::Class(_)) {
                return Reach::Open;
            }
            match ty {
                Named::Class(c) => match self.member(&c, name, fits) {
                    Reach::Declares {
                        class,
                        members,
                        certain,
                    } => {
                        return Reach::Declares {
                            class,
                            members,
                            certain: certain && innermost && !open,
                        };
                    }
                    Reach::Open => open = true,
                    Reach::Closed => {}
                },
                Named::Std(_) => open |= is_std_name(name),
                Named::Unknown => open = true,
            }
        }
        if open { Reach::Open } else { Reach::Closed }
    }

    /// The types a bare call in `caller` can take as an extension's
    /// receiver, nearest first.
    pub(crate) fn implicit_types(&self, caller: &CallableNode) -> Vec<Named> {
        self.implicit(caller).into_iter().map(|(t, _)| t).collect()
    }

    /// How an extension declared on `recv` in `file` takes a value of type
    /// `ty`: `Some(true)` on that very type, `Some(false)` on a supertype
    /// or a type parameter, `None` not at all, as far as the tree shows.
    pub(crate) fn extension_takes(&self, ext: &CallableNode, ty: &Named) -> Option<bool> {
        let recv = crate::intra_file::kotlin_extension_receiver_path(
            &ext.signature_hint,
            &ext.simple_name,
        )?;
        if crate::type_hints::kotlin_type_params(&ext.signature_hint).contains(&recv)
            || recv == "Any"
        {
            return Some(false);
        }
        let around = self.class_above(&ext.qualified_name).unwrap_or("");
        let want = self.named(ext.file, around, recv);
        if want == Named::Unknown {
            return None;
        }
        if want == *ty {
            return Some(true);
        }
        let Named::Class(c) = ty else { return None };
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = vec![c.clone()];
        while let Some(c) = frontier.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            for (file, bases) in self.classes.get(&c).into_iter().flatten() {
                for b in bases {
                    let b = self.named(*file, &c, b);
                    if b == want {
                        return Some(false);
                    }
                    if let Named::Class(p) = b {
                        frontier.push(p);
                    }
                }
            }
        }
        None
    }
}

fn is_std_name(name: &str) -> bool {
    cgg_core::stdlib::stdlib_names("kotlin").is_some_and(|s| s.contains(name))
}

/// Whether another file sees a top-level declaration of `n`'s file: not a
/// `private` one, and nothing a script (`.kts`) declares. A class carries
/// no visibility of its own, so its signature is read.
pub(crate) fn seen_from_other_files(graph: &Graph, n: &CallableNode) -> bool {
    let private_class = n.kind == CallableKind::Constructor
        && n.signature_hint
            .split(['(', '{', ':', '"'])
            .next()
            .unwrap_or("")
            .split_whitespace()
            .take_while(|w| !matches!(*w, "class" | "interface"))
            .any(|w| w == "private");
    n.vis != Vis::Private
        && !private_class
        && graph
            .files
            .get(&n.file)
            .is_none_or(|f| f.path.extension().is_none_or(|e| e != "kts"))
}
