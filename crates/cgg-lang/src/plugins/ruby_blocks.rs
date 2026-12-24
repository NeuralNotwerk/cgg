//! Ruby DSL blocks a framework runs — a Rake task's, an RSpec example's, a
//! Padrino or Roda route's — which are minted as handlers, and the route
//! each is reached by where the call alone does not state it.

use std::path::Path;

use tree_sitter::Node;

/// What the file as a whole says about its DSL.
#[derive(Clone, Copy, Default)]
pub(crate) struct FileDsl {
    rake: bool,
    roda: bool,
    padrino: bool,
    /// The file names Padrino itself: its app class, where routes sit
    /// outside any `controllers` block.
    padrino_app: bool,
    /// The file names Grape, whose endpoints need no path (`get do`).
    grape: bool,
}

impl FileDsl {
    pub(crate) fn of(path: &Path, source: &[u8]) -> Self {
        let holds = |w: &[u8]| source.windows(w.len()).any(|s| s == w);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        Self {
            rake: name.ends_with(".rake")
                || name.eq_ignore_ascii_case("rakefile")
                || holds(b"require 'rake")
                || holds(b"require \"rake"),
            roda: holds(b"Roda") || holds(b"'roda'") || holds(b"\"roda\""),
            padrino: holds(b"controller"),
            padrino_app: holds(b"Padrino::Application"),
            grape: names_grape(source) && !super::rails_routes::is_routes_file(path),
        }
    }
}

/// Whether a file names Grape: its `namespace` blocks are read here, with
/// `resource`, `group` and the others that nest a path.
pub(crate) fn names_grape(source: &[u8]) -> bool {
    source.windows(5).any(|w| w == b"Grape")
}

/// `UserMailer.with(user: u)` stands for the mailer, whose actions are
/// called on it: the constant.
pub(crate) fn mailer_with<'t>(receiver: Node<'t>, source: &[u8]) -> Option<Node<'t>> {
    if receiver.kind() != "call"
        || text(receiver.child_by_field_name("method")?, source) != "with"
    {
        return None;
    }
    receiver.child_by_field_name("receiver").filter(|c| {
        matches!(c.kind(), "constant" | "scope_resolution")
            && text(*c, source).ends_with("Mailer")
    })
}

/// The symbols a class macro's option names a method with
/// ([`cgg_core::frameworks::rules::RUBY_METHOD_OPTIONS`]).
pub(crate) fn condition_symbols<'t>(call: Node<'t>, source: &[u8]) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    for key in cgg_core::frameworks::rules::RUBY_METHOD_OPTIONS {
        let Some(v) = option(call, key, source) else {
            continue;
        };
        if v.kind() == "array" {
            let mut c = v.walk();
            out.extend(
                v.named_children(&mut c)
                    .filter(|e| e.kind() == "simple_symbol"),
            );
        } else if v.kind() == "simple_symbol" {
            out.push(v);
        }
    }
    out
}

/// Whether the trailing block of `call` is a handler with a route this
/// module reads, and that route (empty where the file computes it).
pub(crate) fn route(
    ctx: &crate::ExtractCtx<'_>,
    dsl: FileDsl,
    call: Node,
    context: &str,
    source: &[u8],
) -> Option<String> {
    let verb = super::registrar::last_segment(context);
    super::registrar::trailing_block(call)?;
    let bare = call.child_by_field_name("receiver").is_none();
    let args = positional(call);
    if bare && ctx.is_harness_only_verb(verb) {
        // An example's description; a `let`'s name is no route.
        return Some(
            args.first()
                .filter(|a| a.kind() == "string")
                .and_then(|a| literal(*a, source))
                .unwrap_or_default(),
        );
    }
    if bare && matches!(verb, "task" | "multitask") {
        return dsl
            .rake
            .then(|| task_name(call, source).unwrap_or_default());
    }
    if dsl.roda
        && matches!(
            verb,
            "route" | "root" | "is" | "get" | "post" | "hash_branch" | "hash_path"
        )
    {
        return Some(roda_path(call, verb, source).unwrap_or_default());
    }
    if (dsl.padrino || dsl.padrino_app)
        && bare
        && cgg_core::frameworks::rules::HTTP_ROUTE_VERBS.contains(&verb)
        && let Some(path) = args.first().and_then(|a| literal(*a, source))
    {
        let group = ancestors(call, source)
            .find(|(_, name)| matches!(*name, "controllers" | "controller"))
            .map(|(c, _)| c);
        if group.is_none() && !dsl.padrino_app {
            return None;
        }
        let symbol = args[0].kind() == "simple_symbol";
        return Some(
            padrino_path(call, group, &path, symbol, source).unwrap_or_default(),
        );
    }
    if bare
        && matches!(
            verb,
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
        )
        && (dsl.grape
            || !ctx.test_file
                && ancestors(call, source)
                    .any(|(_, m)| matches!(m, "resource" | "resources" | "route_param")))
    {
        return Some(grape_path(call, dsl.grape, source).unwrap_or_default());
    }
    None
}

/// The path of a Grape endpoint under the blocks around it: `resource
/// :users do route_param :id do get do` is `/users/:id`. In a file that
/// does not name Grape a `namespace` is left to the mount
/// `cgg_lang::http` records for it.
fn grape_path(call: Node, whole: bool, source: &[u8]) -> Option<String> {
    let mut segs = Vec::new();
    if let Some(a) = positional(call).first() {
        segs.push(literal(*a, source)?);
    }
    for (c, m) in ancestors(call, source) {
        let param = m == "route_param";
        let nests = match m {
            "resource" | "resources" | "route_param" => true,
            "namespace" | "group" | "segment" => whole,
            _ => false,
        };
        if !nests {
            continue;
        }
        // `group do … end` nests settings alone.
        let Some(a) = positional(c).first().copied() else {
            continue;
        };
        let name = literal(a, source)?;
        segs.push(if param { format!(":{name}") } else { name });
    }
    segs.reverse();
    let segs: Vec<&str> = segs
        .iter()
        .flat_map(|s| s.split('/'))
        .filter(|s| !s.is_empty())
        .collect();
    Some(format!("/{}", segs.join("/")))
}

/// The name `let(:user) { … }` gives its block, in a test file.
pub(crate) fn memoized_helper(
    ctx: &crate::ExtractCtx<'_>,
    call: Node,
    context: &str,
    source: &[u8],
) -> Option<String> {
    if !ctx.test_file
        || !cgg_core::frameworks::rules::RUBY_MEMOIZED_HELPERS.contains(&context)
    {
        return None;
    }
    match positional(call).first() {
        Some(name) => literal(*name, source),
        None => Some("subject".to_string()),
    }
}

fn text<'s>(n: Node, source: &'s [u8]) -> &'s str {
    n.utf8_text(source).unwrap_or("")
}

fn literal(n: Node, source: &[u8]) -> Option<String> {
    match n.kind() {
        "simple_symbol" => Some(text(n, source).trim_start_matches(':').to_string()),
        "hash_key_symbol" => Some(text(n, source).to_string()),
        "string" => {
            let mut c = n.walk();
            let mut out = String::new();
            for ch in n.named_children(&mut c) {
                if ch.kind() != "string_content" {
                    return None;
                }
                out.push_str(text(ch, source));
            }
            Some(out)
        }
        _ => None,
    }
}

fn arguments(call: Node) -> Vec<Node> {
    let Some(list) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut c = list.walk();
    list.named_children(&mut c)
        .filter(|a| a.kind() != "comment")
        .collect()
}

fn positional(call: Node) -> Vec<Node> {
    arguments(call)
        .into_iter()
        .filter(|a| a.kind() != "pair")
        .collect()
}

fn option<'t>(call: Node<'t>, key: &str, source: &[u8]) -> Option<Node<'t>> {
    arguments(call)
        .into_iter()
        .filter(|a| a.kind() == "pair")
        .find(|p| {
            p.child_by_field_name("key")
                .and_then(|k| literal(k, source))
                .is_some_and(|k| k == key)
        })
        .and_then(|p| p.child_by_field_name("value"))
}

/// The calls whose blocks hold `node`, innermost first, with their names.
fn ancestors<'t, 's>(
    node: Node<'t>,
    source: &'s [u8],
) -> impl Iterator<Item = (Node<'t>, &'s str)> {
    std::iter::successors(node.parent(), |n| n.parent())
        .filter(|n| n.kind() == "call")
        .filter_map(move |n| {
            let m = n.child_by_field_name("method")?;
            Some((n, m.utf8_text(source).unwrap_or("")))
        })
}

/// `task :seed do`, `task seed: :env do`, `task :seed, [:n] => :env do`
/// under `namespace :db do`: `db:seed`, as `rake` is told it.
fn task_name(call: Node, source: &[u8]) -> Option<String> {
    let first = arguments(call).into_iter().next()?;
    let name = if first.kind() == "pair" {
        first.child_by_field_name("key")?
    } else {
        first
    };
    let mut parts = vec![literal(name, source)?];
    for (c, m) in ancestors(call, source) {
        if m == "namespace" {
            parts.push(literal(*positional(c).first()?, source)?);
        }
    }
    parts.reverse();
    Some(parts.join(":"))
}

/// The path of a Roda matcher under the matchers around it:
/// `r.on "users" do r.get Integer do` is `/users/:integer`. `None` where
/// one matches something the source does not spell out.
fn roda_path(call: Node, verb: &str, source: &[u8]) -> Option<String> {
    if verb == "route" {
        return None;
    }
    let mut segs: Vec<String> = Vec::new();
    let mut add = |c: Node| -> Option<()> {
        for a in arguments(c).into_iter().rev() {
            match a.kind() {
                "string" => segs.push(literal(a, source)?.trim_matches('/').to_string()),
                "constant" if matches!(text(a, source), "String" | "Integer") => {
                    segs.push(format!(":{}", text(a, source).to_ascii_lowercase()))
                }
                "simple_symbol" => segs.push(text(a, source).to_string()),
                "true" => {}
                _ => return None,
            }
        }
        Some(())
    };
    add(call)?;
    for (c, m) in ancestors(call, source) {
        if matches!(m, "on" | "is" | "hash_branch" | "get" | "post") {
            add(c)?;
        }
    }
    segs.retain(|s| !s.is_empty());
    segs.reverse();
    Some(format!("/{}", segs.join("/")))
}

/// `Padrino::Application.parse_route`: a symbol is its own path (`:index`
/// the group's), `with:` appends parameters, the group's names go in front
/// unless `map:` gives the path.
fn padrino_path(
    call: Node,
    group: Option<Node>,
    first: &str,
    symbol: bool,
    source: &[u8],
) -> Option<String> {
    if option(call, "parent", source).is_some()
        || group.is_some_and(|g| option(g, "parent", source).is_some())
    {
        return None;
    }
    let map = match option(call, "map", source) {
        Some(m) => Some(literal(m, source)?),
        None => None,
    };
    let mut path = match (&map, symbol) {
        (Some(m), true) => m.clone(),
        (None, true) if first == "index" => String::new(),
        _ => first.to_string(),
    };
    if let Some(w) = option(call, "with", source) {
        let params: Vec<Node> = if w.kind() == "array" {
            let mut c = w.walk();
            w.named_children(&mut c).collect()
        } else {
            vec![w]
        };
        for p in params {
            let name = literal(p, source)?;
            let colon = if p.kind() == "simple_symbol" { ":" } else { "" };
            path = format!("{path}/{colon}{name}");
        }
    }
    if map.is_none()
        && let Some(group) = group
    {
        let mut names = Vec::new();
        for a in positional(group) {
            names.push(literal(a, source)?);
        }
        let front = match option(group, "map", source) {
            Some(m) => literal(m, source)?,
            None => names.join("/"),
        };
        path = format!("{front}/{path}");
    }
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    Some(format!("/{}", segs.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes(path: &str, src: &str) -> Vec<String> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_ruby::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let ctx = crate::ExtractCtx {
            language: "ruby",
            test_file: path.ends_with("_spec.rb"),
            ..crate::ExtractCtx::plain()
        };
        let dsl = FileDsl::of(Path::new(path), src.as_bytes());
        let mut out = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            if n.kind() == "call"
                && let Some(m) = n.child_by_field_name("method")
            {
                let m = text(m, src.as_bytes()).to_string();
                if let Some(r) = route(&ctx, dsl, n, &m, src.as_bytes()) {
                    out.push(format!("{m} {r}"));
                }
            }
            let mut c = n.walk();
            let mut kids: Vec<Node> = n.named_children(&mut c).collect();
            kids.reverse();
            stack.extend(kids);
        }
        out
    }

    #[test]
    fn rake_tasks_carry_their_namespaces() {
        let src = "namespace :db do
  namespace 'x' do
    task seed: :env do
    end
  end
  task :go, [:n] => [:env] do |t, a|
  end
end
task default: :go
task name do
end
";
        assert_eq!(
            routes("lib/tasks/a.rake", src),
            ["task db:x:seed", "task db:go", "task "]
        );
        assert!(routes("lib/a.rb", src).is_empty());
    }

    #[test]
    fn padrino_and_roda_paths() {
        let src = "Shop.controllers :items do
  get :index do
  end
  get :show, :with => [:id, 'x'] do
  end
  post 'add' do
  end
  get :old, map: '/legacy' do
  end
  get :kid, parent: :shop do
  end
end
";
        assert_eq!(
            routes("app/controllers/items.rb", src),
            [
                "get /items",
                "get /items/show/:id/x",
                "post /items/add",
                "get /legacy",
                "get "
            ]
        );
        let src = "class App < Roda
  route do |r|
    r.root do
    end
    r.on 'users', Integer do |id|
      r.is 'edit' do
        r.get do
        end
      end
      r.post pattern do
      end
    end
  end
end
";
        assert_eq!(
            routes("app.rb", src),
            [
                "route ",
                "root /",
                "is /users/:integer/edit",
                "get /users/:integer/edit",
                "post "
            ]
        );
    }

    #[test]
    fn grape_endpoints_need_no_path() {
        let body = "  resource :users do
    get do
    end
    route_param :id do
      delete do
      end
      namespace :posts do
        post 'new' do
        end
      end
    end
  end
  get :hello do
  end
  get name do
  end
end
";
        assert_eq!(
            routes("api.rb", &format!("class Users < Grape::API\n{body}")),
            [
                "get /users",
                "delete /users/:id",
                "post /users/:id/posts/new",
                "get /hello",
                "get "
            ]
        );
        // Unnamed, the blocks around say it; the `namespace` is a mount.
        assert_eq!(
            routes("api.rb", &format!("class Users < Base\n{body}")),
            ["get /users", "delete /users/:id", "post /users/:id/new"]
        );
        assert!(routes("client.rb", "class C\n  get do\n  end\nend\n").is_empty());
    }

    #[test]
    fn rspec_blocks_in_spec_files_only() {
        let src = "describe X do
  let(:user) { build }
  before { sign_in }
  it 'works' do
  end
  x.it 'no' do
  end
end
";
        assert_eq!(
            routes("spec/x_spec.rb", src),
            ["let ", "before ", "it works"]
        );
        assert!(routes("lib/x.rb", src).is_empty());
    }
}
