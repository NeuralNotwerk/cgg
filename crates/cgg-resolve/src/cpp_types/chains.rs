//! What a C++ expression of member calls is (`x.mk()->next()`, `&d`): the
//! variable or call it starts at, then the declared type of each member.
//!
//! A variable is the one in scope where the expression stands: a local or a
//! parameter by its declaration, else a field of the class around it or a
//! base, else a variable of the file. A step that cannot be read ends the
//! reading without a type.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cgg_core::stdlib::{
    CPP_POINTER_ACCESSORS, CPP_VALUE_ACCESSOR, CPP_WEAK_POINTER_LOCK, is_cast_intrinsic,
};
use cgg_core::{
    CppPlace, CppTyped, DEREF_SUFFIX, FileFacts, first_template_arg, last_scope_segment,
};

use super::{FieldAs, Function, Tables, Value};
use crate::cpp_scope::{last_segment, scope_of};
use crate::scope::FileLocals;
use crate::spans::SpanIndex;
use crate::type_hints::{accepts_arity, collect_param_types, enclosing_def};

/// An expression longer than this is not read: each call of a chain holds
/// the text of all before it.
const LONGEST: usize = 2_000;

/// `x.mk()->next()`, read apart.
#[derive(Debug, PartialEq)]
pub(super) struct Chain<'a> {
    /// `&x`, `*x`: what is done to the whole.
    prefix: Option<Prefix>,
    head: Head<'a>,
    steps: Vec<Step<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prefix {
    Address,
    Deref,
}

#[derive(Debug, PartialEq)]
enum Head<'a> {
    This,
    /// `x`, `A::x`.
    Name(&'a str),
    /// `make<T>`, `A::make` of a call.
    Call(&'a str),
    /// `(*x)`, `(x)`.
    Inner(Box<Chain<'a>>),
}

#[derive(Debug, PartialEq)]
struct Step<'a> {
    arrow: bool,
    name: &'a str,
    /// When it is called: how many arguments it passes, as far as known.
    called: Option<Option<u32>>,
}

impl<'a> Chain<'a> {
    /// `None` for any other expression.
    pub(super) fn read(text: &'a str) -> Option<Self> {
        (text.len() <= LONGEST)
            .then(|| Self::nested(text, 4))
            .flatten()
    }

    fn nested(text: &'a str, depth: u8) -> Option<Self> {
        let text = text.trim();
        let (prefix, rest) = match text.as_bytes().first()? {
            b'&' => (Some(Prefix::Address), &text[1..]),
            b'*' => (Some(Prefix::Deref), &text[1..]),
            _ => (None, text),
        };
        let mut p = Parser { text: rest, at: 0 };
        p.space();
        let head = if p.peek() == Some(b'(') {
            let inner = p.group()?;
            Head::Inner(Box::new(Self::nested(inner, depth.checked_sub(1)?)?))
        } else {
            let path = p.path(true)?;
            p.space();
            match p.peek() {
                Some(b'(') => {
                    p.group()?;
                    Head::Call(path)
                }
                _ if path == "this" => Head::This,
                _ if path.contains('<') => return None,
                _ => Head::Name(path),
            }
        };
        let mut steps = Vec::new();
        loop {
            p.space();
            let arrow = match p.peek() {
                None => break,
                Some(b'.') => false,
                Some(b'-') if p.rest().starts_with(b"->") => true,
                Some(_) => return None,
            };
            p.at += 1 + usize::from(arrow);
            p.space();
            let name = p.path(false)?;
            p.space();
            let called = match p.peek() {
                Some(b'(') => Some(arguments(p.group()?)),
                _ => None,
            };
            steps.push(Step {
                arrow,
                name,
                called,
            });
        }
        Some(Self {
            prefix,
            head,
            steps,
        })
    }

    /// Whether reading it takes more than its variable's own type.
    pub(super) fn is_expression(&self) -> bool {
        self.prefix.is_some() || !self.steps.is_empty()
    }

    fn calls_a_member(&self) -> bool {
        self.steps.iter().any(|s| s.called.is_some())
            || matches!(&self.head, Head::Inner(c) if c.calls_a_member())
    }

    /// The names of the functions it calls.
    pub(super) fn callees(&self, out: &mut impl Extend<&'a str>) {
        match &self.head {
            Head::Call(path) => {
                let last = last_scope_segment(path);
                out.extend([last.split('<').next().unwrap_or(last).trim()]);
            }
            Head::Inner(c) => c.callees(out),
            _ => {}
        }
        out.extend(
            self.steps
                .iter()
                .filter(|s| s.called.is_some())
                .map(|s| s.name),
        );
    }
}

/// The receiver of a call when it holds a member's call itself
/// (`x.mk()->f()`), which no variable's type answers.
pub(super) fn receiver(r: &cgg_core::RefRecord) -> Option<Chain<'_>> {
    if r.typed_receiver || r.path_receiver || !r.receiver_hint.contains('(') {
        return None;
    }
    Chain::read(&r.receiver_hint).filter(Chain::calls_a_member)
}

/// How many arguments the text between a call's brackets holds; `None`
/// where a comma may be a template's (`f(make<A, B>())`).
fn arguments(text: &str) -> Option<u32> {
    let mut p = Parser { text, at: 0 };
    p.space();
    let mut commas = 0;
    let mut angle = false;
    let any = p.peek().is_some();
    while let Some(b) = p.peek() {
        match b {
            b'(' | b'[' | b'{' => {
                p.skip_group();
                continue;
            }
            b'"' | b'\'' => p.skip_quoted(b),
            b',' => commas += 1,
            b'<' => angle = true,
            _ => {}
        }
        p.at += 1;
    }
    (!angle || commas == 0).then_some(if any { commas + 1 } else { 0 })
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn rest(&self) -> &'a [u8] {
        self.text.as_bytes().get(self.at..).unwrap_or(&[])
    }

    fn space(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    /// A name, `scoped` one with `::` in it, and the template arguments of
    /// a call.
    fn path(&mut self, scoped: bool) -> Option<&'a str> {
        let start = self.at;
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
        while let Some(b) = self.peek() {
            let colons = scoped && self.rest().starts_with(b"::");
            if colons {
                self.at += 2;
            } else if word(b) {
                self.at += 1;
            } else {
                break;
            }
        }
        let mut name = &self.text[start..self.at];
        if name.is_empty() || name.as_bytes()[0].is_ascii_digit() {
            return None;
        }
        if self.peek() == Some(b'<') {
            self.angles()?;
            // The arguments are the head's to read.
            if scoped {
                name = &self.text[start..self.at];
            }
            if self.peek() != Some(b'(') {
                return None;
            }
        }
        Some(name)
    }

    /// Past `<…>`, when only types are in it.
    fn angles(&mut self) -> Option<()> {
        let mut depth = 0u32;
        while let Some(b) = self.peek() {
            self.at += 1;
            match b {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                b'_' | b':' | b',' | b' ' | b'*' | b'&' => {}
                b if b.is_ascii_alphanumeric() => {}
                _ => return None,
            }
        }
        None
    }

    /// Past `(…)`, giving what is in it.
    fn group(&mut self) -> Option<&'a str> {
        let open = self.at;
        self.skip_group()
            .filter(|b| *b == b')')
            .map(|_| &self.text[open + 1..self.at - 1])
    }

    /// Past the bracket that closes the one here, giving it.
    fn skip_group(&mut self) -> Option<u8> {
        let bytes = self.text.as_bytes();
        let mut depth = 0u32;
        while let Some(b) = self.peek() {
            match b {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        self.at += 1;
                        return Some(b);
                    }
                }
                // A raw string ends elsewhere.
                b'"' if bytes[self.at - 1] == b'R' => {
                    self.at = bytes.len();
                    return None;
                }
                b'"' | b'\'' => self.skip_quoted(b),
                _ => {}
            }
            self.at += 1;
        }
        None
    }

    /// To the quote that closes the one here.
    fn skip_quoted(&mut self, quote: u8) {
        // `1'000` is a number.
        if quote == b'\''
            && self.at > 0
            && self.text.as_bytes()[self.at - 1].is_ascii_alphanumeric()
        {
            return;
        }
        self.at += 1;
        while self.peek().is_some_and(|c| c != quote) {
            self.at += 1 + usize::from(self.peek() == Some(b'\\'));
        }
    }
}

/// One file's variables, looked up by name once a chain asks.
pub(super) struct Vars<'a> {
    pub(super) file: &'a FileFacts,
    spans: &'a SpanIndex,
    names: OnceCell<Names<'a>>,
}

struct Names<'a> {
    locals: FileLocals,
    /// Name, and the byte its scope is dated from → its class.
    types: HashMap<(&'a str, u32), &'a str>,
    /// The same for those whose type the tree settles.
    typed: HashMap<(&'a str, u32), (usize, &'a CppTyped)>,
    /// Name, and the end of the function or lambda → the parameter's class.
    lambda: HashMap<(&'a str, u32), &'a str>,
    lambda_typed: HashMap<(&'a str, u32), &'a CppTyped>,
    params: RefCell<HashMap<u32, Vec<(String, String)>>>,
    /// The locals of [`FileFacts::cpp_typed`] read so far, by index.
    known: RefCell<HashMap<usize, Value>>,
    /// The file's own variables: name → its declarations' bytes.
    globals: HashMap<&'a str, Vec<u32>>,
}

impl<'a> Vars<'a> {
    pub(super) fn new(file: &'a FileFacts, spans: &'a SpanIndex) -> Self {
        Self {
            file,
            spans,
            names: OnceCell::new(),
        }
    }

    fn names(&self) -> &Names<'a> {
        self.names
            .get_or_init(|| Names::build(self.file, self.spans))
    }

    /// Keeps what the `i`th of [`FileFacts::cpp_typed`] was found to be.
    pub(super) fn learn(&self, i: usize, v: &Value) {
        if let Some(names) = self.names.get() {
            names.known.borrow_mut().insert(i, v.clone());
        }
    }
}

impl<'a> Names<'a> {
    fn build(file: &'a FileFacts, spans: &'a SpanIndex) -> Self {
        let mut typed = HashMap::new();
        let mut lambda_typed = HashMap::new();
        for (i, t) in file.cpp_typed.iter().enumerate() {
            let name = t.name.as_str();
            match t.place {
                CppPlace::Local(at) | CppPlace::Param(at) => {
                    typed.insert((name, at), (i, t));
                }
                CppPlace::Lambda(_, end) => {
                    lambda_typed.insert((name, end), t);
                }
                CppPlace::Field(_) => {}
            }
        }
        let locals = file.local_types.iter();
        let scoped = file.scoped_types.iter();
        let types: HashMap<_, _> = locals
            .map(|l| ((l.var_name.as_str(), l.scope_byte), l.type_name.as_str()))
            .collect();
        let mut globals: HashMap<&str, Vec<u32>> = HashMap::new();
        for (name, at) in types.keys().chain(typed.keys()) {
            let name = name.strip_suffix(DEREF_SUFFIX).unwrap_or(name);
            let of = globals.entry(name).or_default();
            if !of.contains(at) && enclosing_def(file, spans, *at).is_none() {
                of.push(*at);
            }
        }
        Self {
            locals: FileLocals::build(file),
            types,
            typed,
            lambda: scoped
                .map(|s| ((s.name.as_str(), s.end_byte), s.type_name.as_str()))
                .collect(),
            lambda_typed,
            params: RefCell::default(),
            known: RefCell::default(),
            globals,
        }
    }
}

impl<'a> Tables<'a> {
    /// What `chain`, written at `site` of the file in `scope`, is.
    pub(super) fn chained(
        &self,
        chain: &Chain<'_>,
        vars: &Vars<'a>,
        scope: &str,
        site: u32,
        depth: u8,
    ) -> Value {
        let mut v = match &chain.head {
            Head::This => Value {
                class: self.around(scope),
                pointee: None,
            },
            Head::Inner(c) => self.chained(c, vars, scope, site, depth),
            Head::Name(path) => match scope_of(path) {
                // `Registry::root.mk()`
                Some(of) => {
                    let of = self.named(of, scope, vars.file, depth).class;
                    of.map_or_else(Value::default, |c| {
                        self.field(&c, last_segment(path), depth)
                    })
                }
                None => self.variable(path, vars, scope, site, depth),
            },
            Head::Call(path) => {
                let last = last_scope_segment(path);
                let name = last.split('<').next().unwrap_or(last);
                if is_cast_intrinsic("cpp", name) {
                    first_template_arg(last).map_or_else(Value::default, |to| {
                        self.named(to, scope, vars.file, depth)
                    })
                } else if vars.names().locals.binds(path, site) {
                    Value::default()
                } else {
                    self.called(path, scope, vars.file, depth)
                }
            }
        };
        for step in &chain.steps {
            if !v.is_known() {
                return v;
            }
            v = self.member(v, step, depth);
        }
        match chain.prefix {
            None => v,
            Some(Prefix::Address) => Value {
                class: v.class,
                pointee: None,
            },
            Some(Prefix::Deref) => Value {
                class: v.pointee.or(v.class),
                pointee: None,
            },
        }
    }

    /// What `step` gives on `of`.
    fn member(&self, of: Value, step: &Step<'_>, depth: u8) -> Value {
        // `ptr.get()` of a smart pointer the tree does not declare.
        if step.called.is_some()
            && !step.arrow
            && let Some(p) = &of.pointee
            && of.class.as_ref().is_none_or(|c| !self.names.contains(c))
        {
            let unnamed = of.class.is_none();
            if CPP_POINTER_ACCESSORS.contains(&step.name)
                || unnamed && step.name == CPP_VALUE_ACCESSOR
            {
                return Value {
                    class: Some(p.clone()),
                    pointee: None,
                };
            }
            if unnamed && step.name == CPP_WEAK_POINTER_LOCK {
                return of;
            }
        }
        let class = if step.arrow {
            of.pointee.or(of.class)
        } else {
            of.class
        };
        match class {
            Some(c) => match step.called {
                Some(n) => self.method(&c, step.name, n, depth),
                None => self.field(&c, step.name, depth),
            },
            None => Value::default(),
        }
    }

    /// What the member function `name` of the class `class` returns: the
    /// class's own hides those of its bases. Of overloads, one that takes
    /// `arity` arguments.
    fn method(&self, class: &str, name: &str, arity: Option<u32>, depth: u8) -> Value {
        let (Some(all), Some(of)) = (self.functions.get(name), self.members.get(name))
        else {
            return Value::default();
        };
        let functions = |c: &str| -> Vec<&Function<'a>> {
            let of = of.get(c).into_iter().flatten();
            of.map(|i| &all[*i]).collect()
        };
        let agreed = |mut of: Vec<&Function<'a>>| {
            let takes = |f: &&Function<'_>| {
                arity.is_none_or(|n| {
                    accepts_arity(f.def.arity_signature(), n) != Some(false)
                })
            };
            if of.len() > 1 && of.iter().any(takes) {
                of.retain(takes);
            }
            self.agreed(of.into_iter(), None, depth)
        };
        let own = functions(class);
        if !own.is_empty() {
            // Of several classes of the name, each has to declare it.
            let paths = self.paths.get(class).map_or(&[][..], Vec::as_slice);
            let has = |path: &String| {
                own.iter().any(|f| {
                    f.home == *path
                        || !self.classes.contains(&f.home)
                            && path
                                .strip_suffix(f.home.as_str())
                                .is_some_and(|h| h.ends_with("::"))
                })
            };
            if paths.len() > 1 && !paths.iter().all(has) {
                return Value::default();
            }
            return agreed(own);
        }
        let above = self.nearest_above(class, &|c| of.contains_key(c));
        agreed(above.iter().flat_map(|c| functions(c)).collect())
    }

    /// What every declaration of the field `name` in `class`, else in its
    /// bases, says it is.
    fn field(&self, class: &str, name: &str, depth: u8) -> Value {
        let owners = if self.fields.contains_key(&(class, name)) {
            vec![class.to_string()]
        } else {
            self.nearest_above(class, &|c| self.fields.contains_key(&(c, name)))
        };
        let mut read = owners.iter().flat_map(|owner| {
            // `typedef std::shared_ptr<X> Ptr;` in the class itself.
            let scope = match self.paths.get(owner).map(Vec::as_slice) {
                Some([one]) => one.as_str(),
                _ => "",
            };
            let of = self.fields.get(&(owner.as_str(), name));
            of.into_iter().flatten().map(move |d| match d {
                FieldAs::Class { file, class, held } => combined(
                    self.spelled(*class, scope, file, depth),
                    self.spelled(*held, scope, file, depth),
                ),
                FieldAs::Written { file, of, typed } => {
                    let v = self.named(&typed.written, &self.path(of), file, depth);
                    pointed(v, typed.pointer)
                }
            })
        });
        let first = read.next().unwrap_or_default();
        if read.all(|v| v == first) {
            first
        } else {
            Value::default()
        }
    }

    /// The class a declaration's type, already without its path, names.
    fn spelled(
        &self,
        ty: Option<&str>,
        scope: &str,
        f: &FileFacts,
        depth: u8,
    ) -> Option<Value> {
        let v = self.named(ty?, scope, f, depth);
        v.is_known().then_some(v)
    }

    /// What the variable `name` is at `site`.
    fn variable(
        &self,
        name: &str,
        vars: &Vars<'a>,
        scope: &str,
        site: u32,
        depth: u8,
    ) -> Value {
        if depth == 0 {
            return Value::default();
        }
        let f = vars.file;
        let names = vars.names();
        let deref = format!("{name}{DEREF_SUFFIX}");
        let spelled = |ty: Option<&str>| self.spelled(ty, scope, f, depth);
        let declared = |at: u32| -> Option<Value> {
            let of = |n: &str| {
                let key = names.types.get_key_value(&(n, at))?;
                // `make()`: what a call gives is in `typed`.
                Some(*key.1).filter(|t| !t.ends_with(')'))
            };
            let (class, held) = (of(name), of(&deref));
            if class.is_some() || held.is_some() {
                return Some(combined(spelled(class), spelled(held)));
            }
            let (i, t) = names.typed.get(&(name, at))?;
            if let Some(v) = names.known.borrow().get(i) {
                return Some(v.clone());
            }
            Some(self.typed_as(t, vars, scope, at, depth - 1))
        };
        let Some(b) = names.locals.binding_decl_at(name, site) else {
            let own = self.around(scope).map(|c| self.field(&c, name, depth));
            if let Some(v) = own.filter(Value::is_known) {
                return v;
            }
            return match names.globals.get(name).map_or(&[][..], Vec::as_slice) {
                [at] => declared(*at).unwrap_or_default(),
                _ => Value::default(),
            };
        };
        if !b.param {
            return declared(b.decl).unwrap_or_default();
        }
        let (class, held) = (
            names.lambda.get(&(name, b.end)).copied(),
            names.lambda.get(&(deref.as_str(), b.end)).copied(),
        );
        if class.is_some() || held.is_some() {
            return combined(spelled(class), spelled(held));
        }
        if let Some(t) = names.lambda_typed.get(&(name, b.end)) {
            return self.typed_as(t, vars, scope, b.start, depth - 1);
        }
        let Some(def) = enclosing_def(f, vars.spans, site)
            .filter(|d| d.start_byte <= b.start && b.end == d.end_byte)
        else {
            return Value::default();
        };
        if let Some((_, t)) = names.typed.get(&(name, def.start_byte)) {
            return self.typed_as(t, vars, scope, def.start_byte, depth - 1);
        }
        let mut read = names.params.borrow_mut();
        let params = read.entry(def.start_byte).or_insert_with(|| {
            let all = collect_param_types(def, "cpp").into_iter();
            all.map(|(_, name, ty)| (name, ty)).collect()
        });
        let of = |n: &str| {
            let p = params.iter().find(|(p, _)| p == n)?;
            Some(p.1.as_str())
        };
        combined(spelled(of(name)), spelled(of(&deref)))
    }

    /// What the variable `t`, declared at `at`, is.
    pub(super) fn typed_as(
        &self,
        t: &CppTyped,
        vars: &Vars<'a>,
        scope: &str,
        at: u32,
        depth: u8,
    ) -> Value {
        let v = self.valued(&t.written, vars, scope, at, depth);
        pointed(v, t.pointer)
    }

    /// The classes above `class` that `has` accepts, up each branch to the
    /// first.
    fn nearest_above(&self, class: &str, has: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([class.to_string()]);
        let mut open = vec![self.direct_bases(class)];
        while let Some(bases) = open.pop() {
            for b in bases.iter() {
                if !seen.insert(b.clone()) {
                    continue;
                }
                if has(b) {
                    out.push(b.clone());
                } else {
                    open.push(self.direct_bases(b));
                }
            }
        }
        out
    }

    /// The names of the classes `class` derives from, kept: every member a
    /// class does not declare itself asks.
    fn direct_bases(&self, class: &str) -> Arc<Vec<String>> {
        let known = self.direct.read().ok().and_then(|m| m.get(class).cloned());
        if let Some(known) = known {
            return known;
        }
        let all: Vec<String> = self.bases_of(class).collect();
        let all = Arc::new(all);
        if let Ok(mut m) = self.direct.write() {
            m.insert(class.to_string(), all.clone());
        }
        all
    }
}

/// The value of a type and what its template argument names.
fn combined(ty: Option<Value>, held: Option<Value>) -> Value {
    let ty = ty.unwrap_or_default();
    Value {
        pointee: held.and_then(|h| h.class).or(ty.pointee),
        class: ty.class,
    }
}

fn pointed(v: Value, pointer: bool) -> Value {
    Value {
        pointee: v.pointee.filter(|_| !pointer),
        class: v.class,
    }
}

/// Whether `written`, the value of an `auto`, is an expression rather than
/// a type or the call of a path.
pub(super) fn expression(written: &str) -> Option<Chain<'_>> {
    Chain::read(written).filter(Chain::is_expression)
}
