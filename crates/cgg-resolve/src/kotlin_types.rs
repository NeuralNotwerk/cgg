//! What Kotlin receivers and arguments are.
//!
//! The type of a Kotlin value is settled by declarations: a property, local
//! or parameter by the type it writes or the expression it is given, a call
//! by the return type of the function it reaches. [`settle`] follows both
//! across files, for the receivers a file cannot type by itself (`b.g`,
//! `s.make()`, `val c = connect()`), and records each as a value of its
//! class, or as one of a type outside the tree
//! ([`cgg_core::kotlin::KtSite::outside`]), whose calls no function of the
//! tree answers by name alone. The receiver of a lambda (`T.() -> R`) is
//! read off the function the lambda is passed to.
//!
//! A step that is not certain ends the reading: an outside function given a
//! value of the tree may hand it back (`requireNotNull(x)`), so its result
//! is known to be outside only when nothing passed to it could be of the
//! tree.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use cgg_core::kotlin::{KtArg, KtCall, KtExpr, KtLambda, KtValue, KtValueKind};
use cgg_core::{DefRecord, DefVariant, FileFacts, facts::Vis};
use rayon::prelude::*;

use crate::kotlin_scope::{KotlinNames, Named};
use crate::scope::FileLocals;
use crate::spans::SpanIndex;

/// How many declarations one reading follows.
const DEPTH: u32 = 12;

/// (file, index into its definitions or values).
type At = (usize, usize);

/// A value's type.
#[derive(Clone, Debug, PartialEq)]
struct Val {
    ty: Named,
    /// Its type arguments name nothing of the tree.
    plain: bool,
}

impl Val {
    fn of(ty: Named) -> Option<Val> {
        (ty != Named::Unknown).then_some(Val { ty, plain: true })
    }

    fn std(name: &str) -> Option<Val> {
        Val::of(Named::Std(name.to_string()))
    }
}

/// One file's scopes, built when a reading first enters it.
struct FileScopes {
    locals: FileLocals,
    spans: SpanIndex,
    /// Its values by name, and its lambdas by where they start.
    values: HashMap<String, Vec<usize>>,
    lambdas: Vec<usize>,
    bodies: HashMap<u32, usize>,
    /// The functions declared in another's body, by name: where each is
    /// visible, and its definition.
    local_functions: HashMap<String, Vec<(u32, u32, usize)>>,
}

/// What the tree declares, for every file's readings.
struct Declared<'a> {
    facts: &'a [FileFacts],
    names: &'a KotlinNames,
    scopes: Vec<OnceLock<FileScopes>>,
    /// Class path → member name → functions, Java's included.
    members: HashMap<&'a str, HashMap<&'a str, Vec<At>>>,
    /// Class path → property name → its declarations, one per copy of the
    /// class.
    properties: HashMap<&'a str, HashMap<&'a str, Vec<At>>>,
    /// Path → top-level functions, and properties.
    functions: HashMap<&'a str, Vec<At>>,
    top_values: HashMap<String, Vec<At>>,
    /// Name → extension functions.
    extensions: HashMap<&'a str, Vec<At>>,
    extension_properties: HashSet<&'a str>,
    /// Names a scope declares more than one function of.
    overloaded: HashSet<&'a str>,
    /// The simple names of the classes declared inside another.
    nested: HashSet<&'a str>,
    /// The paths of Kotlin's `class`es, interfaces left out.
    classes: HashSet<&'a str>,
    /// Those declared `inner`.
    inner: HashSet<&'a str>,
    /// The names of the functions classes declare.
    method_names: HashSet<&'a str>,
    /// The names of the properties and constructor parameters some class
    /// declares of a function type, or of one it writes by an alias's name.
    callable_values: HashSet<&'a str>,
}

/// What a reading was of: a call written in the source, by address, or the
/// type of a value or of what a function returns.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Read {
    Call(usize),
    Value(At),
    Returned(At),
}

/// One file's readings. The calls of a chain share its links, and many
/// sites one declaration, so each is read once.
struct Types<'a, 'd> {
    declared: &'d Declared<'a>,
    /// With how many declarations it could follow.
    read: RefCell<HashMap<Read, (u32, Option<Val>)>>,
}

impl<'a> std::ops::Deref for Types<'a, '_> {
    type Target = Declared<'a>;

    fn deref(&self) -> &Declared<'a> {
        self.declared
    }
}

/// Where an expression is written.
#[derive(Clone, Copy)]
struct Place<'p> {
    file: usize,
    site: u32,
    /// The path of the class around, or empty.
    around: &'p str,
    /// The function around, or the class whose body holds it.
    def: Option<usize>,
    depth: u32,
}

impl Place<'_> {
    fn deeper(self) -> Option<Self> {
        Some(Place {
            depth: self.depth.checked_sub(1)?,
            ..self
        })
    }
}

/// What a lambda runs against.
#[derive(Clone, Debug, PartialEq)]
enum LambdaReceiver {
    /// Its function type names none.
    None,
    Of(Val),
    Unknown,
}

/// Whether the type `ty`, as written, is a function's: `(A) -> B`,
/// `suspend T.() -> B`, `((A) -> B)?`, but not `List<() -> B>`.
fn is_function_type(ty: &str) -> bool {
    let mut depth = 0i32;
    let mut before = ' ';
    for c in ty.chars() {
        match c {
            '>' if before == '-' => {
                if depth == 0 {
                    return true;
                }
            }
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        before = c;
    }
    false
}

/// Whether `target`, what [`KotlinNames::aliases`] keeps of an aliased
/// type, is what is left of a function type: nothing before its `(`.
fn is_function_alias(target: &str) -> bool {
    matches!(target, "" | "suspend")
}

fn is_type_name(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .is_some_and(|n| n.starts_with(char::is_uppercase))
}

impl<'a> Declared<'a> {
    fn build(facts: &'a [FileFacts], names: &'a KotlinNames) -> Self {
        let mut t = Declared {
            facts,
            names,
            scopes: facts.iter().map(|_| OnceLock::new()).collect(),
            members: HashMap::new(),
            properties: HashMap::new(),
            functions: HashMap::new(),
            top_values: HashMap::new(),
            extensions: HashMap::new(),
            extension_properties: HashSet::new(),
            overloaded: HashSet::new(),
            nested: HashSet::new(),
            classes: HashSet::new(),
            inner: HashSet::new(),
            method_names: HashSet::new(),
            callable_values: HashSet::new(),
        };
        let function_aliases: HashSet<&str> = names
            .aliases
            .iter()
            .filter(|(_, (_, target))| is_function_alias(target))
            .filter_map(|(path, _)| path.rsplit('.').next())
            .collect();
        for path in names.classes.keys() {
            if let Some((owner, name)) = path.rsplit_once('.')
                && names.classes.contains_key(owner)
            {
                t.nested.insert(name);
            }
        }
        t.nested
            .extend(names.default_named.iter().map(String::as_str));
        let mut paths: HashSet<&str> = HashSet::new();
        for (fi, f) in facts.iter().enumerate() {
            let kotlin = f.language == "kotlin";
            if !kotlin && f.language != "java" {
                continue;
            }
            let package = f.packages.first().map_or("", String::as_str);
            for (i, d) in f.definitions.iter().enumerate() {
                if kotlin
                    && d.variant == DefVariant::Constructor
                    && !d
                        .signature_hint
                        .split_whitespace()
                        .any(|w| w == "interface")
                {
                    t.classes.insert(d.qualified_name.as_str());
                    if d.signature_hint
                        .split_once("class ")
                        .is_some_and(|(m, _)| m.split_whitespace().any(|w| w == "inner"))
                    {
                        t.inner.insert(d.qualified_name.as_str());
                    }
                }
                if d.variant == DefVariant::Constructor
                    || f.local_functions.contains_key(&d.start_byte)
                    || names.expression_bases.contains_key(&(f.file, d.start_byte))
                {
                    continue;
                }
                let name = d.simple_name.as_str();
                if !paths.insert(d.qualified_name.as_str()) {
                    t.overloaded.insert(name);
                }
                if kotlin
                    && crate::cross_file::is_kotlin_extension(&d.signature_hint, name)
                {
                    t.extensions.entry(name).or_default().push((fi, i));
                    continue;
                }
                let owner = d
                    .qualified_name
                    .strip_suffix(name)
                    .map_or("", |o| o.trim_end_matches('.'));
                if names.classes.contains_key(owner) {
                    t.method_names.insert(name);
                    t.members
                        .entry(owner)
                        .or_default()
                        .entry(name)
                        .or_default()
                        .push((fi, i));
                } else if kotlin && owner == package {
                    t.functions
                        .entry(d.qualified_name.as_str())
                        .or_default()
                        .push((fi, i));
                }
            }
            for (i, v) in f.kotlin.iter().flat_map(|k| k.values.iter().enumerate()) {
                if matches!(v.kind, KtValueKind::Property | KtValueKind::CtorParam)
                    && (v.init == KtExpr::Lambda
                        || is_function_type(&v.ty)
                        || function_aliases
                            .contains(v.ty.rsplit('.').next().unwrap_or("").trim()))
                {
                    t.callable_values.insert(v.name.as_str());
                }
                match v.kind {
                    KtValueKind::Property => {
                        t.properties
                            .entry(v.owner.as_str())
                            .or_default()
                            .entry(v.name.as_str())
                            .or_default()
                            .push((fi, i));
                    }
                    KtValueKind::TopLevel => {
                        let path = crate::kotlin_scope::join(package, &v.name);
                        t.top_values.entry(path).or_default().push((fi, i));
                    }
                    KtValueKind::Extension => {
                        t.extension_properties.insert(v.name.as_str());
                    }
                    KtValueKind::Local | KtValueKind::Catch | KtValueKind::CtorParam => {}
                }
            }
        }
        t
    }
}

impl<'a> Types<'a, '_> {
    /// `read`, once for each `of`. One that failed is tried again with more
    /// `depth`.
    fn once(
        &self,
        of: Read,
        depth: u32,
        read: impl FnOnce() -> Option<Val>,
    ) -> Option<Val> {
        if let Some((had, v)) = self.read.borrow().get(&of)
            && (v.is_some() || *had >= depth)
        {
            return v.clone();
        }
        let v = read();
        self.read.borrow_mut().insert(of, (depth, v.clone()));
        v
    }

    fn scopes(&self, file: usize) -> &FileScopes {
        self.scopes[file].get_or_init(|| {
            let f = &self.facts[file];
            let mut s = FileScopes {
                locals: FileLocals::build(f),
                spans: SpanIndex::build(&f.definitions),
                values: HashMap::new(),
                lambdas: Vec::new(),
                bodies: HashMap::new(),
                local_functions: HashMap::new(),
            };
            for (i, d) in f.definitions.iter().enumerate() {
                if let Some(&(start, end)) = f.local_functions.get(&d.start_byte) {
                    s.local_functions
                        .entry(d.simple_name.clone())
                        .or_default()
                        .push((start, end, i));
                }
            }
            if let Some(k) = &f.kotlin {
                for (i, v) in k.values.iter().enumerate() {
                    s.values.entry(v.name.clone()).or_default().push(i);
                }
                s.lambdas = (0..k.lambdas.len()).collect();
                s.lambdas.sort_by_key(|&i| k.lambdas[i].start);
                s.bodies = k
                    .bodies
                    .iter()
                    .enumerate()
                    .map(|(i, (at, ..))| (*at, i))
                    .collect();
            }
            s
        })
    }

    /// The scope of `site`, inside class `owner` when no definition says.
    fn place<'p>(
        &'p self,
        file: usize,
        site: u32,
        owner: &'p str,
        depth: u32,
    ) -> Place<'p> {
        let defs = &self.facts[file].definitions;
        let def = self.scopes(file).spans.enclosing(defs, site);
        let around = match def.map(|d| &defs[d]) {
            _ if !owner.is_empty() && self.names.classes.contains_key(owner) => owner,
            Some(d)
                if d.variant == DefVariant::Constructor
                    && self.names.classes.contains_key(&d.qualified_name) =>
            {
                d.qualified_name.as_str()
            }
            Some(d) => self.names.class_above(&d.qualified_name).unwrap_or(""),
            None => "",
        };
        Place {
            file,
            site,
            around,
            def,
            depth,
        }
    }

    fn def(&self, at: At) -> &'a DefRecord {
        &self.facts[at.0].definitions[at.1]
    }

    fn value(&self, at: At) -> &'a KtValue {
        let k = self.facts[at.0].kotlin.as_ref();
        &k.expect("a value's file has Kotlin facts").values[at.1]
    }

    /// The type `written` names in `file`, inside class `around` and a
    /// declaration with signature `sig`.
    fn written(
        &self,
        file: usize,
        around: &str,
        sig: &str,
        written: &str,
    ) -> Option<Val> {
        let mut t = written.trim();
        while let Some(inner) = t
            .trim_end_matches('?')
            .strip_prefix('(')
            .and_then(|t| t.strip_suffix(')'))
        {
            t = inner.trim();
        }
        if t.contains("->") {
            return None;
        }
        let name = t.split(['<', '?', ' ']).next()?.trim();
        if name.is_empty()
            || !is_type_name(name)
            || crate::type_hints::kotlin_type_params(sig).contains(&name)
        {
            return None;
        }
        let is_param = |c: &str| {
            let params = self.names.type_params.get(c);
            params.is_some_and(|p| p.iter().any(|p| p == name))
        };
        let mut up = Some(around).filter(|a| !a.is_empty());
        while let Some(c) = up {
            if is_param(c) {
                return None;
            }
            up = self.names.class_above(c);
        }
        let id = self.facts[file].file;
        let aliased = self
            .names
            .path_of(id, around, name)
            .is_some_and(|p| self.names.aliases.contains_key(&p));
        let mut v = Val::of(self.named(file, around, name))?;
        v.plain = !aliased && !t.contains('<');
        Some(v)
    }

    fn eval(&self, at: Place<'_>, e: &KtExpr) -> Option<Val> {
        let at = at.deeper()?;
        match e {
            KtExpr::Unknown | KtExpr::Lambda => None,
            KtExpr::Typed(t) => self.written(at.file, at.around, self.signature(at), t),
            KtExpr::This(label) if label.is_empty() => match self.lambda_around(at) {
                Some(LambdaReceiver::Of(v)) => Some(v),
                Some(_) => None,
                None => self.this(at),
            },
            KtExpr::This(label) => {
                let mut up = Some(at.around).filter(|a| !a.is_empty());
                while let Some(c) = up {
                    if c.rsplit('.').next() == Some(label) {
                        return Val::of(Named::Class(c.to_string()));
                    }
                    up = self.names.class_above(c);
                }
                None
            }
            KtExpr::Name(n) => self.name(at, n),
            KtExpr::Member(base, n) => {
                if let Some(path) = dotted(e)
                    && is_type_name(&path)
                    && let Some(v) = self.path_named(at, &path)
                {
                    return Some(v);
                }
                let v = self.eval(at, base)?;
                self.property(&v, n, at.file, at.depth)
            }
            KtExpr::Call(c) => {
                let of = Read::Call(std::sync::Arc::as_ptr(c) as usize);
                self.once(of, at.depth, || self.call(at, c))
            }
            KtExpr::OneOf(es) => {
                let mut it = es.iter().map(|e| self.eval(at, e));
                let first = it.next()??;
                it.all(|v| v.as_ref() == Some(&first)).then_some(first)
            }
        }
    }

    fn signature(&self, at: Place<'_>) -> &'a str {
        at.def
            .map_or("", |d| self.def((at.file, d)).signature_hint.as_str())
    }

    /// `this`, outside every lambda with a receiver.
    fn this(&self, at: Place<'_>) -> Option<Val> {
        if let Some(d) = at.def {
            let d = self.def((at.file, d));
            let id = self.facts[at.file].file;
            if self
                .names
                .expression_bases
                .contains_key(&(id, d.start_byte))
            {
                return None;
            }
            let sig = d.signature_hint.as_str();
            if crate::cross_file::is_kotlin_extension(sig, &d.simple_name) {
                let recv = crate::intra_file::kotlin_extension_receiver_path(
                    sig,
                    &d.simple_name,
                )?;
                let mut v = self.written(at.file, at.around, sig, recv)?;
                v.plain = false;
                return Some(v);
            }
        }
        (!at.around.is_empty())
            .then(|| Val::of(Named::Class(at.around.to_string())))
            .flatten()
    }

    /// A class or object by name: what a call through it is on.
    fn type_named(&self, at: Place<'_>, name: &str) -> Option<Val> {
        Val::of(self.named(at.file, at.around, name))
    }

    /// [`KotlinNames::named`], and the classes nested in what the classes
    /// around inherit: `Iterator` in a subclass of the class that declares
    /// its own is not Kotlin's. An interface's are not inherited, and which
    /// is meant is not always known.
    fn named(&self, file: usize, around: &str, name: &str) -> Named {
        let found = self.names.named(self.facts[file].file, around, name);
        if !self.nested.contains(name) {
            return found;
        }
        let mut up = Some(around).filter(|a| !a.is_empty());
        while let Some(c) = up {
            if let Some(p) = self.nested_in(c, name) {
                let sure = p
                    .rsplit_once('.')
                    .is_some_and(|(owner, _)| self.classes.contains(owner));
                return match found {
                    Named::Class(f) if f == p => Named::Class(f),
                    Named::Std(_) | Named::Unknown if sure => Named::Class(p),
                    _ => Named::Unknown,
                };
            }
            up = self.names.class_above(c);
        }
        found
    }

    /// The path of the class `name` nested in `class` or what it inherits.
    fn nested_in(&self, class: &str, name: &str) -> Option<String> {
        if !self.nested.contains(name) {
            return None;
        }
        self.inherited(class, |c| {
            let p = format!("{c}.{name}");
            self.names.classes.contains_key(&p).then_some(p)
        })
    }

    /// The type the path `a.b.C` names, unless `a` is a value: `x.Name(…)`
    /// constructs an inner class of `x`'s type.
    fn path_named(&self, at: Place<'_>, path: &str) -> Option<Val> {
        let (head, rest) = path.split_once('.').unwrap_or((path, ""));
        if head.starts_with(char::is_uppercase) || rest.is_empty() {
            return self.type_named(at, path);
        }
        let mut open = false;
        for r in self.lambda_receivers(at) {
            match r {
                LambdaReceiver::Of(Val {
                    ty: Named::Class(c),
                    ..
                }) if self.has_property(&c, head) => return None,
                LambdaReceiver::None => {}
                _ => open = true,
            }
        }
        if self.local(at, head).is_some()
            || self.visible(at.file, head, &self.top_values).is_some()
        {
            return None;
        }
        if let Some(Val {
            ty: Named::Class(c),
            ..
        }) = at.def.and_then(|_| self.this(at))
            && self.has_property(&c, head)
        {
            return None;
        }
        let mut up = Some(at.around).filter(|a| !a.is_empty());
        while let Some(c) = up {
            if self.has_property(c, head) {
                return None;
            }
            open |= self.leaves_tree(c);
            up = self.names.class_above(c);
        }
        let v = self.type_named(at, path)?;
        // `okio.Buffer()`, or an inherited `okio` with an inner `Buffer`.
        let unsettled = open
            && rest.starts_with(char::is_uppercase)
            && matches!(v.ty, Named::Outside(_))
            && self
                .names
                .files
                .get(&self.facts[at.file].file)
                .is_none_or(|n| !n.singles.contains_key(head));
        (!unsettled).then_some(v)
    }

    fn has_property(&self, class: &str, name: &str) -> bool {
        self.inherited(class, |c| self.properties.get(c)?.get(name).map(|_| ()))
            .is_some()
    }

    /// The inner class a bare `name(…)` constructs on the receiver of a
    /// lambda or an extension around it; `Some(None)` when one of unknown
    /// type may have it.
    fn inner_of_receiver(&self, at: Place<'_>, name: &str) -> Option<Option<String>> {
        if !self.nested.contains(name) {
            return None;
        }
        for r in self.lambda_receivers(at) {
            match r {
                LambdaReceiver::Of(Val {
                    ty: Named::Class(c),
                    ..
                }) => {
                    if let Some(p) = self.nested_in(&c, name) {
                        return Some(Some(p));
                    }
                }
                LambdaReceiver::Unknown => return Some(None),
                _ => {}
            }
        }
        match at.def.and_then(|_| self.this(at))?.ty {
            Named::Class(c) if c != at.around => self.nested_in(&c, name).map(Some),
            _ => None,
        }
    }

    /// The value `n` is bound to in `at`'s function, `Some(None)` for one
    /// whose declaration is not read.
    fn local(&self, at: Place<'_>, n: &str) -> Option<Option<usize>> {
        let s = self.scopes(at.file);
        let values = self.facts[at.file].kotlin.as_ref().map(|k| &k.values);
        let named = |keep: &dyn Fn(&KtValue) -> bool| {
            let values = values?;
            s.values
                .get(n)?
                .iter()
                .copied()
                .filter(|&i| keep(&values[i]))
                .min_by_key(|&i| values[i].end - values[i].start)
        };
        if let Some(i) = named(&|v| {
            v.kind == KtValueKind::Catch && v.start <= at.site && at.site < v.end
        }) {
            return Some(Some(i));
        }
        if let Some(b) = s.locals.binding_decl_at(n, at.site) {
            if b.param {
                // Its scope is the function's whole span, where its own
                // declaration comes first.
                let first = values.and_then(|values| {
                    s.values.get(n)?.iter().copied().find(|&i| {
                        values[i].kind == KtValueKind::Local
                            && b.start <= values[i].start
                            && values[i].start < b.end
                    })
                });
                return Some(first);
            }
            return Some(named(&|v| {
                v.kind == KtValueKind::Local && v.start <= b.decl && b.decl < v.end
            }));
        }
        // A constructor's parameter, in the class's own body.
        let class = at.def.map(|d| self.def((at.file, d)))?;
        (class.variant == DefVariant::Constructor)
            .then(|| {
                named(&|v| {
                    v.kind == KtValueKind::CtorParam && v.owner == class.qualified_name
                })
            })?
            .map(Some)
    }

    fn value_type(&self, at: At, depth: u32) -> Option<Val> {
        self.once(Read::Value(at), depth, || self.read_value(at, depth))
    }

    fn read_value(&self, at: At, depth: u32) -> Option<Val> {
        let v = self.value(at);
        let p = self.place(at.0, v.start, &v.owner, depth);
        if v.ty.is_empty() {
            return self.eval(p, &v.init);
        }
        // A function's parameter may be of its type parameter.
        let sig = self.signature(p);
        self.written(at.0, p.around, sig, &v.ty)
    }

    fn name(&self, at: Place<'_>, n: &str) -> Option<Val> {
        if let Some(local) = self.local(at, n) {
            return self.value_type((at.file, local?), at.depth);
        }
        for r in self.lambda_receivers(at) {
            if let LambdaReceiver::Of(v) = r
                && let Named::Class(c) = &v.ty
                && let Some(ps) = self.inherited(c, |c| self.properties.get(c)?.get(n))
            {
                return self.copies_type(ps, at.file, at.depth);
            }
        }
        let extended = at.def.and_then(|_| self.this(at));
        if let Some(Val {
            ty: Named::Class(c),
            ..
        }) = &extended
            && c != at.around
            && let Some(ps) = self.inherited(c, |c| self.properties.get(c)?.get(n))
        {
            return self.copies_type(ps, at.file, at.depth);
        }
        let mut up = Some(at.around).filter(|a| !a.is_empty());
        while let Some(c) = up {
            if let Some(ps) = self.inherited(c, |c| self.properties.get(c)?.get(n)) {
                return self.copies_type(ps, at.file, at.depth);
            }
            // A base outside the tree may have the property.
            if self.leaves_tree(c) {
                return None;
            }
            up = self.names.class_above(c);
        }
        if let Some(ps) = self.visible(at.file, n, &self.top_values) {
            return self.agreed(
                ps.iter()
                    .filter(|p| p.0 == at.file || !self.value(**p).private),
                |p| self.value_type(p, at.depth),
            );
        }
        if is_type_name(n) {
            return self.type_named(at, n);
        }
        self.imported_from_outside(at.file, n)
    }

    /// What a name imported from outside the tree is, by its package.
    fn imported_from_outside(&self, file: usize, n: &str) -> Option<Val> {
        let path = self.names.outside_path(self.facts[file].file, n)?;
        let (package, _) = path.rsplit_once('.')?;
        Val::of(Named::Outside(format!("{package}.*")))
    }

    /// The one type all of `found` have.
    fn agreed<'x>(
        &self,
        found: impl Iterator<Item = &'x At>,
        ty: impl Fn(At) -> Option<Val>,
    ) -> Option<Val> {
        let mut it = found.map(|&a| ty(a));
        let first = it.next()??;
        it.all(|v| v.as_ref() == Some(&first)).then_some(first)
    }

    /// The top-level declarations `n` names in `file`: an explicit import's,
    /// else the package's, else a star import's.
    fn visible<'m, K: std::borrow::Borrow<str> + std::hash::Hash + Eq>(
        &self,
        file: usize,
        n: &str,
        map: &'m HashMap<K, Vec<At>>,
    ) -> Option<&'m Vec<At>> {
        let names = self.names.files.get(&self.facts[file].file)?;
        if let Some(path) = names.singles.get(n) {
            return map.get(path.as_str());
        }
        std::iter::once(&names.package)
            .chain(&names.paths)
            .find_map(|p| map.get(crate::kotlin_scope::join(p, n).as_str()))
    }

    /// The first of `class` and what it inherits, nearest first, that
    /// `get` answers for.
    fn inherited<T>(&self, class: &str, get: impl Fn(&str) -> Option<T>) -> Option<T> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut level = vec![class.to_string()];
        while !level.is_empty() {
            let mut next = Vec::new();
            for c in level {
                if !seen.insert(c.clone()) {
                    continue;
                }
                if let Some(t) = get(&c) {
                    return Some(t);
                }
                for (file, bases) in self.names.classes.get(&c).into_iter().flatten() {
                    for b in bases {
                        if let Named::Class(p) = self.names.named(*file, &c, b) {
                            next.push(p);
                        }
                    }
                }
            }
            level = next;
        }
        None
    }

    /// Whether a base outside the tree may give `class` members.
    fn leaves_tree(&self, class: &str) -> bool {
        self.inherited(class, |c| {
            let left = self.names.classes.get(c)?.iter().any(|(file, bases)| {
                bases.iter().any(|b| {
                    matches!(
                        self.names.named(*file, c, b),
                        Named::Outside(_) | Named::Unknown
                    )
                })
            });
            left.then_some(())
        })
        .is_some()
    }

    /// The type of a property the copies of a class (one per platform)
    /// declare as `ps`: read in one of those files, that file's.
    fn copies_type(&self, ps: &[At], file: usize, depth: u32) -> Option<Val> {
        let here = ps.iter().any(|p| p.0 == file);
        self.agreed(ps.iter().filter(|p| !here || p.0 == file), |p| {
            self.value_type(p, depth)
        })
    }

    fn property(&self, v: &Val, n: &str, file: usize, depth: u32) -> Option<Val> {
        match &v.ty {
            Named::Class(c) => {
                if let Some(ps) = self.inherited(c, |c| self.properties.get(c)?.get(n)) {
                    return self.copies_type(ps, file, depth);
                }
                // `x.size` on a Java class is `x.getSize()`.
                let mut cs = n.chars();
                let getter = format!("get{}{}", cs.next()?.to_uppercase(), cs.as_str());
                let ms =
                    self.inherited(c, |c| self.members.get(c)?.get(getter.as_str()))?;
                self.agreed(
                    ms.iter().filter(|m| self.facts[m.0].language == "java"),
                    |m| self.returned(m, depth),
                )
            }
            Named::Outside(_) if v.plain && !self.extension_properties.contains(n) => {
                self.part_of(v)
            }
            _ => None,
        }
    }

    /// Something of a value of a type outside the tree: a type from the
    /// same package, as far as is known.
    fn part_of(&self, v: &Val) -> Option<Val> {
        let Named::Outside(p) = &v.ty else {
            return None;
        };
        let lower = p
            .split('.')
            .take_while(|s| s.starts_with(char::is_lowercase))
            .collect::<Vec<_>>()
            .join(".");
        Val::of(Named::Outside(format!("{lower}.*")))
    }

    /// What `m` returns: the type it writes, or its body's.
    fn returned(&self, m: At, depth: u32) -> Option<Val> {
        self.once(Read::Returned(m), depth, || self.read_returned(m, depth))
    }

    fn read_returned(&self, m: At, depth: u32) -> Option<Val> {
        let d = self.def(m);
        let f = &self.facts[m.0];
        let around = self.names.class_above(&d.qualified_name).unwrap_or("");
        let sig = d.signature_hint.as_str();
        if f.language == "java" {
            let ret = crate::type_hints::declared_return("java", d)?;
            if ret.len() == 1 {
                return None;
            }
            let mut v = self.written(m.0, around, "", ret)?;
            v.plain = !sig.contains('<');
            return Some(v);
        }
        if let Some(ret) = crate::type_hints::kotlin_return_text(sig) {
            return self.written(m.0, around, sig, ret);
        }
        let body = *self.scopes(m.0).bodies.get(&d.start_byte)?;
        let (_, site, e) = f.kotlin.as_ref()?.bodies.get(body)?;
        let at = self.place(m.0, *site, "", depth);
        // `fun port(n: Int) = apply { port = n }` hands back the instance.
        if let KtExpr::Call(c) = e
            && let KtExpr::Name(name) = &c.callee
            && matches!(c.args.as_slice(), [a] if a.value == KtExpr::Lambda)
            && cgg_core::stdlib::is_receiver_passthrough_method("kotlin", name)
            && self.bare_callees(at, name, c).is_empty()
        {
            return self.this(at);
        }
        self.eval(at, e)
    }

    /// The functions among `ms` that can take `c`'s arguments.
    fn fitting(&self, ms: &[At], c: &KtCall) -> Vec<At> {
        if c.open {
            return ms.to_vec();
        }
        let n = c.args.len() as u32;
        let lambda = c.args.last().is_some_and(|a| a.value == KtExpr::Lambda);
        ms.iter()
            .copied()
            .filter(|&m| {
                let sig = self.def(m).signature_hint.as_str();
                if lambda
                    && matches!(self.facts[m.0].language.as_str(), "java" | "groovy")
                    && crate::cross_file::ends_in_closure(sig)
                {
                    return false;
                }
                !crate::type_hints::rejects_arity(sig, n)
                    || crate::type_hints::override_inherits_defaults("kotlin", sig)
            })
            .collect()
    }

    /// The functions `c` can reach, of the nearest scope that has one.
    /// `None`: an outside or unread one may be nearer.
    fn callees(&self, at: Place<'_>, c: &KtCall) -> Vec<At> {
        match &c.callee {
            KtExpr::Name(f) => self.bare_callees(at, f, c),
            KtExpr::Member(base, f) => match self.eval(at, base) {
                Some(v) => self.member_callees(at, &v, f, c),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn member_callees(&self, at: Place<'_>, v: &Val, f: &str, c: &KtCall) -> Vec<At> {
        if let Named::Class(class) = &v.ty
            && let Some(ms) = self.inherited(class, |k| {
                let ms = self.fitting(self.members.get(k)?.get(f)?, c);
                (!ms.is_empty()).then_some(ms)
            })
        {
            return ms;
        }
        self.extensions_on(at, v, f, c)
    }

    /// The extensions `f` in scope that a value of type `v` surely takes;
    /// none when another might.
    fn extensions_on(&self, at: Place<'_>, v: &Val, f: &str, c: &KtCall) -> Vec<At> {
        let Some(all) = self.extensions.get(f) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for m in self.fitting(all, c) {
            if !self.extension_visible(at.file, m) {
                continue;
            }
            match self.extension_takes(m, &v.ty) {
                Some(true) => out.push(m),
                Some(false) => {}
                None => return Vec::new(),
            }
        }
        out
    }

    fn extension_visible(&self, file: usize, m: At) -> bool {
        let d = self.def(m);
        if m.0 == file {
            return true;
        }
        if d.vis == Vis::Private {
            return false;
        }
        let Some(names) = self.names.files.get(&self.facts[file].file) else {
            return false;
        };
        let package = self.names.files.get(&self.facts[m.0].file);
        names.singles.get(d.simple_name.as_str()) == Some(&d.qualified_name)
            || package.is_some_and(|p| {
                crate::kotlin_scope::join(&p.package, &d.simple_name) == d.qualified_name
                    && (p.package == names.package || names.paths.contains(&p.package))
            })
    }

    /// Whether the extension `m` takes a value of type `ty`.
    fn extension_takes(&self, m: At, ty: &Named) -> Option<bool> {
        use crate::kotlin_scope::Takes;
        let d = self.def(m);
        match self.names.takes(
            &d.signature_hint,
            &d.simple_name,
            &d.qualified_name,
            self.facts[m.0].file,
            ty,
        ) {
            Takes::Exactly | Takes::Supertype => Some(true),
            Takes::Never => Some(false),
            Takes::Maybe => None,
        }
    }

    fn bare_callees(&self, at: Place<'_>, f: &str, c: &KtCall) -> Vec<At> {
        // A function local to the one around.
        let local: Vec<At> = self
            .scopes(at.file)
            .local_functions
            .get(f)
            .into_iter()
            .flatten()
            .filter(|(s, e, _)| *s <= at.site && at.site < *e)
            .map(|&(.., i)| (at.file, i))
            .collect();
        if !local.is_empty() {
            return local;
        }
        for r in self.lambda_receivers(at) {
            if let LambdaReceiver::Of(v) = r {
                let ms = self.member_callees(at, &v, f, c);
                if !ms.is_empty() {
                    return ms;
                }
            }
        }
        if at.def.is_some()
            && let Some(v) = self.this(at)
            && v.ty != Named::Class(at.around.to_string())
        {
            let ms = self.member_callees(at, &v, f, c);
            if !ms.is_empty() {
                return ms;
            }
        }
        let mut up = Some(at.around).filter(|a| !a.is_empty());
        while let Some(class) = up {
            let v = Val {
                ty: Named::Class(class.to_string()),
                plain: false,
            };
            let ms = self.member_callees(at, &v, f, c);
            if !ms.is_empty() {
                return ms;
            }
            up = self.names.class_above(class);
        }
        let Some(tops) = self.visible(at.file, f, &self.functions) else {
            return Vec::new();
        };
        let mut ms = self.fitting(tops, c);
        ms.retain(|&m| m.0 == at.file || self.def(m).vis != Vis::Private);
        ms
    }

    fn call(&self, at: Place<'_>, c: &KtCall) -> Option<Val> {
        let ms = match &c.callee {
            KtExpr::Name(f) => {
                if self.local(at, f).is_some() {
                    return None;
                }
                let ms = self.bare_callees(at, f, c);
                if ms.is_empty() {
                    if is_type_name(f) {
                        let mut v = match self.inner_of_receiver(at, f) {
                            Some(Some(p)) => Val::of(Named::Class(p))?,
                            // One that is imported or of the package is.
                            Some(None) => self
                                .type_named(at, f)
                                .filter(|v| !matches!(v.ty, Named::Std(_)))?,
                            None => self.type_named(at, f)?,
                        };
                        v.plain = !c.open && self.harmless(at, &c.args);
                        return Some(v);
                    }
                    // A name the tree declares may be meant after all.
                    return (!c.open && self.harmless(at, &c.args))
                        .then(|| self.imported_from_outside(at.file, f))
                        .flatten();
                }
                ms
            }
            KtExpr::Member(base, f) => {
                if let Some(path) = dotted(&c.callee)
                    && is_type_name(&path)
                    && let Some(mut v) = self.path_named(at, &path)
                {
                    v.plain = !c.open && self.harmless(at, &c.args);
                    return Some(v);
                }
                let v = self.eval(at, base)?;
                let ms = self.member_callees(at, &v, f, c);
                if is_type_name(f)
                    && let Named::Class(class) = &v.ty
                    && let Some(p) = self.nested_in(class, f)
                {
                    // A function of the name may be meant.
                    return ms.is_empty().then_some(Val {
                        ty: Named::Class(p),
                        plain: !c.open && self.harmless(at, &c.args),
                    });
                }
                if ms.is_empty() {
                    return self.outside_member(at, &v, f, c);
                }
                ms
            }
            _ => return None,
        };
        self.agreed(ms.iter(), |m| self.returned(m, at.depth))
    }

    /// What a member of `v` the tree does not declare returns.
    fn outside_member(&self, at: Place<'_>, v: &Val, f: &str, c: &KtCall) -> Option<Val> {
        // An extension of the tree that might be meant.
        let named = self.extensions.get(f).is_some_and(|all| {
            all.iter().any(|&m| {
                self.extension_visible(at.file, m)
                    && self.extension_takes(m, &v.ty) != Some(false)
            })
        });
        if named {
            return None;
        }
        if cgg_core::stdlib::is_receiver_passthrough_method("kotlin", f) {
            return Some(v.clone());
        }
        match &v.ty {
            Named::Outside(_) if f == "toString" && c.args.is_empty() => {
                Val::std("String")
            }
            // An extension of the tree this file is not seen to import may
            // be the callee after all.
            Named::Outside(_) => (v.plain
                && !c.open
                && !self.extensions.contains_key(f)
                && self.harmless(at, &c.args))
            .then(|| self.part_of(v))
            .flatten(),
            Named::Std(t) if cgg_core::stdlib::kotlin_value_type(t) => match f {
                "toString" => Val::std("String"),
                "unaryMinus" | "unaryPlus" => Some(v.clone()),
                "plus" if t == "String" => Some(v.clone()),
                "plus" | "minus" | "times" | "div" | "rem" => {
                    let [arg] = c.args.as_slice() else {
                        return None;
                    };
                    let other = self.eval(at, &arg.value)?;
                    (other == *v
                        && matches!(t.as_str(), "Int" | "Long" | "Float" | "Double"))
                    .then_some(other)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether nothing passed could be a value of the tree, which the
    /// callee might hand back.
    fn harmless(&self, at: Place<'_>, args: &[KtArg]) -> bool {
        args.iter().all(|a| match self.eval(at, &a.value) {
            Some(v) => match &v.ty {
                Named::Std(t) => cgg_core::stdlib::kotlin_value_type(t) && v.plain,
                Named::Outside(_) => v.plain,
                _ => false,
            },
            None => false,
        })
    }

    /// The lambdas around `at` within its function, innermost first.
    fn lambdas_around(&self, at: Place<'_>) -> Vec<&'a KtLambda> {
        let Some(k) = self.facts[at.file].kotlin.as_ref() else {
            return Vec::new();
        };
        let from = at
            .def
            .map_or(0, |d| self.facts[at.file].definitions[d].start_byte);
        let s = &self.scopes(at.file).lambdas;
        let end = s.partition_point(|&i| k.lambdas[i].start < at.site);
        let start = s[..end].partition_point(|&i| k.lambdas[i].start < from);
        s[start..end]
            .iter()
            .rev()
            .map(|&i| &k.lambdas[i])
            .filter(|l| at.site < l.end)
            .collect()
    }

    fn lambda_receivers(&self, at: Place<'_>) -> Vec<LambdaReceiver> {
        let Some(at) = at.deeper() else {
            return Vec::new();
        };
        self.lambdas_around(at)
            .into_iter()
            .map(|l| self.lambda_receiver(at, l))
            .collect()
    }

    /// The nearest lambda's receiver, past those that have none.
    fn lambda_around(&self, at: Place<'_>) -> Option<LambdaReceiver> {
        self.lambda_receivers(at)
            .into_iter()
            .find(|r| *r != LambdaReceiver::None)
    }

    /// The receiver `l` runs against: its call's own for `run` and `apply`,
    /// else what the function it is passed to declares.
    fn lambda_receiver(&self, at: Place<'_>, l: &KtLambda) -> LambdaReceiver {
        use LambdaReceiver as R;
        let known = |v: Option<Val>| v.map_or(R::Unknown, R::Of);
        let Some(at) = (Place {
            site: l.start,
            ..at
        })
        .deeper() else {
            return R::Unknown;
        };
        let ms = self.callees(at, &l.call);
        if ms.is_empty() {
            return match &l.call.callee {
                KtExpr::Member(base, f)
                    if cgg_core::stdlib::KOTLIN_RECEIVER_SCOPE_EXTENSIONS
                        .contains(&f.as_str()) =>
                {
                    known(self.eval(at, base))
                }
                KtExpr::Name(f)
                    if cgg_core::stdlib::KOTLIN_RECEIVER_SCOPE_FUNCTIONS
                        .contains(&f.as_str()) =>
                {
                    known(l.call.args.first().and_then(|a| self.eval(at, &a.value)))
                }
                KtExpr::Member(_, f)
                    if cgg_core::stdlib::KOTLIN_PLAIN_LAMBDA_FUNCTIONS
                        .contains(&f.as_str()) =>
                {
                    R::None
                }
                _ => R::Unknown,
            };
        }
        let mut found: Option<R> = None;
        for m in ms {
            let r = self.declared_receiver(m, l).unwrap_or(R::Unknown);
            if found.as_ref().is_some_and(|f| *f != r) {
                return R::Unknown;
            }
            found = Some(r);
        }
        found.unwrap_or(R::Unknown)
    }

    /// The receiver of the function type of `m`'s parameter `l` is passed
    /// for.
    fn declared_receiver(&self, m: At, l: &KtLambda) -> Option<LambdaReceiver> {
        let d = self.def(m);
        if self.facts[m.0].language != "kotlin" {
            return None;
        }
        let sig = d.signature_hint.as_str();
        let params = crate::type_hints::kotlin_params(sig)?;
        let label = l.call.args.get(l.slot as usize).map_or("", |a| &a.label);
        let (_, ty) = if l.trailing {
            params.last()?
        } else if !label.is_empty() {
            params.iter().find(|(n, _)| *n == label)?
        } else {
            params.get(l.slot as usize)?
        };
        let mut ty = ty.trim().trim_end_matches('?').trim();
        // `(T.() -> R)?`
        while let Some(inner) = ty
            .strip_prefix('(')
            .and_then(|t| t.strip_suffix(')'))
            .filter(|t| t.contains("->"))
        {
            ty = inner.trim();
        }
        loop {
            let rest = ty.trim_start();
            ty = if let Some(r) = rest.strip_prefix("suspend ") {
                r
            } else if rest.starts_with('@') {
                rest.split_once(' ')?.1
            } else {
                ty = rest;
                break;
            };
        }
        // A parameter that is no function type takes what an alias or an
        // interface says.
        ty.contains("->").then_some(())?;
        let head = &ty[..ty.find('(')?];
        let Some(recv) = head.trim_end().strip_suffix('.') else {
            return head.trim().is_empty().then_some(LambdaReceiver::None);
        };
        let around = self.names.class_above(&d.qualified_name).unwrap_or("");
        self.written(m.0, around, sig, recv).map(LambdaReceiver::Of)
    }
}

/// `a.b.C` as text, when the expression is only names.
fn dotted(e: &KtExpr) -> Option<String> {
    match e {
        KtExpr::Name(n) => Some(n.clone()),
        KtExpr::Member(b, n) => Some(format!("{}.{n}", dotted(b)?)),
        _ => None,
    }
}

/// An argument, as the overloads are weighed by it.
struct Arg<'x> {
    label: &'x str,
    ty: ArgType,
}

#[derive(Debug, PartialEq)]
enum ArgType {
    Of(Named),
    Function,
    Unknown,
}

/// How an overload takes a call's arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fits {
    Never,
    Maybe,
    /// Each is of the parameter's own type.
    Exactly,
}

/// What was read for one reference.
enum Found {
    /// Its receiver is a value of a class of the tree.
    Receiver(String),
    /// Its receiver is outside the tree.
    Outside(String),
    /// It is an extension's bare call, on a lambda's receiver, which is
    /// outside the tree.
    OnOutside(String),
    /// It is a bare call no lambda around it can answer.
    Settled,
    /// A check may have narrowed its receiver.
    Narrowed,
    /// It is a bare call of a property of a function type.
    CallsValue,
    /// Its arguments rule out these overloads.
    Rejected(Vec<(cgg_core::ids::FileId, u32)>),
}

/// Type the receivers of `all_facts`' Kotlin calls. Runs before type
/// propagation, which leaves what is typed here alone.
pub fn settle(all_facts: &mut [FileFacts]) {
    if !all_facts.iter().any(|f| f.kotlin.is_some()) {
        return;
    }
    let names = KotlinNames::build(all_facts);
    let declared = Declared::build(all_facts, &names);
    let found: Vec<Vec<(usize, Found)>> = (0..all_facts.len())
        .into_par_iter()
        .map(|fi| {
            let types = Types {
                declared: &declared,
                read: RefCell::default(),
            };
            types.of_file(fi)
        })
        .collect();
    drop(declared);
    for (f, found) in all_facts.iter_mut().zip(found) {
        for (i, what) in found {
            let r = &mut f.references[i];
            match what {
                Found::Receiver(ty) => {
                    let written = std::mem::replace(&mut r.receiver_hint, ty);
                    r.typed_receiver = true;
                    r.implicit_receiver = false;
                    r.dot_call = false;
                    f.written_receivers
                        .push((r.site_byte, r.name.clone(), written));
                }
                Found::Outside(ty) => {
                    r.kotlin.get_or_insert_default().outside = Some(ty);
                }
                Found::OnOutside(ty) => {
                    let name = ty.rsplit('.').next().unwrap_or(&ty).to_string();
                    let written = std::mem::replace(&mut r.receiver_hint, name);
                    r.typed_receiver = true;
                    r.implicit_receiver = false;
                    r.dot_call = false;
                    f.written_receivers
                        .push((r.site_byte, r.name.clone(), written));
                    r.kotlin.get_or_insert_default().outside = Some(ty);
                }
                Found::Settled => r.loose_self = false,
                Found::CallsValue => {
                    r.kotlin.get_or_insert_default().calls_value = true;
                }
                Found::Rejected(of) => r.kotlin.get_or_insert_default().rejected = of,
                Found::Narrowed => r.kotlin.get_or_insert_default().narrowed = true,
            }
        }
    }
}

impl Types<'_, '_> {
    fn of_file(&self, fi: usize) -> Vec<(usize, Found)> {
        let f = &self.facts[fi];
        if f.kotlin.is_none() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (i, r) in f.references.iter().enumerate() {
            if let Some(site) = &r.kotlin
                && !site.args.is_empty()
                && self.overloaded.contains(r.name.as_str())
            {
                let rejected = self.rejected(fi, r, site);
                if !rejected.is_empty() {
                    out.push((i, Found::Rejected(rejected)));
                }
            }
            // `x.Inner(…).f()`: the plugin read `x.Inner` as a path.
            if r.typed_receiver
                && let Some((x, inner)) = r.receiver_hint.rsplit_once('.')
                && x.starts_with(char::is_lowercase)
                && self.nested.contains(inner)
                && let Some(site) = &r.kotlin
                && matches!(site.receiver, KtExpr::Call(_))
                && let Some(Named::Class(c)) = self
                    .eval(self.place(fi, r.site_byte, "", DEPTH), &site.receiver)
                    .map(|v| v.ty)
            {
                out.push((i, Found::Receiver(c)));
                continue;
            }
            // `Result.success(1)`, `Pair(1, 2).f()`: Kotlin's own class, not
            // one of the name in a package this file does not open.
            if self.names.default_named.contains(&r.receiver_hint) {
                let at = self.place(fi, r.site_byte, "", DEPTH);
                let id = self.facts[fi].file;
                let ty = match self.local(at, &r.receiver_hint) {
                    None => self.names.named(id, at.around, &r.receiver_hint),
                    Some(_) => Named::Unknown,
                };
                match ty {
                    Named::Std(t) => {
                        out.push((i, Found::Outside(format!("kotlin.{t}"))));
                        continue;
                    }
                    Named::Outside(p) => {
                        out.push((i, Found::Outside(p)));
                        continue;
                    }
                    Named::Class(_) | Named::Unknown => {}
                }
            }
            if r.typed_receiver || r.receiver_hint == cgg_core::VALUE_REF_HINT {
                continue;
            }
            let bare = r.receiver_hint.is_empty() && !r.dot_call;
            if bare || r.implicit_receiver {
                let found = r.loose_self.then(|| self.in_lambda(fi, r)).flatten();
                let on_receiver =
                    matches!(found, Some(Found::Receiver(_) | Found::OnOutside(_)));
                if bare
                    && !on_receiver
                    && self.callable_values.contains(r.name.as_str())
                    && self.calls_value(fi, r, r.loose_self && found.is_none())
                {
                    out.push((i, Found::CallsValue));
                } else if let Some(found) = found {
                    out.push((i, found));
                }
                continue;
            }
            let Some(site) = &r.kotlin else { continue };
            let at = self.place(fi, r.site_byte, "", DEPTH);
            // `this.hook()`: a member, a property that holds it included.
            if matches!(site.receiver, KtExpr::This(_))
                && self.callable_values.contains(r.name.as_str())
                && let Some(Named::Class(c)) = self.eval(at, &site.receiver).map(|v| v.ty)
                && self.member_value(&c, &r.name, c == at.around) == Some(true)
            {
                out.push((i, Found::CallsValue));
                continue;
            }
            if self.narrowed(at, &site.receiver) {
                out.push((i, Found::Narrowed));
                continue;
            }
            if let Some(path) = dotted(&site.receiver)
                && let Some(class) = self.companion_class(at, &path)
            {
                out.push((i, Found::Receiver(class)));
                continue;
            }
            // `x.Inner(…)`, where a base of `x`'s class declares `Inner`.
            if self.nested.contains(r.name.as_str())
                && let Some(Named::Class(c)) = self.eval(at, &site.receiver).map(|v| v.ty)
                && let Some(p) = self.nested_in(&c, &r.name)
                && let Some((owner, _)) = p.rsplit_once('.')
                && owner != c
                && self
                    .inherited(&c, |k| {
                        self.members.get(k)?.get(r.name.as_str()).map(|_| ())
                    })
                    .is_none()
            {
                out.push((i, Found::Receiver(owner.to_string())));
                continue;
            }
            if !self.worth_reading(fi, r, &site.receiver) {
                continue;
            }
            match self.eval(at, &site.receiver).map(|v| v.ty) {
                Some(Named::Class(c)) => out.push((i, Found::Receiver(c))),
                Some(Named::Std(t)) => {
                    out.push((i, Found::Outside(format!("kotlin.{t}"))));
                }
                Some(Named::Outside(p)) => out.push((i, Found::Outside(p))),
                Some(Named::Unknown) | None => {}
            }
        }
        out
    }

    /// The overloads of the function `r` calls that its arguments rule out.
    fn rejected(
        &self,
        fi: usize,
        r: &cgg_core::RefRecord,
        site: &cgg_core::kotlin::KtSite,
    ) -> Vec<(cgg_core::ids::FileId, u32)> {
        let at = self.place(fi, r.site_byte, "", DEPTH);
        let bare = r.receiver_hint.is_empty() && !r.dot_call || r.implicit_receiver;
        if bare && self.local(at, &r.name).is_some()
            || !bare && self.narrowed(at, &site.receiver)
        {
            return Vec::new();
        }
        let name = r.name.clone();
        let call = KtCall {
            callee: if bare {
                KtExpr::Name(name)
            } else {
                KtExpr::Member(std::sync::Arc::new(site.receiver.clone()), name)
            },
            args: site.args.clone(),
            open: r.arity.is_none(),
        };
        let ms = self.callees(at, &call);
        if ms.len() < 2 {
            return Vec::new();
        }
        let args: Vec<Arg> = site.args.iter().map(|a| self.argument(at, a)).collect();
        let fits: Vec<Fits> = ms.iter().map(|&m| self.overload_fits(m, &args)).collect();
        // The one declared for these very types is the most specific.
        let best = if fits.contains(&Fits::Exactly) {
            Fits::Exactly
        } else {
            Fits::Maybe
        };
        if !fits.contains(&best) {
            return Vec::new();
        }
        ms.iter()
            .zip(&fits)
            .filter(|(_, f)| **f < best)
            .map(|(&m, _)| (self.facts[m.0].file, self.def(m).start_byte))
            .collect()
    }

    fn argument<'x>(&self, at: Place<'_>, a: &'x KtArg) -> Arg<'x> {
        let ty = match &a.value {
            KtExpr::Lambda => ArgType::Function,
            e if self.narrowed(at, e) => ArgType::Unknown,
            e => match self.eval(at, e) {
                Some(v) => ArgType::Of(v.ty),
                None if self.is_function(at, e) => ArgType::Function,
                None => ArgType::Unknown,
            },
        };
        Arg {
            label: &a.label,
            ty,
        }
    }

    /// Whether `e` names a value given a lambda, or of a function type.
    fn is_function(&self, at: Place<'_>, e: &KtExpr) -> bool {
        let KtExpr::Name(n) = e else {
            return false;
        };
        let Some(Some(i)) = self.local(at, n) else {
            return false;
        };
        let v = self.value((at.file, i));
        v.ty.contains("->") || v.init == KtExpr::Lambda
    }

    /// How the overload `m` takes `args`.
    fn overload_fits(&self, m: At, args: &[Arg<'_>]) -> Fits {
        use crate::kotlin_scope::Takes;
        let d = self.def(m);
        let sig = d.signature_hint.as_str();
        let types;
        let params = match self.facts[m.0].language.as_str() {
            "kotlin" => crate::type_hints::kotlin_params(sig),
            _ => {
                types = crate::type_hints::declared_param_types(sig);
                types
                    .as_ref()
                    .map(|types| types.iter().map(|t| ("", t.as_str())).collect())
            }
        };
        let open = sig.contains("vararg ") || sig.contains("...");
        let Some(params) = params.filter(|_| !open) else {
            return Fits::Maybe;
        };
        let around = self.names.class_above(&d.qualified_name).unwrap_or("");
        let mut fits = if params.len() == args.len() {
            Fits::Exactly
        } else {
            Fits::Maybe
        };
        for (i, a) in args.iter().enumerate() {
            let param = if a.label.is_empty() {
                // A lambda after the parentheses is the last parameter's.
                if i + 1 == args.len() && a.ty == ArgType::Function {
                    params
                        .get(i)
                        .filter(|p| p.1.contains("->"))
                        .or(params.last())
                } else {
                    params.get(i)
                }
            } else {
                params.iter().find(|(n, _)| *n == a.label)
            };
            let Some((_, want)) = param else {
                return Fits::Maybe;
            };
            let takes = if want.contains("->") {
                match &a.ty {
                    ArgType::Function => Takes::Exactly,
                    ArgType::Of(Named::Std(t))
                        if cgg_core::stdlib::kotlin_value_type(t) =>
                    {
                        Takes::Never
                    }
                    _ => Takes::Maybe,
                }
            } else {
                let want = self.written(m.0, around, sig, want).map(|v| v.ty);
                match (&want, &a.ty) {
                    (None, _) | (_, ArgType::Unknown) => Takes::Maybe,
                    (Some(Named::Std(w)), ArgType::Function)
                        if cgg_core::stdlib::kotlin_value_type(w) =>
                    {
                        Takes::Never
                    }
                    (_, ArgType::Function) => Takes::Maybe,
                    // `f(1)` takes a `Long` too.
                    (Some(Named::Std(w)), ArgType::Of(Named::Std(t)))
                        if t == "Int"
                            && matches!(w.as_str(), "Long" | "Short" | "Byte") =>
                    {
                        Takes::Maybe
                    }
                    (Some(want), ArgType::Of(t)) => self.names.takes_type(want, t),
                }
            };
            match takes {
                Takes::Never => return Fits::Never,
                Takes::Exactly => {}
                Takes::Supertype | Takes::Maybe => fits = Fits::Maybe,
            }
        }
        fits
    }

    /// Whether a check written before `at` in its function is of `e`.
    fn narrowed(&self, at: Place<'_>, e: &KtExpr) -> bool {
        let Some(k) = self.facts[at.file].kotlin.as_ref() else {
            return false;
        };
        let from = at
            .def
            .map_or(0, |d| self.facts[at.file].definitions[d].start_byte);
        let start = k.narrowed.partition_point(|(b, _)| *b < from);
        k.narrowed[start..]
            .iter()
            .take_while(|(b, _)| *b < at.site + 1)
            .any(|(_, n)| n == e)
    }

    /// The class whose named companion `path` is.
    fn companion_class(&self, at: Place<'_>, path: &str) -> Option<String> {
        if !is_type_name(path) {
            return None;
        }
        let id = self.facts[at.file].file;
        let p = self.names.path_of(id, at.around, path)?;
        self.names.companion_class(&p).map(str::to_string)
    }

    /// Whether type propagation cannot type the receiver itself: a name
    /// with a written type is left to it, and one that names a class.
    fn worth_reading(&self, fi: usize, r: &cgg_core::RefRecord, e: &KtExpr) -> bool {
        match e {
            KtExpr::Unknown | KtExpr::Lambda | KtExpr::Typed(_) | KtExpr::This(_) => {
                false
            }
            KtExpr::Name(n) => {
                if is_type_name(n) {
                    return false;
                }
                let at = self.place(fi, r.site_byte, "", 1);
                let v = match self.local(at, n) {
                    Some(None) => return false,
                    Some(Some(i)) => Some((fi, i)),
                    None => {
                        let mut up = Some(at.around).filter(|a| !a.is_empty());
                        std::iter::from_fn(|| {
                            let c = up?;
                            up = self.names.class_above(c);
                            Some(c)
                        })
                        .find_map(|c| {
                            self.inherited(c, |c| self.properties.get(c)?.get(n.as_str()))
                        })
                        .and_then(|ps| ps.iter().find(|p| p.0 == fi).or(ps.first()))
                        .copied()
                    }
                };
                v.is_none_or(|v| {
                    // A type written by the name of one some class nests:
                    // which it is takes the scopes around it.
                    let ty = self.value(v).ty.split(['<', '?', ' ']).next();
                    let ty = ty.and_then(|t| t.rsplit('.').next());
                    if ty.is_some_and(|t| self.nested.contains(t)) {
                        return true;
                    }
                    let constructed = matches!(&self.value(v).init,
                        KtExpr::Call(c) if matches!(&c.callee,
                            KtExpr::Name(f) if is_type_name(f)
                                && !self.names.default_named.contains(f)));
                    v.0 != fi || self.value(v).ty.is_empty() && !constructed
                })
            }
            // `a.b.C.f()`, `Foo.f()`: a path.
            _ => !dotted(e).is_some_and(|p| is_type_name(&p)),
        }
    }

    /// Whether the bare call `r` calls a property (or, in the class's own
    /// body, a constructor parameter) of a function type: the nearest scope
    /// that has the name has it as one. `open`: a lambda around the call
    /// may run against a receiver not known.
    fn calls_value(&self, fi: usize, r: &cgg_core::RefRecord, open: bool) -> bool {
        let name = r.name.as_str();
        let at = self.place(fi, r.site_byte, "", DEPTH);
        if let Some(local) = self.local(at, name) {
            return local.is_some_and(|i| {
                let v = self.value((fi, i));
                v.kind == KtValueKind::CtorParam && self.holds_function((fi, i))
            });
        }
        let nearer = self.scopes(fi).local_functions.get(name);
        if nearer
            .into_iter()
            .flatten()
            .any(|(s, e, _)| *s <= r.site_byte && r.site_byte < *e)
        {
            return false;
        }
        // An object expression's supertypes are not read here.
        let id = self.facts[fi].file;
        let expression = at.def.is_some_and(|d| {
            let start = self.def((fi, d)).start_byte;
            self.names.expression_bases.contains_key(&(id, start))
        });
        if (open || expression)
            && (self.method_names.contains(name) || self.extensions.contains_key(name))
        {
            return false;
        }
        let extended = match at.def.and_then(|_| self.this(at)).map(|v| v.ty) {
            Some(Named::Class(c)) if c != at.around => Some(c),
            _ => None,
        };
        let mut up = extended.as_deref().or(Some(at.around));
        let mut on_receiver = extended.is_some();
        while let Some(c) = up.filter(|c| !c.is_empty()) {
            let found = self.member_value(c, name, !on_receiver);
            if let Some(found) = found {
                return found;
            }
            up = if std::mem::take(&mut on_receiver) {
                Some(at.around)
            } else if self.inner.contains(c) {
                self.names.class_above(c)
            } else {
                // Of what is around it a class that is not `inner` sees
                // companions only.
                None
            };
        }
        false
    }

    /// Whether what `class` has as `name`, itself or from a base, is a
    /// property of a function type. `None`: it has nothing of the name.
    /// `own`: the class's private members are in scope.
    fn member_value(&self, class: &str, name: &str, own: bool) -> Option<bool> {
        self.inherited(class, |k| {
            let method = self.members.get(k).is_some_and(|m| m.contains_key(name));
            let values = self.properties.get(k).and_then(|p| p.get(name));
            (method || values.is_some()).then(|| {
                !method
                    && values.is_some_and(|vs| {
                        vs.iter().all(|&v| {
                            (k == class && own || !self.value(v).private)
                                && self.holds_function(v)
                        })
                    })
            })
        })
    }

    /// Whether the value at `at` is declared of a function type, or given
    /// a lambda.
    fn holds_function(&self, at: At) -> bool {
        let v = self.value(at);
        if v.ty.is_empty() {
            return v.init == KtExpr::Lambda;
        }
        is_function_type(&v.ty) || {
            let id = self.facts[at.0].file;
            self.names
                .path_of(id, &v.owner, v.ty.trim())
                .and_then(|p| self.names.aliases.get(&p))
                .is_some_and(|(_, target)| is_function_alias(target))
        }
    }

    /// A bare call inside lambdas: whose member or extension it is.
    fn in_lambda(&self, fi: usize, r: &cgg_core::RefRecord) -> Option<Found> {
        let at = self.place(fi, r.site_byte, "", DEPTH);
        if self.local(at, &r.name).is_some() {
            return None;
        }
        let args = r.kotlin.as_ref().map_or(&[][..], |k| &k.args);
        let call = KtCall {
            callee: KtExpr::Name(r.name.clone()),
            args: args.to_vec(),
            open: r.arity.is_none(),
        };
        let mut settled = true;
        for l in self.lambda_receivers(at) {
            match l {
                LambdaReceiver::None => {}
                LambdaReceiver::Unknown => return None,
                LambdaReceiver::Of(v) => {
                    if !self.member_callees(at, &v, &r.name, &call).is_empty() {
                        return match v.ty {
                            Named::Class(c) => Some(Found::Receiver(c)),
                            Named::Std(t) => {
                                Some(Found::OnOutside(format!("kotlin.{t}")))
                            }
                            Named::Outside(p) => Some(Found::OnOutside(p)),
                            Named::Unknown => None,
                        };
                    }
                    settled &= match &v.ty {
                        Named::Class(c) => !self.leaves_tree(c),
                        _ => false,
                    };
                }
            }
        }
        settled.then_some(Found::Settled)
    }
}
