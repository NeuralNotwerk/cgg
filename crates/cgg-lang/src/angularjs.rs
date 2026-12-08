//! AngularJS 1.x wiring the source writes as strings, read from a
//! JavaScript/TypeScript tree into [`FileFacts::view_refs`] (a side
//! channel no call resolver reads; `cgg_resolve::frameworks::angularjs`
//! turns it into edges and entries):
//!
//! - `ng-register`: `module.component('phoneDetail', {controller: [ …,
//!   function C(…) {…}], templateUrl: 'x.html'})`, `.controller('C', …)`,
//!   `.factory('Phone', [ '$resource', function ($resource) {…}])` and
//!   the other registrars. `name` is the registered name, `site_byte` the
//!   handler function's first byte (0 when it is named, not inline), and
//!   `detail` the fields below;
//! - `ng-inject`: `C.$inject = ['$http', 'Phone']`, `name` the function;
//! - `ng-route`: `$routeProvider.when('/phones/:id', {template:
//!   '<phone-detail></phone-detail>'})` and `$stateProvider.state('s',
//!   {url, component, controller, templateUrl})`, `name` the path (the
//!   state's `url`, else its name).
//!
//! `detail` is `key=value` lines: `kind` (the registrar), `fn` (a handler
//! written as a name), `inject` (the DI array's strings, comma-joined),
//! `templateUrl`, `tag` (the first element of an inline template),
//! `component`, `controller` (a controller named by string).
//!
//! Also marks a definition holding `$sce.trustAsHtml(…)` with the
//! attribute [`TRUST_AS_HTML_ATTR`].

use cgg_core::{FileFacts, ViewRef};
use tree_sitter::{Node, Tree};

/// Attribute on a function that marks HTML trusted (`$sce.trustAsHtml`),
/// which `ng-bind-html` then renders unencoded.
pub const TRUST_AS_HTML_ATTR: &str = "unencoded-output:trustAsHtml";

/// Registrars of an `angular.module(…)` whose second argument is the
/// thing registered.
const REGISTRARS: &[&str] = &[
    "controller",
    "directive",
    "component",
    "factory",
    "service",
    "provider",
    "filter",
    "decorator",
];

/// Whether `src` is worth walking: it names AngularJS.
pub fn applies(src: &[u8]) -> bool {
    let has = |n: &[u8]| src.windows(n.len()).any(|w| w == n);
    has(b"angular") || has(b"$routeProvider") || has(b"$stateProvider")
}

/// Record the file's registrations, injections and routes.
pub fn collect(tree: &Tree, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    let mut trusted: Vec<u32> = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call_expression" => {
                call(n, src, &mut out);
                if callee_text(n, src).ends_with("$sce.trustAsHtml") {
                    trusted.push(n.start_byte() as u32);
                }
            }
            "assignment_expression" => inject(n, src, &mut out),
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    out.sort_by_key(|v| (v.site_byte, v.site_line));
    facts.view_refs.extend(out);
    for at in trusted {
        if let Some(d) = facts
            .definitions
            .iter_mut()
            .filter(|d| d.start_byte <= at && at < d.end_byte)
            .min_by_key(|d| d.end_byte - d.start_byte)
            && !d.attributes.iter().any(|a| a == TRUST_AS_HTML_ATTR)
        {
            d.attributes.push(TRUST_AS_HTML_ATTR.to_string());
        }
    }
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}

fn callee_text<'a>(call: Node, src: &'a [u8]) -> &'a str {
    call.child_by_field_name("function")
        .map(|f| text(f, src))
        .unwrap_or("")
}

/// A string literal's value (`'x'`, `"x"`, `` `x` `` without
/// substitutions).
fn string(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "string" => {
            let t = text(n, src);
            Some(t.get(1..t.len().saturating_sub(1))?.to_string())
        }
        "template_string" => {
            let mut c = n.walk();
            if n.named_children(&mut c)
                .any(|ch| ch.kind() == "template_substitution")
            {
                return None;
            }
            let t = text(n, src);
            Some(t.get(1..t.len().saturating_sub(1))?.to_string())
        }
        _ => None,
    }
}

fn args(call: Node) -> Vec<Node> {
    let Some(a) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut c = a.walk();
    a.named_children(&mut c)
        .filter(|n| n.kind() != "comment")
        .collect()
}

/// The receiver chain of a member call bottoms out at `name`
/// (`$routeProvider.when(…).when(…)`).
fn chain_root_is(mut n: Node, src: &[u8], names: &[&str]) -> bool {
    loop {
        match n.kind() {
            "member_expression" => n = n.child_by_field_name("object").unwrap_or(n),
            "call_expression" => n = n.child_by_field_name("function").unwrap_or(n),
            "parenthesized_expression" => match n.named_child(0) {
                Some(c) => n = c,
                None => return false,
            },
            "identifier" => return names.contains(&text(n, src)),
            _ => return false,
        }
    }
}

fn object_pairs<'a>(obj: Node<'a>, src: &[u8]) -> Vec<(String, Node<'a>)> {
    if obj.kind() != "object" {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut c = obj.walk();
    for p in obj.named_children(&mut c) {
        if p.kind() != "pair" {
            continue;
        }
        let (Some(k), Some(v)) =
            (p.child_by_field_name("key"), p.child_by_field_name("value"))
        else {
            continue;
        };
        let key = string(k, src).unwrap_or_else(|| text(k, src).to_string());
        out.push((key, v));
    }
    out
}

/// The first element name of an inline template (`<phone-detail>`).
fn first_tag(template: &str) -> Option<String> {
    let at = template.find('<')?;
    let name: String = template[at + 1..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// A handler value: an inline function (its first byte), a name, or a DI
/// array (its strings, then its last element).
fn handler(v: Node, src: &[u8], detail: &mut Vec<String>) -> u32 {
    match v.kind() {
        "function_expression" | "function" | "arrow_function" | "class" => {
            v.start_byte() as u32
        }
        "identifier" => {
            detail.push(format!("fn={}", text(v, src)));
            0
        }
        "array" => {
            let mut c = v.walk();
            let items: Vec<Node> = v
                .named_children(&mut c)
                .filter(|n| n.kind() != "comment")
                .collect();
            let names: Vec<String> =
                items.iter().filter_map(|n| string(*n, src)).collect();
            if !names.is_empty() {
                detail.push(format!("inject={}", names.join(",")));
            }
            match items.last() {
                Some(last) if string(*last, src).is_none() => handler(*last, src, detail),
                _ => 0,
            }
        }
        _ => 0,
    }
}

fn call(n: Node, src: &[u8], out: &mut Vec<ViewRef>) {
    let Some(f) = n.child_by_field_name("function") else {
        return;
    };
    if f.kind() != "member_expression" {
        return;
    }
    let prop = f
        .child_by_field_name("property")
        .map(|p| text(p, src))
        .unwrap_or("");
    let a = args(n);
    let line = n.start_position().row as u32 + 1;
    if REGISTRARS.contains(&prop) {
        let Some(name) = a.first().and_then(|x| string(*x, src)) else {
            return;
        };
        let Some(value) = a.get(1) else { return };
        let mut detail = vec![format!("kind={prop}")];
        let byte = if prop == "component" {
            let mut b = 0;
            for (k, v) in object_pairs(*value, src) {
                match k.as_str() {
                    "controller" => match string(v, src) {
                        Some(s) => detail.push(format!("controller={s}")),
                        None => b = handler(v, src, &mut detail),
                    },
                    "templateUrl" => {
                        if let Some(s) = string(v, src) {
                            detail.push(format!("templateUrl={s}"));
                        }
                    }
                    _ => {}
                }
            }
            b
        } else {
            handler(*value, src, &mut detail)
        };
        out.push(ViewRef {
            kind: "ng-register".into(),
            name,
            site_line: line,
            site_byte: byte,
            detail: detail.join("\n"),
        });
        return;
    }
    let route = match prop {
        "when" if chain_root_is(f, src, &["$routeProvider"]) => true,
        "state" if chain_root_is(f, src, &["$stateProvider"]) => true,
        _ => false,
    };
    if !route {
        return;
    }
    // `.state({name, url, …})` or `.state('name', {…})`.
    let (mut name, def) = match (a.first(), a.get(1)) {
        (Some(x), Some(d)) => (string(*x, src).unwrap_or_default(), *d),
        (Some(d), None) if d.kind() == "object" => (String::new(), *d),
        _ => return,
    };
    let mut detail = Vec::new();
    for (k, v) in object_pairs(def, src) {
        let s = string(v, src);
        match (k.as_str(), s) {
            ("name", Some(s)) if name.is_empty() => name = s,
            ("url", Some(s)) if prop == "state" => name = s,
            ("component", Some(s)) => detail.push(format!("component={s}")),
            ("controller", Some(s)) => {
                // `'PhoneCtrl as vm'`
                let c = s.split_whitespace().next().unwrap_or("").to_string();
                detail.push(format!("controller={c}"));
            }
            ("templateUrl", Some(s)) => detail.push(format!("templateUrl={s}")),
            ("template", Some(s)) => {
                if let Some(t) = first_tag(&s) {
                    detail.push(format!("tag={t}"));
                }
            }
            ("controller", None) => {
                let mut d = Vec::new();
                let b = handler(v, src, &mut d);
                if b != 0 {
                    detail.push(format!("fnbyte={b}"));
                }
                detail.extend(d);
            }
            _ => {}
        }
    }
    if name.is_empty() || detail.is_empty() {
        return;
    }
    out.push(ViewRef {
        kind: "ng-route".into(),
        name,
        site_line: line,
        site_byte: n.start_byte() as u32,
        detail: detail.join("\n"),
    });
}

/// `C.$inject = ['$http', 'Phone']`.
fn inject(n: Node, src: &[u8], out: &mut Vec<ViewRef>) {
    let (Some(l), Some(r)) = (
        n.child_by_field_name("left"),
        n.child_by_field_name("right"),
    ) else {
        return;
    };
    if l.kind() != "member_expression"
        || l.child_by_field_name("property").map(|p| text(p, src)) != Some("$inject")
        || r.kind() != "array"
    {
        return;
    }
    let Some(obj) = l.child_by_field_name("object") else {
        return;
    };
    let mut c = r.walk();
    let names: Vec<String> = r
        .named_children(&mut c)
        .filter_map(|x| string(x, src))
        .collect();
    out.push(ViewRef {
        kind: "ng-inject".into(),
        name: text(obj, src).rsplit('.').next().unwrap_or("").to_string(),
        site_line: n.start_position().row as u32 + 1,
        site_byte: n.start_byte() as u32,
        detail: format!("inject={}", names.join(",")),
    });
}

/// The `key=value` fields of a `detail`.
pub fn field<'a>(detail: &'a str, key: &str) -> Option<&'a str> {
    detail
        .lines()
        .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

/// One template expression bound to the controller (`ng-click`, …).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateBinding {
    /// `ng-click`, `ng-submit`, `ng-change`, `ng-init`, `ng-bind-html`, …
    pub directive: String,
    pub expression: String,
    pub line: u32,
}

/// An HTML template's AngularJS bindings, the controllers it names
/// (`ng-controller="PhoneCtrl as vm"`) and the component elements it uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Template {
    pub path: String,
    /// The template's path inside the analyzed tree, for the entry labels
    /// (whose text the entry ids hash): [`Self::path`] is as walked, so it
    /// carries the root as typed and the directories above it. Empty when
    /// the caller set none; labels then use `path`.
    pub label: String,
    pub bindings: Vec<TemplateBinding>,
    pub controllers: Vec<(String, u32)>,
}

/// Directives whose expression runs a scope or controller method.
const EVENT_DIRECTIVES: &[&str] = &[
    "ng-click",
    "ng-dblclick",
    "ng-submit",
    "ng-change",
    "ng-init",
    "ng-blur",
    "ng-focus",
    "ng-keyup",
    "ng-keydown",
    "ng-keypress",
    "ng-mousedown",
    "ng-mouseup",
    "ng-mouseenter",
    "ng-mouseleave",
    "ng-bind-html",
];

/// Whether a template path is Pug (or its old name, Jade): attributes are
/// written in a list, `button(ng-click="save()", type="submit")`.
pub fn is_pug(path: &str) -> bool {
    path.ends_with(".pug") || path.ends_with(".jade")
}

/// Whether a file could be an AngularJS template.
pub fn is_template_candidate(head: &[u8]) -> bool {
    head.windows(3).any(|w| w == b"ng-")
}

/// Read a template's bindings (attribute values of [`EVENT_DIRECTIVES`],
/// also written `data-ng-…`).
pub fn read_template(path: &str, src: &[u8]) -> Option<Template> {
    let pug = is_pug(path);
    let text = String::from_utf8_lossy(src);
    let mut t = Template {
        path: path.to_string(),
        ..Default::default()
    };
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(p) = text[i..].find("ng-").map(|p| p + i) {
        i = p + 3;
        // An attribute name: preceded by space or `data-`/`x-`, or in a
        // Pug attribute list, by `(` or `,`.
        let start = if text[..p].ends_with("data-") {
            p - 5
        } else if text[..p].ends_with("x-") {
            p - 2
        } else {
            p
        };
        if start == 0
            || !(bytes[start - 1].is_ascii_whitespace()
                || pug && matches!(bytes[start - 1], b'(' | b','))
        {
            continue;
        }
        let name: String = text[p..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let after = text[p + name.len()..].trim_start();
        let Some(rest) = after.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        let Some(end) = rest[1..].find(q) else {
            continue;
        };
        let value = &rest[1..1 + end];
        let line = text[..p].matches('\n').count() as u32 + 1;
        if name == "ng-controller" {
            let c = value.split_whitespace().next().unwrap_or("").to_string();
            if !c.is_empty() {
                t.controllers.push((c, line));
            }
        } else if EVENT_DIRECTIVES.contains(&name.as_str()) {
            t.bindings.push(TemplateBinding {
                directive: name,
                expression: value.to_string(),
                line,
            });
        }
    }
    (!t.bindings.is_empty()).then_some(t)
}

/// The methods an expression calls: `$ctrl.setImage(img)` → `setImage`,
/// `save(); vm.reset()` → `save`, `reset`. Filters (`| f`) and
/// AngularJS built-ins (`$event`) are not methods.
pub fn called_methods(expr: &str) -> Vec<String> {
    let b = expr.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\'' || b[i] == b'"' {
            let q = b[i];
            i += 1;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            i += 1;
            continue;
        }
        if b[i].is_ascii_alphabetic() || b[i] == b'_' || b[i] == b'$' {
            let s = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$')
            {
                i += 1;
            }
            let name = &expr[s..i];
            let mut j = i;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j < b.len()
                && b[j] == b'('
                && !name.starts_with('$')
                && !out.iter().any(|o| o == name)
            {
                out.push(name.to_string());
            }
            continue;
        }
        i += 1;
    }
    out
}

/// `phone-detail` → `phoneDetail`.
pub fn camel(tag: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in tag.chars() {
        if c == '-' || c == '_' || c == ':' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(src: &str) -> FileFacts {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let mut f = FileFacts::new(
            cgg_core::ids::FileId::new(0),
            std::path::PathBuf::from("a.js"),
            "javascript",
        );
        collect(&tree, src.as_bytes(), &mut f);
        f
    }

    #[test]
    fn registrations_routes_and_injections() {
        let src = "angular.module('a').\n  component('phoneDetail', {\n    templateUrl: 'phone-detail/t.html',\n    controller: ['$routeParams', 'Phone',\n      function PhoneDetailController($routeParams, Phone) {}]\n  }).\n  factory('Phone', ['$resource', function($resource) {}]).\n  controller('ListCtrl', ListCtrl).\n  config(['$routeProvider', function config($routeProvider) {\n    $routeProvider.when('/phones/:id', {template: '<phone-detail></phone-detail>'}).\n      when('/list', {templateUrl: 'l.html', controller: 'ListCtrl as vm'});\n  }]);\nListCtrl.$inject = ['Phone'];\n";
        let f = facts(src);
        let refs: Vec<(&str, &str, &str)> = f
            .view_refs
            .iter()
            .map(|v| (v.kind.as_str(), v.name.as_str(), v.detail.as_str()))
            .collect();
        assert!(
            refs.iter().any(|r| r.1 == "phoneDetail"
                && r.2.contains("inject=$routeParams,Phone")
                && r.2.contains("templateUrl=phone-detail/t.html")),
            "{refs:?}"
        );
        assert!(
            refs.iter()
                .any(|r| r.1 == "Phone" && r.2.contains("kind=factory")),
            "{refs:?}"
        );
        assert!(
            refs.iter()
                .any(|r| r.1 == "ListCtrl" && r.2.contains("fn=ListCtrl")),
            "{refs:?}"
        );
        assert!(
            refs.contains(&("ng-route", "/phones/:id", "tag=phone-detail")),
            "{refs:?}"
        );
        assert!(
            refs.iter()
                .any(|r| r.1 == "/list" && r.2.contains("controller=ListCtrl")),
            "{refs:?}"
        );
        assert!(
            refs.contains(&("ng-inject", "ListCtrl", "inject=Phone")),
            "{refs:?}"
        );
        let pd = f
            .view_refs
            .iter()
            .find(|v| v.name == "phoneDetail")
            .unwrap();
        assert_eq!(&src[pd.site_byte as usize..][..8], "function");
    }

    #[test]
    fn templates_and_expressions() {
        let t = read_template(
            "t.html",
            b"<div ng-controller=\"PhoneCtrl as vm\">\n  <img ng-click=\"$ctrl.setImage(img)\" />\n  <p data-ng-bind-html=\"vm.html\"></p>\n</div>\n",
        )
        .unwrap();
        assert_eq!(t.controllers, [("PhoneCtrl".to_string(), 1)]);
        assert_eq!(t.bindings[0].line, 2);
        assert_eq!(t.bindings[1].directive, "ng-bind-html");
        assert_eq!(
            called_methods("$ctrl.setImage(img); vm.save() | f"),
            ["setImage", "save"]
        );
        assert_eq!(called_methods("open('a(b)', $event)"), ["open"]);
        assert_eq!(camel("phone-detail"), "phoneDetail");
        let p = read_template(
            "v/list.pug",
            b"div(ng-controller=\"ListCtrl\")\n  button(type=\"button\", ng-click=\"refresh()\") Go\n",
        )
        .unwrap();
        assert_eq!(p.controllers, [("ListCtrl".to_string(), 1)]);
        assert_eq!(p.bindings[0].line, 2);
        // `(` before an attribute counts only in Pug.
        assert!(read_template("t.html", b"<p>(ng-click=\"x()\")</p>").is_none());
    }
}
