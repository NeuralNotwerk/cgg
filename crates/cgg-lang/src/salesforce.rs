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
//! - A Lightning Web Component is a bundle directory `lwc/<c>/` holding
//!   `<c>.js` (or `.ts`) and its `.html` templates. A template's
//!   `onclick={handler}` calls the component class's method, and an
//!   `@wire(adapter, …)` member is fed by the Apex method an
//!   `@salesforce/apex/Class.method` import names as `adapter`.
//!
//! Nothing here makes an edge; `cgg_resolve` turns a page's controller
//! and actions into entries, and a bundle's `c.method` sites into calls.

use std::path::Path;

/// One page, component or bundle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SfMarkup {
    /// `visualforce`, `aura` or `lwc`.
    pub kind: &'static str,
    /// The controller class (`C`, or the last segment of `ns.C`).
    pub controller: Option<String>,
    /// Visualforce `extensions`, in order.
    pub extensions: Vec<String>,
    /// Aura: the component of the tree it extends (`C` of `c:C`), whose
    /// helper its own inherits.
    pub extends: Option<String>,
    /// Names called from merge expressions: Visualforce `{!name}` and
    /// `{!name.x}` heads, Aura `{!c.name}` handlers, LWC template
    /// `on…={name}` handlers.
    pub expressions: Vec<String>,
    /// Visualforce: the names of [`Self::expressions`] an input or an
    /// `assignTo` writes back.
    pub assigned: Vec<String>,
    /// Every name in the merge expressions, in lower case
    /// (`{!row.isOpen}` is `row` and `isopen`).
    pub names: Vec<String>,
    /// Aura: `component.get("c.method")` sites of the bundle's JavaScript,
    /// as (JS path, byte, method).
    pub apex_calls: Vec<(std::path::PathBuf, u32, String)>,
    /// LWC: `@wire`d members fed by Apex, as (line, `Class.method`, member).
    pub wires: Vec<(u32, String, String)>,
}

/// Markup extensions read here, and an LWC bundle's main module
/// (`lwc/<c>/<c>.js` or `.ts`).
pub fn is_markup(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("page" | "component" | "cmp" | "app")
    ) || is_lwc_module(path)
}

/// Whether `path` is an LWC bundle's main module: `lwc/<c>/<c>.js|ts`.
pub fn is_lwc_module(path: &Path) -> bool {
    let ext_ok = matches!(path.extension().and_then(|e| e.to_str()), Some("js" | "ts"));
    let (Some(stem), Some(dir)) =
        (path.file_stem().and_then(|s| s.to_str()), path.parent())
    else {
        return false;
    };
    ext_ok
        && dir.file_name().and_then(|s| s.to_str()) == Some(stem)
        && dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            == Some("lwc")
}

/// An LWC bundle read from its main module's source and its templates'
/// sources: the template handlers and the Apex-fed `@wire` members.
pub fn read_lwc(module: &[u8], templates: &[Vec<u8>]) -> SfMarkup {
    let mut expressions: Vec<String> = Vec::new();
    for t in templates {
        let text = String::from_utf8_lossy(t);
        let mut from = 0;
        while let Some(i) = text[from..].find("={") {
            let at = from + i;
            // The attribute name: `on` followed by the event.
            let name_start = text[..at]
                .rfind(|c: char| c.is_whitespace() || c == '<')
                .map_or(0, |s| s + 1);
            let attr_name = &text[name_start..at];
            let body = &text[at + 2..];
            let end = body.find('}').unwrap_or(body.len());
            let handler = body[..end].trim();
            if attr_name.len() > 2
                && attr_name.starts_with("on")
                && attr_name[2..]
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '-')
                && !handler.is_empty()
                && handler
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !expressions.iter().any(|e| e == handler)
            {
                expressions.push(handler.to_string());
            }
            from = at + 2;
        }
    }
    SfMarkup {
        kind: "lwc",
        controller: None,
        extensions: Vec::new(),
        extends: None,
        expressions,
        assigned: Vec::new(),
        names: Vec::new(),
        apex_calls: Vec::new(),
        wires: lwc_wires(module),
    }
}

/// `@wire(adapter, …) member` in an LWC module whose `adapter` is the local
/// name of an `@salesforce/apex/Class.method` import, as (line,
/// `Class.method`, member). Other adapters (`getRecord`, …) are skipped.
pub fn lwc_wires(src: &[u8]) -> Vec<(u32, String, String)> {
    const PREFIX: &str = "@salesforce/apex/";
    let text = String::from_utf8_lossy(src);
    let ident = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
            .collect()
    };
    // `import local from '@salesforce/apex/[ns.]Class.method'`.
    let mut apex: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        let Some(rest) = l.strip_prefix("import ") else {
            continue;
        };
        let Some((local, from)) = rest.split_once(" from ") else {
            continue;
        };
        let target = from.trim().trim_end_matches(';').trim_matches(['\'', '"']);
        if let Some(t) = target.strip_prefix(PREFIX) {
            let segs: Vec<&str> = t.split('.').collect();
            let local = local.trim();
            if segs.len() >= 2 && !local.starts_with('{') {
                apex.push((local.to_string(), segs[segs.len() - 2..].join(".")));
            }
        }
    }
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("@wire(") {
        let at = from + i;
        let args = &text[at + 6..];
        let adapter = ident(args.trim_start());
        // The member after the decorator's closing parenthesis.
        let mut depth = 1i32;
        let mut close = None;
        for (j, c) in args.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(j);
                        break;
                    }
                }
                _ => {}
            }
        }
        from = at + 6;
        let Some(close) = close else {
            continue;
        };
        let member = ident(args[close + 1..].trim_start());
        if let Some((_, qn)) = apex.iter().find(|(l, _)| *l == adapter)
            && !member.is_empty()
        {
            let line = 1 + text[..at].matches('\n').count() as u32;
            out.push((line, qn.clone(), member));
        }
    }
    out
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
    let extends = attr(tag, "extends")
        .filter(|_| kind == "aura")
        .and_then(|e| Some(e.split_once(':')?.1.to_string()));
    let mut expressions = Vec::new();
    let mut assigned: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut rest = &text[..];
    while let Some(i) = rest.find("{!") {
        let body = &rest[i + 2..];
        let end = body.find('}').unwrap_or(body.len());
        let expr = body[..end].trim();
        for n in expr.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if !n.is_empty() {
                names.push(n.to_ascii_lowercase());
            }
        }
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
        if kind == "visualforce"
            && writes_back(&text[..text.len() - body.len() - 2])
            && let Some(n) = expr.split(['.', '[', ' ', '(']).next()
            && !assigned.iter().any(|a| a == n)
        {
            assigned.push(n.to_string());
        }
        rest = &body[end.min(body.len())..];
    }
    Some(SfMarkup {
        kind,
        controller,
        extensions,
        extends,
        expressions,
        assigned,
        names: {
            names.sort_unstable();
            names.dedup();
            names
        },
        apex_calls: Vec::new(),
        wires: Vec::new(),
    })
}

/// Whether the attribute value that opens where `before` ends is written
/// back when the page is posted: an input's `value`, a parameter's
/// `assignTo`.
fn writes_back(before: &str) -> bool {
    let Some(tag) = before
        .rfind('<')
        .map(|at| before[at..].to_ascii_lowercase())
    else {
        return false;
    };
    let attribute = tag.trim_end_matches(['"', '\'']).trim_end();
    attribute.ends_with("assignto=")
        || attribute.ends_with("value=")
            && (tag.starts_with("<apex:input") || tag.starts_with("<apex:select"))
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
    fn lwc_bundles_read_handlers_and_apex_wires() {
        assert!(is_lwc_module(Path::new(
            "force-app/lwc/contactList/contactList.js"
        )));
        assert!(!is_lwc_module(Path::new(
            "force-app/lwc/contactList/helper.js"
        )));
        assert!(!is_lwc_module(Path::new("src/contactList/contactList.js")));
        let js = b"import { LightningElement, wire } from 'lwc';\n\
import getList from '@salesforce/apex/ns.ContactController.getContactList';\n\
import { getRecord } from 'lightning/uiRecordApi';\n\
export default class C extends LightningElement {\n\
    @wire(getList, { a: '$x' }) contacts;\n\
    @wire(getRecord, { recordId: '$id' }) rec;\n\
    @wire(getList)\n    wired({ data }) {}\n}\n";
        let html = b"<template><lightning-button onclick={handleClick} label=\"x\"></lightning-button>\n<c-child oncustom-event={onChild} value={val}></c-child></template>".to_vec();
        let m = read_lwc(js, &[html]);
        assert_eq!(m.kind, "lwc");
        assert_eq!(m.expressions, vec!["handleClick", "onChild"]);
        assert_eq!(
            m.wires,
            vec![
                (
                    5,
                    "ContactController.getContactList".to_string(),
                    "contacts".to_string()
                ),
                (
                    7,
                    "ContactController.getContactList".to_string(),
                    "wired".to_string()
                ),
            ]
        );
    }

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
    fn visualforce_names_and_what_a_page_writes_back() {
        let m = read(
            Path::new("pages/P.page"),
            b"<apex:page controller=\"C\"><apex:inputText value=\"{!size}\"/>\
              <apex:outputText value=\"{!label}\" rendered=\"{!row.isOpen}\"/>\
              <apex:param assignTo=\"{!chosen}\" value=\"{!row.id}\"/></apex:page>",
        )
        .unwrap();
        assert_eq!(m.assigned, ["size", "chosen"]);
        assert_eq!(m.names, ["chosen", "id", "isopen", "label", "row", "size"]);
        assert_eq!(m.extends, None);
    }

    #[test]
    fn an_aura_component_names_the_one_it_extends() {
        let read = |src: &[u8]| read(Path::new("aura/A/A.cmp"), src).unwrap().extends;
        assert_eq!(
            read(b"<aura:component extends=\"c:Base\"></aura:component>"),
            Some("Base".to_string())
        );
        assert_eq!(read(b"<aura:component></aura:component>"), None);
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
