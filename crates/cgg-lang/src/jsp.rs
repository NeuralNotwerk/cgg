//! JSP pages and tag files (`.jsp`, `.jspf`, `.tag`, `.tagx`) as Java.
//!
//! A JSP is Java inside markup. [`to_java`] rewrites one into a Java
//! class the Java plugin extracts as it does any other, keeping every
//! line on its original line number (no byte is kept but the code's own,
//! and every newline of the source is kept), so the graph's lines are
//! the page's:
//!
//! - the page is a class `Jsp_<stem>` (a tag file `Tag_<stem>`) with a
//!   method `_jspService()` (a tag file's `doTag()`) holding its code;
//! - `<% code %>` / `<jsp:scriptlet>` are statements of that method,
//!   `<%= e %>` / `<jsp:expression>` and EL `${a.b.c}` are expressions
//!   (`a.getB().getC()`, a bean property read as its getter), and
//!   `<%! decl %>` / `<jsp:declaration>` close the method around the
//!   declaration;
//! - a custom tag of a `<%@ taglib … tagdir="…" %>` prefix
//!   (`<p:layout>`) calls the tag file (`new Tag_layout().doTag()`), and
//!   `<%@ include file>` / `<jsp:include page>` / `<c:import url>` call
//!   the included page (`new Jsp_x()._jspService()`);
//! - output written without encoding (`<%= … %>`, an EL expression
//!   outside `<c:out>` and `fn:escapeXml`) is listed on the page method
//!   as `@UnencodedOutput(lines = "…")`: metadata, not a taint claim.

use std::collections::HashSet;

/// File extensions read as JSP.
pub const EXTENSIONS: &[&str] = &["jsp", "jspf", "jspx", "tag", "tagx"];

/// JSTL and JSP prefixes whose tags are library tags, never tag files.
const LIBRARY_PREFIXES: &[&str] = &["jsp", "c", "fmt", "fn", "sql", "x"];

/// Whether `path` names a JSP page or tag file.
pub fn is_jsp(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e))
}

/// The class a page or tag file at `path` becomes.
pub fn class_name(path: &std::path::Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("page");
    let tag = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.starts_with("tag"));
    format!("{}_{}", if tag { "Tag" } else { "Jsp" }, sanitize(stem))
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// The Java the page at `path` stands for (see the module docs).
pub fn to_java(path: &std::path::Path, src: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(src);
    let class = class_name(path);
    let tag_file = class.starts_with("Tag_");
    let method = if tag_file { "doTag" } else { "_jspService" };
    let tagdir_prefixes = tagdir_prefixes(&text);

    let mut out = String::with_capacity(text.len() + 256);
    let mut unencoded: Vec<usize> = Vec::new();
    let mut line = 1usize;
    let mut methods = 1usize;
    let open = |n: usize| {
        if n == 1 {
            format!("void {method}() {{ ")
        } else {
            format!("void {method}_{n}() {{ ")
        }
    };
    // The class and its first method open on line 1; the annotation
    // listing unencoded output is filled in at the end.
    let header_at = out.len();
    out.push_str(&format!("class {class} {{ "));
    let ann_at = out.len();
    out.push_str(&open(1));

    let bytes = text.as_bytes();
    let mut i = 0usize;
    // Inside `<c:out …>` or `fn:escapeXml(` the EL is encoded.
    let push_text_newlines = |out: &mut String, s: &str, line: &mut usize| {
        for c in s.chars() {
            if c == '\n' {
                out.push('\n');
                *line += 1;
            }
        }
    };
    while i < bytes.len() {
        let rest = &text[i..];
        // JSP comment.
        if rest.starts_with("<%--") {
            let end = rest.find("--%>").map_or(rest.len(), |e| e + 4);
            push_text_newlines(&mut out, &rest[..end], &mut line);
            i += end;
            continue;
        }
        if rest.starts_with("<%") {
            let end = rest.find("%>").map_or(rest.len(), |e| e + 2);
            let body = &rest[2..end.saturating_sub(2).max(2)];
            match body.chars().next() {
                Some('@') => {
                    // Directives: `include file="x"` is a call of the
                    // included page.
                    if let Some(target) = directive_include(body) {
                        out.push_str(&format!(
                            "new {}().{}(); ",
                            page_class(&target),
                            "_jspService"
                        ));
                    }
                    push_text_newlines(&mut out, body, &mut line);
                }
                Some('!') => {
                    out.push_str("} ");
                    let code = &body[1..];
                    out.push_str(code);
                    line += code.matches('\n').count();
                    methods += 1;
                    out.push(' ');
                    out.push_str(&open(methods));
                }
                Some('=') => {
                    unencoded.push(line);
                    let code = &body[1..];
                    out.push_str("$o = (");
                    out.push_str(code);
                    out.push_str("); ");
                    line += code.matches('\n').count();
                }
                _ => {
                    out.push_str(body);
                    out.push_str(" ;");
                    line += body.matches('\n').count();
                }
            }
            i += end;
            continue;
        }
        // XML forms (`.jspx`, `.tagx`).
        if let Some((kind, inner, len)) = xml_code(rest) {
            match kind {
                "declaration" => {
                    out.push_str("} ");
                    out.push_str(inner);
                    methods += 1;
                    out.push(' ');
                    out.push_str(&open(methods));
                }
                "expression" => {
                    unencoded.push(line);
                    out.push_str(&format!("$o = ({inner}); "));
                }
                _ => {
                    out.push_str(inner);
                    out.push_str(" ;");
                }
            }
            push_text_newlines(&mut out, &rest[..len], &mut line);
            i += len;
            continue;
        }
        // A tag: custom tags, includes, and the EL in its attributes.
        if rest.starts_with('<')
            && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic())
        {
            let end = tag_end(rest);
            let tag = &rest[..end];
            let name = tag[1..]
                .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                .next()
                .unwrap_or("");
            if let Some((prefix, local)) = name.split_once(':') {
                if tagdir_prefixes.contains(prefix) && !LIBRARY_PREFIXES.contains(&prefix)
                {
                    out.push_str(&format!("new Tag_{}().doTag(); ", sanitize(local)));
                }
                if (name == "jsp:include" || name == "jsp:forward")
                    && let Some(t) = attr(tag, "page")
                {
                    out.push_str(&format!("new {}()._jspService(); ", page_class(&t)));
                }
                if name == "c:import"
                    && let Some(t) = attr(tag, "url")
                    && is_local_page(&t)
                {
                    out.push_str(&format!("new {}()._jspService(); ", page_class(&t)));
                }
            }
            let encoded_tag = name == "c:out";
            for (el, at) in el_expressions(tag) {
                let el_line = line + tag[..at].matches('\n').count();
                if let Some(java) = el_to_java(el) {
                    out.push_str(&format!("$o = {java}; "));
                }
                if !encoded_tag && !el.contains("escapeXml(") && !is_attribute_only(name)
                {
                    unencoded.push(el_line);
                }
            }
            push_text_newlines(&mut out, tag, &mut line);
            i += end;
            continue;
        }
        // EL in template text.
        if (rest.starts_with("${") || rest.starts_with("#{"))
            && let Some(close) = matching_brace(rest, 1)
        {
            let el = &rest[2..close];
            if let Some(java) = el_to_java(el) {
                out.push_str(&format!("$o = {java}; "));
            }
            if !el.contains("escapeXml(") {
                unencoded.push(line);
            }
            push_text_newlines(&mut out, &rest[..=close], &mut line);
            i += close + 1;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        if c == '\n' {
            out.push('\n');
            line += 1;
        }
        i += c.len_utf8();
    }
    // Close on the last line, adding none.
    if out.ends_with('\n') {
        out.pop();
        out.push_str(" } }\n");
    } else {
        out.push_str(" } }");
    }
    let _ = header_at;
    if !unencoded.is_empty() {
        unencoded.sort_unstable();
        unencoded.dedup();
        let lines: Vec<String> = unencoded.iter().map(|l| l.to_string()).collect();
        out.insert_str(
            ann_at,
            &format!("@UnencodedOutput(lines = \"{}\") ", lines.join(",")),
        );
    }
    out.into_bytes()
}

/// Prefixes a `<%@ taglib prefix="p" tagdir="…" %>` maps to tag files.
fn tagdir_prefixes(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut rest = text;
    while let Some(at) = rest.find("<%@") {
        let body_end = rest[at..].find("%>").map_or(rest.len(), |e| at + e);
        let body = &rest[at + 3..body_end];
        if body.trim_start().starts_with("taglib")
            && attr(body, "tagdir").is_some()
            && let Some(p) = attr(body, "prefix")
        {
            out.insert(p);
        }
        rest = &rest[body_end.min(rest.len())..];
        if rest.len() < 2 {
            break;
        }
        rest = &rest[2.min(rest.len())..];
    }
    // `.jspx`/`.tagx`: `xmlns:p="urn:jsptagdir:/WEB-INF/tags"`.
    for seg in text.split("xmlns:").skip(1) {
        if let Some((p, v)) = seg.split_once('=')
            && v.trim_start_matches(['"', '\''])
                .starts_with("urn:jsptagdir:")
        {
            out.insert(p.trim().to_string());
        }
    }
    out
}

fn directive_include(body: &str) -> Option<String> {
    let b = body.trim_start_matches('@').trim_start();
    if !b.starts_with("include") {
        return None;
    }
    attr(b, "file")
}

/// The value of attribute `name` in a tag or directive.
fn attr(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before_ok =
            at == 0 || rest[..at].chars().last().is_some_and(|c| c.is_whitespace());
        let after = rest[at + name.len()..].trim_start();
        if before_ok && let Some(v) = after.strip_prefix('=') {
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

fn page_class(target: &str) -> String {
    let path = std::path::Path::new(target.split(['?', '#']).next().unwrap_or(target));
    class_name(path)
}

fn is_local_page(url: &str) -> bool {
    !url.contains("://")
        && !url.contains("${")
        && url.split('?').next().is_some_and(|p| {
            std::path::Path::new(p)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.contains(&e))
        })
}

/// A tag whose EL only feeds another attribute's value (no output):
/// conditions, loops and variable setters.
fn is_attribute_only(name: &str) -> bool {
    matches!(
        name,
        "c:if"
            | "c:when"
            | "c:forEach"
            | "c:forTokens"
            | "c:set"
            | "c:choose"
            | "c:param"
            | "c:url"
            | "c:redirect"
            | "c:remove"
            | "c:catch"
            | "fmt:message"
            | "fmt:param"
    ) || name.starts_with("jsp:")
}

/// The end of a tag starting at `rest[0] == '<'`, quotes respected.
fn tag_end(rest: &str) -> usize {
    let mut quote: Option<char> = None;
    for (i, c) in rest.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return i + 1,
            _ => {}
        }
    }
    rest.len()
}

/// `<jsp:declaration>…</jsp:declaration>` and kin: (kind, inner, length).
fn xml_code(rest: &str) -> Option<(&'static str, &str, usize)> {
    for kind in ["declaration", "expression", "scriptlet"] {
        let open = format!("<jsp:{kind}>");
        if let Some(after) = rest.strip_prefix(open.as_str()) {
            let close = format!("</jsp:{kind}>");
            let end = after.find(close.as_str())?;
            return Some((kind, &after[..end], open.len() + end + close.len()));
        }
    }
    None
}

/// Every `${…}`/`#{…}` in `s`, with its byte offset.
fn el_expressions(s: &str) -> Vec<(&str, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < s.len() {
        let r = &s[i..];
        if (r.starts_with("${") || r.starts_with("#{"))
            && let Some(close) = matching_brace(r, 1)
        {
            out.push((&r[2..close], i));
            i += close + 1;
            continue;
        }
        i += r.chars().next().map_or(1, char::len_utf8);
    }
    out
}

/// The `}` closing the `{` at `open` in `s`.
fn matching_brace(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices().skip(open) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '{') => depth += 1,
            (None, '}') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// An EL property chain as Java: `owner.pets[0].name` becomes
/// `owner.getPets().getName()`, `a.m(x)` stays a call, and anything
/// else (operators, literals, a bare name) reads nothing.
fn el_to_java(el: &str) -> Option<String> {
    let el = el.trim();
    // `fn:escapeXml(x.y)`: the argument is what is read.
    let el = el
        .strip_prefix("fn:escapeXml(")
        .and_then(|e| e.strip_suffix(')'))
        .unwrap_or(el)
        .trim();
    let mut parts: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in el.chars() {
        match c {
            '[' | '(' => {
                depth += 1;
                cur.push(c);
            }
            ']' | ')' => {
                depth -= 1;
                cur.push(c);
            }
            '.' if depth == 0 => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    if parts.len() < 2 {
        return None;
    }
    let ident = |s: &str| {
        let s = s.split('[').next().unwrap_or(s);
        !s.is_empty()
            && s.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let head = parts[0].split('[').next().unwrap_or("");
    if !ident(head) {
        return None;
    }
    let mut java = head.to_string();
    for p in &parts[1..] {
        if let Some((m, args)) = p.split_once('(') {
            if !ident(m) {
                return None;
            }
            java.push_str(&format!(".{m}({}", args));
        } else {
            let name = p.split('[').next().unwrap_or(p);
            if !ident(name) {
                return None;
            }
            let mut cs = name.chars();
            let first = cs.next()?;
            java.push_str(&format!(
                ".get{}{}()",
                first.to_ascii_uppercase(),
                cs.as_str()
            ));
        }
    }
    Some(java)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn java(path: &str, src: &str) -> String {
        String::from_utf8(to_java(Path::new(path), src.as_bytes())).unwrap()
    }

    #[test]
    fn lines_are_kept_and_code_lands_on_its_line() {
        let src = "<%@ page import=\"x.Y\" %>\n<html>\n<% helper(); %>\n<p>${owner.firstName}</p>\n</html>\n";
        let j = java("WEB-INF/jsp/owners/ownerDetails.jsp", src);
        assert_eq!(j.lines().count(), src.lines().count(), "{j}");
        let lines: Vec<&str> = j.lines().collect();
        assert!(lines[2].contains("helper();"), "{j}");
        assert!(lines[3].contains("owner.getFirstName()"), "{j}");
        assert!(lines[0].starts_with("class Jsp_ownerDetails"), "{j}");
    }

    #[test]
    fn encoded_and_unencoded_output() {
        let src = "<p>${exception.message}</p>\n<c:out value=\"${owner.address}\"/>\n<%= request.getParameter(\"q\") %>\n";
        let j = java("exception.jsp", src);
        assert!(j.contains("@UnencodedOutput(lines = \"1,3\")"), "{j}");
    }

    #[test]
    fn tag_files_includes_and_declarations() {
        let src = "<%@ taglib prefix=\"petclinic\" tagdir=\"/WEB-INF/tags\" %>\n\
                   <%@ include file=\"header.jspf\" %>\n\
                   <petclinic:layout pageName=\"vets\">\n\
                   <%! int count() { return 1; } %>\n\
                   <jsp:include page=\"/WEB-INF/jsp/footer.jsp\"/>\n\
                   <c:forEach items=\"${vets}\" var=\"v\"></c:forEach>\n";
        let j = java("vetList.jsp", src);
        assert!(j.contains("new Jsp_header()._jspService();"), "{j}");
        assert!(j.contains("new Tag_layout().doTag();"), "{j}");
        assert!(
            j.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains("} int count() { return 1; } void _jspService_2() {"),
            "{j}"
        );
        assert!(j.contains("new Jsp_footer()._jspService();"), "{j}");
        assert!(
            !j.contains("@UnencodedOutput"),
            "loop items are not output: {j}"
        );
        assert_eq!(
            class_name(Path::new("WEB-INF/tags/layout.tag")),
            "Tag_layout"
        );
    }

    #[test]
    fn el_chains_become_getters() {
        assert_eq!(
            el_to_java("owner.firstName").as_deref(),
            Some("owner.getFirstName()")
        );
        assert_eq!(el_to_java("a.b.c").as_deref(), Some("a.getB().getC()"));
        assert_eq!(el_to_java("x.m(1)").as_deref(), Some("x.m(1)"));
        assert_eq!(el_to_java("x"), None);
        assert_eq!(el_to_java("a == b"), None);
    }
}
