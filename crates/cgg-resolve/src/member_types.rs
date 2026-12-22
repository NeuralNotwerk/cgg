//! Types read off a member of a type (`Db.shared()`, `Db.inst`,
//! `Foo.apply()`), and names a Swift module shares between its files.
//!
//! The Dart, Scala and Swift plugins write the type of a variable or field
//! declared without one as what its value says
//! (`cgg_lang::receiver::value_type`). Where that is a member of a type,
//! what the member is declared to return is known only once every file is
//! read: [`settle_type_members`] replaces each such entry by that type, or
//! drops it.

use cgg_core::{DefRecord, DefVariant, FileFacts, ids::FileId};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Whether `lang`'s plugin writes types [`settle_type_members`] settles.
pub(crate) fn typed_by_value(lang: &str) -> bool {
    matches!(lang, "dart" | "scala" | "swift")
}

/// What the declarations of one member agree it is: `None` when they do
/// not, or when one names no class.
type Agreed = Option<String>;

#[derive(Default)]
struct Members<'a> {
    /// (language, type, member) → its declared type.
    of: HashMap<(&'a str, &'a str, &'a str), Agreed>,
    /// (language, type) the tree declares.
    types: HashSet<(&'a str, &'a str)>,
    /// (language, name) of every function that is no constructor.
    functions: HashSet<(&'a str, &'a str)>,
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['.', ':']).next().unwrap_or(path)
}

/// The type `qualified_name` is a member of, by its last segment.
fn owner_of(d: &DefRecord) -> Option<&str> {
    let head = d.qualified_name.strip_suffix(d.simple_name.as_str())?;
    let head = head.trim_end_matches(['.', ':']);
    (!head.is_empty()).then(|| last_segment(head))
}

impl<'a> Members<'a> {
    fn build(facts: &'a [FileFacts], aliases: &HashMap<String, String>) -> Self {
        let mut m = Self::default();
        for f in facts.iter().filter(|f| typed_by_value(&f.language)) {
            let lang = f.language.as_str();
            for t in &f.type_spans {
                m.types.insert((lang, last_segment(&t.name)));
            }
            for v in &f.view_refs {
                if v.kind == cgg_lang::plugins::CLASS_BASES_KIND {
                    m.types.insert((lang, last_segment(&v.name)));
                }
            }
            for d in &f.definitions {
                let owner = owner_of(d);
                if let Some(o) = owner {
                    m.types.insert((lang, o));
                }
                // What a case class generates is the class's own.
                if d.variant == DefVariant::Constructor
                    || d.attributes.iter().any(|a| a.starts_with("derive:"))
                {
                    continue;
                }
                m.functions.insert((lang, d.simple_name.as_str()));
                if let Some(o) = owner.filter(|_| !d.is_nested_fn()) {
                    let ty = crate::type_hints::declared_return(lang, d);
                    m.add(lang, o, &d.simple_name, ty.map(str::to_string));
                }
            }
        }
        // A field may itself be typed by another's (`static let main =
        // Pool.shared`): two rounds.
        for _ in 0..2 {
            let mut found = Vec::new();
            for f in facts.iter().filter(|f| typed_by_value(&f.language)) {
                let lang = f.language.as_str();
                for ft in &f.field_types {
                    let owner = last_segment(&ft.owner);
                    m.types.insert((lang, owner));
                    if let Some(ty) = m.settled(lang, &ft.type_name, aliases) {
                        found.push((lang, owner, ft.field.as_str(), ty));
                    }
                }
            }
            for (lang, owner, field, ty) in found {
                m.add(lang, owner, field, Some(ty));
            }
        }
        m
    }

    fn add(&mut self, lang: &'a str, owner: &'a str, member: &'a str, ty: Agreed) {
        self.of
            .entry((lang, owner, member))
            .and_modify(|t| {
                if *t != ty {
                    *t = None;
                }
            })
            .or_insert(ty);
    }

    /// `written` as the name of a class; `None` when it is a member no
    /// declaration types.
    fn settled(
        &self,
        lang: &str,
        written: &str,
        aliases: &HashMap<String, String>,
    ) -> Option<String> {
        let class = |t: &str| {
            aliases
                .get(t)
                .filter(|_| lang == "swift")
                .cloned()
                .unwrap_or_else(|| t.to_string())
        };
        let member = written.rsplit_once('.').filter(|(o, m)| {
            o.starts_with(char::is_uppercase) && m.starts_with(char::is_lowercase)
        });
        let Some((owner, member)) = member else {
            return Some(class(written));
        };
        let owner = class(owner);
        let name = member.strip_suffix("()").unwrap_or(member);
        let declared = self.of.get(&(lang, last_segment(&owner), name));
        match (lang, declared) {
            (_, Some(Some(ty))) if ty == "Self" => Some(owner),
            (_, Some(ty)) => ty.as_deref().map(class),
            // `Foo(…)`: the class, unless a function has the name.
            ("scala", None) if member == "apply()" => {
                let last = last_segment(&owner);
                (!self.functions.contains(&(lang, last))).then_some(owner)
            }
            // `Db.named(…)`: a named constructor. An outside type's may be
            // a static function returning anything.
            ("dart", None) if member.ends_with(')') => self
                .types
                .contains(&(lang, last_segment(&owner)))
                .then_some(owner),
            _ => None,
        }
    }
}

/// Replace each type written as a member of a type by the type that member
/// is declared to have, and a Swift `typealias` by what it names. An entry
/// no declaration types is dropped: the variable is then an untyped one.
pub fn settle_type_members(facts: &mut [FileFacts], aliases: &HashMap<String, String>) {
    let edits: Vec<(usize, [Vec<Option<String>>; 3])> = {
        if !facts.iter().any(|f| typed_by_value(&f.language)) {
            return;
        }
        let members = Members::build(facts, aliases);
        facts
            .iter()
            .enumerate()
            .filter(|(_, f)| typed_by_value(&f.language))
            .map(|(i, f)| {
                let settle = |ty: &str| members.settled(&f.language, ty, aliases);
                (
                    i,
                    [
                        f.local_types.iter().map(|t| settle(&t.type_name)).collect(),
                        f.field_types.iter().map(|t| settle(&t.type_name)).collect(),
                        f.module_types
                            .iter()
                            .map(|t| settle(&t.type_name))
                            .collect(),
                    ],
                )
            })
            .collect()
    };
    fn apply<T>(
        entries: &mut Vec<T>,
        types: Vec<Option<String>>,
        slot: impl Fn(&mut T) -> &mut String,
    ) {
        let mut types = types.into_iter();
        entries.retain_mut(|e| match types.next().flatten() {
            Some(ty) => {
                *slot(e) = ty;
                true
            }
            None => false,
        });
    }
    for (i, [locals, fields, modules]) in edits {
        let f = &mut facts[i];
        if f.language != "swift" {
            f.written_types = written_types(f);
        }
        apply(&mut f.local_types, locals, |t| &mut t.type_name);
        apply(&mut f.field_types, fields, |t| &mut t.type_name);
        apply(&mut f.module_types, modules, |t| &mut t.type_name);
    }
}

/// The type names a Dart or Scala file writes: for a variable or a field, in a
/// signature, or as the receiver of a call.
fn written_types(f: &FileFacts) -> Vec<String> {
    fn head(ty: &str) -> &str {
        let end = ty.find(|c: char| !(c.is_alphanumeric() || c == '_'));
        &ty[..end.unwrap_or(ty.len())]
    }
    let named = f
        .local_types
        .iter()
        .map(|t| t.type_name.as_str())
        .chain(f.field_types.iter().map(|t| t.type_name.as_str()))
        .chain(f.module_types.iter().map(|t| t.type_name.as_str()))
        .chain(f.references.iter().map(|r| r.receiver_hint.as_str()))
        .map(head);
    // `api.Foo` is no `Foo` of an unprefixed import.
    let signed = f.definitions.iter().flat_map(|d| {
        d.signature_hint
            .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
            .filter(|t| !t.contains('.'))
    });
    let mut out: Vec<String> = named
        .chain(signed)
        .filter(|t| t.starts_with(char::is_uppercase))
        .map(str::to_string)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// One Scala `object` declaring its own `apply`.
struct ScalaApplies {
    file: FileId,
    package: String,
    /// `a.b.Foo`.
    path: String,
    /// The parameter lists of its `apply`s.
    signatures: Vec<String>,
    /// Those of the case class it accompanies, whose generated `apply` the
    /// call may be of instead.
    generated: Vec<String>,
}

/// Scala `Foo(…)` where an `object Foo` in scope declares an `apply` taking
/// that many arguments is a call of it, not of the class's constructor,
/// which only `new Foo(…)` names: read as the `Foo.apply(…)` it is. Where
/// a case class's generated `apply` takes that many too, the argument types
/// decide, which cgg does not read: the call keeps naming the class. The
/// object is the calling file's, else one an import names, else one of the
/// calling file's package.
pub fn settle_scala_applies(facts: &mut [FileFacts]) {
    let mut by_name: HashMap<String, Vec<ScalaApplies>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "scala") {
        let case_classes: HashSet<&str> = f
            .definitions
            .iter()
            .filter(|d| {
                crate::intra_file::scala_companion_synthesized(
                    &d.simple_name,
                    &d.attributes,
                )
            })
            .filter_map(owner_of)
            .collect();
        for d in &f.definitions {
            if d.simple_name != "apply"
                || d.attributes.iter().any(|a| a.starts_with("derive:"))
            {
                continue;
            }
            let object = f
                .type_spans
                .iter()
                .filter(|t| t.start_byte <= d.start_byte && d.end_byte <= t.end_byte)
                .min_by_key(|t| t.end_byte - t.start_byte)
                .filter(|t| t.kind == "object" && !t.name.is_empty());
            let Some(object) = object else { continue };
            let path = if object.package.is_empty() {
                object.name.clone()
            } else {
                format!("{}.{}", object.package, object.name)
            };
            let objects = by_name
                .entry(last_segment(&object.name).to_string())
                .or_default();
            let signature = d.arity_signature().to_string();
            match objects
                .iter_mut()
                .find(|o| o.file == f.file && o.path == path)
            {
                Some(o) => o.signatures.push(signature),
                None => objects.push(ScalaApplies {
                    file: f.file,
                    package: object.package.clone(),
                    path,
                    signatures: vec![signature],
                    generated: f
                        .definitions
                        .iter()
                        .filter(|c| {
                            c.variant == DefVariant::Constructor
                                && c.simple_name == last_segment(&object.name)
                                && case_classes.contains(c.simple_name.as_str())
                        })
                        .map(|c| c.arity_signature().to_string())
                        .collect(),
                }),
            }
        }
    }
    if by_name.is_empty() {
        return;
    }
    for f in facts.iter_mut().filter(|f| f.language == "scala") {
        let here: HashSet<&str> = f
            .type_spans
            .iter()
            .map(|t| t.package.as_str())
            .chain(
                f.imports
                    .iter()
                    .filter(|i| i.kind == "scala-package")
                    .map(|i| i.path.as_str()),
            )
            .collect();
        let functions: HashSet<&str> = f
            .definitions
            .iter()
            .filter(|d| d.variant != DefVariant::Constructor)
            .map(|d| d.simple_name.as_str())
            .collect();
        let locals = crate::scope::FileLocals::build(f);
        let mut calls: Vec<usize> = Vec::new();
        for (i, r) in f.references.iter().enumerate() {
            let Some(objects) = by_name.get(&r.name) else {
                // A renamed import of the object is not followed.
                continue;
            };
            if !r.receiver_hint.is_empty()
                || r.paren_less
                || r.value_ref
                || r.not_def.is_some()
                || locals.binding_decl_at(&r.name, r.site_byte).is_some()
                || functions.contains(r.name.as_str())
            {
                continue;
            }
            let imported: Vec<&str> = f
                .imports
                .iter()
                .filter(|i| i.kind == "import" && i.visible_at(r.site_byte))
                .filter_map(|i| {
                    let local = if i.alias.is_empty() {
                        last_segment(&i.path)
                    } else {
                        i.alias.as_str()
                    };
                    (local == r.name).then_some(i.path.as_str())
                })
                .collect();
            let object = objects.iter().find(|o| o.file == f.file).or_else(|| {
                if imported.is_empty() {
                    objects.iter().find(|o| here.contains(o.package.as_str()))
                } else {
                    objects.iter().find(|o| {
                        imported.iter().any(|p| {
                            o.path
                                .strip_suffix(p)
                                .is_some_and(|h| h.is_empty() || h.ends_with('.'))
                        })
                    })
                }
            });
            let takes = |signatures: &[String]| {
                signatures.iter().any(|s| {
                    r.arity.is_none_or(|n| {
                        crate::type_hints::accepts_arity(s, n) != Some(false)
                    })
                })
            };
            if object.is_some_and(|o| takes(&o.signatures) && !takes(&o.generated)) {
                calls.push(i);
            }
        }
        for i in calls {
            let r = &mut f.references[i];
            r.receiver_hint = std::mem::replace(&mut r.name, "apply".to_string());
        }
    }
}

/// `(language, member)` a Dart `extension`, a Scala implicit class or a
/// Scala `extension` clause declares: callable through a receiver whose own
/// type declares no such member.
pub fn extension_members(facts: &[FileFacts]) -> HashSet<(String, String)> {
    let mut out = HashSet::new();
    let mut add = |f: &FileFacts, name: &str| {
        out.insert((f.language.clone(), name.to_string()));
    };
    for f in facts {
        match f.language.as_str() {
            // The plugin records an extension's member under no owner.
            "dart" => f
                .definitions
                .iter()
                .filter(|d| d.qualified_name == d.simple_name)
                .for_each(|d| add(f, &d.simple_name)),
            "scala" => {
                let implicit: HashSet<&str> = f
                    .definitions
                    .iter()
                    .filter(|d| {
                        d.signature_hint.contains("implicit ")
                            && d.signature_hint.contains("class ")
                    })
                    .map(|d| d.simple_name.as_str())
                    .collect();
                f.definitions
                    .iter()
                    .filter(|d| owner_of(d).is_some_and(|o| implicit.contains(o)))
                    .for_each(|d| add(f, &d.simple_name));
                f.view_refs
                    .iter()
                    .filter(|v| v.kind == cgg_lang::plugins::scala::EXTENSION_METHOD_KIND)
                    .for_each(|v| add(f, &v.name));
            }
            _ => {}
        }
    }
    out
}

/// A Swift global is seen by every file of its module: each file calling
/// through a name it does not declare itself gets the type the tree's
/// globals of that name agree on. A `private` or `fileprivate` one spans
/// its own file only ([`cgg_core::ModuleType::end_byte`]).
pub fn share_swift_globals(facts: &mut [FileFacts]) {
    let mut globals: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut untyped: HashSet<String> = HashSet::new();
    for f in facts.iter().filter(|f| f.language == "swift") {
        for m in f.module_types.iter().filter(|m| m.end_byte == u32::MAX) {
            if m.type_name.is_empty() {
                untyped.insert(m.var_name.clone());
                continue;
            }
            globals
                .entry(m.var_name.clone())
                .and_modify(|t| {
                    if t.as_ref() != Some(&m.type_name) {
                        *t = None;
                    }
                })
                .or_insert_with(|| Some(m.type_name.clone()));
        }
    }
    globals.retain(|name, ty| ty.is_some() && !untyped.contains(name));
    if globals.is_empty() {
        return;
    }
    for f in facts.iter_mut().filter(|f| f.language == "swift") {
        let named: std::collections::BTreeSet<&str> = f
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .filter(|r| globals.contains_key(*r))
            .filter(|r| f.module_types.iter().all(|m| m.var_name != **r))
            .collect();
        let shared: Vec<cgg_core::ModuleType> = named
            .into_iter()
            .filter_map(|name| {
                Some(cgg_core::ModuleType {
                    var_name: name.to_string(),
                    type_name: globals.get(name)?.clone()?,
                    decl_byte: u32::MAX,
                    start_byte: 0,
                    end_byte: u32::MAX,
                    mutable: false,
                })
            })
            .collect();
        f.module_types.extend(shared);
    }
}
