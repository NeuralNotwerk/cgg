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
use cgg_core::kotlin::KtValueKind;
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
    /// A type another package declares, outside the tree: its path, or
    /// `package.*` when only that is known.
    Outside(String),
    Unknown,
}

#[derive(Debug, Default)]
pub(crate) struct FileNames {
    pub(crate) package: String,
    /// Bound name → path, for imports of one name.
    pub(crate) singles: HashMap<String, String>,
    /// The packages and classes imported with `*`.
    pub(crate) paths: Vec<String>,
}

/// What the files of a tree declare and import, by path: enough to say
/// which class a written type names.
#[derive(Debug, Default)]
pub(crate) struct KotlinNames {
    /// Class path → (declaring file, bases as written), one per copy.
    pub(crate) classes: HashMap<String, Vec<(FileId, Vec<String>)>>,
    /// Class path → its properties and constructor parameters: a value of
    /// a function type is called like a function.
    values: HashMap<String, HashSet<String>>,
    /// Class path → its type parameters.
    pub(crate) type_params: HashMap<String, Vec<String>>,
    /// `typealias` path → (declaring file, the aliased type's name).
    pub(crate) aliases: HashMap<String, (FileId, String)>,
    /// The paths of named companion objects.
    pub(crate) companions: HashSet<String>,
    /// The supertypes a definition's own record names when they are not
    /// its class's: a member of an object expression.
    pub(crate) expression_bases: HashMap<(FileId, u32), Vec<String>>,
    pub(crate) files: HashMap<FileId, FileNames>,
    /// The functions of companion objects, by where they start.
    companion_members: HashSet<(FileId, u32)>,
    /// The packages of the tree, whatever language declares them.
    packages: HashSet<String>,
    /// The names Kotlin's default imports bring that a class outside any
    /// other is declared under too: which one is meant takes the file's
    /// package and imports.
    pub(crate) default_named: HashSet<String>,
}

/// [`KotlinNames`] with the graph's callables.
#[derive(Debug, Default)]
pub(crate) struct KotlinScopes {
    names: KotlinNames,
    /// Class path → member name → the callables of it.
    members: HashMap<String, HashMap<String, Vec<CallableId>>>,
    /// Names some class of the tree declares as a member.
    member_names: HashSet<String>,
    /// Extensions declared in a class body: called on what they extend, not
    /// on the class.
    extensions: HashSet<CallableId>,
    /// The functions of companion objects.
    companion: HashSet<CallableId>,
    /// The `inner` classes, whose bodies see the outer instance.
    inner: HashSet<String>,
}

/// Whether some overload of a set can take the call's arguments.
type Fits<'a> = &'a dyn Fn(&[CallableId]) -> bool;

/// A written type without its arguments and nullability.
fn bare(ty: &str) -> &str {
    ty.split(['<', '(', '?', ' ']).next().unwrap_or(ty).trim()
}

impl KotlinNames {
    /// Empty when the tree holds no Kotlin.
    pub(crate) fn build(facts: &[FileFacts]) -> Self {
        let mut s = Self::default();
        if !facts.iter().any(|f| f.language == "kotlin") {
            return s;
        }
        for f in facts {
            s.packages.extend(f.packages.iter().cloned());
            if !matches!(f.language.as_str(), "kotlin" | "java") {
                continue;
            }
            // `Outer.Named` is `Outer`, whose members a companion's are.
            if let Some(k) = &f.kotlin {
                s.companion_members
                    .extend(k.companion_members.iter().map(|&at| (f.file, at)));
            }
            for (path, class) in f.kotlin.iter().flat_map(|k| &k.companions) {
                s.companions.insert(path.clone());
                s.aliases.insert(path.clone(), (f.file, class.clone()));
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
                for d in &f.definitions {
                    let params = crate::type_hints::kotlin_type_params(&d.signature_hint);
                    if d.variant == cgg_core::DefVariant::Constructor
                        && !params.is_empty()
                    {
                        s.type_params.insert(
                            d.qualified_name.clone(),
                            params.into_iter().map(str::to_string).collect(),
                        );
                    }
                }
                // By the class the declaration is written in: what encloses it
                // may be an `object`'s initializer, or, where the object runs
                // nothing, the class around the object.
                for v in f.kotlin.iter().flat_map(|k| &k.values) {
                    if matches!(v.kind, KtValueKind::Property | KtValueKind::CtorParam) {
                        s.values
                            .entry(v.owner.clone())
                            .or_default()
                            .insert(v.name.clone());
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
                // `import a.Outer` does not open what `Outer` nests.
                if f.star_imports.contains(&path) {
                    names.paths.push(path);
                }
            }
            s.files.insert(f.file, names);
        }
        // `actual typealias C = …` is one platform's `C`; the class of
        // the same path is what every platform's code sees.
        let Self {
            aliases, classes, ..
        } = &mut s;
        aliases.retain(|path, _| !classes.contains_key(path));
        for path in s.classes.keys() {
            let (owner, name) = path.rsplit_once('.').unwrap_or(("", path));
            if cgg_core::stdlib::kotlin_default_class(name)
                && !s.classes.contains_key(owner)
            {
                s.default_named.insert(name.to_string());
            }
        }
        s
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
                    if !shadowed && cgg_core::stdlib::kotlin_default_type(&ty) {
                        return Named::Std(ty);
                    }
                    if !shadowed && self.default_named.contains(&ty) {
                        return Named::Outside(format!("kotlin.{ty}"));
                    }
                    return match self.outside_path(file, &ty) {
                        Some(p) => Named::Outside(p),
                        None => Named::Unknown,
                    };
                }
            }
        }
        Named::Unknown
    }

    /// The path `name` is imported from or written with, when no package
    /// of the tree is on it: a name of a package the tree does declare may
    /// be generated, or in a file that did not parse.
    pub(crate) fn outside_path(&self, file: FileId, name: &str) -> Option<String> {
        let (head, rest) = name.split_once('.').map_or((name, ""), |(h, r)| (h, r));
        let path = match self.files.get(&file)?.singles.get(head) {
            Some(p) if rest.is_empty() => p.clone(),
            Some(p) => format!("{p}.{rest}"),
            // `Map.Entry`, where the tree declares no `Map` in scope.
            None if matches!(name, "Map.Entry" | "MutableMap.MutableEntry")
                && self.path_of(file, "", head).is_none() =>
            {
                format!("kotlin.collections.{name}")
            }
            None if !rest.is_empty() && head.starts_with(char::is_lowercase) => {
                name.to_string()
            }
            None => return None,
        };
        let mut up = path.as_str();
        while let Some((p, _)) = up.rsplit_once('.') {
            if self.packages.contains(p) {
                return None;
            }
            up = p;
        }
        path.contains('.').then_some(path)
    }

    /// The path of the class or alias `ty` names.
    pub(crate) fn path_of(&self, file: FileId, around: &str, ty: &str) -> Option<String> {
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

    pub(crate) fn class_above<'a>(&self, path: &'a str) -> Option<&'a str> {
        let mut cur = path;
        while let Some((p, _)) = cur.rsplit_once('.') {
            if self.classes.contains_key(p) {
                return Some(p);
            }
            cur = p;
        }
        None
    }
}

impl KotlinScopes {
    /// Empty when the tree holds no Kotlin.
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut s = Self {
            names: KotlinNames::build(facts),
            ..Self::default()
        };
        let local: HashSet<(FileId, u32)> = facts
            .iter()
            .flat_map(|f| f.local_functions.keys().map(|&at| (f.file, at)))
            .collect();
        for c in graph.callables.values() {
            // A function local to a method is no member.
            if local.contains(&(c.file, c.start_byte)) {
                continue;
            }
            // A data class's `copy` and `componentN` are members too.
            let derived = c.attributes.iter().any(|a| a.starts_with("derive:"));
            if c.synthetic && !derived
                || !matches!(c.language.as_str(), "kotlin" | "java")
            {
                continue;
            }
            if c.kind == CallableKind::Constructor
                && c.signature_hint
                    .split_once("class ")
                    .is_some_and(|(m, _)| m.split_whitespace().any(|w| w == "inner"))
            {
                s.inner.insert(c.qualified_name.clone());
            }
            let Some((owner, _)) = c.qualified_name.rsplit_once('.') else {
                continue;
            };
            // An object expression's member is not its class's.
            if !derived
                && s.names
                    .expression_bases
                    .contains_key(&(c.file, c.start_byte))
            {
                continue;
            }
            if s.names.companion_members.contains(&(c.file, c.start_byte)) {
                s.companion.insert(c.id);
            }
            if c.language == "kotlin"
                && crate::cross_file::is_kotlin_extension(
                    &c.signature_hint,
                    &c.simple_name,
                )
            {
                s.extensions.insert(c.id);
            }
            if s.names.classes.contains_key(owner) {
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

    /// The members of `name` class `class` declares or inherits, nearest
    /// first, passing over a class none of whose overloads `fits` takes.
    pub(crate) fn member(&self, class: &str, name: &str, fits: Fits<'_>) -> Reach {
        self.member_from(vec![class.to_string()], false, name, fits)
    }

    /// The members `name` of a written receiver of class `class`, which an
    /// extension declared in the class's body is not one of.
    pub(crate) fn member_of(&self, class: &str, name: &str, fits: Fits<'_>) -> Reach {
        let own = |ids: &[CallableId]| -> Vec<CallableId> {
            let own = ids.iter().filter(|c| !self.extensions.contains(c));
            own.copied().collect()
        };
        let mut reach = self.member(class, name, &|ids| {
            let own = own(ids);
            !own.is_empty() && fits(&own)
        });
        if let Reach::Declares { members, .. } = &mut reach {
            *members = own(members);
        }
        reach
    }

    /// The members of `name` that `super` in `caller` reaches: its class's
    /// supertypes'.
    pub(crate) fn super_member(
        &self,
        caller: &CallableNode,
        name: &str,
        fits: Fits<'_>,
    ) -> Reach {
        // An object expression's `super` is its own supertypes.
        let around = self.class_around(caller).unwrap_or("");
        let expression = self
            .names
            .expression_bases
            .get(&(caller.file, caller.start_byte));
        let copies = self.names.classes.get(around);
        let mut open = expression.is_none() && copies.is_none_or(|c| c.len() != 1);
        let bases = match expression {
            Some(bases) => bases,
            None => {
                match copies.and_then(|c| c.iter().find(|(f, _)| *f == caller.file)) {
                    Some((_, bases)) => bases,
                    None => return Reach::Open,
                }
            }
        };
        let mut start = Vec::new();
        for b in bases {
            match self.names.named(caller.file, around, b) {
                Named::Class(p) => start.push(p),
                Named::Std(_) => open |= is_std_name(name),
                Named::Outside(_) | Named::Unknown => open = true,
            }
        }
        // The nearest declaration is one per base here, not of the class: an
        // interface's abstract member does not hide the class's inherited
        // one. Two bases that have it leave which one open.
        let mut found: Option<Reach> = None;
        for b in start {
            let at = self.member_from(vec![b], open, name, fits);
            found = Some(match (found, at) {
                (None, at) => at,
                (
                    Some(Reach::Declares { class, members, .. }),
                    Reach::Declares {
                        class: c2,
                        members: m2,
                        certain,
                    },
                ) => {
                    let same = class == c2;
                    let mut all = members;
                    all.extend(m2.into_iter().filter(|_| !same));
                    Reach::Declares {
                        class,
                        members: all,
                        certain: certain && same,
                    }
                }
                (
                    Some(Reach::Declares {
                        class,
                        members,
                        certain,
                    }),
                    other,
                ) => Reach::Declares {
                    class,
                    members,
                    certain: certain && other == Reach::Closed,
                },
                (
                    Some(before),
                    Reach::Declares {
                        class,
                        members,
                        certain,
                    },
                ) => Reach::Declares {
                    class,
                    members,
                    certain: certain && before == Reach::Closed,
                },
                (Some(Reach::Open), _) | (_, Reach::Open) => Reach::Open,
                (_, Reach::Closed) => Reach::Closed,
            });
        }
        found.unwrap_or(if open { Reach::Open } else { Reach::Closed })
    }

    fn member_from(
        &self,
        start: Vec<String>,
        mut open: bool,
        name: &str,
        fits: Fits<'_>,
    ) -> Reach {
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = start;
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
                if self.names.values.get(&c).is_some_and(|v| v.contains(name)) {
                    open = true;
                }
                let copies = self.names.classes.get(&c).map(Vec::as_slice).unwrap_or(&[]);
                open |= copies.len() != 1;
                for (file, bases) in copies {
                    for b in bases {
                        match self.names.named(*file, &c, b) {
                            Named::Class(p) => next.push(p),
                            Named::Std(_) => open |= is_std_name(name),
                            Named::Outside(_) | Named::Unknown => open = true,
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
    /// expression, then the enclosing classes. The flag says the type's
    /// instance is in scope: the innermost class's, and an outer one's
    /// from `inner` classes only.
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
                self.names.named(caller.file, around.unwrap_or(""), recv)
            };
            out.push((recv, true));
        }
        if let Some(bases) = self
            .names
            .expression_bases
            .get(&(caller.file, caller.start_byte))
        {
            out.extend(bases.iter().map(|b| {
                (
                    self.names.named(caller.file, around.unwrap_or(""), b),
                    false,
                )
            }));
        }
        let mut cur = around;
        let mut in_scope = true;
        while let Some(c) = cur {
            out.push((Named::Class(c.to_string()), in_scope));
            in_scope &= self.inner.contains(c);
            cur = self.names.class_above(c);
        }
        out
    }

    /// The path of the innermost class `caller` sits in, itself when it is
    /// a class.
    fn class_around<'a>(&'a self, caller: &'a CallableNode) -> Option<&'a str> {
        let qn = caller.qualified_name.as_str();
        if caller.kind == CallableKind::Constructor && self.names.classes.contains_key(qn)
        {
            return Some(qn);
        }
        self.names.class_above(qn)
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
        for (ty, in_scope) in self.implicit(caller) {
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
                        // A companion's member needs no instance.
                        let in_scope = in_scope
                            || !members.is_empty()
                                && members.iter().all(|m| self.companion.contains(m));
                        return Reach::Declares {
                            class,
                            members,
                            certain: certain && in_scope && !open,
                        };
                    }
                    Reach::Open => open = true,
                    Reach::Closed => {}
                },
                Named::Std(_) => open |= is_std_name(name),
                Named::Outside(_) | Named::Unknown => open = true,
            }
        }
        if open { Reach::Open } else { Reach::Closed }
    }

    /// See [`KotlinNames::named`].
    pub(crate) fn named(&self, file: FileId, around: &str, written: &str) -> Named {
        self.names.named(file, around, written)
    }

    /// The types a bare call in `caller` can take as an extension's
    /// receiver, nearest first.
    pub(crate) fn implicit_types(&self, caller: &CallableNode) -> Vec<Named> {
        self.implicit(caller).into_iter().map(|(t, _)| t).collect()
    }

    /// See [`KotlinNames::companion_class`].
    pub(crate) fn companion_class(&self, path: &str) -> Option<&str> {
        self.names.companion_class(path)
    }

    /// See [`KotlinNames::takes`].
    pub(crate) fn extension_takes(&self, ext: &CallableNode, ty: &Named) -> Takes {
        self.names.takes(
            &ext.signature_hint,
            &ext.simple_name,
            &ext.qualified_name,
            ext.file,
            ty,
        )
    }
}

impl KotlinNames {
    /// The path of the class whose named companion object `path` is.
    pub(crate) fn companion_class(&self, path: &str) -> Option<&str> {
        let (_, class) = self.aliases.get(path)?;
        self.companions.contains(path).then_some(class.as_str())
    }

    /// How the extension `name` of signature `sig` takes a value of type
    /// `ty`.
    pub(crate) fn takes(
        &self,
        sig: &str,
        name: &str,
        qualified_name: &str,
        file: FileId,
        ty: &Named,
    ) -> Takes {
        let Some(recv) = crate::intra_file::kotlin_extension_receiver_path(sig, name)
        else {
            return Takes::Maybe;
        };
        let around = self.class_above(qualified_name).unwrap_or("");
        // `fun <T : Bound> T.f()` takes what is a `Bound`.
        let generic = crate::type_hints::kotlin_type_params(sig).contains(&recv);
        let recv = if generic {
            match type_param_bound(sig, recv) {
                Some(bound) => bound,
                None if sig.contains(" where ") => return Takes::Maybe,
                None => "Any",
            }
        } else {
            recv
        };
        if recv == "Any" {
            return Takes::Supertype;
        }
        let want = self.named(file, around, recv);
        if *ty == Named::Unknown {
            return Takes::Maybe;
        }
        if want == Named::Unknown {
            // A type outside the tree, unless it is a type parameter of the
            // class around the extension.
            let param =
                std::iter::successors(Some(around), |c| self.class_above(c)).any(|c| {
                    self.type_params
                        .get(c)
                        .is_some_and(|p| p.iter().any(|p| p == recv))
                });
            return if !param && self.all_in_tree(ty) {
                Takes::Never
            } else {
                Takes::Maybe
            };
        }
        match self.takes_type(&want, ty) {
            Takes::Exactly if generic => Takes::Supertype,
            t => t,
        }
    }

    /// How a parameter of type `want` takes a value of type `ty`, both
    /// known.
    pub(crate) fn takes_type(&self, want: &Named, ty: &Named) -> Takes {
        if want == ty {
            // Of `a.b.*` only the package is known.
            return if matches!(ty, Named::Outside(p) if p.ends_with(".*")) {
                Takes::Maybe
            } else {
                Takes::Exactly
            };
        }
        if let Named::Outside(t) = ty {
            // Of `a.b.*` only that no class of the tree is meant is known:
            // it may be a `String`.
            if t.ends_with(".*") {
                return match want {
                    Named::Class(_) => Takes::Never,
                    _ => Takes::Maybe,
                };
            }
            // What the JDK declares derives from the JDK only.
            let jdk = |p: &str| p.starts_with("java.") || p.starts_with("javax.");
            if let Named::Outside(w) = want
                && jdk(t)
                && !jdk(w)
                && !w.starts_with("kotlin.")
            {
                return Takes::Never;
            }
            // No type outside the tree is one the tree declares.
            return match want {
                Named::Class(_) => Takes::Never,
                Named::Std(t) if cgg_core::stdlib::kotlin_value_type(t) => Takes::Never,
                _ => Takes::Maybe,
            };
        }
        if let (Named::Std(t), Named::Outside(_)) = (ty, want) {
            return if cgg_core::stdlib::kotlin_value_type(t) {
                Takes::Never
            } else {
                Takes::Maybe
            };
        }
        if matches!(want, Named::Outside(p) if p.ends_with("Serializable")) {
            return Takes::Maybe;
        }
        match self.derives(ty, want) {
            Some(true) => Takes::Supertype,
            None => Takes::Maybe,
            // `if (x is Sub) x.f()`: a check narrows the declared type.
            Some(false) => match (self.derives(want, ty), ty) {
                (Some(true), _) => Takes::Maybe,
                (None, Named::Std(t)) if !cgg_core::stdlib::kotlin_value_type(t) => {
                    Takes::Maybe
                }
                _ => Takes::Never,
            },
        }
    }

    /// Whether `ty` is a final builtin, or a class all of whose bases the
    /// tree or Kotlin itself declares: no value declared so is of a type
    /// outside both.
    fn all_in_tree(&self, ty: &Named) -> bool {
        let class = match ty {
            Named::Std(t) => return cgg_core::stdlib::kotlin_value_type(t),
            Named::Class(c) => c,
            Named::Outside(_) | Named::Unknown => return false,
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = vec![class.clone()];
        while let Some(c) = frontier.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            for (file, bases) in self.classes.get(&c).into_iter().flatten() {
                for b in bases {
                    match self.named(*file, &c, b) {
                        Named::Class(p) => frontier.push(p),
                        Named::Std(_) => {}
                        Named::Outside(_) | Named::Unknown => return false,
                    }
                }
            }
        }
        true
    }

    /// Whether a value of type `ty` is a `want`; `None` when a base outside
    /// the tree leaves it open.
    fn derives(&self, ty: &Named, want: &Named) -> Option<bool> {
        let class = match (ty, want) {
            (Named::Std(t), Named::Std(w)) => {
                return cgg_core::stdlib::kotlin_builtin_is(t, w);
            }
            (Named::Class(c), _) => c,
            (Named::Std(_), _) => return Some(false),
            (Named::Outside(_) | Named::Unknown, _) => return None,
        };
        // An `enum class` or an annotation does not write these bases.
        let mut open = matches!(want, Named::Std(w)
            if matches!(w.as_str(), "Enum" | "Comparable" | "Annotation"));
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = vec![class.clone()];
        while let Some(c) = frontier.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            for (file, bases) in self.classes.get(&c).into_iter().flatten() {
                for b in bases {
                    let b = self.named(*file, &c, b);
                    if b == *want {
                        return Some(true);
                    }
                    match b {
                        Named::Class(p) => frontier.push(p),
                        Named::Std(_) => match self.derives(&b, want) {
                            Some(true) => return Some(true),
                            Some(false) => {}
                            None => open = true,
                        },
                        Named::Outside(_) | Named::Unknown => open = true,
                    }
                }
            }
        }
        (!open).then_some(false)
    }
}

/// The bound a signature's `<…>` gives its type parameter `param`.
fn type_param_bound<'s>(sig: &'s str, param: &str) -> Option<&'s str> {
    let list = &sig[sig.find('<')? + 1..];
    let at = list.match_indices(param).map(|(i, _)| i).find(|&i| {
        let edge = |c: Option<char>| {
            c.is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '.')
        };
        edge(list[..i].chars().next_back())
            && edge(list[i + param.len()..].chars().next())
    })?;
    let rest = list[at + param.len()..].trim_start().strip_prefix(':')?;
    let bound = rest.trim_start().split(['<', '>', ',', '?', ' ']).next()?;
    (!bound.is_empty()).then_some(bound)
}

/// How an extension's receiver takes a value.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Takes {
    /// Declared on that very type.
    Exactly,
    /// Declared on a supertype or a type parameter.
    Supertype,
    /// A type outside the tree is involved, or a check may have narrowed
    /// the value to one it takes.
    Maybe,
    /// The value is no such type.
    Never,
}

impl KotlinNames {
    /// The path a type outside the tree is imported under, or the type as
    /// written when a star import or the package brings it.
    fn outside(&self, file: FileId, ty: &str) -> String {
        let ty = bare(ty);
        let (head, rest) = ty.split_once('.').map_or((ty, ""), |(h, r)| (h, r));
        match self.files.get(&file).and_then(|n| n.singles.get(head)) {
            Some(path) if rest.is_empty() => path.clone(),
            Some(path) => format!("{path}.{rest}"),
            None => ty.to_string(),
        }
    }

    /// The type aliases `f` sees by their bare name: those of in-tree
    /// classes, by the class's path, and the others, by the name of the
    /// type. A name the file declares a class of is no alias in it.
    fn visible_aliases(
        &self,
        f: &FileFacts,
        by_package: &HashMap<&str, Vec<&str>>,
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        let (mut classes, mut others) = (HashMap::new(), HashMap::new());
        let Some(names) = self.files.get(&f.file) else {
            return (classes, others);
        };
        let seen = std::iter::once(names.package.as_str())
            .chain(names.paths.iter().map(String::as_str))
            .filter_map(|p| by_package.get(p))
            .flatten()
            .copied()
            .chain(names.singles.keys().map(String::as_str));
        for name in seen {
            if classes.contains_key(name) || others.contains_key(name) {
                continue;
            }
            let Some((file, target)) = self
                .path_of(f.file, "", name)
                .and_then(|p| self.aliases.get(&p))
            else {
                continue;
            };
            if f.classes
                .iter()
                .any(|c| c.class_qn.rsplit('.').next() == Some(name))
            {
                continue;
            }
            match self.named(f.file, "", name) {
                Named::Class(p) => {
                    classes.insert(name.to_string(), p);
                }
                Named::Std(t) => {
                    others.insert(name.to_string(), t);
                }
                Named::Outside(_) | Named::Unknown => {
                    others.insert(name.to_string(), self.outside(*file, target));
                }
            }
        }
        (classes, others)
    }

    /// The class `written` names in `file`, in the scope of `qn`: its path,
    /// unless it is a type parameter there.
    fn class_named(&self, file: FileId, qn: &str, written: &str) -> Option<String> {
        let mut around = self.class_above(qn);
        let inner = around.unwrap_or("");
        while let Some(c) = around {
            if self
                .type_params
                .get(c)
                .is_some_and(|p| p.iter().any(|p| p == written))
            {
                return None;
            }
            around = self.class_above(c);
        }
        match self.named(file, inner, written) {
            Named::Class(p) => Some(p),
            _ => None,
        }
    }
}

/// Read every type name whose meaning depends on the Kotlin file writing
/// it in that file, before types cross files: a `typealias` it sees
/// ([`FileFacts::renamed_classes`] and the returned aliases of types
/// outside the tree, by file), a declared return type that is an alias
/// ([`cgg_core::DefRecord::resolved_return`]), and the type of a top-level property,
/// which is copied into the files that name it ([`FileFacts::module_types`]).
pub fn settle_kotlin_names(
    all_facts: &mut [FileFacts],
) -> HashMap<FileId, HashMap<String, String>> {
    let mut outside = HashMap::new();
    if !all_facts.iter().any(|f| f.language == "kotlin") {
        return outside;
    }
    let names = KotlinNames::build(all_facts);
    let mut by_package: HashMap<&str, Vec<&str>> = HashMap::new();
    for path in names.aliases.keys() {
        let (p, a) = path.rsplit_once('.').unwrap_or(("", path));
        by_package.entry(p).or_default().push(a);
    }
    // Function path → what its definitions agree it returns.
    let mut returns: HashMap<String, Option<String>> = HashMap::new();
    for f in all_facts.iter_mut().filter(|f| f.language == "kotlin") {
        if !names.aliases.is_empty() {
            let (classes, others) = names.visible_aliases(f, &by_package);
            crate::renames::rename_types(f, classes);
            if !others.is_empty() {
                outside.insert(f.file, others);
            }
        }
        for d in &mut f.definitions {
            let Some(ret) = crate::type_hints::kotlin_written_return(&d.signature_hint)
            else {
                continue;
            };
            let class = names.class_named(f.file, &d.qualified_name, ret);
            if class
                .as_ref()
                .is_some_and(|c| c.rsplit('.').next() != ret.rsplit('.').next())
            {
                d.resolved_return.clone_from(&class);
            }
            returns
                .entry(d.qualified_name.clone())
                .and_modify(|r| {
                    if *r != class {
                        *r = None;
                    }
                })
                .or_insert(class);
        }
    }
    // Top-level properties: the type each declares, where it is declared.
    let mut properties: HashMap<(String, String), Vec<cgg_core::ModuleType>> =
        HashMap::new();
    for f in all_facts.iter_mut().filter(|f| f.language == "kotlin") {
        let file = f.file;
        let package = names.files[&file].package.clone();
        f.module_types.retain_mut(|m| {
            let ty = match m.type_name.strip_suffix("()") {
                Some(callee) => {
                    let own = join(&package, callee);
                    let path = names.files[&file].singles.get(callee).unwrap_or(&own);
                    returns.get(path).cloned().flatten()
                }
                None => match names.named(file, "", &m.type_name) {
                    Named::Class(p) | Named::Std(p) => Some(p),
                    Named::Outside(_) | Named::Unknown => {
                        let path = names.outside(file, &m.type_name);
                        m.mutable = !path.contains('.');
                        Some(path)
                    }
                },
            };
            let Some(ty) = ty else { return false };
            m.type_name = ty;
            true
        });
        for m in &f.module_types {
            properties
                .entry((package.clone(), m.var_name.clone()))
                .or_default()
                .push(m.clone());
        }
    }
    if properties.is_empty() {
        return outside;
    }
    for f in all_facts.iter_mut().filter(|f| f.language == "kotlin") {
        let own = &names.files[&f.file];
        let heads: std::collections::BTreeSet<String> = f
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .filter(|h| h.starts_with(|c: char| c.is_alphabetic() || c == '_'))
            .filter(|h| h.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .filter(|h| !f.module_types.iter().any(|m| m.var_name == *h))
            .map(str::to_string)
            .collect();
        for name in heads {
            let get = |p: &str, n: &str| properties.get(&(p.to_string(), n.to_string()));
            let found = match own.singles.get(&name) {
                Some(path) => path.rsplit_once('.').and_then(|(p, n)| get(p, n)),
                None => get(&own.package, &name)
                    .or_else(|| own.paths.iter().find_map(|p| get(p, &name))),
            };
            let Some([first, rest @ ..]) = found.map(Vec::as_slice) else {
                continue;
            };
            if rest.iter().any(|m| m.type_name != first.type_name) {
                continue;
            }
            // A property some class of the file inherits comes first; a
            // base outside the tree may have one.
            let hidden = f
                .classes
                .iter()
                .any(|c| names.may_inherit(&c.class_qn, &name));
            f.module_types.push(cgg_core::ModuleType {
                var_name: name,
                type_name: first.type_name.clone(),
                decl_byte: u32::MAX,
                start_byte: 0,
                end_byte: u32::MAX,
                mutable: hidden || found.is_some_and(|v| v.iter().any(|m| m.mutable)),
            });
        }
    }
    outside
}

pub(crate) fn join(package: &str, name: &str) -> String {
    if package.is_empty() {
        name.to_string()
    } else {
        format!("{package}.{name}")
    }
}

impl KotlinNames {
    /// Whether `class` has, or a base outside the tree may give it, a
    /// property `name`.
    fn may_inherit(&self, class: &str, name: &str) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        let mut todo = vec![class.to_string()];
        while let Some(c) = todo.pop() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if self.values.get(&c).is_some_and(|v| v.contains(name)) {
                return true;
            }
            for (file, bases) in self.classes.get(&c).into_iter().flatten() {
                for b in bases {
                    match self.named(*file, &c, b) {
                        Named::Class(p) => todo.push(p),
                        Named::Std(_) => {}
                        Named::Outside(_) | Named::Unknown => return true,
                    }
                }
            }
        }
        false
    }
}

pub(crate) fn is_std_name(name: &str) -> bool {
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
