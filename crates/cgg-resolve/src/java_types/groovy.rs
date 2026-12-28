//! What Groovy adds to the reading of Java: properties, closures with an
//! `it`, what the GDK gives collections, `x.with { … }`, method pointers.
//!
//! A Groovy variable declares less than it holds: a call may name a method
//! only a subclass has, or one a category, an extension or a metaclass adds.
//! So a member the declared type lacks leaves the call as it was, and a value
//! is said to be from outside the tree only where no class of the tree could
//! be behind it.

use super::library::{self, Kind, gives_own, kind};
use super::{
    Args, Called, Class, Eval, Fun, Nest, Slot, Ty, World, args_of, argument,
    object_method, outside, package_of, plain,
};
use cgg_core::java::{JavaBinding, JavaExpr, JavaFacts, NONE};
use cgg_core::stdlib::hands_out_held;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// What of the tree only Groovy files read.
#[derive(Default)]
pub(super) struct Tree<'a> {
    /// The names of Groovy files that declare no class of their name.
    pub(super) lost: HashSet<&'a str>,
    /// Classes used as a category or a mixin.
    pub(super) lent: HashSet<&'a str>,
    /// Method → the outside types the classes that have it inherit from.
    beyond: HashMap<&'a str, HashSet<String>>,
    /// Method → what it may be called on besides its own class: `None` for
    /// anything (a category's or a mixin's), or the type of the first
    /// parameter of a static method, with how many it has.
    extensions: HashMap<&'a str, HashSet<(Option<&'a str>, usize)>>,
}

/// What is read while the type of a variable is assumed, to be read again
/// where the assumption does not hold.
#[derive(Default)]
pub(super) struct Assumed {
    open: u32,
    /// Expressions and, with `true`, variables.
    since: Vec<(u32, bool)>,
    forgotten: usize,
}

impl Assumed {
    pub(super) fn read(&mut self, i: u32, local: bool) {
        if self.open > 0 {
            self.since.push((i, local));
        }
    }

    fn start(&mut self) -> usize {
        if self.open == 0 {
            self.since.clear();
        }
        self.open += 1;
        self.since.len()
    }

    /// Reading again has its limit in a file.
    fn may_assume(&self) -> bool {
        self.forgotten < 100_000
    }
}

impl<'a> Tree<'a> {
    pub(super) fn implement(&mut self, classes: &[Class<'a>]) {
        for c in classes {
            for b in &c.beyond {
                let Ty::Outside(p, _) = b else { continue };
                for (k, _) in &c.order {
                    for name in classes[*k].methods.keys() {
                        self.beyond.entry(name).or_default().insert(p.to_string());
                    }
                }
            }
        }
    }
}

/// The spans of a file's closures; none where no closure has a delegate.
pub(super) fn closures(java: &JavaFacts) -> Nest {
    if !java.groovy || java.lambdas.iter().all(|l| l.delegate == NONE) {
        return Nest::default();
    }
    let spans = java.lambdas.iter().enumerate();
    Nest::build(
        spans
            .map(|(i, l)| (l.start_byte, l.end_byte, i as u32))
            .collect(),
    )
}

/// The path of a class every Groovy file knows by its name.
pub(super) fn default_import<'a>(name: &str) -> Option<Cow<'a, str>> {
    let path = cgg_core::stdlib::groovy_default_import(name)?;
    Some(Cow::Owned(path))
}

pub(super) fn list<'a>(of: Ty<'a>) -> Ty<'a> {
    Ty::Outside(Cow::Borrowed("java.util.List"), args_of(vec![of]))
}

pub(super) fn map<'a>(k: Ty<'a>, v: Ty<'a>) -> Ty<'a> {
    Ty::Outside(Cow::Borrowed("java.util.Map"), args_of(vec![k, v]))
}

pub(super) fn entry<'a>(args: &Args<'a>) -> Ty<'a> {
    let of = vec![argument(args, 0), argument(args, 1)];
    Ty::Outside(Cow::Borrowed("java.util.Map.Entry"), args_of(of))
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

/// Whether a value declared as the outside type `p` may be of a class that
/// inherits from the outside type `base`.
fn may_be(p: &str, base: &str) -> bool {
    if p == base {
        return true;
    }
    if gives_own(p) {
        return false;
    }
    let raised = |t: &str| t.ends_with("Exception") || t.ends_with("Error");
    if raised(base) && (raised(p) || p.ends_with("Throwable")) {
        return true;
    }
    let jdk = |t: &str| t.starts_with("java.") || t.starts_with("javax.");
    // Two types of one library, or of the JDK, may be kin.
    let mut a = p.split('.').take(2);
    let mut b = base.split('.').take(2);
    match (jdk(p), jdk(base)) {
        (false, false) => a.next() == b.next() && a.next() == b.next(),
        (true, true) => a.eq(b) && kind(p).is_none_or(|k| kind(base) == Some(k)),
        _ => false,
    }
}

impl<'a> World<'a> {
    /// Finds the methods that may be called on objects of other types.
    pub(super) fn find_extensions(&mut self) {
        let mut out: HashMap<&'a str, HashSet<(Option<&'a str>, usize)>> = HashMap::new();
        for c in &self.classes {
            let lent = self.groovy.lent.contains(c.name);
            for (name, all) in &c.methods {
                for f in all {
                    let m = self.function(*f);
                    let first = m.params.first().map(|t| {
                        let java = self.files[f.0].java;
                        last(java.name(java.types[*t as usize].name))
                    });
                    if lent {
                        out.entry(name).or_default().insert((None, 0));
                    } else if let Some(first) = first.filter(|_| m.is_static) {
                        let of = (Some(first), m.params.len());
                        out.entry(name).or_default().insert(of);
                    }
                }
            }
        }
        self.groovy.extensions = out;
    }

    /// Whether an object of the outside type `ty` may have the method
    /// `name`, taking `count` arguments, from a class of the tree.
    fn lends(&self, ty: &str, name: &str, count: usize) -> bool {
        let of = self.groovy.beyond.get(name);
        if of.is_some_and(|of| of.iter().any(|b| may_be(ty, b))) {
            return true;
        }
        self.groovy.extensions.get(name).is_some_and(|of| {
            of.iter().any(|(first, n)| match first {
                None => true,
                Some(first) => {
                    *n == count + 1
                        && (*first == last(ty)
                            || matches!(*first, "Object" | "GroovyObject")
                            || *first == "CharSequence" && last(ty) == "String"
                            || !last(ty).starts_with(char::is_uppercase))
                }
            })
        })
    }
}

impl<'a> Eval<'_, 'a> {
    /// Whether the call `e`, on a value of an outside type, may name a
    /// method of the tree all the same.
    pub(super) fn may_be_lent(&self, ty: &str, name: &str, e: u32) -> bool {
        let JavaExpr::Call { count, .. } = self.java.exprs[e as usize].1 else {
            return true;
        };
        self.w.lends(ty, name, usize::from(count))
    }

    /// The common type of every `step`th of `count` arguments from `from`.
    pub(super) fn common(&mut self, from: u32, count: u16, step: usize) -> Ty<'a> {
        let mut out: Option<Ty> = None;
        for a in self.java.args_of(from, count).iter().step_by(step).take(64) {
            let t = match self.eval(*a) {
                Ty::Meta(_) | Ty::Package(_) | Ty::Super(_) => Ty::Unknown,
                t => t,
            };
            out = Some(match out {
                None => t,
                Some(o) => self.either(o, t),
            });
        }
        match out {
            None | Some(Ty::Null) => Ty::Unknown,
            Some(_) if usize::from(count) > 64 * step => Ty::Unknown,
            Some(t) => t,
        }
    }

    /// The type of `on[i]`, `i` a number or a string.
    pub(super) fn indexed(&self, on: &Ty<'a>) -> Ty<'a> {
        let Ty::Outside(p, args) = on else {
            return Ty::Unknown;
        };
        match kind(p) {
            Some(Kind::Collection) => argument(args, 0),
            Some(Kind::Map) => argument(args, 1),
            None if p == "java.lang.String" => on.clone(),
            _ => Ty::Unknown,
        }
    }

    /// What reading the property `name` of a `c` gives by its getter.
    pub(super) fn getter(
        &mut self,
        c: usize,
        args: &Args<'a>,
        name: &str,
    ) -> Option<Ty<'a>> {
        let mut letters = name.chars();
        let first = letters.next()?.to_uppercase();
        let stem: String = first.chain(letters).collect();
        for of in ["get", "is"] {
            let found = self.w.methods(c, args, &format!("{of}{stem}"), 0);
            if !found.is_empty() {
                return Some(self.result(&found, &[]));
            }
        }
        None
    }

    /// The property `name` of `on`; `None` where Java's reading holds.
    pub(super) fn property(&mut self, on: &Ty<'a>, name: &'a str) -> Option<Ty<'a>> {
        let class = |of: &Ty<'a>| {
            let of = args_of(vec![of.clone()]);
            Ty::Outside(Cow::Borrowed("java.lang.Class"), of)
        };
        match on {
            Ty::Class(c, args) => {
                if name == "class" {
                    return Some(class(on));
                }
                let got = self.getter(*c, args, name);
                got.or_else(|| self.w.field(*c, args, name))
                    .or(Some(Ty::Unknown))
            }
            Ty::Meta(of) => match &**of {
                _ if name == "class" => Some(class(of)),
                Ty::Class(c, _) => self.getter(*c, &None, name),
                Ty::Outside(p, _) => {
                    let constant = !name.chars().any(char::is_lowercase);
                    let nested = name.starts_with(char::is_uppercase);
                    (!constant && !nested && !gives_own(p)).then_some(Ty::Unknown)
                }
                _ => None,
            },
            Ty::Outside(p, args) => match kind(p) {
                Some(Kind::Map) => Some(argument(args, 1)),
                Some(Kind::Entry) => Some(match name {
                    "key" => argument(args, 0),
                    "value" => argument(args, 1),
                    _ => Ty::Unknown,
                }),
                // `xs.name`: the name of each.
                Some(Kind::Collection) => {
                    Some(self.each_member(&argument(args, 0), name))
                }
                _ if name == "class" => Some(class(on)),
                _ if gives_own(p) => None,
                _ => Some(Ty::Unknown),
            },
            Ty::Array(of) if name != "length" => Some(self.each_member(of, name)),
            _ => None,
        }
    }

    fn each_member(&mut self, of: &Ty<'a>, name: &'a str) -> Ty<'a> {
        match of {
            Ty::Unknown => Ty::Unknown,
            of => list(self.member(of, name)),
        }
    }

    /// `f(*args)`, `on.f(*args)`: how many arguments it has is not known.
    pub(super) fn invoke_spread(&mut self, e: u32, on: u32, name: &'a str) -> Ty<'a> {
        if on == NONE {
            return Ty::Unknown;
        }
        let ty = match self.eval(on) {
            Ty::Class(c, _) => Ty::Class(c, None),
            Ty::Meta(t) => (*t).clone(),
            t => t,
        };
        match ty {
            Ty::Class(c, _) => {
                let order = &self.w.classes[c].order;
                let nearest = order
                    .iter()
                    .find_map(|(k, _)| self.w.classes[*k].methods.get(name));
                let mut defs: Vec<Fun> = nearest.cloned().unwrap_or_default();
                defs.dedup_by_key(|f| (f.0, self.w.function(*f).start_byte));
                if !defs.is_empty() {
                    let many = defs.len() > 1;
                    self.calls.insert(e, Called::To(defs, many));
                }
            }
            Ty::Outside(p, _) if p != "java.lang.Object" => {
                self.calls.insert(e, Called::Outside(p.to_string()));
            }
            _ => {}
        }
        Ty::Unknown
    }

    /// `on.name(args)`; `None` where Java's reading holds.
    pub(super) fn invoke_groovy(
        &mut self,
        on: &Ty<'a>,
        name: &'a str,
        args: &'a [u32],
    ) -> Option<(Option<Called>, Ty<'a>)> {
        match on {
            Ty::Outside(p, _) if p == "java.lang.Object" => {
                Some((None, self.given_to_all(on, name, args)))
            }
            Ty::Outside(p, targs) => {
                let called = Some(Called::Outside(p.to_string()));
                if let Some(t) = self.gdk(on, name, args) {
                    return Some((called, t));
                }
                if kind(p).is_some()
                    || gives_own(p)
                    || library::functional(p, targs).is_some()
                {
                    return None;
                }
                // The rest of an outside object's results may be the
                // program's own objects, where it asked for one of them.
                let own = args.is_empty()
                    && !hands_out_held(name)
                    && targs.iter().flat_map(|a| a.iter()).all(plain);
                let ty = match object_method(name) {
                    Some(t) => t,
                    None if own => {
                        Ty::Outside(Cow::Owned(package_of(p).to_string()), None)
                    }
                    None => Ty::Unknown,
                };
                Some((called, ty))
            }
            Ty::Array(_) => {
                let ty = self.gdk(on, name, args)?;
                Some((Some(Called::Outside("java.lang.Object".into())), ty))
            }
            Ty::Meta(t) => match &**t {
                Ty::Class(c, _)
                    if name == "newInstance"
                        && self.w.methods(*c, &None, name, args.len()).is_empty() =>
                {
                    Some((None, Ty::Class(*c, None)))
                }
                Ty::Outside(p, _) if !gives_own(p) => {
                    let ty = library::static_result(self, p, name, args);
                    let whole = !matches!(&ty, Ty::Outside(q, _) if q == package_of(p));
                    let known = whole || args.is_empty() && !hands_out_held(name);
                    let ty = if known { ty } else { Ty::Unknown };
                    Some((Some(Called::Outside(p.to_string())), ty))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// What a method every object has gives.
    pub(super) fn given_to_all(
        &mut self,
        on: &Ty<'a>,
        name: &str,
        args: &'a [u32],
    ) -> Ty<'a> {
        match (name, args) {
            ("with", [.., f]) => self.given(*f, Some(on)),
            ("tap", [_]) => on.clone(),
            _ => object_method(name).unwrap_or(Ty::Unknown),
        }
    }

    /// What the methods Groovy gives collections, maps, arrays and strings
    /// return.
    fn gdk(&mut self, on: &Ty<'a>, name: &str, args: &'a [u32]) -> Option<Ty<'a>> {
        if matches!((name, args), ("with", [.., _]) | ("tap", [_])) {
            return Some(self.given_to_all(on, name, args));
        }
        let (map_args, item) = match on {
            Ty::Array(of) => (None, (**of).clone()),
            Ty::Outside(p, targs) => match kind(p) {
                Some(Kind::Collection) => (None, argument(targs, 0)),
                Some(Kind::Map) => (Some(targs), entry(targs)),
                None if p == "java.lang.String" => {
                    let lines = matches!(name, "readLines" | "tokenize" | "toList");
                    return lines.then(|| list(on.clone()));
                }
                _ => return None,
            },
            _ => return None,
        };
        let by = args.last().copied();
        let given = |e: &mut Self| match by {
            Some(f) => e.given(f, Some(&item)),
            None => item.clone(),
        };
        Some(match name {
            "each" | "eachWithIndex" | "reverseEach" => on.clone(),
            "collect" => list(given(self)),
            "collectMany" | "findResult" => given(self),
            "findResults" => list(given(self)),
            "collectEntries" => map(Ty::Unknown, Ty::Unknown),
            "any" | "every" | "asBoolean" => outside("boolean"),
            "count" | "findIndexOf" | "findLastIndexOf" => outside("int"),
            "join" => outside("java.lang.String"),
            "find" => item,
            "findAll" | "sort" | "toSorted" | "take" | "drop" | "takeWhile"
            | "dropWhile" | "asImmutable" | "asUnmodifiable" | "plus" | "minus"
                if map_args.is_some() =>
            {
                on.clone()
            }
            "groupBy" if args.len() == 1 && map_args.is_none() => {
                let k = given(self);
                map(k, list(item))
            }
            "countBy" if args.len() == 1 => map(given(self), outside("int")),
            _ if map_args.is_some() => return None,
            "sort" | "toSorted" | "unique" | "toUnique" | "reverse" | "findAll"
            | "grep" | "take" | "takeRight" | "drop" | "dropRight" | "takeWhile"
            | "dropWhile" | "tail" | "init" | "asImmutable" | "asUnmodifiable"
            | "toList" | "shuffled" | "intersect" | "asList" => list(item),
            // `xs + y` may add something else.
            "minus" => list(item),
            "toSet" => Ty::Outside(Cow::Borrowed("java.util.Set"), args_of(vec![item])),
            "first" | "last" | "head" | "min" | "max" => item,
            "getAt" if args.len() == 1 => self.indexed(on),
            "collate" | "split" => list(list(item)),
            _ => return None,
        })
    }

    /// The type of the parameter at `at` of a closure given last to
    /// `on.name(args)`.
    pub(super) fn closure_param(
        &mut self,
        on: &Ty<'a>,
        name: &str,
        args: &'a [u32],
        at: usize,
    ) -> Option<Ty<'a>> {
        let count = match self.java.exprs[*args.last()? as usize].1 {
            JavaExpr::Lambda(l) => usize::from(self.java.lambdas[l as usize].count),
            _ => return None,
        };
        if let Ty::Class(c, of) = on
            && !self.w.methods(*c, of, name, args.len()).is_empty()
        {
            return None;
        }
        if matches!(name, "with" | "tap") {
            return Some(if at == 0 { on.clone() } else { Ty::Unknown });
        }
        let (map_args, item) = match on {
            Ty::Array(of) => (None, (**of).clone()),
            Ty::Outside(p, targs) => match kind(p) {
                Some(Kind::Collection) => (None, argument(targs, 0)),
                Some(Kind::Map) => (Some(targs), entry(targs)),
                _ => return None,
            },
            Ty::Class(..) => {
                let bases = self.outside_bases(on);
                return bases
                    .iter()
                    .find_map(|b| self.closure_param(b, name, args, at));
            }
            _ => return None,
        };
        let pair = |from: usize| match map_args {
            // `m.each { k, v -> }`.
            Some(targs) if at >= from && at < from + 2 => argument(targs, at - from),
            _ => Ty::Unknown,
        };
        Some(match name {
            "each" | "reverseEach" | "find" | "findAll" | "any" | "every" | "collect"
            | "collectMany" | "collectEntries" | "findResult" | "findResults"
            | "groupBy" | "countBy" | "count" | "sum" | "findIndexOf"
            | "findLastIndexOf" | "takeWhile" | "dropWhile" | "split" | "removeAll"
            | "retainAll" => match (map_args, count) {
                (Some(_), 2) => pair(0),
                _ if at == 0 && count == 1 => item,
                _ => Ty::Unknown,
            },
            "sort" | "toSorted" | "unique" | "toUnique" | "min" | "max" if count <= 2 => {
                item
            }
            "eachWithIndex" => match (map_args, count) {
                (Some(_), 3) => match at {
                    2 => outside("int"),
                    _ => pair(0),
                },
                (_, 2) => match at {
                    0 => item,
                    _ => outside("int"),
                },
                _ => Ty::Unknown,
            },
            "inject" => match (map_args, count, at) {
                (_, 2, 1) => item,
                (Some(_), 3, _) => pair(1),
                _ => Ty::Unknown,
            },
            _ => return None,
        })
    }

    /// The methods a bare call at `byte` names on what a `with` closure
    /// around it is given: `Ok(None)` where none has any, `Err` where one's
    /// type is not known.
    #[allow(clippy::type_complexity)]
    pub(super) fn delegate(
        &mut self,
        byte: u32,
        name: &'a str,
        args: &'a [u32],
    ) -> Result<Option<Vec<(Fun, Args<'a>)>>, ()> {
        let around: Vec<u32> = self.closures.around(byte).collect();
        if around.is_empty() {
            return Ok(None);
        }
        let file = &self.w.files[self.file];
        let class = file
            .spans
            .at(byte)
            .map_or(0, |c| file.java.classes[c as usize].start_byte);
        for l in around {
            let l = &self.java.lambdas[l as usize];
            // A class written in the closure has its own `this`.
            if l.start_byte < class {
                break;
            }
            if l.delegate == NONE {
                continue;
            }
            match self.eval(l.delegate) {
                Ty::Class(c, of) => {
                    let found = self.w.methods(c, &of, name, args.len());
                    if !found.is_empty() {
                        return Ok(Some(self.choose(found, args)));
                    }
                    if self.w.classes[c].open {
                        return Err(());
                    }
                }
                Ty::Outside(p, _) if kind(&p).is_some() || gives_own(&p) => {}
                _ => return Err(()),
            }
        }
        Ok(None)
    }

    /// The methods the bare call `e` names where the class it is written in
    /// does not tell: through a local that holds a method pointer, or on the
    /// delegate of a `with` closure.
    pub(super) fn lent_bare(&mut self, e: u32) -> Option<Vec<Fun>> {
        let (
            byte,
            JavaExpr::Call {
                name, args, count, ..
            },
        ) = self.java.exprs[e as usize]
        else {
            return None;
        };
        let args = self.java.args_of(args, count);
        let found = match self.locals.get(&name).and_then(|l| l.at(byte)) {
            Some(l) => self.pointed(l, args)?,
            None => self.delegate(byte, self.java.name(name), args).ok()??,
        };
        Some(found.into_iter().map(|(f, _)| f).collect())
    }

    /// `g.call(args)`, `g` a local that holds a method pointer.
    pub(super) fn called(
        &mut self,
        on: u32,
        name: u32,
        args: &'a [u32],
    ) -> Option<Vec<Fun>> {
        let (byte, JavaExpr::Name(n)) = self.java.exprs[on as usize] else {
            return None;
        };
        if self.java.name(name) != "call" {
            return None;
        }
        let l = self.locals.get(&n)?.at(byte)?;
        let found = self.pointed(l, args)?;
        Some(found.into_iter().map(|(f, _)| f).collect())
    }

    /// The type of the variable `l`, which may hold any of `count` values:
    /// theirs, where they have one.
    pub(super) fn any_of(&mut self, l: u32, from: u32, count: u16) -> Ty<'a> {
        let mut found = Ty::Null;
        let mark = self.assumed.start();
        for e in self.java.args_of(from, count) {
            let t = match (self.eval(*e), &found) {
                (Ty::Null, _) => continue,
                (Ty::Unknown | Ty::Meta(_) | Ty::Super(_) | Ty::Package(_), _) => {
                    Ty::Unknown
                }
                // `n = n.next` in a loop is read as if `n` had the type.
                (t, Ty::Null) => {
                    if self.assumed.may_assume() {
                        self.bound[l as usize] = Slot::Done(t.clone());
                    }
                    t
                }
                (t, f) if t == *f => continue,
                (Ty::Class(a, _), Ty::Class(b, _)) if a == *b => {
                    Ty::Class(a, args_of(vec![Ty::Unknown]))
                }
                (Ty::Outside(a, _), Ty::Outside(b, _)) if a == *b => {
                    Ty::Outside(a, args_of(vec![Ty::Unknown]))
                }
                _ => Ty::Unknown,
            };
            // What was read with another type is read again.
            let again = !matches!(found, Ty::Null);
            found = t;
            if again {
                self.forget(mark);
                self.bound[l as usize] = Slot::Done(found.clone());
            }
            if matches!(found, Ty::Unknown) {
                break;
            }
        }
        self.assumed.open -= 1;
        match found {
            Ty::Null => Ty::Unknown,
            t => t,
        }
    }

    fn forget(&mut self, mark: usize) {
        for (i, local) in self.assumed.since.split_off(mark) {
            self.assumed.forgotten += 1;
            if local {
                self.bound[i as usize] = Slot::Open;
            } else {
                self.types[i as usize] = Slot::Open;
                self.calls.remove(&i);
            }
        }
    }

    /// The methods `on.name(args)` may name, `on` a variable that may hold
    /// one of several classes of the tree, and values of no known type.
    pub(super) fn each_held(
        &mut self,
        on: u32,
        name: &'a str,
        args: &'a [u32],
    ) -> Option<Vec<Fun>> {
        let mut left = vec![on];
        let mut types: Vec<Ty<'a>> = Vec::new();
        let mut looked = 0;
        while let Some(e) = left.pop() {
            looked += 1;
            if looked > 64 {
                return None;
            }
            match self.eval(e) {
                Ty::Unknown => {}
                t => {
                    if matches!(t, Ty::Class(..)) && !types.contains(&t) {
                        types.push(t);
                    }
                    continue;
                }
            }
            let (byte, e) = self.java.exprs[e as usize];
            match e {
                JavaExpr::Either(a, b) => left.extend([b, a]),
                JavaExpr::Name(n) => match self.held_at(n, byte) {
                    Some(JavaBinding::Value(v)) => left.push(v),
                    Some(JavaBinding::AnyOf(from, count)) => {
                        let of = self.java.args_of(from, count);
                        left.extend(of.iter().rev());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let mut out: Vec<Fun> = Vec::new();
        for t in &types {
            if let (Some(Called::To(defs, _)), _) = self.invoke(t, name, args) {
                for d in defs {
                    if !out.contains(&d) {
                        out.push(d);
                    }
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// What gives the variable `n` its type at `byte`, where it is one of the
    /// function's and no field of a class written in it.
    fn held_at(&self, n: u32, byte: u32) -> Option<JavaBinding> {
        let l = self.java.locals[self.locals.get(&n)?.at(byte)? as usize];
        let start = self.w.class_at(self.file, byte).map_or(0, |c| {
            let f = &self.w.files[self.file];
            f.java.classes[c - f.first_class].start_byte
        });
        (l.start_byte >= start).then_some(l.of)
    }

    /// The methods `def g = on.&name` lets `g(args)` call.
    fn pointed(&mut self, local: u32, args: &'a [u32]) -> Option<Vec<(Fun, Args<'a>)>> {
        let JavaBinding::Value(v) = self.java.locals[local as usize].of else {
            return None;
        };
        let JavaExpr::MethodRef(on, name) = self.java.exprs[v as usize].1 else {
            return None;
        };
        let on = match self.eval(on) {
            Ty::Meta(t) => (*t).clone(),
            t => t,
        };
        let Ty::Class(c, of) = on else { return None };
        let found = self.w.methods(c, &of, self.java.name(name), args.len());
        let found = self.choose(found, args);
        (!found.is_empty()).then_some(found)
    }
}
