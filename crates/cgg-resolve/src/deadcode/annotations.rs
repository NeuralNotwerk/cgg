//! Annotations of a detected framework that no rule recognises.
//!
//! A framework that finds the methods it calls by annotation (`@Tool`,
//! `[KernelFunction]`) calls them reflectively, through no call site. When
//! cgg has a rule for the annotation the method is a root; when the run
//! detected the framework but no rule names that annotation, "nothing
//! calls it" says nothing, so the finding is capped at medium
//! ([`Evidence::UnrecognisedFrameworkAnnotation`]).
//!
//! Strict by construction: the annotation must resolve, through the
//! file's own imports or its written qualifier, to a package under a
//! `detect` prefix of a framework the run detected; a language marker
//! (`@Override`, `[Obsolete]`), an inert library annotation
//! (`cgg_core::stdlib::INERT_ANNOTATIONS`: nullness, thread safety, API
//! status) and an annotation of a package the tree declares never count.
//! PHP's attributes and docblock annotations are read alike: `#[Hook]`
//! through the file's `use`, `@Hook` already written in full.
//! A wildcard import (`import a.b.*`) names no annotation. A bare C#
//! attribute is never resolved by its file: it counts when any `using` it
//! could come from is a detected framework's.

use std::collections::{HashMap, HashSet};

use cgg_core::deadcode::Evidence;
use cgg_core::graph::CallableNode;
use cgg_core::{FileFacts, FileId};

/// Languages whose annotations are imported by name (JVM) or whose
/// attributes come from `using`'d namespaces (C#) or are read through
/// `use` (PHP).
const LANGS: &[&str] = &["java", "kotlin", "scala", "groovy", "csharp", "php"];

pub(crate) struct FrameworkAnnotations<'a> {
    /// `(language, prefix, framework)`, longest prefix first.
    markers: Vec<(&'a str, &'a str, &'a str)>,
    facts: HashMap<FileId, &'a FileFacts>,
    /// Packages and namespaces the tree declares.
    tree_packages: HashSet<&'a str>,
    /// Simple names of the classes the tree declares (C# attribute
    /// classes are matched with and without their `Attribute` suffix).
    tree_classes: HashSet<&'a str>,
}

impl<'a> FrameworkAnnotations<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        markers: &'a [(String, String, String)],
    ) -> Self {
        let mut m: Vec<(&str, &str, &str)> = markers
            .iter()
            .filter(|(l, p, _)| {
                LANGS.contains(&l.as_str())
                    && !p.is_empty()
                    && !p.contains('*')
                    && !is_platform_namespace(l, p)
            })
            .map(|(l, p, f)| (l.as_str(), p.as_str(), f.as_str()))
            .collect();
        m.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.cmp(b)));
        m.dedup();
        let mut by_file = HashMap::new();
        let mut tree_packages = HashSet::new();
        let mut tree_classes = HashSet::new();
        if !m.is_empty() {
            for f in facts
                .iter()
                .filter(|f| LANGS.contains(&f.language.as_str()))
            {
                by_file.insert(f.file, f);
                tree_packages.extend(f.packages.iter().map(String::as_str));
                if f.language == "php" {
                    tree_packages.extend(
                        f.imports
                            .iter()
                            .filter(|i| i.kind == "package" && !i.path.is_empty())
                            .map(|i| i.path.as_str()),
                    );
                }
                for c in &f.classes {
                    let simple = c
                        .class_qn
                        .rsplit(['.', ':'])
                        .next()
                        .unwrap_or(c.class_qn.as_str());
                    tree_classes.insert(simple);
                }
            }
        }
        FrameworkAnnotations {
            markers: m,
            facts: by_file,
            tree_packages,
            tree_classes,
        }
    }

    /// The first annotation of `nd` a detected framework owns and no rule
    /// rooted, as evidence.
    pub(crate) fn evidence_for(&self, nd: &CallableNode) -> Option<Evidence> {
        if self.markers.is_empty() || !LANGS.contains(&nd.language.as_str()) {
            return None;
        }
        let facts = self.facts.get(&nd.file)?;
        for attr in &nd.attributes {
            if cgg_core::stdlib::is_language_marker(&nd.language, attr) {
                continue;
            }
            for name in annotation_names(&nd.language, attr) {
                let simple = name.rsplit(['.', '\\', '@']).next().unwrap_or(name);
                if simple.is_empty()
                    || !simple.starts_with(|c: char| c.is_ascii_uppercase())
                    || cgg_core::stdlib::INERT_ANNOTATIONS.contains(&simple)
                    || (nd.language == "csharp"
                        && cgg_core::stdlib::CSHARP_PLATFORM_ATTRIBUTES.contains(
                            &simple.strip_suffix("Attribute").unwrap_or(simple),
                        ))
                {
                    continue;
                }
                if let Some(framework) =
                    self.owner(&nd.language, facts, name, nd.start_byte)
                {
                    return Some(Evidence::UnrecognisedFrameworkAnnotation {
                        annotation: format!(
                            "{}{simple}",
                            match nd.language.as_str() {
                                "csharp" => "",
                                "php" if attr.starts_with('#') => "#",
                                _ => "@",
                            }
                        ),
                        framework,
                    });
                }
            }
        }
        None
    }

    /// The detected framework `name` (as written) belongs to in `facts`'s
    /// file, if any.
    fn owner(
        &self,
        lang: &str,
        facts: &FileFacts,
        name: &str,
        at: u32,
    ) -> Option<String> {
        if lang == "csharp" {
            return self.csharp_owner(facts, name, at);
        }
        if lang == "php" {
            return self.php_owner(facts, name, at);
        }
        let qualified: String = if name.contains('.') {
            name.to_string()
        } else {
            facts
                .imports
                .iter()
                .filter(|i| i.kind == "import" && i.visible_at(at))
                .find_map(|i| {
                    let path = i.path.trim();
                    let last = path.rsplit('.').next().unwrap_or(path);
                    let bound = if i.alias.is_empty() {
                        last
                    } else {
                        i.alias.as_str()
                    };
                    (bound == name && !path.ends_with('*') && !path.ends_with('_'))
                        .then(|| path.to_string())
                })?
        };
        let package = qualified.rsplit_once('.').map_or("", |(p, _)| p);
        if package.is_empty() || self.in_tree(package) {
            return None;
        }
        self.framework_of(lang, &qualified).map(str::to_string)
    }

    /// PHP: an attribute named absolutely or through a `use` in scope. One
    /// no `use` names is a class of the file's own namespace.
    fn php_owner(&self, facts: &FileFacts, name: &str, at: u32) -> Option<String> {
        // `@Full\Name`: a docblock annotation, already read through its `use`.
        let full = match name.strip_prefix(['\\', '@']) {
            Some(abs) => abs.to_string(),
            None => {
                let (head, rest) = match name.split_once('\\') {
                    Some((h, r)) => (h, Some(r)),
                    None => (name, None),
                };
                let path = facts
                    .imports
                    .iter()
                    .filter(|i| i.kind == "use" && i.visible_at(at))
                    .find(|i| {
                        let path = i.path.trim();
                        match i.alias.trim() {
                            "" => path.rsplit('\\').next().unwrap_or(path),
                            a => a,
                        }
                        .eq_ignore_ascii_case(head)
                    })?
                    .path
                    .trim()
                    .trim_start_matches('\\');
                match rest {
                    Some(rest) => format!("{path}\\{rest}"),
                    None => path.to_string(),
                }
            }
        };
        let (package, _) = full.rsplit_once('\\')?;
        if self.in_tree(package) {
            return None;
        }
        self.framework_of("php", &full).map(str::to_string)
    }

    /// C#: an attribute named bare comes from one of the file's `using`
    /// namespaces; it may be a detected framework's when some `using` of
    /// the file names a namespace under that framework's prefix and the
    /// tree declares no class of that name.
    fn csharp_owner(&self, facts: &FileFacts, name: &str, at: u32) -> Option<String> {
        if name.contains('.') {
            let (ns, _) = name.rsplit_once('.')?;
            if self.in_tree(ns) {
                return None;
            }
            return self.framework_of("csharp", name).map(str::to_string);
        }
        let with_suffix = format!("{name}Attribute");
        if self.tree_classes.contains(name)
            || self.tree_classes.contains(with_suffix.as_str())
        {
            return None;
        }
        // Any outside namespace the file opens could hold the attribute
        // (the platform's own aside, which INERT and language markers
        // cover): with several, each framework is named, because which of
        // them reads it does not matter to a finding that no call
        // reaches. The project's own `using`s are asked only when the
        // file writes none of a framework.
        for ambient in [false, true] {
            let mut owners: Vec<&str> = Vec::new();
            let mut unknown = false;
            for ns in facts
                .imports
                .iter()
                .filter(|i| i.kind == "using" && i.alias.is_empty() && i.visible_at(at))
                .filter(|i| i.is_ambient() == ambient)
                .map(|i| i.path.trim())
                .filter(|ns| !self.in_tree(ns) && !is_platform_namespace("csharp", ns))
            {
                match self.framework_of("csharp", &format!("{ns}.{name}")) {
                    Some(f) if !owners.contains(&f) => owners.push(f),
                    Some(_) => {}
                    None => unknown = true,
                }
            }
            if !owners.is_empty() {
                owners.sort_unstable();
                if unknown {
                    owners.push("another library");
                }
                return Some(owners.join(" or "));
            }
        }
        None
    }

    fn in_tree(&self, package: &str) -> bool {
        self.tree_packages.iter().any(|p| {
            package == *p
                || package.starts_with(p) && package[p.len()..].starts_with(['.', '\\'])
        })
    }

    fn framework_of(&self, lang: &str, qualified: &str) -> Option<&'a str> {
        self.markers.iter().find_map(|(l, p, f)| {
            let p = p.trim_end_matches(['.', '\\']);
            (*l == lang
                && qualified.starts_with(p)
                && qualified[p.len()..].starts_with(['.', '\\'])
                // A PHP rule may name one class (`…\Attribute\Route`):
                // its namespace is the library's.
                || *l == lang
                    && lang == "php"
                    && p.rsplit_once('\\').map(|(ns, _)| ns)
                        == qualified.rsplit_once('\\').map(|(ns, _)| ns))
            .then_some(*f)
        })
    }
}

/// The platform's own namespaces (the .NET base class library under
/// `System`), whose attributes are interop and compiler metadata, never
/// a framework's: a rule detected by them attributes no annotation.
fn is_platform_namespace(lang: &str, ns: &str) -> bool {
    let ns = ns.trim_end_matches('.');
    lang == "csharp" && (ns == "System" || ns.starts_with("System."))
}

/// The annotation names an attribute as stored holds: `@Tool("x")` is
/// `Tool`, `@a.b.Tool` is `a.b.Tool`; a C# list `[A, B("x")]` or a single
/// `McpServerTool`, and a PHP group `#[A, B("x")]`, gives each entry's name.
fn annotation_names<'s>(lang: &str, attr: &'s str) -> Vec<&'s str> {
    let a = attr.trim();
    if lang == "csharp" {
        let inner = a.trim_start_matches('[').trim_end_matches(']');
        return cgg_core::stdlib::split_top_level_commas(inner)
            .into_iter()
            .map(|e| {
                let e = e.trim();
                let e = e.split_once(':').map_or(e, |(target, rest)| {
                    // `[return: X]`, `[method: X]`: the attribute after the target.
                    if target.chars().all(|c| c.is_ascii_lowercase()) {
                        rest.trim()
                    } else {
                        e
                    }
                });
                e.split('(').next().unwrap_or("").trim()
            })
            .filter(|e| !e.is_empty())
            .collect();
    }
    if lang == "php"
        && let Some(group) = a.strip_prefix("#[").and_then(|g| g.strip_suffix(']'))
    {
        return cgg_core::stdlib::split_top_level_commas(group)
            .into_iter()
            .map(|e| e.split('(').next().unwrap_or("").trim())
            .filter(|e| !e.is_empty())
            .collect();
    }
    let Some(rest) = a.strip_prefix('@') else {
        return Vec::new();
    };
    let name = rest.split('(').next().unwrap_or("").trim();
    // A PHP docblock annotation is stored under its full name: the `@` says so.
    let name = match lang {
        "php" => attr.trim().split('(').next().unwrap_or("").trim(),
        _ => name,
    };
    if name.is_empty() {
        Vec::new()
    } else {
        vec![name]
    }
}
