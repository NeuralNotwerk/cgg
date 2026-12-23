//! Route paths a Java or Kotlin annotation writes with a constant
//! (`@GetMapping(Paths.USERS)`, `@RequestMapping(Paths.API + "/v1")`).
//!
//! The extractor reads one file. [`settle`] finds the class each constant
//! belongs to the way the language does (a class of the file, an import, the
//! package, an import on demand), reads its value there and records the
//! path as a view ref. A constant it cannot read leaves the path unknown.

use std::collections::HashMap;

use cgg_core::{FileFacts, ViewRef};
use cgg_lang::http::PREFIX_KIND;
use cgg_lang::jvm_constants::{
    ANNOTATION_ROUTE_KIND, PREFIX_CONSTANT_KIND, Part, field_parts, path_parts,
    route_annotation_args,
};

/// How many constants one constant may be built from in turn.
const MAX_DEPTH: usize = 6;

/// A route annotation's path, and where it is written.
struct Site {
    file: usize,
    /// The class whose scope the annotation is in.
    class: String,
    parts: Vec<Part>,
    /// The view ref to record, its path (`name`) still to come.
    path_of: ViewRef,
}

fn jvm(f: &FileFacts) -> bool {
    matches!(f.language.as_str(), "java" | "kotlin")
}

/// Record the path of every route annotation written with a constant.
///
/// Costs nothing where no annotation is. Each class and constant is read
/// once, whatever number of annotations name it.
pub(crate) fn settle(facts: &mut [&mut FileFacts]) {
    let mut sites = Vec::new();
    for (file, f) in facts.iter().enumerate().filter(|(_, f)| jvm(f)) {
        for d in &f.definitions {
            for attr in &d.attributes {
                let Some(parts) = route_annotation_args(attr).and_then(path_parts) else {
                    continue;
                };
                sites.push(Site {
                    file,
                    class: owner_of(&d.qualified_name).to_string(),
                    parts,
                    path_of: ViewRef {
                        kind: ANNOTATION_ROUTE_KIND.into(),
                        name: String::new(),
                        site_line: d.start_line,
                        site_byte: d.start_byte,
                        detail: attr.clone(),
                    },
                });
            }
        }
        for v in &f.view_refs {
            if v.kind != PREFIX_CONSTANT_KIND {
                continue;
            }
            if let Some(parts) = path_parts(&v.name) {
                sites.push(Site {
                    file,
                    class: String::new(),
                    parts,
                    path_of: v.clone(),
                });
            }
        }
    }
    if sites.is_empty() {
        return;
    }
    let mut classes: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, f) in facts.iter().enumerate().filter(|(_, f)| jvm(f)) {
        for c in &f.classes {
            let files = classes.entry(c.class_qn.clone()).or_default();
            if files.last() != Some(&i) {
                files.push(i);
            }
        }
    }
    let mut reader = Reader {
        facts,
        classes,
        texts: HashMap::new(),
        memo: HashMap::new(),
    };
    let mut found = Vec::new();
    for s in sites {
        let path = reader.join(s.file, &s.class, &s.parts, 0);
        let mut v = s.path_of;
        if v.kind == PREFIX_CONSTANT_KIND {
            let annotation = v
                .detail
                .lines()
                .find_map(|l| l.strip_prefix("annotation="))
                .unwrap_or("");
            let Some(path) = path.filter(|p| {
                !p.is_empty() && !cgg_lang::http::names_a_bean(annotation, true, p)
            }) else {
                continue;
            };
            v.kind = PREFIX_KIND.into();
            v.detail = v.detail.lines().next().unwrap_or("").to_string();
            v.name = path;
        } else {
            v.name = path.unwrap_or_default();
        }
        found.push((s.file, v));
    }
    for (file, v) in found {
        facts[file].view_refs.push(v);
    }
}

fn owner_of(qualified: &str) -> &str {
    qualified.rsplit_once('.').map_or("", |(o, _)| o)
}

struct Reader<'a> {
    facts: &'a [&'a mut FileFacts],
    /// The files declaring each class, by qualified name.
    classes: HashMap<String, Vec<usize>>,
    texts: HashMap<usize, Option<String>>,
    /// `(file, class, constant)` to its value.
    memo: HashMap<(usize, String, String), Option<String>>,
}

impl Reader<'_> {
    /// The text `parts` make where `class` of `file` writes them.
    fn join(
        &mut self,
        file: usize,
        class: &str,
        parts: &[Part],
        depth: usize,
    ) -> Option<String> {
        let mut out = String::new();
        for p in parts {
            match p {
                Part::Literal(s) => out.push_str(s),
                Part::Constant(c) => {
                    out.push_str(&self.constant(file, class, c, depth)?);
                }
            }
        }
        Some(out)
    }

    /// The value of the constant written `text` in `class` of `file`.
    fn constant(
        &mut self,
        file: usize,
        class: &str,
        text: &str,
        depth: usize,
    ) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (owner, name) = text.rsplit_once('.').unwrap_or(("", text));
        for class in self.owners(file, class, owner, name) {
            let Some(files) = self.classes.get(&class).cloned() else {
                continue;
            };
            // The file's own copy of a class several modules declare; else
            // all copies must agree.
            let files = if files.contains(&file) {
                vec![file]
            } else {
                files
            };
            let mut value: Option<String> = None;
            for at in files {
                let v = self.field(at, &class, name, depth);
                if v.is_none() || value.is_some() && value != v {
                    value = None;
                    break;
                }
                value = v;
            }
            // A named class is the one meant, whether it has the constant
            // or inherits it; of a bare name's, the first that has it.
            if value.is_some() || !owner.is_empty() {
                return value;
            }
        }
        None
    }

    /// The value of the field `name` of `class`, declared in `file`.
    fn field(
        &mut self,
        file: usize,
        class: &str,
        name: &str,
        depth: usize,
    ) -> Option<String> {
        let key = (file, class.to_string(), name.to_string());
        if let Some(v) = self.memo.get(&key) {
            return v.clone();
        }
        let f = &self.facts[file];
        let package = f.packages.first().map_or("", String::as_str);
        let inner = class
            .strip_prefix(package)
            .map_or(class, |c| c.trim_start_matches('.'));
        let text = self.texts.entry(file).or_insert_with(|| {
            let bytes = std::fs::read(&f.path).ok()?;
            (cgg_lang::longest_line_bytes(&bytes) <= cgg_lang::MINIFIED_LINE_BYTES)
                .then(|| String::from_utf8(bytes).ok())
                .flatten()
        });
        let parts = text.as_deref().and_then(|t| field_parts(t, inner, name));
        let value = parts.and_then(|p| self.join(file, class, &p, depth + 1));
        self.memo.insert(key, value.clone());
        value
    }

    /// The qualified names the class written `owner` can have, first
    /// choice first; for a bare constant `name`, the classes it can be a
    /// field of. Only names the tree declares are kept.
    fn owners(&self, file: usize, class: &str, owner: &str, name: &str) -> Vec<String> {
        let f = &self.facts[file];
        let mut out: Vec<String> = Vec::new();
        // The class and those around it.
        let mut around = class;
        while !around.is_empty() {
            out.push(if owner.is_empty() {
                around.to_string()
            } else {
                format!("{around}.{owner}")
            });
            around = owner_of(around);
        }
        // Kotlin imports a member of an object like a class.
        let of_static = |i: &&cgg_core::ImportRecord| {
            i.kind == "from-import" || f.language == "kotlin"
        };
        if owner.is_empty() {
            for i in f.imports.iter().filter(of_static) {
                if i.alias == name {
                    out.push(owner_of(&i.path).to_string());
                }
            }
            for i in f.imports.iter().filter(of_static) {
                if i.alias == "*" {
                    out.push(i.path.clone());
                }
            }
        } else {
            let (head, rest) = match owner.split_once('.') {
                Some((h, r)) => (h, format!(".{r}")),
                None => (owner, String::new()),
            };
            for i in &f.imports {
                if matches!(i.kind.as_str(), "import" | "from-import")
                    && i.alias == head
                    && !f.star_imports.contains(&i.path)
                {
                    out.push(format!("{}{rest}", i.path));
                }
            }
            match f.packages.first() {
                Some(p) => out.push(format!("{p}.{owner}")),
                None => out.push(owner.to_string()),
            }
            out.extend(f.star_imports.iter().map(|p| format!("{p}.{owner}")));
            // Written with its package.
            out.push(owner.to_string());
        }
        out.retain(|c| self.classes.contains_key(c));
        out
    }
}
