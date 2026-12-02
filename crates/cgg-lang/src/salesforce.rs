//! Salesforce markup: Visualforce pages and components (`.page`,
//! `.component`) and Aura bundles (`.cmp`, `.app`), read only for what
//! connects them to Apex and JavaScript.
//!
//! - A Visualforce page names its controller and extensions
//!   (`<apex:page controller="C" extensions="E1,E2">`) and calls their
//!   methods from merge expressions (`action="{!save}"`, `{!items}`).
//! - An Aura component names its Apex controller
//!   (`<aura:component controller="C">`); the bundle's JavaScript calls
//!   an `@AuraEnabled` method through `component.get("c.method")`, and the
//!   markup calls the bundle's JavaScript controller through `{!c.handler}`.
//!
//! Nothing here makes an edge; `cgg_resolve` turns a page's controller
//! and actions into entries, and a bundle's `c.method` sites into calls.

use std::path::Path;

/// One page, component or bundle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SfMarkup {
    /// `visualforce` or `aura`.
    pub kind: &'static str,
    /// The controller class (`C`, or the last segment of `ns.C`).
    pub controller: Option<String>,
    /// Visualforce `extensions`, in order.
    pub extensions: Vec<String>,
    /// Names called from merge expressions: Visualforce `{!name}` and
    /// `{!name.x}` heads, Aura `{!c.name}` handlers.
    pub expressions: Vec<String>,
    /// Aura: `component.get("c.method")` sites of the bundle's JavaScript,
    /// as (JS path, byte, method).
    pub apex_calls: Vec<(std::path::PathBuf, u32, String)>,
}

/// Markup extensions read here.
pub fn is_markup(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("page" | "component" | "cmp" | "app")
    )
}

/// The page, component or bundle in `src` (its text), or `None` when it
/// is not Salesforce markup.
pub fn read(path: &Path, src: &[u8]) -> Option<SfMarkup> {
    let text = String::from_utf8_lossy(src);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (kind, root) = match ext {
        "page" => ("visualforce", "<apex:page"),
        "component" => ("visualforce", "<apex:component"),
        "cmp" => ("aura", "<aura:component"),
        "app" => ("aura", "<aura:application"),
        _ => return None,
    };
    let at = text.find(root)?;
    let tag_end = text[at..].find('>').map_or(text.len(), |e| at + e);
    let tag = &text[at..tag_end];
    let last = |s: &str| s.rsplit('.').next().unwrap_or(s).trim().to_string();
    let controller = attr(tag, "controller").map(|c| last(&c));
    let extensions = attr(tag, "extensions")
        .map(|e| e.split(',').map(last).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let mut expressions = Vec::new();
    let mut rest = &text[..];
    while let Some(i) = rest.find("{!") {
        let body = &rest[i + 2..];
        let end = body.find('}').unwrap_or(body.len());
        let expr = body[..end].trim();
        let name = if kind == "aura" {
            expr.strip_prefix("c.").map(|s| s.to_string())
        } else {
            let head = expr.split(['.', '[', ' ', '(']).next().unwrap_or("");
            Some(head.to_string())
        };
        if let Some(n) = name.filter(|n| {
            !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }) && !expressions.contains(&n)
        {
            expressions.push(n);
        }
        rest = &body[end.min(body.len())..];
    }
    Some(SfMarkup {
        kind,
        controller,
        extensions,
        expressions,
        apex_calls: Vec::new(),
    })
}

/// `component.get("c.method")` / `cmp.get('c.method')` sites in an Aura
/// bundle's JavaScript, as (byte, method).
pub fn aura_apex_calls(src: &[u8]) -> Vec<(u32, String)> {
    let text = String::from_utf8_lossy(src);
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find(".get(") {
        let at = from + i;
        let args = text[at + 5..].trim_start();
        let q = args.chars().next().unwrap_or(' ');
        if (q == '"' || q == '\'')
            && let Some(rest) = args[1..].strip_prefix("c.")
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && rest[name.len()..].starts_with(q) {
                out.push((at as u32, name));
            }
        }
        from = at + 5;
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let ok_before = at == 0 || rest[..at].ends_with(char::is_whitespace);
        let after = rest[at + name.len()..].trim_start();
        if ok_before && let Some(v) = after.strip_prefix('=') {
            let v = v.trim_start();
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                let end = v[1..].find(q)?;
                return Some(v[1..1 + end].to_string());
            }
        }
        rest = &rest[at + name.len()..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visualforce_controller_extensions_and_actions() {
        let m = read(
            Path::new("pages/P.page"),
            b"<apex:page controller=\"npsp.STG_Ctrl\" extensions=\"A, ns.B\" action=\"{!init}\">\n\
              <apex:commandButton action=\"{!save}\"/>{!account.Name}</apex:page>\n",
        )
        .unwrap();
        assert_eq!(m.controller.as_deref(), Some("STG_Ctrl"));
        assert_eq!(m.extensions, ["A", "B"]);
        assert_eq!(m.expressions, ["init", "save", "account"]);
    }

    #[test]
    fn aura_bundle_controller_handlers_and_apex_calls() {
        let m = read(
            Path::new("aura/HH/HH.cmp"),
            b"<aura:component controller=\"HH_LCTRL\">\n<aura:handler name=\"init\" action=\"{!c.doInit}\"/>{!v.x}</aura:component>\n",
        )
        .unwrap();
        assert_eq!(m.controller.as_deref(), Some("HH_LCTRL"));
        assert_eq!(m.expressions, ["doInit"]);
        let calls = aura_apex_calls(
            b"const a = component.get(\"c.getHousehold\");\ncmp.get('v.x');\n",
        );
        assert_eq!(calls, [(19, "getHousehold".to_string())]);
    }
}
