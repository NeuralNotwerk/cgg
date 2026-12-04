//! GWT RPC: client code calls a service through its generated `XAsync`
//! proxy (`XAsync svc = GWT.create(X.class); svc.m(args, callback)`), and
//! the `RemoteServiceServlet` implementing `X` runs `m`. The proxy is
//! generated at build time, so the call is read here: every call through
//! a variable declared `XAsync` or assigned `GWT.create(X.class)` is the
//! key `X.m`. The server side is the `gwt-rpc` rule's entries, keyed by
//! the interfaces their class implements (`NameKey::BaseMember`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use cgg_core::facts::ViewRef;
use regex::Regex;

use super::{Source, word_start};

pub const PROTOCOL: &str = "gwt-rpc";

pub fn applies(language: &str, text: &str) -> bool {
    language == "java" && (text.contains("Async") || text.contains("GWT.create"))
}

static TYPED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)Async\s+(\w+)\s*[;=,)]").unwrap());
static CREATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(\w+)\s*=\s*(?:\(\s*\w+\s*\)\s*)?GWT\s*\.\s*create\s*\(\s*(?:[\w.]+\.)?(\w+)\s*\.\s*class\s*\)")
        .unwrap()
});
static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)\s*\.\s*(\w+)\s*\(").unwrap());

/// Methods every Java object answers, never a service method.
const OBJECT_METHODS: &[&str] = &["equals", "hashCode", "toString", "getClass"];

pub(crate) fn collect(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    if !m.contains("AsyncCallback") && !m.contains("GWT") {
        return;
    }
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    for c in TYPED.captures_iter(m) {
        if c[1].is_empty() || !c[1].starts_with(|ch: char| ch.is_ascii_uppercase()) {
            continue;
        }
        vars.insert(c[2].to_string(), c[1].to_string());
    }
    for c in CREATED.captures_iter(m) {
        vars.insert(c[1].to_string(), c[2].to_string());
    }
    if vars.is_empty() {
        return;
    }
    for c in CALL.captures_iter(m) {
        let g = c.get(1).unwrap();
        if !word_start(m, g.start()) && !m[..g.start()].ends_with("this.") {
            continue;
        }
        let Some(service) = vars.get(&c[1]) else {
            continue;
        };
        if OBJECT_METHODS.contains(&&c[2]) {
            continue;
        }
        out.extend(src.call(
            PROTOCOL,
            "service",
            &format!("{service}.{}", &c[2]),
            g.start(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_and_created_proxies() {
        let src = Source::new(
            "import com.google.gwt.user.client.rpc.AsyncCallback;\nclass A {\n  private static final GreetingServiceAsync svc = GWT.create(GreetingService.class);\n  private final UserServiceAsync users = GWT.create(UserService.class);\n  void go(AsyncCallback<String> cb) { svc.greet(\"x\", cb); this.users.find(1, cb); svc.toString(); other.greet(); }\n}\n",
        );
        let mut out = Vec::new();
        collect(&src, &mut out);
        let k: Vec<&str> = out.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(k, vec!["GreetingService.greet", "UserService.find"]);
    }
}
