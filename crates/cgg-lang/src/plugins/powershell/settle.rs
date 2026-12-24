//! What a PowerShell file's names mean once every file is read.
//!
//! PowerShell ignores case: `get-foo` calls `function Get-Foo`, and `$x.run()`
//! the method `Run`. Each call takes the spelling that declares it, as
//! [`super::super::apex::settle_case`] does for Apex, so the linker's exact
//! comparisons hold. The tree's own modules and classes are known here too:
//! `Mod\Get-X` is `Get-X` only when `Mod` is a module of the tree, and a
//! receiver's written type is read only when a class of the tree has it.

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, STRING_REF_HINT};

/// Every spelling a set of declarations gives a name, by its lower case.
#[derive(Default)]
struct Spellings(HashMap<String, Vec<String>>);

impl Spellings {
    fn declare(&mut self, name: &str) {
        let of = self.0.entry(name.to_ascii_lowercase()).or_default();
        if !of.iter().any(|s| s == name) {
            of.push(name.to_string());
        }
    }

    fn all(&self, lower: &str) -> &[String] {
        self.0.get(lower).map_or(&[], Vec::as_slice)
    }
}

/// The spelling `written` is declared with: the calling file's own first,
/// then as written, then the one the tree has. `None` when no declaration
/// has the name, or several spell it otherwise.
fn declared<'a>(
    written: &str,
    own: &'a Spellings,
    tree: &'a Spellings,
) -> Option<&'a str> {
    let lower = written.to_ascii_lowercase();
    let exact = |s: &'a [String]| s.iter().find(|x| *x == written);
    let (own, tree) = (own.all(&lower), tree.all(&lower));
    exact(own)
        .or(own.first())
        .or_else(|| exact(tree))
        .or(match tree {
            [one] => Some(one),
            _ => None,
        })
        .map(String::as_str)
}

/// The class a method's qualified name puts it in.
fn owner(qualified: &str, simple: &str) -> Option<String> {
    qualified
        .strip_suffix(simple)?
        .strip_suffix('.')
        .map(str::to_string)
}

/// The names one set of files declares.
#[derive(Default)]
struct Names {
    functions: Spellings,
    methods: Spellings,
    types: Spellings,
}

impl Names {
    fn declare(&mut self, f: &FileFacts) {
        for d in &f.definitions {
            match owner(&d.qualified_name, &d.simple_name) {
                Some(class) => {
                    self.methods.declare(&d.simple_name);
                    self.types.declare(&class);
                }
                None => self.functions.declare(&d.simple_name),
            }
        }
    }
}

/// Settle the calls of every PowerShell file of the run. See the module
/// docs.
pub fn settle(facts: &mut [&mut FileFacts]) {
    let mut tree = Names::default();
    let mut modules: HashSet<String> = HashSet::new();
    // How many files declare each function, by its name in lower case.
    let mut declaring: HashMap<String, usize> = HashMap::new();
    for f in facts.iter() {
        tree.declare(f);
        let names: HashSet<String> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.to_ascii_lowercase())
            .collect();
        for n in names {
            *declaring.entry(n).or_default() += 1;
        }
        let ext = f.path.extension().map(|e| e.to_ascii_lowercase());
        if ext.is_some_and(|e| e == "psm1" || e == "psd1")
            && let Some(stem) = f.path.file_stem()
        {
            modules.insert(stem.to_string_lossy().to_ascii_lowercase());
        }
    }
    for f in facts.iter_mut() {
        let mut own = Names::default();
        own.declare(f);
        for d in &mut f.definitions {
            for b in &mut d.base_types {
                if let Some(t) = declared(b, &own.types, &tree.types) {
                    *b = t.to_string();
                }
            }
        }
        // What each member call's receiver was written to hold (see
        // `PowerShellWalker::type_receivers`). Read here and nowhere else.
        let held: HashMap<(u32, String), (String, bool)> =
            std::mem::take(&mut f.local_types)
                .into_iter()
                .map(|t| {
                    let weak = !t.type_module.is_empty();
                    ((t.scope_byte, t.var_name), (t.type_name, weak))
                })
                .collect();
        for r in &mut f.references {
            if r.receiver_hint == STRING_REF_HINT {
                continue;
            }
            if r.value_ref
                || r.receiver_hint == cgg_core::VALUE_REF_HINT
                || r.receiver_hint.is_empty() && !r.dot_call
            {
                if let Some((module, name)) = r.name.rsplit_once('\\')
                    && modules.contains(&module.to_ascii_lowercase())
                    && declaring.get(&name.to_ascii_lowercase()) == Some(&1)
                {
                    r.name = name.to_string();
                }
                if let Some(n) = declared(&r.name, &own.functions, &tree.functions)
                    && n != r.name
                {
                    r.name = n.to_string();
                }
                continue;
            }
            if let Some((t, weak)) = held.get(&(r.site_byte, r.receiver_hint.clone()))
                && let Some(t) = declared(t, &own.types, &tree.types)
            {
                r.receiver_hint = t.to_string();
                r.typed_receiver = true;
                r.weak_receiver_type |= *weak;
                r.dot_call = false;
            } else if r.dot_call {
                // `$this.Field`, of a type the tree does not declare.
                r.receiver_hint.clear();
                r.weak_receiver_type = true;
            } else if let Some(t) = declared(&r.receiver_hint, &own.types, &tree.types)
                && t != r.receiver_hint
                && r.path_receiver
            {
                r.receiver_hint = t.to_string();
            }
            let names =
                if r.typed_receiver && r.name.eq_ignore_ascii_case(&r.receiver_hint) {
                    (&own.types, &tree.types)
                } else {
                    (&own.methods, &tree.methods)
                };
            if let Some(n) = declared(&r.name, names.0, names.1)
                && n != r.name
            {
                r.name = n.to_string();
            }
        }
    }
}
