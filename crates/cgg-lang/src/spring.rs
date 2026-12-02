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
    /// Classes the XML declares the container or Spring instantiates.
    pub components: Vec<XmlComponent>,
}

/// A class an XML file names for the container or Spring to instantiate and
/// call: a `web.xml` servlet, filter or listener, a Spring `<bean>`, or an
/// `<mvc:interceptors>` bean.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XmlComponent {
    /// `servlet`, `filter`, `listener`, `bean` or `interceptor`.
    pub role: String,
    /// The class as written (`com.x.Hi`; a nested `Outer$Inner` with `.`).
    pub class: String,
    /// URL patterns it serves (servlet, filter, interceptor).
    pub routes: Vec<String>,
    /// Methods the XML names: `init-method`, `destroy-method`,
    /// `factory-method`, and `setX` for each `<property name="x">`.
    pub methods: Vec<String>,
    /// The XML file, `/`-separated, and the line the class is named on.
    pub path: String,
    pub line: u32,
}

impl SpringConfig {
    pub fn is_empty(&self) -> bool {
        self.view_resolvers.is_empty()
            && self.default_error_views.is_empty()
            && self.exception_views.is_empty()
            && self.error_pages.is_empty()
            && self.components.is_empty()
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
        self.components.extend(other.components);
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
    cfg.components = components(&path.to_string_lossy().replace('\\', "/"), &text);
    cfg
}

fn line_at(text: &str, at: usize) -> u32 {
    text[..at].matches('\n').count() as u32 + 1
}

fn class_name(raw: &str) -> String {
    raw.trim().replace('$', ".")
}

/// The first child element `<name>…</name>`'s text, each of them.
fn texts(element: &str, name: &str) -> Vec<String> {
    elements(element, name)
        .iter()
        .filter_map(|e| inner_text(e))
        .collect()
}

/// Servlets, filters and listeners of a `web.xml`, and Spring beans and
/// interceptors of a Spring XML file.
fn components(path: &str, text: &str) -> Vec<XmlComponent> {
    let mut out = Vec::new();
    // web.xml: `<servlet>`/`<filter>` named, then mapped by name.
    for (role, name_tag, class_tag, map_tag) in [
        (
            "servlet",
            "servlet-name",
            "servlet-class",
            "servlet-mapping",
        ),
        ("filter", "filter-name", "filter-class", "filter-mapping"),
    ] {
        let mut routes: std::collections::BTreeMap<String, Vec<String>> =
            Default::default();
        for m in elements(text, map_tag) {
            if let Some(name) = texts(m, name_tag).into_iter().next() {
                let r = routes.entry(name).or_default();
                r.extend(texts(m, "url-pattern"));
                if role == "filter" {
                    r.extend(
                        texts(m, "servlet-name")
                            .into_iter()
                            .map(|s| format!("servlet:{s}")),
                    );
                }
            }
        }
        let mut from = 0;
        for e in elements(text, role) {
            let at = text[from..].find(e).map_or(from, |i| from + i);
            from = at + e.len();
            let (Some(name), Some(class)) = (
                texts(e, name_tag).into_iter().next(),
                texts(e, class_tag).into_iter().next(),
            ) else {
                continue;
            };
            out.push(XmlComponent {
                role: role.into(),
                class: class_name(&class),
                routes: routes.get(&name).cloned().unwrap_or_default(),
                methods: Vec::new(),
                path: path.into(),
                line: line_at(text, at + e.find(class_tag).unwrap_or(0)),
            });
        }
    }
    let mut from = 0;
    for e in elements(text, "listener") {
        let at = text[from..].find(e).map_or(from, |i| from + i);
        from = at + e.len();
        for class in texts(e, "listener-class") {
            out.push(XmlComponent {
                role: "listener".into(),
                class: class_name(&class),
                path: path.into(),
                line: line_at(text, at),
                ..Default::default()
            });
        }
    }
    // Spring beans: each `<bean …>` opening tag, its properties up to the
    // next bean tag or its close. Interceptors are beans inside
    // `<mvc:interceptors>`, routed by the `<mvc:mapping path>`s of their
    // `<mvc:interceptor>`.
    let interceptor_spans: Vec<(usize, usize)> = {
        let mut v = Vec::new();
        let mut from = 0;
        while let Some(i) = text[from..].find("<mvc:interceptors") {
            let at = from + i;
            let end = text[at..]
                .find("</mvc:interceptors>")
                .map_or(text.len(), |e| at + e);
            v.push((at, end));
            from = end.max(at + 1);
        }
        v
    };
    let mut from = 0;
    while let Some(i) = text[from..].find("bean") {
        let at = from + i;
        from = at + 4;
        // `<bean` or `<beans:bean`, followed by whitespace or `>`.
        let open = if text[..at].ends_with('<') {
            at - 1
        } else if text[..at].ends_with("<beans:") {
            at - "<beans:".len()
        } else {
            continue;
        };
        if !text[at + 4..]
            .starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/')
        {
            continue;
        }
        let head_end = text[open..].find('>').map_or(text.len(), |e| open + e + 1);
        let head = &text[open..head_end];
        let Some(class) = attr(head, "class") else {
            continue;
        };
        let mut methods = Vec::new();
        for key in ["init-method", "destroy-method", "factory-method"] {
            if let Some(m) = attr(head, key) {
                methods.push(m);
            }
        }
        if !head.ends_with("/>") {
            let body_end = [
                text[head_end..].find("<bean"),
                text[head_end..].find("</bean"),
                text[head_end..].find("<beans:bean"),
            ]
            .into_iter()
            .flatten()
            .min()
            .map_or(text.len(), |e| head_end + e);
            for p in tags(&text[head_end..body_end], "property") {
                if let Some(name) = attr(p, "name") {
                    let mut c = name.chars();
                    if let Some(f) = c.next() {
                        methods.push(format!(
                            "set{}{}",
                            f.to_ascii_uppercase(),
                            c.as_str()
                        ));
                    }
                }
            }
        }
        let interceptor = interceptor_spans
            .iter()
            .find(|(s, e)| *s < open && open < *e);
        let routes = interceptor
            .map(|(s, _)| {
                // The `<mvc:interceptor>` holding this bean, if any.
                let block_start =
                    text[*s..open].rfind("<mvc:interceptor>").map(|b| s + b);
                block_start
                    .map(|b| {
                        tags(&text[b..open], "mvc:mapping")
                            .iter()
                            .filter_map(|t| attr(t, "path"))
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        out.push(XmlComponent {
            role: if interceptor.is_some() {
                "interceptor"
            } else {
                "bean"
            }
            .into(),
            class: class_name(&class),
            routes,
            methods,
            path: path.into(),
            line: line_at(text, open),
        });
    }
    out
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
    fn reads_xml_components() {
        let w = read(
            Path::new("WEB-INF/web.xml"),
            b"<web-app>\n<servlet><servlet-name>hi</servlet-name><servlet-class>com.x.Hi</servlet-class></servlet>\n\
              <servlet-mapping><servlet-name>hi</servlet-name><url-pattern>/hi/*</url-pattern><url-pattern>*.do</url-pattern></servlet-mapping>\n\
              <filter><filter-name>f</filter-name><filter-class>com.x.Auth$Inner</filter-class></filter>\n\
              <filter-mapping><filter-name>f</filter-name><servlet-name>hi</servlet-name></filter-mapping>\n\
              <listener><listener-class>com.x.Boot</listener-class></listener></web-app>",
        );
        let c: Vec<(&str, &str, Vec<String>, u32)> = w
            .components
            .iter()
            .map(|c| (c.role.as_str(), c.class.as_str(), c.routes.clone(), c.line))
            .collect();
        assert_eq!(
            c,
            [
                (
                    "servlet",
                    "com.x.Hi",
                    vec!["/hi/*".to_string(), "*.do".to_string()],
                    2
                ),
                (
                    "filter",
                    "com.x.Auth.Inner",
                    vec!["servlet:hi".to_string()],
                    4
                ),
                ("listener", "com.x.Boot", vec![], 6),
            ]
        );
        let s = read(
            Path::new("app-context.xml"),
            b"<beans xmlns=\"http://www.springframework.org/schema/beans\">\n\
              <bean id=\"svc\" class=\"com.x.Svc\" init-method=\"start\" destroy-method=\"stop\">\n\
              \x20 <property name=\"repo\" ref=\"repo\"/>\n\
              \x20 <property name=\"inner\"><bean class=\"com.x.Inner\"><property name=\"deep\" value=\"1\"/></bean></property>\n\
              </bean>\n\
              <bean class=\"com.x.Make\" factory-method=\"create\"/>\n\
              <mvc:interceptors><mvc:interceptor><mvc:mapping path=\"/admin/**\"/><bean class=\"com.x.Guard\"/></mvc:interceptor></mvc:interceptors>\n\
              </beans>",
        );
        let c: Vec<(&str, &str, Vec<String>, Vec<String>)> = s
            .components
            .iter()
            .map(|c| {
                (
                    c.role.as_str(),
                    c.class.as_str(),
                    c.routes.clone(),
                    c.methods.clone(),
                )
            })
            .collect();
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            c,
            [
                (
                    "bean",
                    "com.x.Svc",
                    v(&[]),
                    v(&["start", "stop", "setRepo", "setInner"])
                ),
                ("bean", "com.x.Inner", v(&[]), v(&["setDeep"])),
                ("bean", "com.x.Make", v(&[]), v(&["create"])),
                ("interceptor", "com.x.Guard", v(&["/admin/**"]), v(&[])),
            ]
        );
    }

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
