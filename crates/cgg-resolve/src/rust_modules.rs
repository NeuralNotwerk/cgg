//! Name lookup in the inline modules of one Rust file.
//!
//! `mod m { … }` is a scope of its own. A bare name written in it is an
//! item of `m`, a name one of its `use`s brings in, or nothing: neither
//! the items nor the `use`s of the module around it are in scope, unless
//! a glob (`use super::*`, the usual head of a `mod tests`) brings them.

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, ImportRecord, InlineModule};

/// A module of the file: an index into its inline modules, or `None` for
/// the file's own.
type Module = Option<usize>;

/// The inline modules of a file, and what each of them `use`s.
pub(crate) struct RustModules<'a> {
    modules: &'a [InlineModule],
    imports: &'a [ImportRecord],
    /// The crate root (`cgg_resolve`) and the file's module path.
    crate_root: &'a str,
    own: &'a str,
    /// The inline module each inline module is written in.
    parents: Vec<Module>,
    /// The modules of each qualified path (`#[cfg]` twins share one).
    by_path: HashMap<String, Vec<Module>>,
    /// The `use`s written directly in each module, and in its blocks.
    declared: HashMap<Module, Vec<usize>>,
    in_blocks: HashMap<Module, Vec<usize>>,
    /// The `use`s written directly in a module, by the name they bind.
    by_name: HashMap<(Module, &'a str), Vec<usize>>,
    /// Imports known in every module: the crate root, and the crates
    /// `Cargo.toml` renames, both recorded at the file's first byte.
    prelude: Vec<usize>,
}

/// The name an import binds.
fn binding(imp: &ImportRecord) -> &str {
    if imp.alias.is_empty() {
        imp.path.trim().rsplit("::").next().unwrap_or("")
    } else {
        &imp.alias
    }
}

impl<'a> RustModules<'a> {
    /// `None` for a file that is not Rust or has no inline module: every
    /// `use` outside a block is the whole file's there.
    pub(crate) fn build(facts: &'a FileFacts) -> Option<Self> {
        if facts.language != "rust" || facts.inline_modules.is_empty() {
            return None;
        }
        let own = facts.module_path.as_deref()?;
        let modules = facts.inline_modules.as_slice();
        let mut parents: Vec<Module> = Vec::with_capacity(modules.len());
        for m in modules {
            let mut up = parents.len().checked_sub(1);
            while let Some(p) = up.filter(|&p| modules[p].end_byte <= m.start_byte) {
                up = parents[p];
            }
            parents.push(up);
        }
        let mut out = RustModules {
            modules,
            imports: &facts.imports,
            crate_root: own.split("::").next().unwrap_or(own),
            own,
            parents,
            by_path: HashMap::new(),
            declared: HashMap::new(),
            in_blocks: HashMap::new(),
            by_name: HashMap::new(),
            prelude: Vec::new(),
        };
        for m in std::iter::once(None).chain((0..modules.len()).map(Some)) {
            out.by_path.entry(out.path(m)).or_default().push(m);
        }
        for (n, imp) in facts.imports.iter().enumerate() {
            if imp.kind == "crate-root"
                || (imp.site_byte == 0
                    && !imp.alias.is_empty()
                    && !imp.path.contains("::"))
            {
                out.prelude.push(n);
                continue;
            }
            let module = out.at(imp.site_byte);
            let body = module.map(|m| (modules[m].start_byte, modules[m].end_byte));
            if imp.scope == body {
                out.declared.entry(module).or_default().push(n);
                out.by_name
                    .entry((module, binding(imp)))
                    .or_default()
                    .push(n);
            } else {
                out.in_blocks.entry(module).or_default().push(n);
            }
        }
        Some(out)
    }

    /// The innermost inline module holding `byte`.
    fn at(&self, byte: u32) -> Module {
        let mut cur = self
            .modules
            .partition_point(|m| m.start_byte <= byte)
            .checked_sub(1);
        while let Some(m) = cur.filter(|&m| self.modules[m].end_byte <= byte) {
            cur = self.parents[m];
        }
        cur
    }

    fn path(&self, module: Module) -> String {
        match module {
            Some(m) => format!("{}::{}", self.own, self.modules[m].path),
            None => self.own.to_string(),
        }
    }

    /// The qualified name `import` stands for.
    fn target(&self, import: &ImportRecord) -> String {
        crate::cross_file::rewrite_rust_use_path(
            import.path.trim(),
            self.crate_root,
            self.own,
        )
    }

    /// The `use`s of blocks in `module` that are in scope at `site`.
    fn block_uses(&self, module: Module, site: u32) -> impl Iterator<Item = usize> + '_ {
        self.in_blocks
            .get(&module)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |&n| self.imports[n].visible_at(site))
    }

    /// The modules of this file whose names a glob in `module` (or in a
    /// block around `site`) brings in, with whether their private names
    /// come too: they do for a module around the importing one.
    fn glob_modules(&self, module: Module, site: Option<u32>) -> Vec<(Module, bool)> {
        let mut out = Vec::new();
        let blocks = site.into_iter().flat_map(|s| self.block_uses(module, s));
        let globs = self.by_name.get(&(module, "*")).into_iter().flatten();
        for n in blocks.chain(globs.copied()) {
            let target = self.target(&self.imports[n]);
            let Some(target) = target.strip_suffix("::*") else {
                continue;
            };
            for &t in self.by_path.get(target).into_iter().flatten() {
                if t != module {
                    out.push((t, self.encloses(t, module)));
                }
            }
        }
        out
    }

    /// Whether `outer` holds `inner` (or is it).
    fn encloses(&self, outer: Module, inner: Module) -> bool {
        let mut cur = inner;
        while cur != outer {
            let Some(m) = cur else {
                return false;
            };
            cur = self.parents[m];
        }
        true
    }

    /// Where `site` stands for name lookup: its module and the block
    /// `use`s around it. Sites that agree see the same imports.
    pub(crate) fn place(&self, site: u32) -> (Module, Vec<usize>) {
        let module = self.at(site);
        (module, self.block_uses(module, site).collect())
    }

    /// The indices of the imports in scope at `site`, in file order: the
    /// blocks' around it, its module's, and those its globs reach in
    /// other modules of the file, less any a nearer module's `use` hides.
    pub(crate) fn imports_at(&self, site: u32) -> Vec<usize> {
        let module = self.at(site);
        let mut out = self.prelude.clone();
        out.extend(self.block_uses(module, site));
        let mut names: HashSet<&str> = HashSet::new();
        let mut seen: Vec<Module> = Vec::new();
        let mut level = vec![(module, true)];
        while !level.is_empty() {
            let mut next = Vec::new();
            let mut added: Vec<usize> = Vec::new();
            for (m, private) in level {
                if seen.contains(&m) {
                    continue;
                }
                seen.push(m);
                added.extend(self.declared.get(&m).into_iter().flatten().filter(|&&n| {
                    let i = &self.imports[n];
                    (private || i.kind != "use")
                        && (binding(i) == "*" || !names.contains(binding(i)))
                }));
                next.extend(self.beyond(m, private, (m == module).then_some(site)));
            }
            names.extend(added.iter().map(|&n| binding(&self.imports[n])));
            out.extend(added);
            level = next;
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The next level of [`Self::glob_modules`]: private names pass only
    /// through globs that each see them.
    fn beyond(
        &self,
        module: Module,
        private: bool,
        site: Option<u32>,
    ) -> impl Iterator<Item = (Module, bool)> {
        self.glob_modules(module, site)
            .into_iter()
            .map(move |(t, encloses)| (t, private && encloses))
    }

    /// Whether a `use` in scope at `site` binds `name` by name.
    pub(crate) fn imports_name(&self, name: &str, site: u32) -> bool {
        self.imports_at(site)
            .into_iter()
            .any(|n| binding(&self.imports[n]) == name)
    }

    /// The candidates for the bare name `name` written at `site` that are
    /// in scope there, nearest scope first: the module's own items and
    /// `use`s, then what its globs bring. `None`: nothing of this file is,
    /// and the name is another file's to supply.
    pub(crate) fn in_scope<'d, T: Copy>(
        &self,
        candidates: &[T],
        def: impl Fn(T) -> (u32, &'d str),
        name: &str,
        site: u32,
    ) -> Option<Vec<T>> {
        let module = self.at(site);
        let named = |path: &str| -> Vec<T> {
            candidates
                .iter()
                .copied()
                .filter(|c| def(*c).1 == path)
                .collect()
        };
        let mut seen: Vec<Module> = Vec::new();
        let mut level = vec![(module, true)];
        while !level.is_empty() {
            let mut found: Vec<T> = Vec::new();
            let mut elsewhere = false;
            let mut next = Vec::new();
            for (m, private) in level {
                if seen.contains(&m) {
                    continue;
                }
                seen.push(m);
                let here = (m == module).then_some(site);
                // A block's `use` hides the module's own item.
                let mut uses: Vec<usize> = here
                    .into_iter()
                    .flat_map(|s| self.block_uses(m, s))
                    .filter(|&n| binding(&self.imports[n]) == name)
                    .collect();
                if uses.is_empty() {
                    let own = named(&format!("{}::{name}", self.path(m)));
                    // `#[cfg]` twins of one module are told apart by span.
                    let exact: Vec<T> = own
                        .iter()
                        .copied()
                        .filter(|c| self.at(def(*c).0) == m)
                        .collect();
                    found.extend(if exact.is_empty() { own } else { exact });
                    uses.extend(
                        self.by_name
                            .get(&(m, name))
                            .into_iter()
                            .flatten()
                            .filter(|&&n| private || self.imports[n].kind == "pub-use"),
                    );
                }
                elsewhere |= !uses.is_empty();
                for n in uses {
                    found.extend(named(&self.target(&self.imports[n])));
                }
                next.extend(self.beyond(m, private, here));
            }
            if !found.is_empty() {
                return Some(found);
            }
            if elsewhere {
                return None;
            }
            level = next;
        }
        None
    }

    /// Whether `qualified_name` is an item of one of the file's modules, not
    /// a member of a type (nor a function nested in one).
    pub(crate) fn declares(&self, qualified_name: &str) -> bool {
        qualified_name
            .rsplit_once("::")
            .is_some_and(|(module, _)| self.by_path.contains_key(module))
    }

    /// The module a path receiver written at `site` names, when it is
    /// relative: `super`, `self::a`, `crate::x::y`.
    pub(crate) fn receiver_path(&self, receiver: &str, site: u32) -> Option<String> {
        let here = self.path(self.at(site));
        let head = receiver.split("::").next().unwrap_or("");
        matches!(head, "self" | "super" | "crate").then(|| {
            crate::cross_file::rewrite_rust_use_path(receiver, self.crate_root, &here)
        })
    }

    /// The path `name` has if the module around `site` declares it.
    pub(crate) fn own_path(&self, name: &str, site: u32) -> String {
        format!("{}::{name}", self.path(self.at(site)))
    }

    /// The module path `import` is written in.
    pub(crate) fn import_module(&self, import: &ImportRecord) -> String {
        self.path(self.at(import.site_byte))
    }
}

/// A macro's name is scoped by text, not by module, and a definition a
/// macro generates carries the invocation's place, not its module's.
pub(crate) fn scoped_by_module(attributes: &[String]) -> bool {
    !attributes
        .iter()
        .any(|a| a == "macro" || a.starts_with("macro:"))
}

/// Write `use common::f;` through a dependency renamed in `Cargo.toml`
/// (`common = { package = "nkb-common" }`, which the plugin records as `use
/// nkb_common as common`) under the name of the crate it is, when that is a
/// crate of the tree: every later pass looks a path up by the crate's own
/// name.
pub fn settle_renamed_crates(all_facts: &mut [FileFacts]) {
    let roots: std::collections::HashSet<String> = all_facts
        .iter()
        .flat_map(|f| &f.imports)
        .filter(|i| i.kind == "crate-root")
        .map(|i| i.path.clone())
        .collect();
    for f in all_facts.iter_mut().filter(|f| f.language == "rust") {
        let renamed: Vec<(String, String)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "use" && !i.alias.is_empty() && i.alias != i.path)
            .filter(|i| roots.contains(&i.path))
            .map(|i| (i.alias.clone(), i.path.clone()))
            .collect();
        if renamed.is_empty() {
            continue;
        }
        for i in &mut f.imports {
            if matches!(i.kind.as_str(), "use" | "pub-use")
                && let Some((head, rest)) =
                    i.path.trim_start_matches("::").split_once("::")
                && let Some((_, package)) = renamed.iter().find(|(a, _)| a == head)
            {
                i.path = format!("{package}::{rest}");
            }
        }
    }
}
