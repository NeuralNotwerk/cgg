//! C++ variables whose type only the run's declarations settle
//! ([`cgg_core::CppTyped`]): one declared with a class named in lower case
//! (`details::tracer t;`), and one given what a call returns (`auto p =
//! make();` where `Ptr<T> make();`).
//!
//! A lower-case name is as often a scalar's typedef, so it is a type here
//! only when a scope around it (or a `using` of its file) declares a class
//! or an alias of one by that name. [`settle`] writes what it finds where
//! the propagator reads a declared type.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};

use cgg_core::stdlib::{CPP_SHARED_FROM_THIS, CPP_SMART_POINTER_MAKERS};
use cgg_core::{
    CppPlace, CppTyped, DEREF_SUFFIX, DefRecord, DefVariant, FieldType, FileFacts,
    LocalType, ScopedType, last_scope_segment, template_pointee,
};
use rayon::prelude::*;

use crate::cpp_scope::{join, last_segment, named_scopes, prefixes, scope_of};
use crate::spans::SpanIndex;
use crate::type_hints::enclosing_def;

mod chains;

use chains::{Chain, Vars};

/// What a value is: its class, and the class `->` reaches through it when
/// that is another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Value {
    class: Option<String>,
    pointee: Option<String>,
}

impl Value {
    fn is_known(&self) -> bool {
        self.class.is_some() || self.pointee.is_some()
    }
}

struct Alias<'a> {
    target: &'a str,
    scope: String,
    file: &'a FileFacts,
}

struct Function<'a> {
    /// The class or namespace it is declared in.
    home: String,
    file: &'a FileFacts,
    def: &'a DefRecord,
    /// What its declared return type names where it is written, read once:
    /// every call of the name asks.
    gives: OnceLock<Value>,
}

/// How a class declares a field.
enum FieldAs<'a> {
    /// By the class's name, or a class template's and what it holds.
    Class {
        file: &'a FileFacts,
        class: Option<&'a str>,
        held: Option<&'a str>,
    },
    /// With a type only the tree settles, in the class of the path `of`.
    Written {
        file: &'a FileFacts,
        of: &'a str,
        typed: &'a CppTyped,
    },
}

/// The run's C++ classes, aliases and the functions asked about.
struct Tables<'a> {
    /// Class paths, inline namespaces left out.
    classes: HashSet<String>,
    /// Class name → the paths of the classes of the name.
    paths: HashMap<String, Vec<String>>,
    /// Their last segments.
    names: HashSet<String>,
    aliases: HashMap<String, Vec<Alias<'a>>>,
    /// Class name → its bases as written, the scope and the file of each.
    bases: HashMap<String, Vec<Alias<'a>>>,
    functions: HashMap<&'a str, Vec<Function<'a>>>,
    /// Name → class name → which of `functions` are members of it.
    members: HashMap<&'a str, HashMap<String, Vec<usize>>>,
    /// Class name and field → its declarations. Read for chains of members
    /// only.
    fields: HashMap<(&'a str, &'a str), Vec<FieldAs<'a>>>,
    /// The bases of the classes asked about so far.
    direct: RwLock<HashMap<String, Arc<Vec<String>>>>,
    inline: HashSet<String>,
}

/// How deep aliases and return types are followed.
const DEPTH: u8 = 6;

impl<'a> Tables<'a> {
    fn build(files: &[&'a FileFacts], asked: &HashSet<&str>) -> Self {
        let mut t = Self {
            classes: HashSet::new(),
            paths: HashMap::new(),
            names: HashSet::new(),
            aliases: HashMap::new(),
            bases: HashMap::new(),
            functions: HashMap::new(),
            members: HashMap::new(),
            fields: HashMap::new(),
            direct: RwLock::default(),
            inline: files
                .iter()
                .flat_map(|f| &f.cpp_using)
                .filter(|u| u.inline)
                .map(|u| join(&named_scopes(&u.within), &u.path))
                .collect(),
        };
        for f in files {
            for c in &f.classes {
                let path = t.path(&c.class_qn);
                let name = last_segment(&path);
                t.names.insert(name.to_string());
                if !c.base_types.is_empty() {
                    let scope = scope_of(&path).unwrap_or("").to_string();
                    let of = t.bases.entry(name.to_string()).or_default();
                    of.extend(c.base_types.iter().map(|b| Alias {
                        target: b,
                        scope: scope.clone(),
                        file: f,
                    }));
                }
                if t.classes.insert(path.clone()) {
                    t.paths.entry(name.to_string()).or_default().push(path);
                }
            }
            for a in &f.type_aliases {
                // One written in a function's body is that body's.
                if a.scope.ends_with("()") {
                    continue;
                }
                let scope = t.path(&a.scope);
                let all = t.aliases.entry(join(&scope, &a.name)).or_default();
                // Copies of a header say one thing; reading each of them
                // multiplies at every alias of a chain.
                let own = |f: &FileFacts| {
                    let ty = bare_type(&a.replacement);
                    f.cpp_type_params.iter().any(|p| p == ty)
                };
                if all
                    .iter()
                    .any(|b| b.target == a.replacement && own(b.file) == own(f))
                {
                    continue;
                }
                all.push(Alias {
                    target: &a.replacement,
                    scope,
                    file: f,
                });
            }
            for d in &f.definitions {
                // Of an `.mm` file, what the C++ plugin read.
                if (d.cpp_member || !d.declared_return.is_empty() || f.language == "cpp")
                    && asked.contains(d.simple_name.as_str())
                    && !d.is_minted_closure()
                    && !d.attributes.iter().any(|a| a == "macro")
                {
                    let home = t.path(scope_of(&d.qualified_name).unwrap_or(""));
                    let name = d.simple_name.as_str();
                    let of = t.functions.entry(name).or_default();
                    if !home.is_empty() {
                        let class = last_segment(&home).to_string();
                        let members = t.members.entry(name).or_default();
                        members.entry(class).or_default().push(of.len());
                    }
                    of.push(Function {
                        home,
                        file: f,
                        def: d,
                        gives: OnceLock::new(),
                    });
                }
            }
        }
        t
    }

    fn add_fields(&mut self, files: &[&'a FileFacts]) {
        for f in files {
            for x in &f.field_types {
                let held = x.field.strip_suffix(DEREF_SUFFIX);
                let field = held.unwrap_or(&x.field);
                let of = self.fields.entry((&x.owner, field)).or_default();
                let ty = Some(x.type_name.as_str());
                // `Box<T> b;` is two entries.
                if let Some(FieldAs::Class {
                    file,
                    class,
                    held: h,
                }) = of.last_mut()
                    && std::ptr::eq(*file, *f)
                {
                    let slot = if held.is_some() { h } else { class };
                    if slot.is_none() || *slot == ty {
                        *slot = ty;
                        continue;
                    }
                }
                of.push(FieldAs::Class {
                    file: f,
                    class: ty.filter(|_| held.is_none()),
                    held: ty.filter(|_| held.is_some()),
                });
            }
            for t in &f.cpp_typed {
                if let CppPlace::Field(of) = &t.place {
                    let owner = crate::cross_file::cpp_class_name(of);
                    // Its spelling said a part of it.
                    let all = self.fields.entry((owner, &t.name)).or_default();
                    if let Some(FieldAs::Class { file, .. }) = all.last()
                        && std::ptr::eq(*file, *f)
                    {
                        all.pop();
                    }
                    all.push(FieldAs::Written {
                        file: f,
                        of,
                        typed: t,
                    });
                }
            }
        }
    }

    /// A scope path without template arguments, unnamed and inline
    /// namespaces.
    fn path(&self, qn: &str) -> String {
        let path = named_scopes(qn);
        if self.inline.is_empty() || path.is_empty() {
            return path;
        }
        let mut whole = String::new();
        let mut out = String::new();
        for seg in path.split("::") {
            whole = join(&whole, seg);
            if !self.inline.contains(&whole) {
                out = join(&out, seg);
            }
        }
        out
    }

    /// Every path the name `written` may stand for from `scope`, nearest
    /// scope first, then what the file's own `using`s bring.
    fn readings(&self, written: &str, scope: &str, f: &FileFacts) -> Vec<String> {
        let absolute = written.starts_with("::");
        let name = self.path(written.trim_start_matches("::"));
        if name.is_empty() {
            return Vec::new();
        }
        if absolute {
            return vec![name];
        }
        let mut out: Vec<String> = prefixes(scope).map(|p| join(p, &name)).collect();
        let (head, rest) = match name.split_once("::") {
            Some((h, r)) => (h, Some(r)),
            None => (name.as_str(), None),
        };
        let behind = |path: &str| match rest {
            Some(r) => join(path, r),
            None => path.to_string(),
        };
        for u in f.cpp_using.iter().filter(|u| !u.inline) {
            let within = self.path(&u.within);
            if !prefixes(scope).any(|p| p == within) {
                continue;
            }
            if u.directive {
                out.extend(
                    prefixes(&within).map(|p| join(&join(p, &self.path(&u.path)), &name)),
                );
            } else if last_segment(&u.path) == head {
                out.extend(
                    prefixes(&within).map(|p| behind(&join(p, &self.path(&u.path)))),
                );
            }
        }
        for i in &f.imports {
            if i.kind == "namespace-alias" && i.scope.is_none() && i.alias == head {
                out.push(behind(&self.path(&i.path)));
            }
        }
        out
    }

    /// The class the type `written` names in `scope`. A capitalized name
    /// the tree does not place is still a class's; a lower-case one is not.
    fn named(&self, written: &str, scope: &str, f: &FileFacts, depth: u8) -> Value {
        let ty = bare_type(written);
        if depth == 0 || ty.is_empty() {
            return Value::default();
        }
        let ptr = ends_in_pointer(written);
        let pointee = || {
            let held = template_pointee(ty).filter(|_| !ptr)?;
            self.held(held, scope, f, depth - 1)
        };
        let name = ty.split('<').next().unwrap_or(ty).trim();
        let last = last_segment(name);
        if name.starts_with("std::") || f.cpp_type_params.iter().any(|p| p == name) {
            return Value {
                class: None,
                pointee: pointee(),
            };
        }
        let readings = self.readings(name, scope, f);
        for path in &readings {
            if self.classes.contains(path) {
                return Value {
                    class: Some(last_segment(path).to_string()),
                    pointee: pointee(),
                };
            }
            if let Some(all) = self.aliases.get(path) {
                let mut read = all.iter().map(|a| {
                    let mut v = self.named(a.target, &a.scope, a.file, depth - 1);
                    if ptr {
                        v.pointee = None;
                    }
                    v
                });
                let first = read.next().unwrap_or_default();
                return if read.all(|v| v == first) {
                    // `template <class T> using Own = std::unique_ptr<T, D>;`
                    let pointee = first.pointee.or_else(pointee);
                    Value {
                        class: first.class,
                        pointee,
                    }
                } else {
                    Value::default()
                };
            }
        }
        // `Foo::SharedPtr`, which a macro in the class `Foo` declares.
        let in_class = |p: &String| scope_of(p).is_some_and(|o| self.classes.contains(o));
        if name.contains("::") && readings.iter().any(in_class) {
            return Value::default();
        }
        let class = last.starts_with(char::is_uppercase) && last.len() > 1;
        Value {
            class: class.then(|| last.to_string()),
            pointee: pointee(),
        }
    }

    /// The class a smart pointer to `written` reaches. None for what an
    /// outside template makes of a class here (`NiceMock<Log>`): it may have
    /// that class's members.
    fn held(
        &self,
        written: &str,
        scope: &str,
        f: &FileFacts,
        depth: u8,
    ) -> Option<String> {
        let v = self.named(written, scope, f, depth);
        v.class
            .filter(|c| v.pointee.is_none() || self.names.contains(c.as_str()))
    }

    /// What the call `written` (`A::make<T>()`) in `scope` gives.
    fn called(&self, written: &str, scope: &str, f: &FileFacts, depth: u8) -> Value {
        let callee = written.trim_end_matches("()").trim();
        let on_this = callee.strip_prefix(ON_THIS);
        let callee = on_this.unwrap_or(callee);
        let name = named_scopes(callee.trim_start_matches("::"));
        let last = last_segment(&name);
        if CPP_SMART_POINTER_MAKERS.contains(&last) {
            return Value {
                class: None,
                pointee: template_pointee(callee)
                    .and_then(|t| self.held(t, scope, f, depth)),
            };
        }
        if last == CPP_SHARED_FROM_THIS {
            return Value {
                class: None,
                pointee: self.around(scope),
            };
        }
        if name.starts_with("std::") || depth == 0 {
            return Value::default();
        }
        if on_this.is_some() {
            return self.on_this(last, scope, depth);
        }
        let readings = self.readings(callee, scope, f);
        // `Name(1)` makes a `Name`.
        if readings
            .iter()
            .any(|p| self.classes.contains(p) || self.aliases.contains_key(p))
        {
            return self.named(callee, scope, f, depth);
        }
        let Some(all) = self.functions.get(last) else {
            return Value::default();
        };
        let call = sole_argument(callee).map(|argument| Call {
            argument,
            scope,
            file: f,
        });
        for path in &readings {
            let home = scope_of(path).unwrap_or("");
            let mut here = all.iter().filter(|x| x.home == home).peekable();
            if here.peek().is_some() {
                return self.agreed(here, call.as_ref(), depth);
            }
        }
        // Found by inheritance, a `using` elsewhere or an argument's type:
        // what every function of the name returns, for a caller in a class
        // without the members of those it does not derive from. One in no
        // class may be a test, whose macro gives it a fixture.
        match scope_of(&name) {
            None => {
                let near = self.ancestors(scope);
                let found = all.iter().filter(|x| {
                    near.is_empty()
                        || !self.classes.contains(&x.home)
                        || near.contains(last_segment(&x.home))
                });
                self.agreed(found, call.as_ref(), depth)
            }
            Some(of) => {
                let ends = |a: &str, b: &str| {
                    a.strip_suffix(b)
                        .is_some_and(|h| h.is_empty() || h.ends_with("::"))
                };
                let of_it = |x: &&Function| {
                    !x.home.is_empty() && (ends(&x.home, of) || ends(of, &x.home))
                };
                self.agreed(all.iter().filter(of_it), call.as_ref(), depth)
            }
        }
    }

    /// What the member `name` that `this->name()` calls in `scope` gives:
    /// the class's own, else what every member of the name returns.
    fn on_this(&self, name: &str, scope: &str, depth: u8) -> Value {
        let all = self.functions.get(name).map_or(&[][..], Vec::as_slice);
        let class = prefixes(scope).find(|p| self.classes.contains(*p));
        let Some(class) = class else {
            return Value::default();
        };
        let mut own = all.iter().filter(|x| x.home == class).peekable();
        if own.peek().is_some() {
            return self.agreed(own, None, depth);
        }
        let near = self.ancestors(scope);
        let members = all.iter().filter(|x| {
            self.classes.contains(&x.home) && near.contains(last_segment(&x.home))
        });
        self.agreed(members, None, depth)
    }

    /// The names of the classes around `scope` and of all their bases.
    fn ancestors(&self, scope: &str) -> HashSet<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut open: Vec<String> = prefixes(scope)
            .filter(|p| self.classes.contains(*p))
            .map(|p| last_segment(p).to_string())
            .collect();
        while let Some(class) = open.pop() {
            open.extend(self.bases_of(&class).filter(|c| !seen.contains(c)));
            seen.insert(class);
        }
        seen
    }

    /// The names of the classes `class` derives from.
    fn bases_of(&self, class: &str) -> impl Iterator<Item = String> {
        let all = self.bases.get(class).into_iter().flatten();
        all.filter_map(|b| self.named(b.target, &b.scope, b.file, DEPTH).class)
    }

    /// What all of `functions` return, when that is one type.
    fn agreed<'f>(
        &self,
        functions: impl Iterator<Item = &'f Function<'a>>,
        call: Option<&Call<'_>>,
        depth: u8,
    ) -> Value
    where
        'a: 'f,
    {
        let mut agreed: Option<Value> = None;
        for x in functions {
            if x.def.variant == DefVariant::Constructor {
                return Value::default();
            }
            let v = self.returned(x, call, depth);
            match &agreed {
                None => agreed = Some(v),
                Some(a) if *a == v => {}
                Some(_) => return Value::default(),
            }
        }
        agreed.unwrap_or_default()
    }

    /// What `x` returns, a template parameter in it read as the argument
    /// the call writes (`make<Dog>()` of `template <class T> Own<T>
    /// make();`).
    fn returned(&self, x: &Function<'_>, call: Option<&Call<'_>>, depth: u8) -> Value {
        let written = &x.def.declared_return;
        let is_param = |t: &str| x.file.cpp_type_params.iter().any(|p| p == t);
        let given = || {
            let call = call?;
            self.named(
                call.argument,
                call.scope,
                call.file,
                depth.saturating_sub(1),
            )
            .class
        };
        let ty = bare_type(written);
        if is_param(ty) {
            return Value {
                class: given(),
                pointee: None,
            };
        }
        let v = x
            .gives
            .get_or_init(|| self.named(written, &x.home, x.file, DEPTH - 1))
            .clone();
        match template_pointee(ty) {
            Some(p) if is_param(bare_type(p)) => match given() {
                Some(class) => Value {
                    class: v.class,
                    pointee: Some(class),
                },
                None => Value::default(),
            },
            _ => v,
        }
    }

    /// What `written`, the type or the value of a variable declared at `at`,
    /// makes it.
    fn valued(
        &self,
        written: &str,
        vars: &Vars<'a>,
        scope: &str,
        at: u32,
        depth: u8,
    ) -> Value {
        if written == "this" {
            return Value {
                class: self.around(scope),
                pointee: None,
            };
        }
        let own = whole_call(written).is_some_and(|c| c.starts_with(ON_THIS));
        if let Some(chain) = chains::expression(written).filter(|_| !own) {
            return self.chained(&chain, vars, scope, at, depth);
        }
        match written.strip_suffix("()") {
            Some(callee) => self.called(callee, scope, vars.file, depth),
            None => self.named(written, scope, vars.file, depth),
        }
    }

    /// The innermost class around `scope`.
    fn around(&self, scope: &str) -> Option<String> {
        prefixes(scope)
            .find(|p| self.classes.contains(*p))
            .map(|p| last_segment(p).to_string())
    }
}

/// The one template argument a call writes.
struct Call<'a> {
    argument: &'a str,
    scope: &'a str,
    file: &'a FileFacts,
}

/// `T` of `make<T>`; nothing for `cast<A, B>`, whose parameters are in an
/// order the call does not show.
fn sole_argument(callee: &str) -> Option<&str> {
    let inner = callee.strip_suffix('>')?.split_once('<')?.1;
    let mut angle = 0;
    let one = !inner.chars().any(|c| {
        match c {
            '<' | '(' => angle += 1,
            '>' | ')' => angle -= 1,
            _ => {}
        }
        c == ',' && angle == 0
    });
    (one && !inner.is_empty()).then_some(inner)
}

/// `const ns::T<U>* const` → `ns::T<U>`.
pub(crate) fn bare_type(written: &str) -> &str {
    let mut ty = written.trim();
    loop {
        let next = ["const ", "volatile ", "typename ", "struct ", "class "]
            .iter()
            .find_map(|q| ty.strip_prefix(q))
            .or_else(|| ty.strip_suffix(" const"))
            .unwrap_or(ty)
            .trim_matches(|c: char| c == '*' || c == '&' || c.is_whitespace());
        if next == ty {
            // `struct Node { … }`, the target of a `typedef`.
            return ty.split(['{', ';']).next().unwrap_or(ty).trim();
        }
        ty = next;
    }
}

fn ends_in_pointer(written: &str) -> bool {
    written
        .trim_end()
        .trim_end_matches("const")
        .trim_end()
        .ends_with('*')
}

/// What stands before a member called on the object itself.
const ON_THIS: &str = "this->";

/// The called path of a receiver that is one whole call (`A::b(x)` →
/// `A::b`, `this->b(x)` → `this->b`).
fn whole_call(receiver: &str) -> Option<&str> {
    let on_this = if receiver.starts_with(ON_THIS) {
        ON_THIS.len()
    } else {
        0
    };
    let bytes = receiver.as_bytes();
    if bytes.last() != Some(&b')') {
        return None;
    }
    let mut angle = 0i32;
    let open = receiver.char_indices().skip(on_this).find_map(|(i, c)| {
        match c {
            '<' => angle += 1,
            '>' => angle -= 1,
            '(' if angle == 0 => return Some(Some(i)),
            _ if angle == 0 && !(c.is_alphanumeric() || matches!(c, '_' | ':')) => {
                return Some(None);
            }
            _ => {}
        }
        None
    })??;
    let whole = crate::type_hints::matching_paren(bytes, open) == Some(bytes.len() - 1);
    (whole && open > on_this).then_some(&receiver[..open])
}

/// The callee when the receiver of `r` is a call, or reads as the type a
/// capitalized one would make (`Build(x).run()`).
fn called_receiver(r: &cgg_core::RefRecord) -> Option<&str> {
    if r.typed_receiver {
        Some(r.receiver_hint.as_str())
    } else {
        whole_call(&r.receiver_hint)
    }
}

/// What [`settle`] found in one file.
#[derive(Default)]
struct Settled {
    locals: Vec<LocalType>,
    fields: Vec<FieldType>,
    scoped: Vec<ScopedType>,
    params: Vec<CppTyped>,
    /// Reference index and the type of its receiver.
    receivers: Vec<(usize, String)>,
}

/// Types the C++ files' [`FileFacts::cpp_typed`] variables and the
/// receivers that are a call (`A::instance().run()`). Of the variables only
/// the parameters stay in the list, by their class ([`params`]).
pub fn settle(all: &mut [FileFacts]) {
    for f in all.iter_mut().filter(|f| f.language == "cpp") {
        read_aliased_bases(f);
    }
    keep_ambiguous_params(all);
    let settled: Vec<Option<Settled>> = {
        let files: Vec<&FileFacts> = all.iter().filter(|f| f.language == "cpp").collect();
        let mut asked: HashSet<&str> = HashSet::new();
        let mut chained = false;
        for f in &files {
            let values = f.cpp_typed.iter();
            let values = values.filter_map(|t| chains::expression(&t.written));
            for c in values.chain(f.references.iter().filter_map(chains::receiver)) {
                chained = true;
                c.callees(&mut asked);
            }
            let made = f.cpp_typed.iter().map(|t| t.written.as_str());
            let callees = made
                .filter_map(|w| w.strip_suffix("()"))
                .chain(f.references.iter().filter_map(called_receiver));
            asked.extend(callees.map(|c| {
                let last = last_scope_segment(c.strip_prefix(ON_THIS).unwrap_or(c));
                last.split('<').next().unwrap_or(last).trim()
            }));
        }
        if files.is_empty()
            || asked.is_empty() && files.iter().all(|f| f.cpp_typed.is_empty())
        {
            return;
        }
        // A function a header declares may have its body in an `.mm` file.
        let mut files = files;
        files.extend(all.iter().filter(|f| {
            let cpp = |d: &DefRecord| d.cpp_member || !d.declared_return.is_empty();
            f.language == "objc" && f.definitions.iter().any(cpp)
        }));
        let mut tables = Tables::build(&files, &asked);
        if chained {
            tables.add_fields(&files);
        }
        all.par_iter()
            .map(|f| (f.language == "cpp").then(|| read(&tables, f)))
            .collect()
    };
    for (f, s) in all.iter_mut().zip(settled) {
        let Some(s) = s else { continue };
        if !s.locals.is_empty() {
            // `make()`, the call's name standing in for its result.
            let typed: HashSet<(u32, &str)> = s
                .locals
                .iter()
                .map(|l| {
                    let name = l.var_name.strip_suffix(DEREF_SUFFIX);
                    (l.scope_byte, name.unwrap_or(&l.var_name))
                })
                .collect();
            f.local_types.retain(|l| {
                !(l.type_name.ends_with(')')
                    && typed.contains(&(l.scope_byte, l.var_name.as_str())))
            });
        }
        f.local_types.extend(s.locals);
        f.field_types.extend(s.fields);
        f.scoped_types.extend(s.scoped);
        f.cpp_typed = s.params;
        for (i, ty) in s.receivers {
            let r = &mut f.references[i];
            let as_written = std::mem::replace(&mut r.receiver_hint, ty);
            r.typed_receiver = true;
            let entry = (r.site_byte, r.name.clone(), as_written);
            f.untyped_receivers.push(entry.clone());
            f.written_receivers.push(entry);
        }
    }
}

/// Keeps of the template parameters those that share their name with a class
/// or an alias of the tree: only there can a use be taken for that.
fn keep_ambiguous_params(all: &mut [FileFacts]) {
    let params: HashSet<&str> = all
        .iter()
        .flat_map(|f| f.cpp_type_params.iter().map(String::as_str))
        .collect();
    if params.is_empty() {
        return;
    }
    let shared: HashSet<String> = all
        .iter()
        .filter(|f| f.language == "cpp")
        .flat_map(|f| {
            let classes = f.classes.iter();
            classes
                .map(|c| crate::cross_file::cpp_class_name(&c.class_qn))
                .chain(f.type_aliases.iter().map(|a| a.name.as_str()))
        })
        .filter(|c| params.contains(c))
        .map(str::to_string)
        .collect();
    for f in all.iter_mut() {
        f.cpp_type_param_spans.retain(|(n, ..)| shared.contains(n));
    }
}

/// Writes a base named through the file's `namespace n = a::b;` by the path
/// it stands for.
fn read_aliased_bases(f: &mut FileFacts) {
    let aliases: Vec<(&str, &str)> = f
        .imports
        .iter()
        .filter(|i| i.kind == "namespace-alias" && i.scope.is_none())
        .map(|i| (i.alias.as_str(), i.path.as_str()))
        .collect();
    if aliases.is_empty() {
        return;
    }
    let bases = f
        .classes
        .iter_mut()
        .map(|c| &mut c.base_types)
        .chain(f.definitions.iter_mut().map(|d| &mut d.base_types));
    for base in bases.flatten() {
        let Some((head, rest)) = base.split_once("::") else {
            continue;
        };
        if let Some((_, path)) = aliases.iter().find(|(a, _)| *a == head) {
            *base = format!("{path}::{rest}");
        }
    }
}

fn read(tables: &Tables<'_>, f: &FileFacts) -> Settled {
    let mut out = Settled::default();
    let calls: Vec<(usize, &str)> = f
        .references
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, called_receiver(r)?)))
        .collect();
    let chains: Vec<(usize, Chain<'_>)> = f
        .references
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, chains::receiver(r)?)))
        .collect();
    if f.cpp_typed.is_empty() && calls.is_empty() && chains.is_empty() {
        return out;
    }
    let spans = SpanIndex::build(&f.definitions);
    let vars = Vars::new(f, &spans);
    let scope_at = |byte: u32| {
        let d = enclosing_def(f, &spans, byte);
        tables.path(d.and_then(|d| scope_of(&d.qualified_name)).unwrap_or(""))
    };
    for (i, t) in f.cpp_typed.iter().enumerate() {
        let (scope, at) = match &t.place {
            CppPlace::Local(at) | CppPlace::Lambda(at, _) | CppPlace::Param(at) => {
                (scope_at(*at), *at)
            }
            CppPlace::Field(of) => (tables.path(of), 0),
        };
        let v = tables.valued(&t.written, &vars, &scope, at, DEPTH);
        vars.learn(i, &v);
        if !v.is_known() {
            continue;
        }
        let pointee = v.pointee.filter(|_| !t.pointer);
        let named = [
            (t.name.clone(), v.class),
            (format!("{}{DEREF_SUFFIX}", t.name), pointee),
        ];
        for (name, class) in named {
            let Some(class) = class else { continue };
            match &t.place {
                CppPlace::Local(at) => out.locals.push(LocalType {
                    var_name: name,
                    type_name: class,
                    scope_byte: *at,
                    type_module: String::new(),
                }),
                CppPlace::Field(of) => out.fields.push(FieldType {
                    owner: crate::cross_file::cpp_class_name(of).to_string(),
                    field: name,
                    type_name: class,
                }),
                CppPlace::Lambda(start, end) => out.scoped.push(ScopedType {
                    name,
                    type_name: class,
                    start_byte: *start,
                    end_byte: *end,
                }),
                CppPlace::Param(_) => out.params.push(CppTyped {
                    name,
                    place: t.place.clone(),
                    written: class,
                    pointer: t.pointer,
                }),
            }
        }
    }
    for (i, callee) in calls {
        let r = &f.references[i];
        // Most such types are what they say, a class's constructors being
        // functions of its name.
        let last = last_segment(callee);
        if r.typed_receiver
            && (tables.names.contains(last) || !tables.functions.contains_key(last))
        {
            continue;
        }
        let v = tables.called(callee, &scope_at(r.site_byte), f, DEPTH);
        let ty = if r.arrow {
            v.pointee.or(v.class)
        } else {
            v.class
        };
        out.receivers.extend(ty.map(|ty| (i, ty)));
    }
    for (i, chain) in chains {
        let r = &f.references[i];
        let scope = scope_at(r.site_byte);
        let v = tables.chained(&chain, &vars, &scope, r.site_byte, DEPTH);
        let ty = if r.arrow {
            v.pointee.or(v.class)
        } else {
            v.class
        };
        out.receivers.extend(ty.map(|ty| (i, ty)));
    }
    out
}

/// The parameters [`settle`] typed: start of the definition, name (with the
/// `->` suffix for what a smart pointer reaches) and class.
pub(crate) fn params(facts: &FileFacts) -> impl Iterator<Item = (u32, String, String)> {
    facts.cpp_typed.iter().filter_map(|t| match t.place {
        CppPlace::Param(at) => Some((at, t.name.clone(), t.written.clone())),
        _ => None,
    })
}
