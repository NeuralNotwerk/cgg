//! The routes a `Phoenix.Router` or `Plug.Router` module draws, as
//! [`crate::ROUTE_KIND`] records: one per HTTP method and path, naming
//! the module serving it and, for a Phoenix controller, the action.
//!
//! `resources "/posts", PostController` is eight routes and names no
//! action, and `scope "/", MyAppWeb` prefixes the modules written in its
//! block, so the block is read as `Phoenix.Router.Scope` reads it. What a
//! literal does not state (`resources path, mod`) is left out.
//!
//! A path holds what the `resources` around the call add, not the path of
//! a `scope`: `cgg_lang::http` records those as mounts.

use std::collections::HashMap;

use cgg_core::ViewRef;
use tree_sitter::Node;

const HTTP_VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "head"];
/// `Phoenix.Router.Resource`'s actions, a singleton's without `index`.
const ACTIONS: &[&str] = &["index", "edit", "new", "show", "create", "update", "delete"];

#[derive(Clone, Default)]
struct Scope {
    /// The module the router is written in: a sibling nested module is
    /// known there by its last name.
    within: String,
    alias: Vec<String>,
    path: String,
}

struct Reader<'s> {
    source: &'s [u8],
    /// `alias A.B`, `alias A.B, as: C`: the name introduced and its module.
    aliases: HashMap<String, String>,
    out: Vec<ViewRef>,
}

/// The routes of the file parsed as `root`, where it can hold a router
/// (`use Phoenix.Router`, `use MyAppWeb, :router`).
pub(crate) fn read(
    root: Node,
    source: &[u8],
    imports: &[cgg_core::ImportRecord],
) -> Vec<ViewRef> {
    if !std::str::from_utf8(source)
        .is_ok_and(|s| s.contains("Router") || s.contains(":router"))
    {
        return Vec::new();
    }
    let mut r = Reader {
        source,
        aliases: imports
            .iter()
            .filter(|i| i.kind == "alias")
            .map(|i| (i.alias.clone(), i.path.clone()))
            .collect(),
        out: Vec::new(),
    };
    r.walk(root, &Scope::default());
    r.out
}

impl Reader<'_> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn string(&self, n: Node) -> Option<String> {
        if n.kind() != "string" {
            return None;
        }
        let mut c = n.walk();
        let mut out = String::new();
        for ch in n.named_children(&mut c) {
            if ch.kind() != "quoted_content" {
                return None;
            }
            out.push_str(self.text(ch));
        }
        Some(out)
    }

    /// `[:index, :show]`, `:index`, `~w(index show)a`.
    fn atoms(&self, n: Node) -> Option<Vec<String>> {
        match n.kind() {
            "atom" => Some(vec![self.text(n).trim_start_matches(':').to_string()]),
            "list" => {
                let mut c = n.walk();
                n.named_children(&mut c)
                    .map(|e| {
                        (e.kind() == "atom")
                            .then(|| self.text(e).trim_start_matches(':').to_string())
                    })
                    .collect()
            }
            "sigil" => {
                let t = self.text(n).strip_prefix("~w")?.strip_suffix('a')?;
                let inner = t.get(1..t.len().checked_sub(1)?)?;
                Some(inner.split_whitespace().map(str::to_string).collect())
            }
            _ => None,
        }
    }

    /// The module an alias node names, its first segment expanded.
    fn module(&self, n: Node) -> Option<String> {
        if n.kind() != "alias" {
            return None;
        }
        let written: String = self.text(n).split_whitespace().collect();
        let (head, rest) = match written.split_once('.') {
            Some((h, r)) => (h, Some(r)),
            None => (written.as_str(), None),
        };
        match (self.aliases.get(head), rest) {
            (Some(full), Some(r)) => Some(format!("{full}.{r}")),
            (Some(full), None) => Some(full.clone()),
            (None, _) => Some(written),
        }
    }

    fn walk(&mut self, node: Node, scope: &Scope) {
        if node.kind() == "call" && self.call(node, scope) {
            return;
        }
        let mut c = node.walk();
        let kids: Vec<Node> = node.named_children(&mut c).collect();
        for k in kids {
            self.walk(k, scope);
        }
    }

    fn body(&mut self, node: Node, scope: &Scope) {
        let mut c = node.walk();
        let blocks: Vec<Node> = node
            .named_children(&mut c)
            .filter(|n| n.kind() == "do_block")
            .collect();
        for b in blocks {
            self.walk(b, scope);
        }
    }

    fn call(&mut self, node: Node, scope: &Scope) -> bool {
        let Some(target) = node
            .child_by_field_name("target")
            .filter(|t| t.kind() == "identifier")
        else {
            return false;
        };
        let name = self.text(target).to_string();
        if name == "defmodule" {
            let mut c = node.walk();
            let module = node
                .named_children(&mut c)
                .find(|n| n.kind() == "arguments")
                .and_then(|a| a.named_child(0))
                .filter(|m| m.kind() == "alias");
            let mut s = Scope {
                within: scope.within.clone(),
                ..Scope::default()
            };
            if let Some(m) = module {
                if !s.within.is_empty() {
                    s.within.push('.');
                }
                s.within.push_str(self.text(m));
            }
            self.body(node, &s);
            return true;
        }
        let is_verb = HTTP_VERBS.contains(&name.as_str());
        if !is_verb
            && !matches!(name.as_str(), "scope" | "resources" | "forward" | "match")
        {
            return false;
        }
        let mut positional: Vec<Node> = Vec::new();
        let mut options: HashMap<String, Node> = HashMap::new();
        let mut c = node.walk();
        if let Some(args) = node
            .named_children(&mut c)
            .find(|n| n.kind() == "arguments")
        {
            let mut ac = args.walk();
            for a in args.named_children(&mut ac) {
                match a.kind() {
                    "keywords" => {
                        let mut kc = a.walk();
                        for p in a.named_children(&mut kc) {
                            if let (Some(k), Some(v)) = (
                                p.child_by_field_name("key"),
                                p.child_by_field_name("value"),
                            ) {
                                let k = self.text(k).trim().trim_end_matches(':');
                                options.insert(k.to_string(), v);
                            }
                        }
                    }
                    "comment" => {}
                    _ => positional.push(a),
                }
            }
        }
        if name == "scope" {
            let mut s = scope.clone();
            let alias = options
                .get("alias")
                .copied()
                .or_else(|| positional.iter().copied().find(|p| p.kind() == "alias"));
            match alias {
                Some(a) if a.kind() == "alias" => s.alias.extend(self.module(a)),
                Some(a) if self.text(a) == "false" => s.alias.clear(),
                _ => {}
            }
            self.body(node, &s);
            return true;
        }
        // `match :get, "/x", …`, `match [:get, :post], "/x", …`.
        let mut verbs = vec![name.clone()];
        if name == "match"
            && let Some(v) = positional
                .first()
                .copied()
                .filter(|p| matches!(p.kind(), "atom" | "list" | "sigil"))
        {
            positional.remove(0);
            if let Some(v) = self.atoms(v)
                && !v.iter().any(|m| m == "*")
            {
                verbs = v;
            }
        }
        let path = match positional.first() {
            Some(p) if p.kind() == "string" => self.string(*p),
            // `match _, to: NotFound`.
            Some(p) if name == "match" && self.text(*p) == "_" => Some("/*".to_string()),
            _ => None,
        };
        let Some(path) = path else { return false };
        let expand = |m: String| {
            if options
                .get("alias")
                .is_some_and(|a| self.text(*a) == "false")
            {
                return m;
            }
            let mut full = scope.alias.clone();
            full.push(m);
            full.join(".")
        };
        // Plug.Router: `get "/x", to: Mod`, `forward "/x", to: Mod`.
        if let Some(to) = options.get("to").and_then(|t| self.module(*t)) {
            for v in &verbs {
                self.push(node, scope, "plug-router", v, &path, &to, "");
            }
            return true;
        }
        let Some(module) = positional.get(1).and_then(|m| self.module(*m)) else {
            return false;
        };
        if name == "resources" {
            self.resources(
                node,
                &path,
                &module,
                expand(module.clone()),
                &options,
                scope,
            );
            return true;
        }
        let path = join(&scope.path, &path);
        let module = expand(module);
        let action = positional
            .get(2)
            .filter(|a| a.kind() == "atom")
            .map(|a| self.text(*a).trim_start_matches(':').to_string())
            .unwrap_or_default();
        for v in &verbs {
            self.push(node, scope, "phoenix", v, &path, &module, &action);
        }
        true
    }

    fn resources(
        &mut self,
        node: Node,
        path: &str,
        written: &str,
        module: String,
        options: &HashMap<String, Node>,
        scope: &Scope,
    ) {
        let singleton = options
            .get("singleton")
            .is_some_and(|s| self.text(*s) == "true");
        let param = options
            .get("param")
            .and_then(|p| self.string(*p))
            .unwrap_or_else(|| "id".to_string());
        let name = options
            .get("name")
            .and_then(|p| self.string(*p))
            .unwrap_or_else(|| resource_name(written));
        let path = join(&scope.path, path);
        let member = if singleton {
            path.clone()
        } else {
            join(&path, &format!(":{param}"))
        };
        // A list the file computes states no action.
        let list = |k: &str| options.get(k).map(|v| self.atoms(*v));
        let (only, except) = (list("only"), list("except"));
        if !matches!(only, Some(None)) && !matches!(except, Some(None)) {
            let (only, except) = (only.flatten(), except.flatten());
            for a in ACTIONS.iter().copied().filter(|a| {
                !(singleton && *a == "index")
                    && match (&only, &except) {
                        (Some(o), _) => o.iter().any(|x| x == a),
                        (None, Some(e)) => !e.iter().any(|x| x == a),
                        _ => true,
                    }
            }) {
                let (verbs, at): (&[&str], String) = match a {
                    "index" => (&["get"], path.clone()),
                    "new" => (&["get"], join(&path, "new")),
                    "create" => (&["post"], path.clone()),
                    "edit" => (&["get"], join(&member, "edit")),
                    "show" => (&["get"], member.clone()),
                    "update" => (&["patch", "put"], member.clone()),
                    _ => (&["delete"], member.clone()),
                };
                for v in verbs {
                    self.push(node, scope, "phoenix", v, &at, &module, a);
                }
            }
        }
        let mut s = scope.clone();
        s.path = if singleton {
            path
        } else {
            join(&path, &format!(":{name}_{param}"))
        };
        if let Some(a) = options.get("alias").and_then(|a| self.module(*a)) {
            s.alias.push(a);
        }
        self.body(node, &s);
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        node: Node,
        scope: &Scope,
        rule: &str,
        verb: &str,
        path: &str,
        module: &str,
        action: &str,
    ) {
        let mut c = node.walk();
        let end = node
            .named_children(&mut c)
            .find(|n| n.kind() == "arguments")
            .map_or(node.start_position().row, |a| a.end_position().row);
        self.out.push(ViewRef {
            kind: crate::ROUTE_KIND.to_string(),
            name: module.to_string(),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            detail: format!(
                "rule={rule}\nverb={verb}\npath={path}\naction={action}\nend={}\nwithin={}",
                end as u32 + 1,
                scope.within
            ),
        });
    }
}

fn join(prefix: &str, path: &str) -> String {
    let (p, s) = (prefix.trim_end_matches('/'), path.trim_start_matches('/'));
    if s.is_empty() && !p.is_empty() {
        p.to_string()
    } else {
        format!("{p}/{s}")
    }
}

/// `Phoenix.Naming.resource_name(MyApp.UserPostController, "Controller")`:
/// `user_post`.
fn resource_name(module: &str) -> String {
    let last = module.rsplit('.').next().unwrap_or(module);
    let last = last.strip_suffix("Controller").unwrap_or(last);
    let chars: Vec<char> = last.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        // `Macro.underscore`: a capital starts a word after a lower-case
        // letter or before one.
        if c.is_ascii_uppercase()
            && i > 0
            && (!chars[i - 1].is_ascii_uppercase()
                || chars.get(i + 1).is_some_and(char::is_ascii_lowercase))
        {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes(src: &str) -> Vec<String> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_elixir::LANGUAGE.into())
            .unwrap();
        let src = format!("# Router\n{src}");
        let tree = p.parse(&src, None).unwrap();
        let alias = cgg_core::ImportRecord {
            scope: None,
            kind: "alias".into(),
            path: "Shop.Web.Cart".into(),
            alias: "Cart".into(),
            site_line: 1,
            site_byte: 0,
        };
        read(tree.root_node(), src.as_bytes(), &[alias])
            .iter()
            .map(|v| {
                let f = |k| crate::angularjs::field(&v.detail, k).unwrap_or("");
                format!("{} {} {}.{}", f("verb"), f("path"), v.name, f("action"))
            })
            .collect()
    }

    #[test]
    fn resources_and_scopes() {
        let src = "scope \"/api\", ShopWeb do
  scope \"/v1\", V1, as: :v1 do
    resources \"/users\", UserController, except: [:new, :edit, :delete] do
      resources \"/posts\", BlogPostController, only: ~w(index)a
      get \"/raw\", UserController, :raw
    end
  end
  resources(\"/me\", MeController, singleton: true, only: [:show, :index], param: \"x\")
  resources \"/k\", KController, only: kinds()
  get \"/z\", Other.Z, :z, alias: false
end
";
        assert_eq!(
            routes(src),
            [
                "get /users ShopWeb.V1.UserController.index",
                "get /users/:id ShopWeb.V1.UserController.show",
                "post /users ShopWeb.V1.UserController.create",
                "patch /users/:id ShopWeb.V1.UserController.update",
                "put /users/:id ShopWeb.V1.UserController.update",
                "get /users/:user_id/posts ShopWeb.V1.BlogPostController.index",
                "get /users/:user_id/raw ShopWeb.V1.UserController.raw",
                "get /me ShopWeb.MeController.show",
                "get /z Other.Z.z",
            ]
        );
    }

    #[test]
    fn plugs_and_match() {
        let src = "forward \"/jobs\", Oban.Web
forward \"/cart\", to: Cart, init_opts: []
match _, to: NotFound
match [:get, :post], \"/m\", M, :run
match :*, \"/any\", M, :any
get conn, \"/x\"
get \"/only\"
Map.get \"/a\", B, :c
";
        assert_eq!(
            routes(src),
            [
                "forward /jobs Oban.Web.",
                "forward /cart Shop.Web.Cart.",
                "match /* NotFound.",
                "get /m M.run",
                "post /m M.run",
                "match /any M.any",
            ]
        );
    }

    #[test]
    fn resource_names_are_underscored() {
        assert_eq!(resource_name("A.UserPostController"), "user_post");
        assert_eq!(resource_name("APIKeyController"), "api_key");
    }
}
