//! JVM entries no attribute, base method or registrar names: a method
//! known by an annotation on its parameter, the constructor of a class the
//! host builds, and what configuration files name
//! (`cgg_lang::jvm_config`).

use std::path::Path;

use cgg_core::frameworks::{EntryShape, TrustKind};
use cgg_core::graph::CallableNode;
use cgg_lang::jvm_config::NamedEntries;

use super::*;

/// The annotations written on the parameters of `signature`, by last name
/// segment, use-site targets dropped (`@param:Observes`).
fn parameter_annotations<'s>(signature: &'s str, name: &str) -> Vec<&'s str> {
    let mut out = Vec::new();
    let Some(open) = signature.find(&format!("{name}(")) else {
        return out;
    };
    let list = &signature[open + name.len() + 1..];
    let mut depth = 1usize;
    let mut chars = list.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            '"' | '\'' => {
                while let Some((_, s)) = chars.next() {
                    if s == '\\' {
                        chars.next();
                    } else if s == c {
                        break;
                    }
                }
            }
            // An annotation's own arguments sit one level down.
            '@' if depth == 1 => {
                let rest = &list[i + 1..];
                let end = rest
                    .find(|c: char| !(c.is_alphanumeric() || "_.:".contains(c)))
                    .unwrap_or(rest.len());
                out.push(rest[..end].rsplit(['.', ':']).next().unwrap_or(""));
            }
            _ => {}
        }
    }
    out
}

/// Methods with a parameter annotated as `rules::parameter_annotations_for`
/// names (`void on(@Observes Order o)`), in a file importing the
/// annotation's package.
pub(super) fn match_parameter_annotations(
    graph: &Graph,
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    let wanted = rules::parameter_annotations_for(&rule.id, &rule.language);
    if wanted.is_empty() {
        return;
    }
    for (id, node) in &graph.callables {
        if node.language != rule.language
            || node.synthetic
            || !node.signature_hint.contains('@')
            || !evidence.file_carries(&rule.id, &rule.language, node.file)
        {
            continue;
        }
        let Some(hit) = parameter_annotations(&node.signature_hint, &node.simple_name)
            .into_iter()
            .find(|a| wanted.contains(a))
        else {
            continue;
        };
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::Attribute,
            route: String::new(),
            target: *id,
            target_name: node.qualified_name.clone(),
            evidence: format!("takes an `@{hit}` parameter"),
            file: node.file,
            site_line: node.start_line,
            node: rule.node,
        });
    }
}

/// Whether a node is what a Kotlin `object` runs when it is first used.
fn is_object_initializer(node: &CallableNode) -> bool {
    node.language == "kotlin" && node.simple_name == cgg_core::STATIC_INITIALIZER_NAME
}

/// The path of the class a constructor builds. Kotlin's class node is its
/// primary constructor and carries the class's own path; an `object`'s
/// initializer sits under it.
fn constructed_class(node: &CallableNode) -> &str {
    if node.language == "kotlin" && !is_object_initializer(node) {
        &node.qualified_name
    } else {
        crate::names::split_last_segment(&node.qualified_name)
            .map(|(o, _)| o)
            .unwrap_or("")
    }
}

/// Whether the words before the class's name in a Kotlin class node's
/// signature hold `word` (`abstract class Base(…)`, `interface Port`).
pub(crate) fn kotlin_declared(node: &CallableNode, word: &str) -> bool {
    node.language == "kotlin"
        && node
            .signature_hint
            .split_whitespace()
            .take_while(|w| !w.starts_with(node.simple_name.as_str()))
            .any(|w| w == word)
}

/// The constructors of classes whose base chain reaches a base the host
/// constructs (`rules::host_constructs`): the sole one, or the one taking
/// no arguments. An abstract class counts only where a class built this
/// way derives it.
pub(super) fn match_host_constructed(
    graph: &Graph,
    idx: &BaseTypeIndex,
    rule: &FrameworkRule,
    accept: &dyn Fn(&str, FileId) -> bool,
    out: &mut Vec<FrameworkEntry>,
) {
    if !rules::host_constructs(&rule.id, &rule.language) {
        return;
    }
    let mut wanted = match rules::host_constructed_of(&rule.id) {
        Some(bases) => bases.iter().map(|b| b.to_string()).collect(),
        None => rule.base_types.clone(),
    };
    wanted.extend(
        rules::host_constructed_bases(&rule.id, &rule.language)
            .iter()
            .map(|b| b.to_string()),
    );
    struct Class<'g> {
        ctors: Vec<(CallableId, &'g CallableNode)>,
        bases: &'g [String],
        hit: String,
        is_abstract: bool,
    }
    let mut classes: BTreeMap<(FileId, &str), Option<Class>> = BTreeMap::new();
    for (id, node) in &graph.callables {
        if node.language != rule.language
            || node.synthetic
            || node.kind != CallableKind::Constructor
            // A harness reads a spec's `object`; anything else constructs
            // a class, never an object.
            || rule.kind != TrustKind::Test && is_object_initializer(node)
        {
            continue;
        }
        let path = constructed_class(node);
        let class = classes.entry((node.file, path)).or_insert_with(|| {
            let (_, bases, _) = idx
                .by_owner
                .get(last_segment(path))?
                .iter()
                .find(|(o, _, at)| o == path && *at == node.file)?;
            if kotlin_declared(node, "interface") {
                return None;
            }
            let context = crate::names::split_last_segment(path)
                .map(|(o, _)| o)
                .unwrap_or("");
            let hit = find_in_base_chain(
                bases,
                context,
                node.file,
                &idx.by_owner,
                &wanted,
                false,
                accept,
            )?;
            Some(Class {
                ctors: Vec::new(),
                bases,
                hit,
                is_abstract: ["abstract", "sealed"]
                    .iter()
                    .any(|w| kotlin_declared(node, w)),
            })
        });
        if let Some(c) = class {
            c.ctors.push((*id, node));
        }
    }
    let classes: Vec<Class> = classes.into_values().flatten().collect();
    let derived: HashSet<&str> = classes
        .iter()
        .flat_map(|c| c.bases)
        .map(|b| last_segment(b.split(['<', '(']).next().unwrap_or(b).trim()))
        .collect();
    for c in &classes {
        let chosen = match c.ctors.as_slice() {
            [one] => one,
            many => {
                let mut bare = many.iter().filter(|(_, n)| !declares_parameters(n));
                match (bare.next(), bare.next()) {
                    (Some(one), None) => one,
                    _ => continue,
                }
            }
        };
        let (id, node) = *chosen;
        if c.is_abstract && !derived.contains(node.simple_name.as_str()) {
            continue;
        }
        out.push(FrameworkEntry {
            framework: rule.id.clone(),
            kind: rule.kind,
            shape: EntryShape::BaseType,
            route: String::new(),
            target: id,
            target_name: node.qualified_name.clone(),
            evidence: format!("constructs a `{}`", c.hit),
            file: node.file,
            site_line: node.start_line,
            // A test class's constructor is a case of the harness (its body
            // holds the tests); any other is live and handles nothing.
            node: rule.node && rule.kind == TrustKind::Test && !c.is_abstract,
        });
    }
}

/// How many leading directories two paths share.
fn shared_directories(a: &Path, b: &Path) -> usize {
    a.components()
        .zip(b.components())
        .take_while(|(x, y)| x == y)
        .count()
}

/// The class file name Kotlin gives a file's top-level functions:
/// `Application.kt` is `ApplicationKt`.
fn kotlin_file_class(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut chars = stem.chars();
    let head: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let tail: String = chars
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{head}{tail}Kt")
}

/// The callables configuration files name: each listed service provider's
/// constructor taking no arguments, a root mark (`ServiceLoader`
/// constructs it), and each function a `rules::CONFIG_ENTRIES` key lists.
/// Of several of one name (a class two modules declare), those nearest to
/// the file in the tree.
pub(super) fn config_entries(
    graph: &Graph,
    facts: &[FileFacts],
    files: &[NamedEntries],
) -> Vec<FrameworkEntry> {
    if files.is_empty() {
        return Vec::new();
    }
    // `@file:JvmName("Server")`: the file's class has that name only.
    let named_classes: &HashMap<FileId, &str> = &facts
        .iter()
        .filter(|f| f.language == "kotlin")
        .flat_map(|f| f.view_refs.iter().map(move |v| (f.file, v)))
        .filter(|(_, v)| v.kind == cgg_lang::plugins::KOTLIN_FILE_CLASS_KIND)
        .map(|(file, v)| (file, v.name.as_str()))
        .collect();
    let scala_owners = crate::jvm_calls::scala_owners(graph, facts);
    // What each callable may be named as.
    let mut providers: BTreeMap<String, Vec<CallableId>> = BTreeMap::new();
    let mut functions: BTreeMap<String, Vec<CallableId>> = BTreeMap::new();
    for (id, node) in &graph.callables {
        if node.synthetic
            || !matches!(
                node.language.as_str(),
                "java" | "kotlin" | "groovy" | "scala"
            )
        {
            continue;
        }
        // Scala names carry no package. No key of `CONFIG_ENTRIES` lists a
        // Scala function.
        if node.language == "scala" {
            if node.kind == CallableKind::Constructor
                && crate::type_hints::param_list(&node.signature_hint)
                    .is_none_or(|p| p.trim().is_empty())
                && let Some(class) = scala_owners.get(id)
            {
                providers.entry(class.clone()).or_default().push(*id);
            }
            continue;
        }
        if node.kind == CallableKind::Constructor {
            if is_object_initializer(node) {
                continue;
            }
            if node.language == "kotlin" || !declares_parameters(node) {
                providers
                    .entry(constructed_class(node).to_string())
                    .or_default()
                    .push(*id);
            }
            continue;
        }
        functions
            .entry(node.qualified_name.clone())
            .or_default()
            .push(*id);
    }
    let mut out = Vec::new();
    for f in files {
        for name in &f.names {
            let found: Vec<CallableId> = match f.entries {
                None => providers
                    .get(&name.replace('$', "."))
                    .cloned()
                    .unwrap_or_default(),
                Some(e) => {
                    let in_file_class = name.rsplit_once('.').and_then(|(class, m)| {
                        let (package, class) =
                            class.rsplit_once('.').unwrap_or(("", class));
                        let sep = if package.is_empty() { "" } else { "." };
                        Some((functions.get(&format!("{package}{sep}{m}"))?, class))
                    });
                    let from_file = in_file_class.into_iter().flat_map(|(ids, class)| {
                        ids.iter().filter(move |id| {
                            graph
                                .callables
                                .get(*id)
                                .and_then(|n| graph.files.get(&n.file))
                                .is_some_and(|f| match named_classes.get(&f.id) {
                                    Some(name) => *name == class,
                                    None => kotlin_file_class(&f.path) == class,
                                })
                        })
                    });
                    from_file
                        .chain(functions.get(name).into_iter().flatten())
                        .filter(|id| {
                            graph.callables.get(*id).is_some_and(|n| {
                                n.language == e.language
                                    && n.signature_hint
                                        .split(|c: char| {
                                            !(c.is_alphanumeric() || c == '_')
                                        })
                                        .any(|w| w == e.takes)
                            })
                        })
                        .copied()
                        .collect()
                }
            };
            let near = |id: &CallableId| {
                graph
                    .callables
                    .get(id)
                    .and_then(|n| graph.files.get(&n.file))
                    .map_or(0, |g| shared_directories(&f.path, &g.path))
            };
            let best = found.iter().map(near).max().unwrap_or(0);
            for id in found.iter().filter(|id| near(id) == best) {
                let Some(node) = graph.callables.get(id) else {
                    continue;
                };
                let file = f.path.file_name().unwrap_or_default().to_string_lossy();
                out.push(FrameworkEntry {
                    framework: f
                        .entries
                        .map_or(rules::SERVICE_LOADER_RULE, |e| e.rule)
                        .to_string(),
                    kind: TrustKind::Lifecycle,
                    shape: EntryShape::StringTarget,
                    route: String::new(),
                    target: *id,
                    target_name: node.qualified_name.clone(),
                    evidence: match f.entries {
                        None => format!("provider of META-INF/services/{file}"),
                        Some(_) => format!("named in {file}"),
                    },
                    file: node.file,
                    site_line: node.start_line,
                    node: f.entries.is_some(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_annotations_are_read_at_their_own_level() {
        let read = |sig| parameter_annotations(sig, "on");
        assert_eq!(read("void on(@Observes Order o)"), ["Observes"]);
        assert_eq!(
            read("void on(int x, @a.b.ObservesAsync(during = X) final @Q(\")\") T<A> t)"),
            ["ObservesAsync", "Q"]
        );
        assert_eq!(read("fun on(@param:Observes o: Order)"), ["Observes"]);
        assert!(read("@Observes void on(Order o) @Late").is_empty());
        assert!(read("void on(@").iter().all(|a| a.is_empty()));
        assert!(read("void on(\"\\").is_empty());
        assert!(read("void off(@Observes Order o)").is_empty());
    }

    #[test]
    fn a_kotlin_file_names_its_class() {
        assert_eq!(kotlin_file_class(Path::new("a/app.kt")), "AppKt");
        assert_eq!(kotlin_file_class(Path::new("my-mod.v2.kt")), "My_mod_v2Kt");
    }
}
