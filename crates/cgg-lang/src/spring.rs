//! Spring MVC configuration read for the dispatch it declares: how a
//! view name becomes a JSP (view-resolver prefix and suffix) and where an
//! exception is rendered (`SimpleMappingExceptionResolver`, `web.xml`
//! `<error-page>`). XML and properties files are scanned as text; nothing
//! else of them is read.

use std::path::Path;

/// What the tree's Spring configuration says about dispatch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpringConfig {
    /// View-resolver (prefix, suffix) pairs: `/WEB-INF/jsp/`, `.jsp`.
    pub view_resolvers: Vec<(String, String)>,
    /// `SimpleMappingExceptionResolver` `defaultErrorView`.
    pub default_error_views: Vec<String>,
    /// (exception type's last segment, view name).
    pub exception_views: Vec<(String, String)>,
    /// `web.xml` `<error-page>`: (exception type's last segment, or empty
    /// for an error code, the page location).
    pub error_pages: Vec<(String, String)>,
}

impl SpringConfig {
    pub fn is_empty(&self) -> bool {
        self.view_resolvers.is_empty()
            && self.default_error_views.is_empty()
            && self.exception_views.is_empty()
            && self.error_pages.is_empty()
    }

    pub fn merge(&mut self, other: SpringConfig) {
        for v in other.view_resolvers {
            if !self.view_resolvers.contains(&v) {
                self.view_resolvers.push(v);
            }
        }
        self.default_error_views.extend(other.default_error_views);
        self.exception_views.extend(other.exception_views);
        self.error_pages.extend(other.error_pages);
    }
}

/// Whether `path` could hold Spring dispatch configuration.
pub fn is_candidate(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.ends_with(".xml")
        || (name.starts_with("application") && name.ends_with(".properties"))
}

/// The dispatch configuration in one file.
pub fn read(path: &Path, src: &[u8]) -> SpringConfig {
    let text = String::from_utf8_lossy(src);
    let mut cfg = SpringConfig::default();
    if path.extension().and_then(|e| e.to_str()) == Some("properties") {
        let get = |key: &str| {
            text.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == key).then(|| v.trim().to_string())
            })
        };
        if let (Some(p), Some(s)) =
            (get("spring.mvc.view.prefix"), get("spring.mvc.view.suffix"))
        {
            cfg.view_resolvers.push((p, s));
        }
        return cfg;
    }
    // `<mvc:jsp prefix="…" suffix="…"/>`.
    for tag in tags(&text, "mvc:jsp") {
        cfg.view_resolvers.push((
            attr(tag, "prefix").unwrap_or_else(|| "/WEB-INF/".into()),
            attr(tag, "suffix").unwrap_or_else(|| ".jsp".into()),
        ));
    }
    // A view-resolver bean with prefix/suffix properties.
    for bean in elements(&text, "bean") {
        let class = attr(bean, "class").unwrap_or_default();
        if class.ends_with("InternalResourceViewResolver")
            || class.ends_with("UrlBasedViewResolver")
        {
            let prefix = property(bean, "prefix").unwrap_or_default();
            let suffix = property(bean, "suffix").unwrap_or_default();
            cfg.view_resolvers.push((prefix, suffix));
        }
        if class.ends_with("SimpleMappingExceptionResolver") {
            if let Some(v) = property(bean, "defaultErrorView") {
                cfg.default_error_views.push(v);
            }
            // `<prop key="java.lang.Exception">error</prop>`.
            for prop in elements(bean, "prop") {
                if let Some(key) = attr(prop, "key")
                    && let Some(view) = inner_text(prop)
                {
                    let ex = key.rsplit('.').next().unwrap_or(&key).to_string();
                    cfg.exception_views.push((ex, view));
                }
            }
        }
    }
    // web.xml `<error-page>`.
    for page in elements(&text, "error-page") {
        let location = elements(page, "location")
            .first()
            .and_then(|l| inner_text(l));
        let Some(location) = location else { continue };
        let ex = elements(page, "exception-type")
            .first()
            .and_then(|e| inner_text(e))
            .map(|e| e.rsplit('.').next().unwrap_or(&e).to_string())
            .unwrap_or_default();
        cfg.error_pages.push((ex, location));
    }
    cfg
}

/// Every opening tag `<name …>` in `text`.
fn tags<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let open = format!("<{name}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find(&open) {
        let at = from + i;
        let next = text[at + open.len()..].chars().next().unwrap_or('>');
        if next.is_whitespace() || next == '>' || next == '/' {
            let end = text[at..].find('>').map_or(text.len(), |e| at + e + 1);
            out.push(&text[at..end]);
        }
        from = at + open.len();
    }
    out
}

/// Every element `<name …>…</name>` (or self-closing) in `text`.
fn elements<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let close = format!("</{name}>");
    let open = format!("<{name}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find(&open) {
        let at = from + i;
        let next = text[at + open.len()..].chars().next().unwrap_or('>');
        if !(next.is_whitespace() || next == '>' || next == '/') {
            from = at + open.len();
            continue;
        }
        let head_end = text[at..].find('>').map_or(text.len(), |e| at + e + 1);
        let end = if text[..head_end].ends_with("/>") {
            head_end
        } else {
            text[head_end..]
                .find(&close)
                .map_or(head_end, |e| head_end + e + close.len())
        };
        out.push(&text[at..end]);
        from = end.max(at + open.len());
    }
    out
}

fn inner_text(element: &str) -> Option<String> {
    let start = element.find('>')? + 1;
    let end = element.rfind("</")?;
    let t = element.get(start..end)?.trim();
    (!t.is_empty() && !t.contains('<')).then(|| t.to_string())
}

/// `<property name="key" value="v"/>` (or `<value>v</value>`) in a bean.
fn property(bean: &str, key: &str) -> Option<String> {
    for p in elements(bean, "property") {
        if attr(p, "name").as_deref() == Some(key) {
            return attr(p, "value")
                .or_else(|| elements(p, "value").first().and_then(|v| inner_text(v)));
        }
    }
    None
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
    fn reads_view_resolvers_and_error_views() {
        let c = read(
            Path::new("mvc-view-config.xml"),
            b"<beans><mvc:view-resolvers><mvc:jsp prefix=\"/WEB-INF/jsp/\" suffix=\".jsp\"/></mvc:view-resolvers>\n\
              <bean class=\"org.springframework.web.servlet.handler.SimpleMappingExceptionResolver\">\n\
              <property name=\"defaultErrorView\" value=\"exception\"/>\n\
              <property name=\"exceptionMappings\"><props><prop key=\"java.lang.IllegalStateException\">state</prop></props></property>\n\
              </bean></beans>\n",
        );
        assert_eq!(
            c.view_resolvers,
            [("/WEB-INF/jsp/".to_string(), ".jsp".to_string())]
        );
        assert_eq!(c.default_error_views, ["exception"]);
        assert_eq!(
            c.exception_views,
            [("IllegalStateException".to_string(), "state".to_string())]
        );
        let w = read(
            Path::new("web.xml"),
            b"<web-app><error-page><exception-type>java.lang.Exception</exception-type><location>/WEB-INF/jsp/error.jsp</location></error-page></web-app>",
        );
        assert_eq!(
            w.error_pages,
            [(
                "Exception".to_string(),
                "/WEB-INF/jsp/error.jsp".to_string()
            )]
        );
        let p = read(
            Path::new("application.properties"),
            b"spring.mvc.view.prefix=/WEB-INF/views/\nspring.mvc.view.suffix=.jsp\n",
        );
        assert_eq!(
            p.view_resolvers,
            [("/WEB-INF/views/".to_string(), ".jsp".to_string())]
        );
    }
}
