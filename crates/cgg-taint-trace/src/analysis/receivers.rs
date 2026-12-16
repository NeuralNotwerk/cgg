//! Receiver sources: request data a Python framework puts on the receiver
//! of a handler method (`self.path` in an `http.server` handler), keyed on
//! the class's out-of-tree base and the method's name.
//!
//! The built-in sets are a table of library facts, like `cgg_core::stdlib`:
//! each row names the documented base classes, the methods the framework
//! calls with the request in place, the receiver members holding request
//! data and the receiver methods returning it.

use std::collections::{HashMap, HashSet};

use cgg_core::ids::FileId;
use tree_sitter::Node;

/// One receiver source: a method named by `methods` (every method when
/// empty) of a class whose base chain reaches one of `bases` reads request
/// data from `self.<member>` and from `self.<call>(…)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReceiverSpec {
    /// Fully qualified out-of-tree base classes (`http.server.BaseHTTPRequestHandler`).
    pub(super) bases: Vec<String>,
    /// Method name patterns; `*` matches any run of characters.
    pub(super) methods: Vec<String>,
    /// Receiver attributes holding request data on entry.
    pub(super) members: Vec<String>,
    /// Receiver methods whose result is request data.
    pub(super) calls: Vec<String>,
}

struct Builtin {
    name: &'static str,
    bases: &'static [&'static str],
    methods: &'static [&'static str],
    members: &'static [&'static str],
    calls: &'static [&'static str],
}

/// The built-in receiver sources, selected as `receiver:<name>`.
const BUILTINS: &[Builtin] = &[
    // https://docs.python.org/3/library/http.server.html: `handle_one_request`
    // parses the request line and headers onto the handler, then calls
    // `do_<COMMAND>`; the body is read from `rfile`.
    Builtin {
        name: "http.server",
        bases: &[
            "http.server.BaseHTTPRequestHandler",
            "http.server.SimpleHTTPRequestHandler",
            "http.server.CGIHTTPRequestHandler",
            "BaseHTTPServer.BaseHTTPRequestHandler",
            "SimpleHTTPServer.SimpleHTTPRequestHandler",
            "CGIHTTPServer.CGIHTTPRequestHandler",
        ],
        methods: &["do_*"],
        members: &[
            "path",
            "headers",
            "rfile",
            "requestline",
            "raw_requestline",
            "command",
            "request_version",
        ],
        calls: &[],
    },
    // https://docs.python.org/3/library/socketserver.html: `handle` serves
    // one request: `self.request` (the socket, or the datagram and socket)
    // and, for stream and datagram handlers, `self.rfile`.
    Builtin {
        name: "socketserver",
        bases: &[
            "socketserver.BaseRequestHandler",
            "socketserver.StreamRequestHandler",
            "socketserver.DatagramRequestHandler",
            "SocketServer.BaseRequestHandler",
            "SocketServer.StreamRequestHandler",
            "SocketServer.DatagramRequestHandler",
        ],
        methods: &["handle"],
        members: &["request", "rfile"],
        calls: &[],
    },
    // https://www.tornadoweb.org/en/stable/web.html: a handler instance
    // serves one request, set as `self.request` before `initialize`, so
    // every method reads it.
    Builtin {
        name: "tornado",
        bases: &[
            "tornado.web.RequestHandler",
            "tornado.websocket.WebSocketHandler",
        ],
        methods: &[],
        members: &["request", "path_args", "path_kwargs"],
        calls: &[
            "get_argument",
            "get_arguments",
            "get_query_argument",
            "get_query_arguments",
            "get_body_argument",
            "get_body_arguments",
            "get_cookie",
        ],
    },
    // https://docs.aiohttp.org/en/stable/web_reference.html#view: a class
    // based view is built per request and dispatched to the method named
    // by the HTTP verb.
    Builtin {
        name: "aiohttp",
        bases: &["aiohttp.web.View", "aiohttp.web_urldispatcher.View"],
        methods: &["get", "post", "put", "patch", "delete", "head", "options"],
        members: &["request"],
        calls: &[],
    },
];

/// The built-in receiver source `name`.
pub(super) fn builtin(name: &str) -> Option<ReceiverSpec> {
    let row = BUILTINS.iter().find(|row| row.name == name)?;
    let owned = |items: &[&str]| items.iter().map(|item| item.to_string()).collect();
    Some(ReceiverSpec {
        bases: owned(row.bases),
        methods: owned(row.methods),
        members: owned(row.members),
        calls: owned(row.calls),
    })
}

pub(super) fn builtin_names() -> Vec<&'static str> {
    BUILTINS.iter().map(|row| row.name).collect()
}

/// `name` against a pattern whose `*` matches any run of characters.
pub(super) fn name_matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// The tree's Python classes with their bases as written, and each file's
/// import bindings, for following a class to the out-of-tree base it
/// names.
#[derive(Default)]
pub(super) struct ClassBases {
    /// Class name to every definition: its file and bases as written.
    classes: HashMap<String, Vec<(FileId, Vec<String>)>>,
    /// Per file, a name an import binds to the dotted path it denotes.
    imports: HashMap<FileId, HashMap<String, String>>,
    /// Each file's dotted module path.
    modules: HashMap<FileId, String>,
    /// Every dotted suffix of a module path, on segment boundaries
    /// (`pkg.sub.mod`, `sub.mod`, `mod`), to the files it names, in file
    /// order.
    by_suffix: HashMap<String, Vec<FileId>>,
}

impl ClassBases {
    pub(super) fn add_file(
        &mut self,
        file: FileId,
        path: &str,
        root: Node<'_>,
        source: &[u8],
    ) {
        let module = module_path(path);
        let mut suffix = module.as_str();
        loop {
            self.by_suffix
                .entry(suffix.to_string())
                .or_default()
                .push(file);
            match suffix.split_once('.') {
                Some((_, rest)) => suffix = rest,
                None => break,
            }
        }
        self.modules.insert(file, module);
        let imports = self.imports.entry(file).or_default();
        collect(root, source, file, &mut self.classes, imports);
    }

    /// Whether `class`, as `file` names it, reaches one of `bases` through
    /// its in-tree chain.
    pub(super) fn reaches(&self, file: FileId, class: &str, bases: &[String]) -> bool {
        let mut seen = HashSet::new();
        self.walk(file, class, &[], bases, &mut seen)
    }

    /// Whether the definitions of `class` as `file` names it (`paths`: the
    /// dotted paths the name resolves to there) reach one of `bases`.
    fn walk(
        &self,
        file: FileId,
        class: &str,
        paths: &[String],
        bases: &[String],
        seen: &mut HashSet<(FileId, String)>,
    ) -> bool {
        if seen.len() >= 64 || !seen.insert((file, class.to_string())) {
            return false;
        }
        let Some(defs) = self.classes.get(class) else {
            return false;
        };
        // The file's own definition, else the one of the module the name
        // was imported from, else every one of that name.
        let own: Vec<_> = defs.iter().filter(|(at, _)| *at == file).collect();
        let imported: Vec<_> = defs
            .iter()
            .filter(|(at, _)| {
                paths.iter().any(|path| {
                    path.rsplit_once('.')
                        .is_some_and(|(module, _)| self.declares(*at, module))
                })
            })
            .collect();
        let defs: Vec<_> = if !own.is_empty() {
            own
        } else if !imported.is_empty() {
            imported
        } else {
            defs.iter().collect()
        };
        for (at, written) in defs {
            for base in written {
                let resolved = self.resolutions(*at, base);
                if resolved.iter().any(|dotted| bases.contains(dotted)) {
                    return true;
                }
                let leaf = base.rsplit('.').next().unwrap_or(base);
                if self.classes.contains_key(leaf)
                    && self.walk(*at, leaf, &resolved, bases, seen)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Whether `file` is the module `module`: its path's dotted form ends
    /// with `module` on a segment boundary (a source root such as `src/`
    /// before the package, or a relative import's trailing part).
    fn declares(&self, file: FileId, module: &str) -> bool {
        self.modules.get(&file).is_some_and(|declared| {
            declared == module
                || declared
                    .strip_suffix(module)
                    .is_some_and(|head| head.ends_with('.'))
        })
    }

    /// The dotted paths `written` may denote in `file`: through the file's
    /// imports, then through the imports of the in-tree module it names
    /// (a compatibility module re-exporting a library class), a few hops.
    fn resolutions(&self, file: FileId, written: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = self.resolve(file, written);
        for _ in 0..4 {
            out.push(current.clone());
            let Some((module, name)) = current.rsplit_once('.') else {
                break;
            };
            let next = self
                .by_suffix
                .get(module)
                .into_iter()
                .flatten()
                .find_map(|at| self.imports.get(at)?.get(name).cloned());
            match next {
                Some(next) if !out.contains(&next) => current = next,
                _ => break,
            }
        }
        out
    }

    fn resolve(&self, file: FileId, written: &str) -> String {
        let (head, rest) = match written.split_once('.') {
            Some((head, rest)) => (head, Some(rest)),
            None => (written, None),
        };
        match self
            .imports
            .get(&file)
            .and_then(|imports| imports.get(head))
        {
            Some(dotted) => match rest {
                Some(rest) => format!("{dotted}.{rest}"),
                None => dotted.clone(),
            },
            None => written.to_string(),
        }
    }
}

/// The dotted module a file's path names (`pkg/sub/mod.py` is
/// `pkg.sub.mod`, a package's `__init__.py` the package).
fn module_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.strip_suffix(".py").unwrap_or(&path);
    let path = path.strip_suffix("/__init__").unwrap_or(path);
    path.trim_start_matches("./").replace('/', ".")
}

fn collect(
    root: Node<'_>,
    source: &[u8],
    file: FileId,
    classes: &mut HashMap<String, Vec<(FileId, Vec<String>)>>,
    imports: &mut HashMap<String, String>,
) {
    // Iterative, so a deeply nested file cannot exhaust the stack.
    let mut cursor = root.walk();
    loop {
        visit(cursor.node(), source, file, classes, imports);
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn visit(
    node: Node<'_>,
    source: &[u8],
    file: FileId,
    classes: &mut HashMap<String, Vec<(FileId, Vec<String>)>>,
    imports: &mut HashMap<String, String>,
) {
    let text = |node: Node<'_>| node.utf8_text(source).ok().map(str::to_string);
    match node.kind() {
        "import_statement" => {
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                if name.kind() == "aliased_import" {
                    if let (Some(path), Some(alias)) = (
                        name.child_by_field_name("name").and_then(text),
                        name.child_by_field_name("alias").and_then(text),
                    ) {
                        imports.insert(alias, path);
                    }
                } else if let Some(path) = text(name) {
                    // `import a.b` binds `a`, which denotes `a`.
                    let head = path.split('.').next().unwrap_or(&path).to_string();
                    imports.insert(head.clone(), head);
                }
            }
        }
        "import_from_statement" => {
            let module = node
                .child_by_field_name("module_name")
                .and_then(text)
                .unwrap_or_default();
            let module = module.trim_start_matches('.');
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                let (imported, alias) = if name.kind() == "aliased_import" {
                    (
                        name.child_by_field_name("name").and_then(text),
                        name.child_by_field_name("alias").and_then(text),
                    )
                } else {
                    let imported = text(name);
                    let alias = imported
                        .as_deref()
                        .map(|imported| imported.rsplit('.').next().unwrap_or(imported))
                        .map(str::to_string);
                    (imported, alias)
                };
                if let (Some(imported), Some(alias)) = (imported, alias) {
                    let dotted = if module.is_empty() {
                        imported
                    } else {
                        format!("{module}.{imported}")
                    };
                    imports.insert(alias, dotted);
                }
            }
        }
        "class_definition" => {
            if let Some(name) = node.child_by_field_name("name").and_then(text) {
                let mut bases = Vec::new();
                if let Some(superclasses) = node.child_by_field_name("superclasses") {
                    let mut cursor = superclasses.walk();
                    for base in superclasses.named_children(&mut cursor) {
                        let written = match base.kind() {
                            "identifier" | "attribute" => text(base),
                            "subscript" => {
                                base.child_by_field_name("value").and_then(text)
                            }
                            _ => None,
                        };
                        if let Some(written) = written {
                            bases.push(written.replace(char::is_whitespace, ""));
                        }
                    }
                }
                classes.entry(name).or_default().push((file, bases));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_patterns_match_prefix_suffix_and_exact_names() {
        assert!(name_matches("do_*", "do_GET"));
        assert!(name_matches("do_*", "do_"));
        assert!(!name_matches("do_*", "undo_GET"));
        assert!(name_matches("handle", "handle"));
        assert!(!name_matches("handle", "handle_one_request"));
        assert!(name_matches("*_request", "handle_one_request"));
        assert!(name_matches("get_*_argument", "get_query_argument"));
        assert!(!name_matches("get_*_argument", "get_arguments"));
    }

    #[test]
    fn a_file_path_names_its_dotted_module() {
        assert_eq!(module_path("pkg/sub/mod.py"), "pkg.sub.mod");
        assert_eq!(module_path("pkg/__init__.py"), "pkg");
        assert_eq!(module_path("./app.py"), "app");
    }

    #[test]
    fn every_builtin_names_bases_and_a_source() {
        for name in builtin_names() {
            let spec = builtin(name).expect("built-in");
            assert!(!spec.bases.is_empty(), "{name}");
            assert!(!spec.members.is_empty() || !spec.calls.is_empty(), "{name}");
            assert!(spec.bases.iter().all(|base| base.contains('.')), "{name}");
        }
        assert!(builtin("flask").is_none());
    }
}
