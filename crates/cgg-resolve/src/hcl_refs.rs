//! Binding what HCL expressions read ([`cgg_core::HclFacts`]) to the blocks
//! that declare it.
//!
//! - A Terraform or Packer name belongs to its module: the files of one
//!   directory. Two root modules that both declare `variable "region"`
//!   never reach each other's.
//! - `module.vpc.id` reaches the `module "vpc"` block, and the `output
//!   "id"` of the directory its `source` names when that is a path of the
//!   tree. The arguments of the block set the variables of that directory.
//! - A test file reads the module of its directory, or of the one above
//!   when it is in `tests/`; a `run` block with a `module` reads that one.
//! - Any other HCL file is alone, and a block nested in another is named
//!   only from inside it.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use cgg_core::graph::{CallEdge, Confidence, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{FileFacts, HclRef};
use cgg_lang::plugins::hcl::{HclKind, hcl_kind};

use crate::cross_file::{CrossFileOutput, enclosing_callable_id};

/// What shares one set of names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Scope {
    Directory(HclKind, PathBuf),
    File(FileId),
}

#[derive(Clone, Copy, Debug)]
struct Block<'a> {
    id: CallableId,
    file: FileId,
    path: &'a Path,
    start: u32,
    /// The span of the block it is written in.
    inside: Option<(u32, u32)>,
}

/// Every HCL block of the run, by the module that declares it.
#[derive(Debug, Default)]
pub(crate) struct HclModules<'a> {
    scopes: HashMap<Scope, HashMap<String, Vec<Block<'a>>>>,
    /// Where a `module` block, or a test's `run` block, gets its module.
    sources: HashMap<(Scope, &'a str), &'a str>,
}

/// `path` without `.` and `a/..`, so that two ways to one directory agree.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn directory(facts: &FileFacts) -> PathBuf {
    normal(facts.path.parent().unwrap_or(Path::new("")))
}

/// The directory a module `source` names, when it is a path.
fn local_source(from: &Path, source: &str) -> Option<PathBuf> {
    (source.starts_with("./") || source.starts_with("../"))
        .then(|| normal(&from.join(source)))
}

/// `override.tf`, `x_override.tf`: its blocks are merged into the ones of
/// the same name.
fn overrides(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s == "override" || s.ends_with("_override"))
}

impl<'a> HclModules<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        by_span: &HashMap<(FileId, u32, u32), CallableId>,
    ) -> Self {
        let mut out = Self::default();
        for f in facts.iter().filter(|f| f.language == "hcl") {
            let scope = Self::declares_in(f);
            let mut aliases: HashMap<u32, &str> = HashMap::new();
            for h in f.hcl.iter() {
                aliases.extend(h.aliases.iter().map(|(b, a)| (*b, a.as_str())));
                for (block, source) in &h.sources {
                    out.sources
                        .insert((scope.clone(), block.as_str()), source.as_str());
                }
            }
            let names = out.scopes.entry(scope).or_default();
            // The definitions around the current one; they come in source
            // order, a block before what it holds.
            let mut around: Vec<(u32, u32)> = Vec::new();
            for d in &f.definitions {
                while around.last().is_some_and(|(_, end)| *end <= d.start_byte) {
                    around.pop();
                }
                let inside = around.last().copied();
                around.push((d.start_byte, d.end_byte));
                let Some(&id) = by_span.get(&(f.file, d.start_byte, d.end_byte)) else {
                    continue;
                };
                let name = match aliases.get(&d.start_byte) {
                    Some(alias) => format!("{}.{alias}", d.qualified_name),
                    None => d.qualified_name.clone(),
                };
                names.entry(name).or_default().push(Block {
                    id,
                    file: f.file,
                    path: &f.path,
                    start: d.start_byte,
                    inside,
                });
            }
        }
        out
    }

    /// Where the blocks of `f` are declared.
    fn declares_in(f: &FileFacts) -> Scope {
        match hcl_kind(&f.path) {
            kind @ (HclKind::Module | HclKind::Packer) => {
                Scope::Directory(kind, directory(f))
            }
            HclKind::Test | HclKind::File => Scope::File(f.file),
        }
    }

    /// The module a test file tests.
    fn tested(&self, f: &FileFacts) -> PathBuf {
        let dir = directory(f);
        let own = Scope::Directory(HclKind::Module, dir.clone());
        if dir.ends_with("tests") && !self.scopes.contains_key(&own) {
            normal(&dir.join(".."))
        } else {
            dir
        }
    }

    /// The blocks `r` may name.
    fn named(&self, f: &FileFacts, r: &HclRef) -> &[Block<'a>] {
        let own = Self::declares_in(f);
        let test = hcl_kind(&f.path) == HclKind::Test;
        let module = |dir| Scope::Directory(HclKind::Module, dir);
        let find = |scope: &Scope| {
            let names = self.scopes.get(scope)?;
            r.targets.iter().find_map(|t| names.get(t))
        };
        let found = if test {
            // The file's own `run` and `provider` blocks come first, but
            // what `through` declares is the module's.
            let output = r.targets.iter().any(|t| t.starts_with("output::"));
            let here = if output { None } else { find(&own) };
            here.or_else(|| {
                let root = self.tested(f);
                let dir = match self.sources.get(&(own, r.through.as_str())) {
                    Some(source) => local_source(&root, source)?,
                    None => root,
                };
                find(&module(dir))
            })
        } else if r.through.is_empty() {
            find(&own)
        } else {
            self.sources
                .get(&(own, r.through.as_str()))
                .and_then(|source| local_source(&directory(f), source))
                .and_then(|dir| find(&module(dir)))
        };
        found.map_or(&[], Vec::as_slice)
    }
}

/// Bind every name the expressions of an HCL file read.
pub(crate) fn resolve_file(
    out: &mut CrossFileOutput,
    facts: &FileFacts,
    modules: &HclModules<'_>,
    by_span: &HashMap<(FileId, u32, u32), CallableId>,
    fanout_cap: usize,
) {
    let Some(hcl) = facts.hcl.as_deref() else {
        return;
    };
    for r in &hcl.refs {
        let mut found: Vec<Block<'_>> = modules
            .named(facts, r)
            .iter()
            .filter(|b| {
                b.inside.is_none_or(|(s, e)| {
                    b.file == facts.file && s <= r.byte && r.byte < e
                })
            })
            .copied()
            .collect();
        // The nearest enclosing block's (`column.id` of this `table`).
        if let Some(near) = found.iter().filter_map(|b| b.inside).max() {
            found.retain(|b| b.inside == Some(near));
        }
        if found.iter().any(|b| !overrides(b.path)) {
            found.retain(|b| !overrides(b.path));
        }
        // OpenTofu reads `main.tofu` in place of `main.tf`: each tool has
        // one block of the name, and a file prefers its own.
        let mut certain = found.len() == 1;
        let own: HashSet<u32> = found
            .iter()
            .filter(|b| b.file == facts.file)
            .map(|b| b.start)
            .collect();
        if !certain && !own.is_empty() {
            certain = own.len() == 1
                && found.iter().all(|b| {
                    b.file == facts.file
                        || b.path.with_extension("") == facts.path.with_extension("")
                });
            found.retain(|b| b.file == facts.file);
        }
        if found.is_empty() || found.len() > fanout_cap.max(1) {
            continue;
        }
        let (confidence, uncertain) = if certain {
            (Confidence::High, None)
        } else {
            (Confidence::Medium, Some(Uncertainty::Candidates))
        };
        let Some(src) = enclosing_callable_id(by_span, facts, r.byte) else {
            out.top_level.push(crate::factories::TopLevelBinding {
                file: facts.file,
                site_byte: r.byte,
                site_line: r.line,
                name: r.targets.first().cloned().unwrap_or_default(),
                targets: found.iter().map(|b| b.id).collect(),
                confidence,
                bound: true,
                exclusive: true,
            });
            continue;
        };
        // A variable's own `validation` reads it: no dependency.
        out.edges
            .extend(found.iter().filter(|b| b.id != src).map(|b| CallEdge {
                src,
                dst: b.id,
                site_line: r.line,
                site_byte: r.byte,
                confidence,
                via: Via::Direct,
                resolver: ResolverId::new("hcl"),
                weight: 1,
                uncertain,
                removed: false,
            }));
    }
}
