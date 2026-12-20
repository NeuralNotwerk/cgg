//! Telling apart nodes whose names repeat.
//!
//! A mermaid node is labelled with its qualified name, and names repeat:
//! every Go command's `main`, a method of one name in sibling packages of
//! a dynamic language, two overloads in one file. JSON carries each node's
//! file, mermaid carries nothing else, so a diagram in which half the
//! labels repeat (as on one TypeScript tree, 968 of 1,867) cannot say
//! which `main` an arrow reaches. A name that occurs once keeps its bare
//! label; a name that repeats gets ` @ ` and the shortest tail of its
//! file's path that no other node of that name shares, plus `:line` when
//! the name repeats within one file (and `#k`, in graph order, when even
//! the line is shared, as in a minified file):
//!
//! ```text
//! N3["main @ cmd/gen/main.go"]
//! N9["main @ cmd/serve/main.go"]
//! N12["Parse @ parser.ts:40"]
//! ```
//!
//! [`split_location`] reads one back.

use std::collections::HashMap;

use cgg_core::Graph;
use cgg_core::ids::CallableId;

/// Separates a qualified name from the location that tells it apart.
pub const LOCATION_SEPARATOR: &str = " @ ";

/// The location to append to each node whose qualified name another node
/// of `graph` shares. Nodes absent from the map keep their bare name.
pub fn disambiguating_locations(graph: &Graph) -> HashMap<CallableId, String> {
    let mut by_name: HashMap<&str, Vec<CallableId>> = HashMap::new();
    for (id, node) in &graph.callables {
        by_name
            .entry(node.qualified_name.as_str())
            .or_default()
            .push(*id);
    }
    let mut out = HashMap::new();
    for ids in by_name.values().filter(|ids| ids.len() > 1) {
        // (id, path segments, line) — a node with no source file (a
        // synthetic sentinel) has nothing to show and keeps its name.
        let located: Vec<(CallableId, Vec<&str>, u32)> = ids
            .iter()
            .filter_map(|id| {
                let node = &graph.callables[id];
                let path = graph.files.get(&node.file)?.path.to_str()?;
                if path.is_empty() {
                    return None;
                }
                let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
                Some((*id, segs, node.start_line))
            })
            .collect();
        // Each distinct path's shortest tail no other path of this name
        // ends the same way, found a depth at a time so a name repeated
        // thousands of times (`init`, `String`) costs paths × depth. A
        // path that is all of another's tail (`b.go` beside `a/b.go`) is
        // shown whole, which still differs.
        let mut per_file: HashMap<&[&str], usize> = HashMap::new();
        let mut per_line: HashMap<(&[&str], u32), usize> = HashMap::new();
        for (_, segs, line) in &located {
            *per_file.entry(segs.as_slice()).or_default() += 1;
            *per_line.entry((segs.as_slice(), *line)).or_default() += 1;
        }
        let paths: Vec<&[&str]> = {
            let mut p: Vec<&[&str]> = per_file.keys().copied().collect();
            p.sort_unstable();
            p
        };
        let mut depth: HashMap<&[&str], usize> = HashMap::new();
        let deepest = paths.iter().map(|p| p.len()).max().unwrap_or(0);
        for k in 1..=deepest {
            if depth.len() == paths.len() {
                break;
            }
            let mut tails: HashMap<&[&str], usize> = HashMap::new();
            for p in &paths {
                *tails.entry(tail(p, k)).or_default() += 1;
            }
            for p in &paths {
                if !depth.contains_key(p) && (tails[tail(p, k)] == 1 || k >= p.len()) {
                    depth.insert(p, k);
                }
            }
        }
        // Nodes no path or line tells apart (functions of a minified
        // file sharing its one line) are numbered in graph order.
        let mut seen: HashMap<(&[&str], u32), u32> = HashMap::new();
        for (id, segs, line) in &located {
            let key = segs.as_slice();
            let k = depth.get(key).copied().unwrap_or(segs.len());
            let mut loc = tail(segs, k).join("/");
            if per_file[key] > 1 && *line > 0 {
                loc.push(':');
                loc.push_str(&line.to_string());
            }
            if per_line[&(key, *line)] > 1 {
                let n = seen.entry((key, *line)).or_default();
                *n += 1;
                loc.push('#');
                loc.push_str(&n.to_string());
            }
            out.insert(*id, loc);
        }
    }
    out
}

fn tail<'a>(segs: &'a [&'a str], k: usize) -> &'a [&'a str] {
    &segs[segs.len().saturating_sub(k)..]
}

/// Split a label written as `name @ location` (tags already removed)
/// into the name and, when present, the location's path tail and line.
pub fn split_location(label: &str) -> (&str, Option<(&str, Option<u32>)>) {
    let Some(i) = label.rfind(LOCATION_SEPARATOR) else {
        return (label, None);
    };
    let (name, mut loc) = (&label[..i], &label[i + LOCATION_SEPARATOR.len()..]);
    // A `#k` ordinal numbers nodes path and line cannot tell apart.
    if let Some((head, k)) = loc.rsplit_once('#')
        && !k.is_empty()
        && k.bytes().all(|b| b.is_ascii_digit())
    {
        loc = head;
    }
    let (path, line) = match loc.rsplit_once(':') {
        Some((p, l)) if !p.is_empty() && l.bytes().all(|b| b.is_ascii_digit()) => {
            (p, l.parse().ok())
        }
        _ => (loc, None),
    };
    (name, Some((path, line)))
}

/// Whether `path` ends with the path tail `tail` on a segment boundary.
pub fn path_ends_with(path: &str, tail: &str) -> bool {
    path == tail
        || path
            .strip_suffix(tail)
            .is_some_and(|head| head.ends_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::graph::{CallableKind, CallableNode, FileRecord};
    use cgg_core::ids::FileId;
    use std::path::PathBuf;

    fn graph(nodes: &[(&str, &str, u32)]) -> Graph {
        let mut g = Graph::new();
        let mut files: Vec<&str> = Vec::new();
        for (i, (qn, path, line)) in nodes.iter().enumerate() {
            let fid = match files.iter().position(|p| p == path) {
                Some(f) => f,
                None => {
                    files.push(path);
                    g.add_file(FileRecord {
                        id: FileId::new(files.len() as u32 - 1),
                        path: PathBuf::from(path),
                        language: "go".into(),
                        ..Default::default()
                    });
                    files.len() - 1
                }
            };
            g.add_callable(CallableNode {
                id: CallableId::new(i as u32),
                qualified_name: (*qn).into(),
                simple_name: (*qn).into(),
                kind: CallableKind::Function,
                language: "go".into(),
                file: FileId::new(fid as u32),
                start_line: *line,
                end_line: *line,
                ..Default::default()
            });
        }
        g
    }

    #[test]
    fn only_repeated_names_get_a_location_and_the_shortest_one_that_differs() {
        let g = graph(&[
            ("main", "cmd/gen/main.go", 3),
            ("main", "cmd/serve/main.go", 5),
            ("run", "cmd/serve/main.go", 9),
            ("Parse", "a/parser.go", 10),
            ("Parse", "b/lexer.go", 4),
        ]);
        let locs = disambiguating_locations(&g);
        let at = |i: u32| locs.get(&CallableId::new(i)).cloned();
        assert_eq!(at(0).as_deref(), Some("gen/main.go"));
        assert_eq!(at(1).as_deref(), Some("serve/main.go"));
        assert_eq!(at(2), None, "a unique name keeps its bare label");
        assert_eq!(at(3).as_deref(), Some("parser.go"));
        assert_eq!(at(4).as_deref(), Some("lexer.go"));
    }

    #[test]
    fn overloads_in_one_file_add_the_line() {
        let g = graph(&[
            ("Box.init", "Box.swift", 4),
            ("Box.init", "Box.swift", 7),
            ("Box.init", "other/Box2.swift", 2),
        ]);
        let locs = disambiguating_locations(&g);
        assert_eq!(locs[&CallableId::new(0)], "Box.swift:4");
        assert_eq!(locs[&CallableId::new(1)], "Box.swift:7");
        assert_eq!(locs[&CallableId::new(2)], "Box2.swift");
    }

    #[test]
    fn names_sharing_a_line_are_numbered() {
        let g = graph(&[("s", "min.js", 1), ("s", "min.js", 1), ("s", "min.js", 3)]);
        let locs = disambiguating_locations(&g);
        assert_eq!(locs[&CallableId::new(0)], "min.js:1#1");
        assert_eq!(locs[&CallableId::new(1)], "min.js:1#2");
        assert_eq!(locs[&CallableId::new(2)], "min.js:3");
    }

    #[test]
    fn a_path_that_is_another_paths_tail_is_shown_whole() {
        let g = graph(&[("f", "b.go", 1), ("f", "a/b.go", 1)]);
        let locs = disambiguating_locations(&g);
        assert_eq!(locs[&CallableId::new(0)], "b.go");
        assert_eq!(locs[&CallableId::new(1)], "a/b.go");
    }

    #[test]
    fn a_location_reads_back() {
        assert_eq!(
            split_location("main @ cmd/gen/main.go"),
            ("main", Some(("cmd/gen/main.go", None)))
        );
        assert_eq!(
            split_location("Box.init @ Box.swift:4"),
            ("Box.init", Some(("Box.swift", Some(4))))
        );
        assert_eq!(split_location("plain"), ("plain", None));
        assert_eq!(
            split_location("s @ min.js:1#2"),
            ("s", Some(("min.js", Some(1))))
        );
        assert!(path_ends_with("x/cmd/gen/main.go", "gen/main.go"));
        assert!(!path_ends_with("x/cmdgen/main.go", "gen/main.go"));
    }
}
