//! The routes a Rails routes file draws (`config/routes.rb`, the files
//! `draw(:name)` loads), as [`crate::ROUTE_KIND`] records: one per HTTP
//! method and path, each naming its controller and action.
//!
//! `resources :photos` is up to eight routes and names no action, and
//! `namespace`/`scope` change the module a controller is looked up in, so
//! no single call holds its target: the file is read as
//! `ActionDispatch::Routing::Mapper` reads it, scope by scope. What a
//! literal does not state (a computed name, `resources x` in a loop) is
//! left out, never guessed.
//!
//! A path holds what the resources around the call add
//! (`/photos/:photo_id/comments`), not the prefix of a `namespace` or
//! `scope` block: those are recorded as mounts ([`crate::http::MOUNT_KIND`]),
//! which `cgg_resolve::frameworks::http` joins in front. The mount of a
//! `namespace` inside a resource holds the resource's path too.
//!
//! What keeps the file from being read whole is recorded as
//! [`crate::ROUTE_UNREAD_KIND`], so that an action no route reaches can be
//! told from one a computed route may reach.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use cgg_core::ViewRef;
use regex::Regex;
use tree_sitter::Node;

/// Most routes read from one file: concerns that use one another multiply.
const MAX_ROUTES: usize = 20_000;
/// How deep one concern may use another.
const MAX_CONCERN_DEPTH: usize = 4;

const HTTP_VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "options"];
/// Calls of the DSL that draw no route to a controller of their own.
const ROUTELESS: &[&str] = &[
    "mount",
    "draw",
    "constraints",
    "defaults",
    "direct",
    "resolve",
    "redirect",
    "lambda",
    "proc",
    "require",
    "extend",
    "include",
    "raise",
    "puts",
];
/// Calls that may draw anything.
const EVALUATORS: &[&str] = &[
    "send",
    "public_send",
    "__send__",
    "instance_eval",
    "instance_exec",
    "class_eval",
    "eval",
    "load",
];
const PLURAL_ACTIONS: &[&str] = &[
    "index", "create", "new", "edit", "show", "update", "destroy",
];
const SINGULAR_ACTIONS: &[&str] = &["create", "new", "edit", "show", "update", "destroy"];

/// Whether Rails loads `path` as a routes file.
pub(crate) fn is_routes_file(path: &Path) -> bool {
    let p = path.to_string_lossy().replace('\\', "/");
    p.ends_with("config/routes.rb") || p.contains("config/routes/")
}

/// Where in the resource DSL a call sits.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    /// Outside any resource, or in a `namespace` inside one.
    Root,
    Resources,
    Resource,
    /// `member`, `collection`, `new`: `Scope::path` is the whole path.
    Placed,
}

#[derive(Clone)]
struct Resource {
    collection: String,
    member: String,
    /// What a nested resource's path starts with (`/photos/:photo_id`).
    nested: String,
}

#[derive(Clone)]
struct Scope {
    module: Vec<String>,
    controller: Option<String>,
    action: Option<String>,
    /// `scope to: "c#a" do` / `with_options to: "c#a" do`.
    to: Option<String>,
    /// Its `to:` is a redirect or a Rack application.
    outside: bool,
    only: Option<Vec<String>>,
    except: Option<Vec<String>>,
    path: String,
    level: Level,
    resource: Option<Resource>,
    shallow: bool,
    /// A module or controller the file computes: no target is known.
    unknown: bool,
    /// `with_options … do |o|`: `o.get` is a call of the DSL too.
    receiver: Option<String>,
    /// The line of the `concerns` use a concern's body is read for.
    at: Option<(u32, u32)>,
}

/// The path a block adds in front of its routes.
enum BlockPath {
    None,
    Written(String),
    Computed,
}

impl BlockPath {
    fn of(path: String) -> Self {
        if path.trim_matches('/').is_empty() {
            Self::None
        } else {
            Self::Written(path)
        }
    }
}

struct Reader<'s, 't> {
    source: &'s [u8],
    concerns: HashMap<String, Node<'t>>,
    engine: String,
    out: Vec<ViewRef>,
}

/// A call's arguments: the positional ones and the options.
#[derive(Default)]
struct Args<'t> {
    positional: Vec<Node<'t>>,
    /// `"/x" => "c#a"`: string or symbol keys written as such.
    options: Vec<(String, Node<'t>, bool)>,
    /// `*names`, `**options`, `&block`: more than is written.
    spread: bool,
}

impl<'t> Args<'t> {
    fn get(&self, key: &str) -> Option<Node<'t>> {
        self.options
            .iter()
            .find(|(k, _, path)| k == key && !path)
            .map(|(_, v, _)| *v)
    }
}

/// The routes of the file parsed as `root`.
pub(crate) fn read(root: Node, source: &[u8]) -> Vec<ViewRef> {
    let mut r = Reader {
        source,
        concerns: HashMap::new(),
        engine: String::new(),
        out: Vec::new(),
    };
    let scope = Scope {
        module: Vec::new(),
        controller: None,
        action: None,
        to: None,
        outside: false,
        only: None,
        except: None,
        path: String::new(),
        level: Level::Root,
        resource: None,
        shallow: false,
        unknown: false,
        receiver: None,
        at: None,
    };
    r.walk(root, &scope, 0);
    if root.has_error() || r.out.len() >= MAX_ROUTES {
        r.unread(root, "", &[]);
    }
    r.out
}

impl<'t> Reader<'_, 't> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// A string or symbol written out; `None` for anything computed.
    fn literal(&self, n: Node) -> Option<String> {
        match n.kind() {
            "simple_symbol" => Some(self.text(n).trim_start_matches(':').to_string()),
            "hash_key_symbol" | "bare_symbol" | "bare_string" => {
                Some(self.text(n).to_string())
            }
            "string" | "delimited_symbol" => {
                let mut c = n.walk();
                let mut out = String::new();
                for ch in n.named_children(&mut c) {
                    if ch.kind() != "string_content" {
                        return None;
                    }
                    out.push_str(self.text(ch));
                }
                Some(out)
            }
            _ => None,
        }
    }

    /// A `to:` that names an action: `"c#a"`, `:a`, and the endpoint
    /// `Admin::CController.action(:a)` builds, which skips the scope's
    /// module.
    fn endpoint(&self, n: Node) -> Option<String> {
        if n.kind() != "call" {
            return self.literal(n);
        }
        let of = |f: &str| n.child_by_field_name(f);
        if self.text(of("method")?) != "action" {
            return None;
        }
        let class = self.text(of("receiver")?).trim_start_matches("::");
        let action = self.literal(of("arguments")?.named_child(0)?)?;
        Some(format!("/{}#{action}", class.strip_suffix("Controller")?))
    }

    /// A literal or a list of them (`:index`, `[:a, :b]`, `%i[a b]`).
    fn literals(&self, n: Node) -> Option<Vec<String>> {
        if matches!(n.kind(), "array" | "symbol_array" | "string_array") {
            let mut c = n.walk();
            return n
                .named_children(&mut c)
                .filter(|e| e.kind() != "comment")
                .map(|e| self.literal(e))
                .collect();
        }
        self.literal(n).map(|s| vec![s])
    }

    fn args(&self, call: Node<'t>) -> Args<'t> {
        let mut out = Args::default();
        let Some(list) = call.child_by_field_name("arguments") else {
            return out;
        };
        let mut c = list.walk();
        for a in list.named_children(&mut c) {
            match a.kind() {
                "pair" => self.option(a, &mut out),
                "hash" => {
                    let mut hc = a.walk();
                    for p in a.named_children(&mut hc).filter(|p| p.kind() == "pair") {
                        self.option(p, &mut out);
                    }
                }
                "comment" => {}
                "block_argument" | "hash_splat_argument" | "splat_argument" => {
                    out.spread = true
                }
                _ => out.positional.push(a),
            }
        }
        out
    }

    fn option(&self, pair: Node<'t>, out: &mut Args<'t>) {
        let (Some(k), Some(v)) = (
            pair.child_by_field_name("key"),
            pair.child_by_field_name("value"),
        ) else {
            return;
        };
        let Some(key) = self.literal(k) else { return };
        // `"/x" => "c#a"`; `"only": [:index]` is a symbol key.
        let path = k.kind() == "string"
            && !self.source[k.end_byte()..v.start_byte()].starts_with(b":");
        out.options.push((key, v, path));
    }

    fn walk(&mut self, node: Node<'t>, scope: &Scope, depth: usize) {
        if self.out.len() >= MAX_ROUTES {
            return;
        }
        // A method the file defines draws nothing until it is called.
        if matches!(node.kind(), "method" | "singleton_method" | "class") {
            return;
        }
        if node.kind() == "call" && self.call(node, scope, depth) {
            return;
        }
        // A bare `concerns`/`get` cannot be an identifier: they take
        // arguments. Everything else (`if`, `constraints … do`,
        // `authenticate :user do`, `draw do`) leaves the scope as it is.
        let mut c = node.walk();
        let kids: Vec<Node<'t>> = node.named_children(&mut c).collect();
        for k in kids {
            self.walk(k, scope, depth);
        }
    }

    fn body(&mut self, call: Node<'t>, scope: &Scope, depth: usize) {
        if let Some(b) = call.child_by_field_name("block") {
            let mut c = b.walk();
            let kids: Vec<Node<'t>> = b.named_children(&mut c).collect();
            for k in kids {
                self.walk(k, scope, depth);
            }
        }
    }

    /// Read a call of the DSL; `false` when it is none, and its children
    /// are to be read in the same scope.
    fn call(&mut self, node: Node<'t>, scope: &Scope, depth: usize) -> bool {
        let Some(method) = node.child_by_field_name("method") else {
            return false;
        };
        let name = self.text(method).to_string();
        if let Some(recv) = node.child_by_field_name("receiver") {
            let recv = self.text(recv).to_string();
            if name == "draw" {
                // `Foo::Engine.routes.draw`: an isolated engine looks its
                // controllers up in its own namespace.
                if let Some(engine) = recv.strip_suffix("::Engine.routes") {
                    self.engine = engine.trim_start_matches("::").to_string();
                }
                return false;
            }
            if scope.receiver.as_deref() != Some(recv.as_str()) {
                // `Extra.routes(self)` is handed the mapper.
                let args = self.args(node);
                if EVALUATORS.contains(&name.as_str())
                    || args.positional.iter().any(|a| a.kind() == "self")
                {
                    self.unread(node, "", &[]);
                }
                return false;
            }
        }
        let args = self.args(node);
        if args.spread {
            self.unread(node, "", &[]);
        }
        match name.as_str() {
            "namespace" => {
                let mut s = scope.clone();
                let path = self.block_path(&args);
                self.under(node, &mut s, path, true);
                match args.positional.first().and_then(|a| self.literal(*a)) {
                    Some(n) => match args.get("module") {
                        None => s.module.push(n),
                        Some(_) => self.options(&args, &mut s),
                    },
                    None => s.unknown = true,
                }
                if args.get("module").is_none() {
                    self.options(&args, &mut s);
                }
                self.body(node, &s, depth);
            }
            "scope" | "with_options" => {
                let mut s = scope.clone();
                if name == "scope" {
                    let path = self.block_path(&args);
                    self.under(node, &mut s, path, false);
                }
                self.options(&args, &mut s);
                if name == "with_options" {
                    s.receiver = node
                        .child_by_field_name("block")
                        .and_then(|b| b.child_by_field_name("parameters"))
                        .and_then(|p| p.named_child(0))
                        .map(|p| self.text(p).to_string());
                }
                self.body(node, &s, depth);
            }
            "controller" => {
                let mut s = scope.clone();
                match args.positional.first().and_then(|a| self.literal(*a)) {
                    Some(c) => s.controller = Some(c),
                    None => s.unknown = true,
                }
                self.body(node, &s, depth);
            }
            "shallow" if node.child_by_field_name("block").is_some() => {
                let mut s = scope.clone();
                s.shallow = true;
                self.body(node, &s, depth);
            }
            "resources" | "resource" => {
                for r in &args.positional {
                    match self.literal(*r) {
                        Some(res) => {
                            self.resource(node, &name, &res, &args, scope, depth)
                        }
                        None => self.unread(node, "", &[]),
                    }
                }
            }
            "member" | "collection" | "new" | "nested" => {
                let Some(res) = scope.resource.clone() else {
                    return false;
                };
                let mut s = scope.clone();
                s.level = Level::Placed;
                s.path = match name.as_str() {
                    "member" => res.member,
                    "collection" => res.collection,
                    "new" => format!("{}/new", res.collection),
                    _ => res.nested,
                };
                self.body(node, &s, depth);
            }
            "concern" => {
                if let (Some(n), Some(b)) = (
                    args.positional.first().and_then(|a| self.literal(*a)),
                    node.child_by_field_name("block"),
                ) {
                    self.concerns.insert(n, b);
                } else {
                    self.unread(node, "", &[]);
                }
            }
            "concerns" => {
                if args.positional.iter().any(|a| self.literals(*a).is_none()) {
                    self.unread(node, "", &[]);
                }
                let names: Vec<String> = args
                    .positional
                    .iter()
                    .filter_map(|a| self.literals(*a))
                    .flatten()
                    .collect();
                self.concerns_used(node, &names, scope, depth);
            }
            "root" => {
                // `root "home#index"`, `root to: "home#index"`.
                let to = args.get("to").or_else(|| args.positional.first().copied());
                if let Some(t) = to
                    && self.endpoint(t).is_none()
                {
                    // `root to: redirect("/x")`
                    if self.computes(t) {
                        self.unread(node, "", &[]);
                    }
                    self.push(node, "get", "", "", "", scope);
                    return true;
                }
                let to = to.and_then(|t| self.endpoint(t));
                let mut s = scope.clone();
                if let Some(res) = &scope.resource {
                    s.path = res.collection.clone();
                }
                self.add(node, "get", "/", to.as_deref(), None, &args, &s);
            }
            "match" => {
                let verbs = match args.get("via").and_then(|v| self.literals(v)) {
                    Some(v) if !v.iter().any(|m| m == "all") => v,
                    _ => vec!["match".to_string()],
                };
                self.map(node, &verbs, &args, scope);
            }
            v if HTTP_VERBS.contains(&v) => {
                self.map(node, std::slice::from_ref(&name), &args, scope);
            }
            // A gem's grouping macro (`api_version module: "Api::V1",
            // path: { value: "v1" } do`) hands its `module:` and `path:` to
            // `scope`.
            _ if args.get("module").is_some()
                && node.child_by_field_name("block").is_some() =>
            {
                let mut s = scope.clone();
                let path = match args.get("path") {
                    Some(p) if p.kind() == "hash" => {
                        let mut o = Args::default();
                        let mut c = p.walk();
                        for p in p.named_children(&mut c).filter(|p| p.kind() == "pair") {
                            self.option(p, &mut o);
                        }
                        match o.get("value") {
                            Some(v) => self.path_text(v),
                            None => BlockPath::Computed,
                        }
                    }
                    Some(p) => self.path_text(p),
                    None => BlockPath::None,
                };
                self.under(node, &mut s, path, false);
                self.options(&args, &mut s);
                self.body(node, &s, depth);
            }
            // The file loaded is read itself, where the tree has it.
            "draw" if !args.positional.is_empty() => {
                match self.literal(args.positional[0]) {
                    Some(f) => self.unread(node, &format!("draw:{f}"), &[]),
                    None => self.unread(node, "", &[]),
                }
                return false;
            }
            _ => {
                if EVALUATORS.contains(&name.as_str()) {
                    self.unread(node, "", &[]);
                } else if !ROUTELESS.contains(&name.as_str()) {
                    let named: Vec<String> = args
                        .positional
                        .iter()
                        .copied()
                        .chain(args.options.iter().map(|(_, v, _)| *v))
                        .flat_map(|n| self.names_in(n))
                        .collect();
                    self.unread(node, &name, &named);
                }
                return false;
            }
        }
        true
    }

    /// Every string and symbol written in `n`.
    fn names_in(&self, n: Node) -> Vec<String> {
        if let Some(l) = self.literal(n) {
            return vec![l];
        }
        let mut c = n.walk();
        n.named_children(&mut c)
            .flat_map(|k| self.names_in(k))
            .collect()
    }

    /// Record what may draw routes this reading does not have.
    fn unread(&mut self, node: Node, name: &str, named: &[String]) {
        self.out.push(ViewRef {
            kind: crate::ROUTE_UNREAD_KIND.to_string(),
            name: name.to_string(),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            detail: named.join("\n"),
        });
    }

    /// The path a `namespace` or `scope` adds: its `path:`, else its names.
    fn block_path(&self, args: &Args<'t>) -> BlockPath {
        if let Some(p) = args.get("path") {
            return self.path_text(p);
        }
        let mut path = String::new();
        for a in &args.positional {
            match self.literal(*a) {
                Some(p) => path = join(&path, &p),
                None => return BlockPath::Computed,
            }
        }
        BlockPath::of(path)
    }

    fn path_text(&self, n: Node) -> BlockPath {
        match self.literal(n) {
            Some(p) => BlockPath::of(p),
            None if matches!(n.kind(), "nil" | "false") => BlockPath::None,
            None => BlockPath::Computed,
        }
    }

    /// Enter a block that adds `path`: a mount over its lines. `nested` is
    /// a `namespace`, which inside a resource follows the resource's own
    /// path; a `scope` there goes in front of it.
    fn under(&mut self, node: Node<'t>, s: &mut Scope, path: BlockPath, nested: bool) {
        let in_resource = matches!(s.level, Level::Resources | Level::Resource);
        if nested {
            self.leave_resource(s);
        }
        let BlockPath::Written(path) = path else {
            return;
        };
        let front = if in_resource && !nested {
            ""
        } else {
            s.path.as_str()
        };
        // A concern's body is served where the concern is used.
        if s.at.is_some() {
            if !in_resource || nested {
                s.path = join(front, &path);
            }
            return;
        }
        let Some(mut mount) = crate::http::scope_path(&path) else {
            return;
        };
        if !front.is_empty() {
            if mount.optional || front.contains('(') {
                return;
            }
            mount.text = join(front, &mount.text);
        }
        if !in_resource || nested {
            s.path = String::new();
        }
        self.out.push(mount.mark(ViewRef {
            kind: crate::http::MOUNT_KIND.to_string(),
            name: String::new(),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            detail: format!("closure_end={}", node.end_position().row + 1),
        }));
    }

    /// Whether a target is worked out when the file runs: not a call
    /// (`redirect(…)`), a Rack application or a lambda.
    fn computes(&self, n: Node) -> bool {
        !matches!(
            n.kind(),
            "call" | "constant" | "scope_resolution" | "lambda" | "nil"
        )
    }

    /// A `namespace` or resource written inside a resource nests in it.
    fn leave_resource(&self, s: &mut Scope) {
        if matches!(s.level, Level::Resources | Level::Resource)
            && let Some(res) = &s.resource
        {
            s.path = res.nested.clone();
        }
        s.level = Level::Root;
    }

    /// The options of a `scope`, `namespace` or resource that its block
    /// inherits.
    fn options(&self, args: &Args<'t>, s: &mut Scope) {
        if let Some(m) = args.get("module") {
            match self.literal(m) {
                Some(m) => s.module.push(m),
                None if m.kind() == "nil" => {}
                None => s.unknown = true,
            }
        }
        if let Some(c) = args.get("controller") {
            match self.literal(c) {
                Some(c) => s.controller = Some(c),
                None => s.unknown = true,
            }
        }
        if let Some(a) = args.get("action") {
            s.action = self.literal(a);
        }
        if let Some(t) = args.get("to") {
            s.to = self.endpoint(t);
            s.outside = s.to.is_none();
            if s.to.is_none() && self.computes(t) {
                s.unknown = true;
            }
        }
        if let Some(o) = args.get("only") {
            s.only = self.literals(o);
            s.except = None;
        }
        if let Some(e) = args.get("except") {
            s.except = self.literals(e);
            s.only = None;
        }
        if let Some(v) = args.get("shallow") {
            s.shallow = v.kind() == "true";
        }
    }

    fn concerns_used(
        &mut self,
        site: Node<'t>,
        names: &[String],
        scope: &Scope,
        depth: usize,
    ) {
        if depth >= MAX_CONCERN_DEPTH {
            return;
        }
        for n in names {
            let Some(block) = self.concerns.get(n).copied() else {
                self.unread(site, "", &[]);
                continue;
            };
            let mut s = scope.clone();
            s.at.get_or_insert(lines(site));
            let mut c = block.walk();
            let kids: Vec<Node<'t>> = block.named_children(&mut c).collect();
            for k in kids {
                self.walk(k, &s, depth + 1);
            }
        }
    }

    fn resource(
        &mut self,
        node: Node<'t>,
        verb: &str,
        name: &str,
        args: &Args<'t>,
        scope: &Scope,
        depth: usize,
    ) {
        let singular = verb == "resource";
        let mut s = scope.clone();
        self.leave_resource(&mut s);
        let shallow_parent = s.shallow && scope.resource.is_some();
        // `module:` wraps the resource; `controller:` is its own.
        if let Some(m) = args.get("module") {
            match self.literal(m) {
                Some(m) => s.module.push(m),
                None => s.unknown = true,
            }
        }
        if let Some(v) = args.get("shallow") {
            s.shallow = v.kind() == "true";
        }
        let controller = match args.get("controller") {
            Some(c) => match self.literal(c) {
                Some(c) => c,
                None => {
                    s.unknown = true;
                    String::new()
                }
            },
            // A singular resource's controller is the plural one.
            None if singular => pluralize(name),
            None => name.to_string(),
        };
        let segment = match args.get("path") {
            Some(p) => self.literal(p).unwrap_or_else(|| name.to_string()),
            None => name.to_string(),
        };
        let param = args
            .get("param")
            .and_then(|p| self.literal(p))
            .unwrap_or_else(|| "id".to_string());
        let collection = join(&s.path, &segment);
        let own = if shallow_parent {
            join("", &segment)
        } else {
            collection.clone()
        };
        let res = if singular {
            Resource {
                member: collection.clone(),
                nested: collection.clone(),
                collection,
            }
        } else {
            Resource {
                member: format!("{own}/:{param}"),
                nested: format!("{own}/:{}_{param}", singularize(name)),
                collection,
            }
        };
        let (only, except) = if args.get("only").is_some() || args.get("except").is_some()
        {
            (
                args.get("only").and_then(|o| self.literals(o)),
                args.get("except").and_then(|o| self.literals(o)),
            )
        } else {
            (s.only.clone(), s.except.clone())
        };
        let mut placed = s.clone();
        placed.level = Level::Placed;
        placed.controller = Some(controller.clone());
        placed.action = None;
        let actions = if singular {
            SINGULAR_ACTIONS
        } else {
            PLURAL_ACTIONS
        };
        let none = Args::default();
        let written = |a: &str| {
            only.as_ref().is_none_or(|o| o.iter().any(|x| x == a))
                && except.as_ref().is_none_or(|e| !e.iter().any(|x| x == a))
        };
        for a in actions.iter().copied().filter(|a| written(a)) {
            let (verbs, path): (&[&str], String) = match a {
                "index" => (&["get"], res.collection.clone()),
                "create" => (&["post"], res.collection.clone()),
                "new" => (&["get"], format!("{}/new", res.collection)),
                "edit" => (&["get"], format!("{}/edit", res.member)),
                "show" => (&["get"], res.member.clone()),
                "update" => (&["patch", "put"], res.member.clone()),
                _ => (&["delete"], res.member.clone()),
            };
            placed.path = path;
            for v in verbs {
                self.add(node, v, "", None, Some(a), &none, &placed);
            }
        }
        // What `only:`/`except:` leaves out, as a route without a verb.
        placed.path = String::new();
        for a in actions.iter().copied().filter(|a| !written(a)) {
            self.add(node, "", "", None, Some(a), &none, &placed);
        }
        let mut inner = s;
        inner.level = if singular {
            Level::Resource
        } else {
            Level::Resources
        };
        inner.controller = Some(controller);
        inner.action = None;
        inner.path = res.nested.clone();
        inner.resource = Some(res);
        if let Some(names) = args.get("concerns").and_then(|c| self.literals(c)) {
            self.concerns_used(node, &names, &inner, depth);
        }
        self.body(node, &inner, depth);
    }

    /// `get "x", to: "c#a"`, `get "x" => "c#a"`, `get :preview, on: :member`.
    fn map(&mut self, node: Node<'t>, verbs: &[String], args: &Args<'t>, scope: &Scope) {
        let mut s = scope.clone();
        let on = args.get("on").and_then(|o| self.literal(o));
        match (&s.resource, s.level, on.as_deref()) {
            (Some(r), _, Some("collection")) => s.path = r.collection.clone(),
            (Some(r), _, Some("member")) => s.path = r.member.clone(),
            (Some(r), _, Some("new")) => s.path = format!("{}/new", r.collection),
            (Some(r), Level::Resources, None) => s.path = r.nested.clone(),
            (Some(r), Level::Resource, None) => s.path = r.member.clone(),
            _ => {}
        }
        let to = args.get("to");
        let to_text = match to {
            Some(t) => self.endpoint(t),
            None => s.to.clone(),
        };
        // `to: redirect("/y")`, `to: RackApp`: the tree serves nothing by name.
        let served = to_text.is_some() || to.is_none() && !s.outside;
        if to
            .into_iter()
            .chain(args.options.iter().filter(|o| o.2).map(|(_, v, _)| *v))
            .any(|t| self.endpoint(t).is_none() && self.computes(t))
        {
            self.unread(node, "", &[]);
        }
        let paths_read = (!args.positional.is_empty()
            || args.options.iter().any(|o| o.2))
            && args.positional.iter().all(|a| self.literal(*a).is_some());
        if served && !paths_read {
            // `get path, to: "home#index"`: the path alone is computed.
            match to_text.as_deref().and_then(|t| t.split_once('#')) {
                Some((c, _)) => self.unread(node, "#", &[c.to_string()]),
                None => self.unread(node, "", &[]),
            }
        }
        let paths: Vec<(String, bool, Option<Node<'t>>)> = args
            .positional
            .iter()
            .filter_map(|a| Some((self.literal(*a)?, a.kind() != "string", None)))
            .chain(
                args.options
                    .iter()
                    .filter(|(_, _, path)| *path)
                    .map(|(k, v, _)| (k.clone(), false, Some(*v))),
            )
            .collect();
        for (written, symbol, value) in paths {
            let (to, served) = match value {
                Some(v) => (self.endpoint(v), self.endpoint(v).is_some()),
                None => (to_text.clone(), served),
            };
            // `get "profile/show"` alone is `profile#show`.
            let shorthand = (to.is_none()
                && args.get("action").is_none()
                && !symbol
                && s.action.is_none())
            .then(|| match_shorthand(&written))
            .flatten();
            let to = to.or(shorthand);
            let action = (to.is_none()
                && !written.contains(['/', ':', '(', '*', '.', '#']))
            .then(|| written.replace('-', "_"));
            let path = match args.get("path").filter(|_| symbol) {
                Some(p) => self.literal(p).unwrap_or_else(|| written.clone()),
                None => written.clone(),
            };
            for v in verbs {
                if served {
                    self.add(node, v, &path, to.as_deref(), action.as_deref(), args, &s);
                } else {
                    self.push(node, v, "", "", "", &s);
                }
            }
        }
    }

    /// One route: `to` (`"c#a"`, `"a"`), else the options' and the scope's
    /// `controller:` and `action:`, else `action`.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        node: Node<'t>,
        verb: &str,
        path: &str,
        to: Option<&str>,
        action: Option<&str>,
        args: &Args<'t>,
        scope: &Scope,
    ) {
        let option = |k: &str| args.get(k).map(|v| self.literal(v));
        let computed = |o: &Option<Option<String>>| matches!(o, Some(None));
        let (own_controller, own_action) = (option("controller"), option("action"));
        let mut unknown =
            scope.unknown || computed(&own_controller) || computed(&own_action);
        let controller = own_controller.flatten().or(scope.controller.clone());
        let action = own_action
            .flatten()
            .or(scope.action.clone())
            .or(action.map(str::to_string));
        let (controller, action) = match to {
            Some(t) => match t.split_once('#') {
                Some((c, a)) => (Some(c.to_string()), Some(a.to_string())),
                None => (controller, Some(t.to_string())),
            },
            None => (controller, action),
        };
        let (Some(controller), Some(action)) = (controller, action) else {
            self.unread(node, "", &[]);
            self.push(node, verb, "", "", "", scope);
            return;
        };
        if controller.is_empty() || action.is_empty() {
            unknown = true;
        }
        // A leading `/` leaves the enclosing modules.
        let target = match controller.strip_prefix('/') {
            Some(c) => c.to_string(),
            None => {
                let mut m = scope.module.clone();
                m.push(controller);
                m.join("/")
            }
        };
        let path = join(&scope.path, path);
        // `match ":controller(/:action)"` names them in the request.
        if unknown || path.contains(":controller") || path.contains(":action") {
            self.unread(node, "", &[]);
        }
        if unknown {
            self.push(node, verb, &path, "", "", scope);
        } else {
            self.push(node, verb, &path, &target, &action, scope);
        }
    }

    fn push(
        &mut self,
        node: Node<'t>,
        verb: &str,
        path: &str,
        controller: &str,
        action: &str,
        scope: &Scope,
    ) {
        if self.out.len() >= MAX_ROUTES {
            return;
        }
        let (line, end) = scope.at.unwrap_or_else(|| lines(node));
        self.out.push(ViewRef {
            kind: crate::ROUTE_KIND.to_string(),
            name: controller.to_string(),
            site_line: line,
            site_byte: node.start_byte() as u32,
            detail: format!(
                "rule=rails\nverb={verb}\npath={path}\naction={action}\nend={end}\nengine={}",
                self.engine
            ),
        });
    }
}

/// The first line of a call and the last line of its arguments: a block's
/// lines are its own calls'.
fn lines(node: Node) -> (u32, u32) {
    let end = node
        .child_by_field_name("arguments")
        .map_or(node.start_position().row, |a| a.end_position().row);
    (node.start_position().row as u32 + 1, end as u32 + 1)
}

fn join(prefix: &str, path: &str) -> String {
    let p = prefix.trim_end_matches('/');
    let s = path.trim_start_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (_, true) if !p.is_empty() => p.to_string(),
        // `(/:locale)/x` keeps its own spelling.
        _ if s.starts_with('(') => format!("{p}{path}"),
        _ => format!("{p}/{s}"),
    }
}

/// `get "photos/show"` with no target is `photos#show`
/// (`Mapper#get_to_from_path`).
fn match_shorthand(path: &str) -> Option<String> {
    let p = path.strip_suffix("(.:format)").unwrap_or(path);
    let p = p.strip_prefix('/').unwrap_or(p);
    let word = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let (controller, action) = p.rsplit_once('/')?;
    (controller.split('/').all(word) && word(action))
        .then(|| format!("{controller}#{action}").replace('-', "_"))
}

type Inflections = Vec<(Regex, &'static str)>;

fn inflections(rules: &[(&str, &'static str)]) -> Inflections {
    rules
        .iter()
        .map(|(re, to)| (Regex::new(&format!("(?i){re}")).expect("inflection"), *to))
        .collect()
}

/// `ActiveSupport::Inflector`'s English rules (`inflections.rb`), last
/// added first.
static PLURALS: LazyLock<Inflections> = LazyLock::new(|| {
    inflections(&[
        ("(z)ombies?$", "${1}ombies"),
        ("(m)ove$", "${1}oves"),
        ("(s)ex$", "${1}exes"),
        ("(c)hild(?:ren)?$", "${1}hildren"),
        ("(m)an$", "${1}en"),
        ("(p)e(?:rson|ople)$", "${1}eople"),
        ("(quiz)$", "${1}zes"),
        ("^(oxen)$", "${1}"),
        ("^(ox)$", "${1}en"),
        ("^(m|l)(?:ouse|ice)$", "${1}ice"),
        ("(matr|vert|ind)(?:ix|ex)$", "${1}ices"),
        ("(x|ch|ss|sh)$", "${1}es"),
        ("([^aeiouy]|qu)y$", "${1}ies"),
        ("(hive)$", "${1}s"),
        ("([^f])fe$", "${1}ves"),
        ("([lr])f$", "${1}ves"),
        ("sis$", "ses"),
        ("([ti])a$", "${1}a"),
        ("([ti])um$", "${1}a"),
        ("(buffal|tomat)o$", "${1}oes"),
        ("(bu)s$", "${1}ses"),
        ("(alias|status)$", "${1}es"),
        ("(octop|vir)(?:us|i)$", "${1}i"),
        ("^(ax|test)is$", "${1}es"),
        ("s$", "s"),
        ("$", "s"),
    ])
});

static SINGULARS: LazyLock<Inflections> = LazyLock::new(|| {
    inflections(&[
        ("(z)ombies$", "${1}ombie"),
        ("(m)oves$", "${1}ove"),
        ("(s)exes$", "${1}ex"),
        ("(c)hildren$", "${1}hild"),
        ("(m)en$", "${1}an"),
        ("(p)eople$", "${1}erson"),
        ("(database)s$", "${1}"),
        ("(quiz)zes$", "${1}"),
        ("(matr)ices$", "${1}ix"),
        ("(vert|ind)ices$", "${1}ex"),
        ("^(ox)en", "${1}"),
        ("(alias|status)(?:es)?$", "${1}"),
        ("(octop|vir)(?:us|i)$", "${1}us"),
        ("^(a)x[ie]s$", "${1}xis"),
        ("(cris|test)(?:is|es)$", "${1}is"),
        ("(shoe)s$", "${1}"),
        ("(o)es$", "${1}"),
        ("(bus)(?:es)?$", "${1}"),
        ("^(m|l)ice$", "${1}ouse"),
        ("(x|ch|ss|sh)es$", "${1}"),
        ("(m)ovies$", "${1}ovie"),
        ("(s)eries$", "${1}eries"),
        ("([^aeiouy]|qu)ies$", "${1}y"),
        ("([lr])ves$", "${1}f"),
        ("(tive)s$", "${1}"),
        ("(hive)s$", "${1}"),
        ("([^f])ves$", "${1}fe"),
        (
            "(analy|ba|diagno|parenthe|progno|synop|the)(?:sis|ses)$",
            "${1}sis",
        ),
        ("([ti])a$", "${1}um"),
        ("(n)ews$", "${1}ews"),
        ("(ss)$", "${1}"),
        ("s$", ""),
    ])
});

static UNCOUNTABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\b|_)(?:equipment|information|rice|money|species|series|fish|sheep|jeans|police)$",
    )
    .expect("uncountable")
});

fn inflect(word: &str, rules: &Inflections) -> String {
    if UNCOUNTABLE.is_match(word) {
        return word.to_string();
    }
    rules.iter().find(|(re, _)| re.is_match(word)).map_or_else(
        || word.to_string(),
        |(re, to)| re.replace(word, *to).into_owned(),
    )
}

fn pluralize(word: &str) -> String {
    inflect(word, &PLURALS)
}

fn singularize(word: &str) -> String {
    inflect(word, &SINGULARS)
}

/// The gems a `Gemfile`, `gems.rb` or `.gemspec` declares, as
/// [`crate::GEM_KIND`] records: `gem "x"`, `spec.add_dependency "x"`.
pub(crate) fn gems(path: &Path, root: Node, source: &[u8]) -> Vec<ViewRef> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let spec = name.ends_with(".gemspec");
    if !spec && !matches!(name, "Gemfile" | "gems.rb") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "call"
            && let Some(m) = n.child_by_field_name("method")
            && let Ok(m) = m.utf8_text(source)
            && (if spec {
                matches!(
                    m,
                    "add_dependency"
                        | "add_runtime_dependency"
                        | "add_development_dependency"
                )
            } else {
                m == "gem" && n.child_by_field_name("receiver").is_none()
            })
            && let Some(arg) = n
                .child_by_field_name("arguments")
                .and_then(|a| a.named_child(0))
                .filter(|a| a.kind() == "string")
            && let Ok(gem) = arg.utf8_text(source)
        {
            out.push(ViewRef {
                kind: crate::GEM_KIND.to_string(),
                name: gem.trim_matches(['"', '\'']).to_string(),
                site_line: n.start_position().row as u32 + 1,
                site_byte: n.start_byte() as u32,
                detail: if m == "add_development_dependency" {
                    "development".to_string()
                } else {
                    String::new()
                },
            });
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    out.sort_by_key(|v| v.site_byte);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes(src: &str) -> Vec<String> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_ruby::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        read(tree.root_node(), src.as_bytes())
            .iter()
            .filter(|v| v.kind == crate::ROUTE_KIND)
            .filter(|v| {
                v.name.is_empty()
                    || crate::angularjs::field(&v.detail, "verb") != Some("")
            })
            .map(|v| {
                let f = |k| crate::angularjs::field(&v.detail, k).unwrap_or("");
                format!("{} {} {}#{}", f("verb"), f("path"), v.name, f("action"))
            })
            .collect()
    }

    #[test]
    fn resources_expand_to_the_actions_written() {
        assert_eq!(
            routes("resources :photos"),
            [
                "get /photos photos#index",
                "post /photos photos#create",
                "get /photos/new photos#new",
                "get /photos/:id/edit photos#edit",
                "get /photos/:id photos#show",
                "patch /photos/:id photos#update",
                "put /photos/:id photos#update",
                "delete /photos/:id photos#destroy",
            ]
        );
        assert_eq!(
            routes(
                "resources :a, :b, only: %i[index]\nresources :c, except: [:new, :edit, :create, :update, :destroy, :show]"
            ),
            ["get /a a#index", "get /b b#index", "get /c c#index"]
        );
        assert_eq!(
            routes(
                "resource :profile, only: :show\nresource :day, only: :show, controller: 'x/day'"
            ),
            ["get /profile profiles#show", "get /day x/day#show"]
        );
        assert!(routes("resources :a, only: []").is_empty());
    }

    #[test]
    fn scopes_nesting_and_placement() {
        let src = "Rails.application.routes.draw do
  scope only: [:show] do
    namespace :admin do
      resources :posts, param: :slug do
        member { post :approve }
        get :top, on: :collection
        get :raw
        resources :comments, module: :posts
      end
    end
  end
  scope module: :web, controller: :ingest do
    post :envelope
    match 'store', action: :pre, via: [:get, :options]
  end
  resources :a, only: [], shallow: true do
    resources :categories, only: [:index, :show]
  end
end
";
        assert_eq!(
            routes(src),
            [
                "get /posts/:slug admin/posts#show",
                "post /posts/:slug/approve admin/posts#approve",
                "get /posts/top admin/posts#top",
                "get /posts/:post_slug/raw admin/posts#raw",
                "get /posts/:post_slug/comments/:id admin/posts/comments#show",
                "post /envelope web/ingest#envelope",
                "get /store web/ingest#pre",
                "options /store web/ingest#pre",
                "get /a/:a_id/categories categories#index",
                "get /categories/:id categories#show",
            ]
        );
    }

    #[test]
    fn targets_shorthands_concerns_and_what_is_not_served() {
        let src = "concern :c do
  resources :notes, only: :index
end
resources :x, only: [], concerns: :c
root 'home#index'
get '/a' => 'p#a', :as => 'q'
get 'profile/me'
get 'b', to: 'v1/p#b'
get 'r', to: redirect('/a')
get name, to: 'p#c'
resources kind
get 'plain'
def later; get 'd', to: 'p#d'; end
with_options controller: 'w' do |o|
  o.get 'e', action: :e
end
client.get 'f', to: 'p#f'
match '*x', to: Auth::GateController.action(:check), via: :all
api_version module: 'Api::V1', path: { value: 'api/v1' } do
  get 'g', to: 'p#g'
end
";
        assert_eq!(
            routes(src),
            [
                "get /x/:x_id/notes notes#index",
                "get / home#index",
                "get /a p#a",
                "get /profile/me profile#me",
                "get /b v1/p#b",
                "get  #",
                "get  #",
                "get /e w#e",
                "match /*x Auth::Gate#check",
                "get /g Api::V1/p#g",
            ]
        );
    }

    /// `kind|name|detail` of the records of `kind`.
    fn records(src: &str, kind: &str) -> Vec<String> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_ruby::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        read(tree.root_node(), src.as_bytes())
            .iter()
            .filter(|v| v.kind == kind)
            .map(|v| {
                format!("{} {} {}", v.site_line, v.name, v.detail.replace('\n', ","))
            })
            .collect()
    }

    #[test]
    fn a_namespace_in_a_resource_follows_its_path() {
        let src = "resources :posts do
  namespace :inner do
    resources :notes, only: :index
  end
  collection do
    namespace(:move) { get 'users', to: '/m#u' }
  end
  scope 'front' do
    get :raw
  end
end
api_version(module: 'V1', path: {value: 'v1'}) do
  get 'x', to: 'p#x'
end
scope '(:locale)' do
end
scope name do
end
";
        assert_eq!(
            records(src, crate::http::MOUNT_KIND),
            [
                "2 /posts/:post_id/inner closure_end=4",
                "6 /posts/move closure_end=6",
                "8 /front closure_end=10",
                "12 /v1 closure_end=14",
                "15 /:locale closure_end=16,optional=1",
            ]
        );
        assert_eq!(
            routes(src)[8..],
            [
                "get /notes inner/notes#index",
                "get /users m#u",
                "get /posts/:post_id/raw posts#raw",
                "get /x V1/p#x",
            ]
        );
        // A concern's scopes are its user's.
        assert_eq!(
            routes(
                "concern :c do\n  namespace :n do\n    get 'x', to: 'p#x'\n  end\nend\nresources :a, only: [], concerns: :c"
            ),
            ["get /a/:a_id/n/x n/p#x"]
        );
    }

    #[test]
    fn a_target_given_to_a_scope_serves_the_routes_in_it() {
        assert_eq!(
            routes(
                "with_options to: 'live#index' do\n  get '/a'\n  get '/b', to: 'c#d'\nend\nwith_options to: redirect('/z') do\n  get '/r'\nend"
            ),
            ["get /a live#index", "get /b c#d", "get  #"]
        );
    }

    #[test]
    fn what_a_routes_file_computes_is_recorded() {
        let unread = |src: &str| records(src, crate::ROUTE_UNREAD_KIND);
        for whole in [
            "resources :a do\n  get :b\nend\nmount X => '/x'\nroot to: redirect('/y')",
            "constraints(host: 'x') do\n  get '/r', to: redirect('/a')\nend",
            "match '/x', to: App, via: :all\nget '/y' => ->(e) { e }",
        ] {
            assert!(unread(whole).is_empty(), "{:?}", unread(whole));
        }
        for part in [
            "KINDS.each { |k| resources k }",
            "resources(*KINDS)",
            "get '/x', to: target",
            "get ':controller/:action', to: 'a#b'",
            "send(:get, '/x')",
            "Extra.routes(self)",
            "scope module: mod do\n  get '/x', to: 'a#b'\nend",
            "resources :a, concerns: :missing",
        ] {
            assert!(
                unread(part)
                    .iter()
                    .any(|u| u.starts_with("1  ") || u.starts_with("2  ")),
                "{part}: {:?}",
                unread(part)
            );
        }
        assert_eq!(
            unread("devise_for :users, controllers: { sessions: 'my/sessions' }"),
            ["1 devise_for users,sessions,my/sessions"]
        );
        assert_eq!(unread("draw :admin"), ["1 draw:admin "]);
        // The target is known where the path alone is computed.
        assert_eq!(
            unread("P.each { |p| get p, to: 'home#index' }"),
            ["1 # home"]
        );
    }

    #[test]
    fn active_support_inflections() {
        for (one, many) in [
            ("photo", "photos"),
            ("category", "categories"),
            ("inbox", "inboxes"),
            ("status", "statuses"),
            ("person", "people"),
            ("api_key", "api_keys"),
            ("address", "addresses"),
            ("news", "news"),
            ("series", "series"),
        ] {
            assert_eq!(pluralize(one), many);
            assert_eq!(singularize(many), one);
        }
        assert_eq!(pluralize("settings"), "settings");
    }
}
