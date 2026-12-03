//! Members the Java compiler or Lombok generates and the source never
//! writes: Lombok accessors, builders, withers, constructors and
//! `equals`/`hashCode`/`toString`, and a record's implicit accessors and
//! canonical constructor.
//!
//! A call to `user.getName()` on a `@Data` class otherwise names nothing
//! in the tree, and in Lombok-heavy code that is the largest source of
//! unresolved Java calls. Each member is a `DefRecord` tagged
//! `derive:lombok.<Annotation>` (`derive:java.record`), which makes it a
//! `synthetic` graph node: a call target, never a dead-code candidate.
//!
//! Naming follows Lombok's own rules (getter `getX`/`isX`, setter `setX`,
//! wither `withX`, `@Accessors(fluent/prefix)`, builder class
//! `<Type>Builder`, `@Singular` depluralization), and a member the class
//! already declares (same name ignoring case, same parameter count) is
//! never generated, as Lombok skips it. The file's `lombok.config`
//! defaults (`crate::lombok`) apply where no annotation says otherwise:
//! accessor fluency and prefixes, `getter.noIsPrefix`, the builder class
//! name. A `@Delegate` field is recorded (`DELEGATE_KIND` view refs) and
//! expanded once every file is read ([`settle_delegates`]).
//!
//! An annotation counts only when the file imports it from `lombok`
//! (`lombok.X`, `lombok.experimental.X` or `lombok.*`) or writes it
//! qualified: Spring's `@Value` and Jackson's `@Builder`-like names are
//! not Lombok's.
//!
//! Spans are zero-width, each at its own byte inside the class header,
//! the field it comes from or the class body outside every member, so no
//! call site falls inside one and no two definitions share a start byte.

use std::collections::{BTreeSet, HashSet};

use cgg_core::{DefRecord, DefVariant, FileFacts};
use tree_sitter::Node;

/// Run after the Java walker: append the generated members of every
/// class and record in the file.
pub(super) fn synthesize(
    root: Node,
    src: &[u8],
    facts: &mut FileFacts,
    cfg: &crate::lombok::LombokConfig,
) {
    let imports = LombokImports::read(root, src);
    let mut cx = Cx {
        src,
        cfg,
        imports,
        taken: facts.definitions.iter().map(|d| d.start_byte).collect(),
        spans: facts
            .definitions
            .iter()
            .filter(|d| d.end_byte > d.start_byte)
            .map(|d| (d.start_byte, d.end_byte))
            .collect(),
        lines: src
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i as u32)
            .collect(),
        out: Vec::new(),
        delegates: Vec::new(),
    };
    let mut scope = Vec::new();
    cx.walk(root, &mut scope);
    facts.definitions.extend(cx.out);
    facts.view_refs.extend(cx.delegates);
}

/// The `view_refs` kind of a `@Delegate` field: `name` is the field's type,
/// `detail` holds `class=` (the delegating class), `end=` (the field's end
/// byte), `body=` (the class body's byte range), `head=` (the class's
/// first byte), `len=` (the file's length), `types=` and `excludes=` (the
/// annotation's lists).
pub const DELEGATE_KIND: &str = "lombok-delegate";

/// The attribute prefix naming the method a `@Delegate` member forwards to.
pub const DELEGATE_TARGET_ATTR: &str = "lombok-delegate-to:";

/// Expand every `@Delegate` field: the delegating class gets, as
/// `derive:lombok.Delegate` members, each public instance method of the
/// field's type (or of the annotation's `types`), its in-tree supertypes'
/// included, minus those of `excludes` and those the class declares
/// (same name and parameter count). Types outside the tree give nothing.
/// Each member also carries `DELEGATE_TARGET_ATTR` + the qualified name of
/// the method it forwards to, which `cgg_resolve` turns into the call
/// Lombok's generated body makes (`return delegate.m(…)`).
///
/// Members sit at free bytes of the field, then of the class body outside
/// every member, then of the class header, then anywhere in the file
/// outside every definition: only a delegate type with more methods than
/// the file has free bytes loses some.
pub fn settle_delegates(facts: &mut [&mut FileFacts]) {
    let has = |f: &FileFacts| f.view_refs.iter().any(|v| v.kind == DELEGATE_KIND);
    if !facts.iter().any(|f| has(f)) {
        return;
    }
    let field = |detail: &str, key: &str| -> String {
        detail
            .lines()
            .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
            .unwrap_or("")
            .to_string()
    };
    let arity = |sig: &str| -> usize {
        let inner = sig
            .find('(')
            .and_then(|s| sig[s + 1..].rfind(')').map(|e| &sig[s + 1..s + 1 + e]))
            .unwrap_or("")
            .trim();
        if inner.is_empty() {
            0
        } else {
            let mut depth = 0i32;
            1 + inner
                .chars()
                .filter(|c| {
                    match c {
                        '<' | '(' => depth += 1,
                        '>' | ')' => depth -= 1,
                        _ => {}
                    }
                    *c == ',' && depth == 0
                })
                .count()
        }
    };
    // Type simple name -> (method name, signature, arity), and its bases.
    let mut methods: std::collections::BTreeMap<
        String,
        Vec<(String, String, usize, String)>,
    > = Default::default();
    let mut bases: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for f in facts.iter().filter(|f| f.language == "java") {
        for d in &f.definitions {
            let Some((owner, _)) = d.qualified_name.rsplit_once('.') else {
                continue;
            };
            let owner = owner.rsplit('.').next().unwrap_or(owner);
            let instance = !d.signature_hint.contains("static ");
            let public = matches!(d.vis, cgg_core::Vis::Public);
            if d.variant == DefVariant::InherentMethod && instance && public {
                methods.entry(owner.to_string()).or_default().push((
                    d.simple_name.clone(),
                    d.signature_hint.clone(),
                    arity(&d.signature_hint),
                    d.qualified_name.clone(),
                ));
            }
        }
        for c in &f.classes {
            let simple = c.class_qn.rsplit('.').next().unwrap_or(&c.class_qn);
            bases
                .entry(simple.to_string())
                .or_default()
                .extend(c.base_types.iter().map(|b| {
                    b.split('<')
                        .next()
                        .unwrap_or(b)
                        .rsplit('.')
                        .next()
                        .unwrap_or(b)
                        .trim()
                        .to_string()
                }));
        }
    }
    let of_type = |ty: &str| -> Vec<(String, String, usize, String)> {
        let mut out: Vec<(String, String, usize, String)> = Vec::new();
        let mut todo = vec![ty.rsplit('.').next().unwrap_or(ty).to_string()];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(t) = todo.pop() {
            if !seen.insert(t.clone()) || seen.len() > 16 {
                continue;
            }
            for m in methods.get(&t).into_iter().flatten() {
                if !out.iter().any(|(n, _, a, _)| *n == m.0 && *a == m.2) {
                    out.push(m.clone());
                }
            }
            todo.extend(bases.get(&t).into_iter().flatten().cloned());
        }
        out
    };
    for f in facts.iter_mut().filter(|f| f.language == "java" && has(f)) {
        let refs: Vec<cgg_core::ViewRef> = f
            .view_refs
            .iter()
            .filter(|v| v.kind == DELEGATE_KIND)
            .cloned()
            .collect();
        let mut taken: HashSet<u32> =
            f.definitions.iter().map(|d| d.start_byte).collect();
        let spans: Vec<(u32, u32)> = f
            .definitions
            .iter()
            .filter(|d| d.end_byte > d.start_byte)
            .map(|d| (d.start_byte, d.end_byte))
            .collect();
        for v in refs {
            let class = field(&v.detail, "class");
            let end: u32 = field(&v.detail, "end").parse().unwrap_or(v.site_byte);
            let types = field(&v.detail, "types");
            let types: Vec<String> = if types.is_empty() {
                vec![v.name.clone()]
            } else {
                types.split(',').map(str::to_string).collect()
            };
            let excluded: Vec<(String, usize)> = field(&v.detail, "excludes")
                .split(',')
                .filter(|s| !s.is_empty())
                .flat_map(|t| of_type(t).into_iter().map(|(n, _, a, _)| (n, a)))
                .collect();
            let declared: Vec<(String, usize)> = f
                .definitions
                .iter()
                .filter(|d| {
                    d.qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(o, _)| o == class)
                })
                .map(|d| (d.simple_name.to_lowercase(), arity(&d.signature_hint)))
                .collect();
            let body: Option<(u32, u32)> = field(&v.detail, "body")
                .split_once('-')
                .and_then(|(s, e)| Some((s.parse().ok()?, e.parse().ok()?)));
            let head: u32 = field(&v.detail, "head").parse().unwrap_or(0);
            let len: u32 = field(&v.detail, "len").parse().unwrap_or(0);
            // Free bytes: the field's own, the class body's, the class
            // header's, then the file's.
            let mut free = (v.site_byte..end)
                .chain(body.map_or(0..0, |(s, e)| s + 1..e))
                .chain(head..body.map_or(head, |(s, _)| s))
                .chain(0..len);
            for (name, sig, a, target) in types.iter().flat_map(|t| of_type(t)) {
                if excluded.contains(&(name.clone(), a))
                    || declared.contains(&(name.to_lowercase(), a))
                {
                    continue;
                }
                let Some(byte) = free.by_ref().find(|b| {
                    !taken.contains(b) && !spans.iter().any(|&(s, e)| s <= *b && *b < e)
                }) else {
                    break;
                };
                taken.insert(byte);
                f.definitions.push(DefRecord {
                    simple_name: name.clone(),
                    qualified_name: format!("{class}.{name}"),
                    variant: DefVariant::InherentMethod,
                    start_line: v.site_line,
                    end_line: v.site_line,
                    start_byte: byte,
                    end_byte: byte,
                    signature_hint: sig,
                    visibility: String::new(),
                    vis: cgg_core::Vis::Public,
                    attributes: vec![
                        "derive:lombok.Delegate".into(),
                        format!("{DELEGATE_TARGET_ATTR}{target}"),
                    ],
                    ..Default::default()
                });
            }
        }
    }
}

/// Which Lombok annotation names the file may use unqualified.
/// A `@Builder`/`@SuperBuilder`: its annotation, its properties (name,
/// type, `@Singular`), the class it builds and whether it is a super
/// builder.
type Builder = (Ann, Vec<(String, String, Option<Ann>)>, String, bool);

struct LombokImports {
    star: bool,
    star_experimental: bool,
    named: HashSet<String>,
    /// Simple names imported from somewhere else: never Lombok's.
    foreign: HashSet<String>,
}

impl LombokImports {
    fn read(root: Node, src: &[u8]) -> Self {
        let mut me = LombokImports {
            star: false,
            star_experimental: false,
            named: HashSet::new(),
            foreign: HashSet::new(),
        };
        let mut c = root.walk();
        for imp in root
            .children(&mut c)
            .filter(|n| n.kind() == "import_declaration")
        {
            let text = imp.utf8_text(src).unwrap_or("");
            let path = text
                .trim_start_matches("import")
                .trim()
                .trim_start_matches("static ")
                .trim_end_matches(';')
                .trim();
            match path {
                "lombok.*" => me.star = true,
                "lombok.experimental.*" => me.star_experimental = true,
                _ => {
                    let last = path.rsplit('.').next().unwrap_or(path).to_string();
                    if path.starts_with("lombok.") {
                        me.named.insert(last);
                    } else {
                        me.foreign.insert(last);
                    }
                }
            }
        }
        me
    }

    /// The Lombok annotation an annotation written `written` names, if
    /// it is one: `Data`, `Builder.Default`, `Singular`.
    fn lombok_name<'w>(&self, written: &'w str) -> Option<&'w str> {
        if let Some(rest) = written
            .strip_prefix("lombok.experimental.")
            .or_else(|| written.strip_prefix("lombok."))
        {
            return Some(rest);
        }
        let head = written.split('.').next().unwrap_or(written);
        if self.foreign.contains(head) {
            return None;
        }
        (self.named.contains(head) || self.star || self.star_experimental)
            .then_some(written)
    }
}

/// One annotation: its Lombok name and its `key = value` arguments
/// (a lone value is keyed `value`).
#[derive(Debug, Clone)]
struct Ann {
    name: String,
    args: Vec<(String, String)>,
}

impl Ann {
    fn arg(&self, key: &str) -> Option<&str> {
        self.args
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn flag(&self, key: &str) -> bool {
        self.arg(key) == Some("true")
    }

    fn string(&self, key: &str) -> Option<String> {
        let v = self.arg(key)?.trim();
        let s = v.strip_prefix('"')?.strip_suffix('"')?;
        Some(s.to_string())
    }

    /// `AccessLevel.NONE` (or `value = AccessLevel.NONE`).
    fn access(&self) -> Option<&str> {
        self.arg("value")
            .or_else(|| self.arg("access"))
            .map(|v| v.rsplit('.').next().unwrap_or(v))
    }
}

fn parse_args(text: &str) -> Vec<(String, String)> {
    let inner = text.trim();
    let inner = inner
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(inner);
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let mut in_str = false;
    let bytes = inner.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'"' if i == 0 || bytes[i - 1] != b'\\' => in_str = !in_str,
            b'(' | b'{' | b'[' if !in_str => depth += 1,
            b')' | b'}' | b']' if !in_str => depth -= 1,
            b',' if !in_str && depth == 0 => {
                parts.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            // `key = value`, but not `==` or an `=` inside a value.
            match p.find('=') {
                Some(i)
                    if p[..i]
                        .trim()
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_')
                        && !p[i + 1..].starts_with('=') =>
                {
                    (p[..i].trim().to_string(), p[i + 1..].trim().to_string())
                }
                _ => ("value".to_string(), p.to_string()),
            }
        })
        .collect()
}

/// The `@Accessors` settings in force for a field.
#[derive(Default, Clone)]
struct Accessors {
    fluent: bool,
    prefixes: Vec<String>,
}

impl Accessors {
    /// An `@Accessors`'s settings, each key it leaves out taken from the
    /// file's `lombok.config`.
    fn from(ann: Option<&Ann>, cfg: &crate::lombok::LombokConfig) -> Option<Self> {
        let a = ann?;
        let prefixes = a
            .arg("prefix")
            .map(|v| {
                v.trim_matches(|c| c == '{' || c == '}')
                    .split(',')
                    .map(|s| s.trim().trim_matches('"').to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_else(|| cfg.prefixes.clone());
        Some(Accessors {
            fluent: a
                .arg("fluent")
                .map_or(cfg.fluent.unwrap_or(false), |v| v == "true"),
            prefixes,
        })
    }

    /// The settings with no `@Accessors` in force: the config's.
    fn configured(cfg: &crate::lombok::LombokConfig) -> Self {
        Accessors {
            fluent: cfg.fluent.unwrap_or(false),
            prefixes: cfg.prefixes.clone(),
        }
    }

    /// The field name with a configured prefix removed; `None` when
    /// prefixes are configured and the field carries none of them, which
    /// makes Lombok skip it.
    fn base(&self, field: &str) -> Option<String> {
        if self.prefixes.is_empty() {
            return Some(field.to_string());
        }
        for p in &self.prefixes {
            if let Some(rest) = field.strip_prefix(p.as_str()) {
                let next = rest.chars().next()?;
                let p_ends_letter = p.chars().last().is_some_and(char::is_alphabetic);
                if !p_ends_letter || next.is_uppercase() || !next.is_alphabetic() {
                    let mut c = rest.chars();
                    let first = c.next()?;
                    return Some(first.to_lowercase().chain(c).collect());
                }
            }
        }
        None
    }
}

struct Field {
    name: String,
    ty: String,
    is_static: bool,
    is_final: bool,
    has_init: bool,
    anns: Vec<Ann>,
    range: (u32, u32),
}

impl Field {
    fn ann(&self, name: &str) -> Option<&Ann> {
        self.anns.iter().find(|a| a.name == name)
    }

    fn is_boolean(&self) -> bool {
        self.ty == "boolean"
    }
}

struct Cx<'a> {
    src: &'a [u8],
    /// The file's `lombok.config` defaults.
    cfg: &'a crate::lombok::LombokConfig,
    imports: LombokImports,
    /// Start bytes already used by a definition of this file.
    taken: HashSet<u32>,
    /// Spans of the real definitions: a synthesized start never falls
    /// inside one.
    spans: Vec<(u32, u32)>,
    /// Byte offsets of every newline, for line numbers.
    lines: Vec<u32>,
    out: Vec<DefRecord>,
    /// `@Delegate` fields, for [`settle_delegates`].
    delegates: Vec<cgg_core::ViewRef>,
}

/// What one generated member needs.
struct Member {
    owner: String,
    name: String,
    variant: DefVariant,
    sig: String,
    vis: cgg_core::Vis,
    attr: String,
    near: (u32, u32),
}

impl<'a> Cx<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }

    fn walk(&mut self, node: Node, scope: &mut Vec<String>) {
        match node.kind() {
            "package_declaration" => {
                let mut c = node.walk();
                if let Some(n) = node
                    .children(&mut c)
                    .find(|c| matches!(c.kind(), "scoped_identifier" | "identifier"))
                {
                    scope.push(self.text(n).trim().to_string());
                }
                return;
            }
            "class_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "interface_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if name.is_empty() {
                    return self.walk_children(node, scope);
                }
                scope.push(name.clone());
                let qn = scope.join(".");
                match node.kind() {
                    "class_declaration" | "enum_declaration" => {
                        self.class(node, &qn, &name, Vec::new())
                    }
                    "record_declaration" => {
                        self.record(node, &qn, &name);
                        let comps = self.components(node);
                        self.class(node, &qn, &name, comps);
                    }
                    _ => {}
                }
                self.walk_children(node, scope);
                scope.pop();
                return;
            }
            _ => {}
        }
        self.walk_children(node, scope);
    }

    fn walk_children(&mut self, node: Node, scope: &mut Vec<String>) {
        let mut c = node.walk();
        for child in node.children(&mut c) {
            self.walk(child, scope);
        }
    }

    /// The Lombok annotations in a declaration's `modifiers`.
    fn anns(&self, decl: Node) -> Vec<Ann> {
        let mut out = Vec::new();
        let mut c = decl.walk();
        for m in decl.children(&mut c).filter(|n| n.kind() == "modifiers") {
            let mut mc = m.walk();
            for a in m
                .children(&mut mc)
                .filter(|n| matches!(n.kind(), "marker_annotation" | "annotation"))
            {
                let Some(name) = a.child_by_field_name("name") else {
                    continue;
                };
                let written = self.text(name);
                let Some(lombok) = self.imports.lombok_name(written) else {
                    continue;
                };
                let args = a
                    .child_by_field_name("arguments")
                    .map(|x| parse_args(self.text(x)))
                    .unwrap_or_default();
                out.push(Ann {
                    name: lombok.to_string(),
                    args,
                });
            }
        }
        out
    }

    fn modifier(&self, decl: Node, kw: &str) -> bool {
        let mut c = decl.walk();
        decl.children(&mut c)
            .filter(|n| n.kind() == "modifiers")
            .any(|m| m.children(&mut m.walk()).any(|t| t.kind() == kw))
    }

    fn body(node: Node) -> Option<Node> {
        node.child_by_field_name("body")
    }

    /// Members of a class body, enum body declarations included.
    fn members(body: Node) -> Vec<Node> {
        let mut out = Vec::new();
        let mut c = body.walk();
        for m in body.children(&mut c) {
            if m.kind() == "enum_body_declarations" {
                let mut mc = m.walk();
                out.extend(m.children(&mut mc));
            } else {
                out.push(m);
            }
        }
        out
    }

    fn fields(&self, body: Node) -> Vec<Field> {
        let mut out = Vec::new();
        for f in Self::members(body)
            .into_iter()
            .filter(|n| n.kind() == "field_declaration")
        {
            let ty = f
                .child_by_field_name("type")
                .map(|t| self.text(t).to_string())
                .unwrap_or_default();
            let anns = self.anns(f);
            let (is_static, is_final) =
                (self.modifier(f, "static"), self.modifier(f, "final"));
            let mut c = f.walk();
            for d in f
                .children_by_field_name("declarator", &mut c)
                .filter(|d| d.kind() == "variable_declarator")
            {
                let Some(n) = d.child_by_field_name("name") else {
                    continue;
                };
                // `int[] a` vs `int a[]`: a C-style dimension makes an array.
                let dims = d
                    .child_by_field_name("dimensions")
                    .map(|x| self.text(x).to_string())
                    .unwrap_or_default();
                out.push(Field {
                    name: self.text(n).to_string(),
                    ty: format!("{ty}{dims}"),
                    is_static,
                    is_final,
                    has_init: d.child_by_field_name("value").is_some(),
                    anns: anns.clone(),
                    range: (f.start_byte() as u32, f.end_byte() as u32),
                });
            }
        }
        out
    }

    /// (lowercased name, parameter count) of every method and
    /// constructor the class writes, and whether it writes a constructor.
    fn declared(&self, body: Node) -> (HashSet<(String, usize)>, bool) {
        let mut set = HashSet::new();
        let mut has_ctor = false;
        for m in Self::members(body) {
            let kind = m.kind();
            if !matches!(
                kind,
                "method_declaration"
                    | "constructor_declaration"
                    | "compact_constructor_declaration"
            ) {
                continue;
            }
            if kind != "method_declaration" {
                has_ctor = true;
            }
            let name = m
                .child_by_field_name("name")
                .map(|n| self.text(n).to_lowercase())
                .unwrap_or_default();
            let params = m
                .child_by_field_name("parameters")
                .map(|p| {
                    let mut c = p.walk();
                    p.named_children(&mut c)
                        .filter(|x| {
                            matches!(x.kind(), "formal_parameter" | "spread_parameter")
                        })
                        .count()
                })
                .unwrap_or(0);
            set.insert((name, params));
        }
        (set, has_ctor)
    }

    fn line_of(&self, b: u32) -> u32 {
        self.lines.partition_point(|&nl| nl < b) as u32 + 1
    }

    /// A free start byte: inside `near` first, then anywhere in `body`,
    /// never inside a real member and never one already used.
    fn alloc(&mut self, near: (u32, u32), body: (u32, u32)) -> Option<u32> {
        let free = |b: u32, cx: &Self| {
            !cx.taken.contains(&b) && !cx.spans.iter().any(|&(s, e)| s <= b && b < e)
        };
        let found = (near.0..near.1)
            .chain(body.0..body.1)
            .find(|&b| free(b, self))?;
        self.taken.insert(found);
        Some(found)
    }

    fn emit(&mut self, m: Member, body: (u32, u32)) {
        let Some(b) = self.alloc(m.near, body) else {
            return;
        };
        let line = self.line_of(b);
        self.out.push(DefRecord {
            simple_name: m.name.clone(),
            qualified_name: format!("{}.{}", m.owner, m.name),
            variant: m.variant,
            start_line: line,
            end_line: line,
            start_byte: b,
            end_byte: b,
            signature_hint: m.sig,
            visibility: String::new(),
            vis: m.vis,
            attributes: vec![m.attr],
            ..Default::default()
        });
    }

    fn record(&mut self, node: Node, qn: &str, name: &str) {
        let Some(body) = Self::body(node) else {
            return;
        };
        let body_r = (body.start_byte() as u32, body.end_byte() as u32);
        let header = (node.start_byte() as u32, body_r.0);
        let (declared, _) = self.declared(body);
        let comps: Vec<(String, String)> = node
            .child_by_field_name("parameters")
            .map(|p| {
                let mut c = p.walk();
                p.named_children(&mut c)
                    .filter(|x| x.kind() == "formal_parameter")
                    .filter_map(|x| {
                        let n = self.text(x.child_by_field_name("name")?).to_string();
                        let t = self.text(x.child_by_field_name("type")?).to_string();
                        Some((n, t))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let attr = "derive:java.record".to_string();
        let public = cgg_core::Vis::Public;
        let mut want: Vec<Member> = Vec::new();
        for (n, t) in &comps {
            if !declared.contains(&(n.to_lowercase(), 0)) {
                want.push(Member {
                    owner: qn.to_string(),
                    name: n.clone(),
                    variant: DefVariant::InherentMethod,
                    sig: format!("public {t} {n}()"),
                    vis: public,
                    attr: attr.clone(),
                    near: header,
                });
            }
        }
        if !declared.contains(&(name.to_lowercase(), comps.len())) {
            let params: Vec<String> =
                comps.iter().map(|(n, t)| format!("{t} {n}")).collect();
            want.push(Member {
                owner: qn.to_string(),
                name: name.to_string(),
                variant: DefVariant::Constructor,
                sig: format!("public {name}({})", params.join(", ")),
                vis: public,
                attr: attr.clone(),
                near: header,
            });
        }
        for (m, sig) in [
            ("equals", "public boolean equals(Object o)"),
            ("hashCode", "public int hashCode()"),
            ("toString", "public String toString()"),
        ] {
            let arity = usize::from(m == "equals");
            if !declared.contains(&(m.to_lowercase(), arity)) {
                want.push(Member {
                    owner: qn.to_string(),
                    name: m.to_string(),
                    variant: DefVariant::InherentMethod,
                    sig: sig.to_string(),
                    vis: public,
                    attr: attr.clone(),
                    near: header,
                });
            }
        }
        for m in want {
            self.emit(m, body_r);
        }
    }

    /// A record's components, read as the final fields they are.
    fn components(&self, node: Node) -> Vec<Field> {
        let Some(p) = node.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut c = p.walk();
        p.named_children(&mut c)
            .filter(|x| x.kind() == "formal_parameter")
            .filter_map(|x| {
                Some(Field {
                    name: self.text(x.child_by_field_name("name")?).to_string(),
                    ty: self.text(x.child_by_field_name("type")?).to_string(),
                    is_static: false,
                    is_final: true,
                    has_init: false,
                    anns: self.anns(x),
                    range: (x.start_byte() as u32, x.end_byte() as u32),
                })
            })
            .collect()
    }

    /// Lombok members of a class, enum or record. A record's components
    /// come in as `components`; it has its canonical constructor and
    /// object methods already ([`Self::record`]).
    fn class(&mut self, node: Node, qn: &str, name: &str, components: Vec<Field>) {
        let Some(body) = Self::body(node) else {
            return;
        };
        let is_record = node.kind() == "record_declaration";
        let class_anns = self.anns(node);
        let mut fields = components;
        fields.extend(self.fields(body));
        let any_field_ann = fields.iter().any(|f| !f.anns.is_empty());
        let has_builder_member = Self::members(body).iter().any(|m| {
            matches!(m.kind(), "constructor_declaration" | "method_declaration")
                && self
                    .anns(*m)
                    .iter()
                    .any(|a| a.name == "Builder" || a.name == "SuperBuilder")
        });
        if class_anns.is_empty() && !any_field_ann && !has_builder_member {
            return;
        }
        let body_r = (body.start_byte() as u32, body.end_byte() as u32);
        let header = (node.start_byte() as u32, body_r.0);
        let (mut declared, has_ctor) = self.declared(body);
        let has_ctor = has_ctor || is_record;
        // Members of nested classes the source writes itself: a builder
        // class written in part keeps its own setters.
        let nested_declared: HashSet<(String, String, usize)> = Self::members(body)
            .into_iter()
            .filter(|m| m.kind() == "class_declaration")
            .filter_map(|m| {
                let n = self.text(m.child_by_field_name("name")?).to_string();
                let b = Self::body(m)?;
                let owner = format!("{qn}.{n}");
                Some(
                    self.declared(b)
                        .0
                        .into_iter()
                        .map(move |(x, a)| (owner.clone(), x, a))
                        .collect::<Vec<_>>(),
                )
            })
            .flatten()
            .collect();
        let is_abstract = self.modifier(node, "abstract");
        let is_final_class = self.modifier(node, "final");
        let extends = node.child_by_field_name("superclass").is_some();
        // On a record Lombok ignores what the record already has (its
        // accessors, constructor and object methods) and what cannot
        // apply to final fields.
        let cls = |n: &str| {
            let ignored = is_record
                && matches!(
                    n,
                    "Data"
                        | "Value"
                        | "Getter"
                        | "Setter"
                        | "EqualsAndHashCode"
                        | "ToString"
                        | "NoArgsConstructor"
                        | "AllArgsConstructor"
                        | "RequiredArgsConstructor"
                );
            class_anns.iter().find(|a| a.name == n).filter(|_| !ignored)
        };
        let value = cls("Value");
        let data = cls("Data");
        let class_acc = Accessors::from(cls("Accessors"), self.cfg);
        let mut want: Vec<Member> = Vec::new();
        let add = |declared: &mut HashSet<(String, usize)>,
                   want: &mut Vec<Member>,
                   owner: &str,
                   mname: &str,
                   arity: usize,
                   variant: DefVariant,
                   sig: String,
                   vis: cgg_core::Vis,
                   attr: &str,
                   near: (u32, u32)| {
            let key = (mname.to_lowercase(), arity);
            if owner != qn
                && nested_declared.contains(&(owner.to_string(), key.0.clone(), key.1))
            {
                return;
            }
            if owner == qn && !declared.insert(key) {
                return;
            }
            want.push(Member {
                owner: owner.to_string(),
                name: mname.to_string(),
                variant,
                sig,
                vis,
                attr: format!("derive:lombok.{attr}"),
                near,
            });
        };
        let vis_of = |a: Option<&Ann>| match a.and_then(Ann::access) {
            Some("PROTECTED") => cgg_core::Vis::Protected,
            Some("PACKAGE") | Some("MODULE") => cgg_core::Vis::Internal,
            Some("PRIVATE") => cgg_core::Vis::Private,
            _ => cgg_core::Vis::Public,
        };
        let none = |a: Option<&Ann>| a.and_then(Ann::access) == Some("NONE");
        let cap = |s: &str| {
            let mut c = s.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        };

        // `@Delegate` fields: expanded once every file is read.
        for f in fields.iter().filter(|f| f.ann("Delegate").is_some()) {
            let ann = f.ann("Delegate");
            let list = |key: &str| -> String {
                ann.and_then(|a| a.arg(key))
                    .map(|v| {
                        v.trim_matches(|c| c == '{' || c == '}')
                            .split(',')
                            .map(|s| s.trim().trim_end_matches(".class").trim())
                            .filter(|s| !s.is_empty())
                            .map(|s| s.split('<').next().unwrap_or(s).to_string())
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default()
            };
            let ty = f.ty.split('<').next().unwrap_or(&f.ty).trim().to_string();
            self.delegates.push(cgg_core::ViewRef {
                kind: DELEGATE_KIND.into(),
                name: ty,
                site_line: self.line_of(f.range.0),
                site_byte: f.range.0,
                detail: format!(
                    "class={qn}\nend={}\nbody={}-{}\nhead={}\nlen={}\ntypes={}\nexcludes={}",
                    f.range.1,
                    body.start_byte(),
                    body.end_byte(),
                    node.start_byte(),
                    self.src.len(),
                    list("types"),
                    list("excludes")
                ),
            });
        }

        // Accessors and withers, field by field.
        for f in fields
            .iter()
            .filter(|f| !f.is_static && (!f.name.starts_with('$') || !f.anns.is_empty()))
        {
            let acc = Accessors::from(f.ann("Accessors"), self.cfg)
                .or_else(|| class_acc.clone())
                .unwrap_or_else(|| Accessors::configured(self.cfg));
            let Some(base) = acc.base(&f.name) else {
                continue;
            };
            let bool_is = f.is_boolean()
                && base.len() > 2
                && base.starts_with("is")
                && base[2..].starts_with(|c: char| c.is_uppercase());
            let stem = if bool_is {
                base[2..].to_string()
            } else {
                cap(&base)
            };
            let getter_ann = f.ann("Getter").or(cls("Getter"));
            let getter = if f.ann("Getter").is_some() {
                !none(f.ann("Getter"))
            } else {
                match cls("Getter") {
                    Some(a) => !none(Some(a)),
                    None => data.is_some() || value.is_some(),
                }
            };
            // A boolean's accessors have alternate names, and an existing
            // method under any of them stops Lombok generating the member.
            let alt_exists = |prefixes: &[&str], arity: usize| {
                f.is_boolean()
                    && prefixes.iter().any(|p| {
                        [format!("{p}{stem}"), format!("{p}{}", cap(&base))]
                            .iter()
                            .any(|n| declared.contains(&(n.to_lowercase(), arity)))
                    })
            };
            let getter = getter && !alt_exists(&["is", "get"], 0);
            let setter_alt = alt_exists(&["set"], 1);
            let wither_alt = alt_exists(&["with"], 1);
            if getter {
                let gname = if acc.fluent {
                    base.clone()
                } else if f.is_boolean() && !self.cfg.no_is_prefix {
                    if bool_is {
                        base.clone()
                    } else {
                        format!("is{stem}")
                    }
                } else {
                    format!("get{stem}")
                };
                let attr = if f.ann("Getter").is_some() || cls("Getter").is_some() {
                    "Getter"
                } else if data.is_some() {
                    "Data"
                } else {
                    "Value"
                };
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &gname,
                    0,
                    DefVariant::InherentMethod,
                    format!("public {} {gname}()", f.ty),
                    vis_of(getter_ann),
                    attr,
                    f.range,
                );
            }
            let field_final =
                f.is_final || value.is_some() && f.ann("NonFinal").is_none();
            let setter = if f.ann("Setter").is_some() {
                !none(f.ann("Setter"))
            } else {
                match cls("Setter") {
                    Some(a) => !none(Some(a)),
                    None => data.is_some(),
                }
            };
            if setter && !field_final && !setter_alt {
                let sname = if acc.fluent {
                    base.clone()
                } else {
                    format!("set{stem}")
                };
                let attr = if f.ann("Setter").is_some() || cls("Setter").is_some() {
                    "Setter"
                } else {
                    "Data"
                };
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &sname,
                    1,
                    DefVariant::InherentMethod,
                    format!("public void {sname}({} {})", f.ty, f.name),
                    vis_of(f.ann("Setter").or(cls("Setter"))),
                    attr,
                    f.range,
                );
            }
            let with_by = f.ann("WithBy").or(cls("WithBy"));
            if with_by.is_some() && !none(with_by) && !(f.is_final && f.has_init) {
                let wname = format!("with{stem}By");
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &wname,
                    1,
                    DefVariant::InherentMethod,
                    format!(
                        "public {name} {wname}(java.util.function.UnaryOperator<{}> transformer)",
                        f.ty
                    ),
                    vis_of(with_by),
                    "WithBy",
                    f.range,
                );
            }
            let wither = f
                .ann("With")
                .or(f.ann("Wither"))
                .or(cls("With"))
                .or(cls("Wither"));
            let skip = wither.is_none()
                || none(wither)
                || wither_alt
                || f.name.starts_with('$')
                || (f.is_final && f.has_init);
            if !skip {
                let wname = format!("with{stem}");
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &wname,
                    1,
                    DefVariant::InherentMethod,
                    format!("public {name} {wname}({} {})", f.ty, f.name),
                    vis_of(wither),
                    "With",
                    f.range,
                );
            }
        }

        // Constructors.
        let inst: Vec<&Field> = fields
            .iter()
            .filter(|f| !f.is_static && !f.name.starts_with('$'))
            .collect();
        let all_args: Vec<&Field> = inst
            .iter()
            .copied()
            .filter(|f| !(f.is_final && f.has_init))
            .collect();
        let required: Vec<&Field> = inst
            .iter()
            .copied()
            .filter(|f| {
                !f.has_init
                    && (f.is_final
                        || value.is_some() && f.ann("NonFinal").is_none()
                        || f.ann("NonNull").is_some())
            })
            .collect();
        let xargs = [
            "NoArgsConstructor",
            "AllArgsConstructor",
            "RequiredArgsConstructor",
        ];
        let explicit_xargs = class_anns.iter().any(|a| xargs.contains(&a.name.as_str()));
        let class_builder = cls("Builder");
        let mut ctors: Vec<(&str, Vec<&Field>, Option<&Ann>)> = Vec::new();
        if let Some(a) = cls("NoArgsConstructor") {
            ctors.push(("NoArgsConstructor", Vec::new(), Some(a)));
        }
        if let Some(a) = cls("RequiredArgsConstructor") {
            ctors.push(("RequiredArgsConstructor", required.clone(), Some(a)));
        }
        if let Some(a) = cls("AllArgsConstructor") {
            ctors.push(("AllArgsConstructor", all_args.clone(), Some(a)));
        }
        if !has_ctor && !explicit_xargs {
            if class_builder.is_some() || value.is_some() {
                let why = if class_builder.is_some() {
                    "Builder"
                } else {
                    "Value"
                };
                ctors.push((why, all_args.clone(), None));
            } else if data.is_some() {
                ctors.push(("Data", required.clone(), None));
            }
        }
        for (why, params, ann) in ctors {
            if none(ann) {
                continue;
            }
            let list: Vec<String> = params
                .iter()
                .map(|f| format!("{} {}", f.ty, f.name))
                .collect();
            let vis = if ann.and_then(|a| a.string("staticName")).is_some() {
                cgg_core::Vis::Private
            } else {
                vis_of(ann)
            };
            add(
                &mut declared,
                &mut want,
                qn,
                name,
                params.len(),
                DefVariant::Constructor,
                format!("{name}({})", list.join(", ")),
                vis,
                why,
                header,
            );
            if let Some(stat) = ann.and_then(|a| a.string("staticName")) {
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &stat,
                    params.len(),
                    DefVariant::StaticMethod,
                    format!("public static {name} {stat}({})", list.join(", ")),
                    vis_of(ann),
                    why,
                    header,
                );
            }
        }

        // `@UtilityClass` hides its constructor; `@StandardException`
        // writes the four exception constructors.
        if !has_ctor && cls("UtilityClass").is_some() {
            add(
                &mut declared,
                &mut want,
                qn,
                name,
                0,
                DefVariant::Constructor,
                format!("private {name}()"),
                cgg_core::Vis::Private,
                "UtilityClass",
                header,
            );
        }
        if !has_ctor && cls("StandardException").is_some() {
            for params in [
                "",
                "String message",
                "Throwable cause",
                "String message, Throwable cause",
            ] {
                let arity = if params.is_empty() {
                    0
                } else {
                    params.matches(',').count() + 1
                };
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    name,
                    arity,
                    DefVariant::Constructor,
                    format!("public {name}({params})"),
                    cgg_core::Vis::Public,
                    "StandardException",
                    header,
                );
            }
        }

        // equals / hashCode / canEqual / toString.
        let eq = cls("EqualsAndHashCode")
            .map(|_| "EqualsAndHashCode")
            .or(data.map(|_| "Data"))
            .or(value.map(|_| "Value"));
        if let Some(why) = eq {
            let had_eq = declared.contains(&("equals".to_string(), 1))
                || declared.contains(&("hashcode".to_string(), 0));
            if !had_eq {
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    "equals",
                    1,
                    DefVariant::InherentMethod,
                    "public boolean equals(Object o)".into(),
                    cgg_core::Vis::Public,
                    why,
                    header,
                );
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    "hashCode",
                    0,
                    DefVariant::InherentMethod,
                    "public int hashCode()".into(),
                    cgg_core::Vis::Public,
                    why,
                    header,
                );
                // Lombok omits `canEqual` only where no subclass can exist and
                // equality is `Object`'s: a final class extending nothing.
                let final_class =
                    is_final_class || value.is_some() && cls("NonFinal").is_none();
                if !final_class || extends {
                    add(
                        &mut declared,
                        &mut want,
                        qn,
                        "canEqual",
                        1,
                        DefVariant::InherentMethod,
                        "protected boolean canEqual(Object other)".into(),
                        cgg_core::Vis::Protected,
                        why,
                        header,
                    );
                }
            }
        }
        let ts = cls("ToString")
            .map(|_| "ToString")
            .or(data.map(|_| "Data"))
            .or(value.map(|_| "Value"));
        if let Some(why) = ts {
            add(
                &mut declared,
                &mut want,
                qn,
                "toString",
                0,
                DefVariant::InherentMethod,
                "public String toString()".into(),
                cgg_core::Vis::Public,
                why,
                header,
            );
        }

        // Builders: on the class, or on one of its constructors or static
        // methods (whose parameters are the builder's properties).
        let mut builders: Vec<Builder> = Vec::new();
        for (ann_name, is_super) in [("Builder", false), ("SuperBuilder", true)] {
            if let Some(a) = cls(ann_name) {
                // A builder setter is named by the field with its
                // `@Accessors` prefix removed.
                let props = all_args
                    .iter()
                    .map(|f| {
                        let acc = Accessors::from(f.ann("Accessors"), self.cfg)
                            .or_else(|| class_acc.clone())
                            .unwrap_or_else(|| Accessors::configured(self.cfg));
                        let base = acc.base(&f.name).unwrap_or_else(|| f.name.clone());
                        (base, f.ty.clone(), f.ann("Singular").cloned())
                    })
                    .collect();
                builders.push((a.clone(), props, name.to_string(), is_super));
            }
        }
        for m in Self::members(body) {
            if !matches!(m.kind(), "constructor_declaration" | "method_declaration") {
                continue;
            }
            let Some(a) = self.anns(m).into_iter().find(|a| a.name == "Builder") else {
                continue;
            };
            let built = if m.kind() == "constructor_declaration" {
                name.to_string()
            } else {
                m.child_by_field_name("type")
                    .map(|t| {
                        let t = self.text(t);
                        let t = t.split('<').next().unwrap_or(t);
                        t.rsplit('.').next().unwrap_or(t).to_string()
                    })
                    .unwrap_or_default()
            };
            let props = m
                .child_by_field_name("parameters")
                .map(|p| {
                    let mut c = p.walk();
                    p.named_children(&mut c)
                        .filter(|x| x.kind() == "formal_parameter")
                        .filter_map(|x| {
                            let n = self.text(x.child_by_field_name("name")?).to_string();
                            let t = self.text(x.child_by_field_name("type")?).to_string();
                            let singular =
                                self.anns(x).into_iter().find(|a| a.name == "Singular");
                            Some((n, t, singular))
                        })
                        .collect()
                })
                .unwrap_or_default();
            builders.push((a, props, built, false));
        }
        for (ann, props, built, is_super) in builders {
            let bclass = ann
                .string("builderClassName")
                .unwrap_or_else(|| self.cfg.builder_class_for(&built));
            let bqn = format!("{qn}.{bclass}");
            let attr = if is_super { "SuperBuilder" } else { "Builder" };
            let bvis = vis_of(Some(&ann));
            let bmethod = ann
                .string("builderMethodName")
                .unwrap_or_else(|| "builder".into());
            // An abstract class's `@SuperBuilder` has no `builder()`,
            // `toBuilder()` or `…BuilderImpl`: only a subclass builds.
            let concrete = !(is_super && is_abstract);
            if concrete && !bmethod.is_empty() {
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &bmethod,
                    0,
                    DefVariant::StaticMethod,
                    format!("public static {bclass} {bmethod}()"),
                    bvis,
                    attr,
                    header,
                );
            }
            if is_super && ann.flag("toBuilder") {
                for m in ["$fillValuesFrom", "$fillValuesFromInstanceIntoBuilder"] {
                    add(
                        &mut declared,
                        &mut want,
                        &bqn,
                        m,
                        usize::from(m == "$fillValuesFrom")
                            + 2 * usize::from(m != "$fillValuesFrom"),
                        DefVariant::StaticMethod,
                        format!("private static void {m}()"),
                        cgg_core::Vis::Private,
                        attr,
                        header,
                    );
                }
            }
            if concrete && ann.flag("toBuilder") {
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    "toBuilder",
                    0,
                    DefVariant::InherentMethod,
                    format!("public {bclass} toBuilder()"),
                    bvis,
                    attr,
                    header,
                );
            }
            let prefix = ann.string("setterPrefix").unwrap_or_default();
            let setter = |p: &str| {
                if prefix.is_empty() {
                    p.to_string()
                } else {
                    format!("{prefix}{}", cap(p))
                }
            };
            for (pname, pty, singular) in &props {
                let near = fields
                    .iter()
                    .find(|f| &f.name == pname)
                    .map_or(header, |f| f.range);
                if let Some(s) = singular {
                    let one = s
                        .string("value")
                        .or_else(|| depluralize(pname))
                        .unwrap_or_else(|| pname.clone());
                    let map = pty.contains("Map<");
                    add(
                        &mut declared,
                        &mut want,
                        &bqn,
                        &setter(&one),
                        if map { 2 } else { 1 },
                        DefVariant::InherentMethod,
                        format!("public {bclass} {}()", setter(&one)),
                        cgg_core::Vis::Public,
                        attr,
                        near,
                    );
                    add(
                        &mut declared,
                        &mut want,
                        &bqn,
                        &format!("clear{}", cap(pname)),
                        0,
                        DefVariant::InherentMethod,
                        format!("public {bclass} clear{}()", cap(pname)),
                        cgg_core::Vis::Public,
                        attr,
                        near,
                    );
                }
                add(
                    &mut declared,
                    &mut want,
                    &bqn,
                    &setter(pname),
                    1,
                    DefVariant::InherentMethod,
                    format!("public {bclass} {}({pty} {pname})", setter(pname)),
                    cgg_core::Vis::Public,
                    attr,
                    near,
                );
            }
            for f in fields.iter().filter(|f| f.ann("Builder.Default").is_some()) {
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    &format!("$default${}", f.name),
                    0,
                    DefVariant::StaticMethod,
                    format!("private static {} $default${}()", f.ty, f.name),
                    cgg_core::Vis::Private,
                    attr,
                    f.range,
                );
            }
            let build = ann
                .string("buildMethodName")
                .unwrap_or_else(|| "build".into());
            add(
                &mut declared,
                &mut want,
                &bqn,
                &build,
                0,
                DefVariant::InherentMethod,
                format!("public {built} {build}()"),
                cgg_core::Vis::Public,
                attr,
                header,
            );
            add(
                &mut declared,
                &mut want,
                &bqn,
                "toString",
                0,
                DefVariant::InherentMethod,
                "public String toString()".into(),
                cgg_core::Vis::Public,
                attr,
                header,
            );
            if is_super {
                add(
                    &mut declared,
                    &mut want,
                    &bqn,
                    "self",
                    0,
                    DefVariant::InherentMethod,
                    format!("protected abstract {bclass} self()"),
                    cgg_core::Vis::Protected,
                    attr,
                    header,
                );
                let impl_qn = format!("{qn}.{bclass}Impl");
                if concrete {
                    add(
                        &mut declared,
                        &mut want,
                        &impl_qn,
                        &format!("{bclass}Impl"),
                        0,
                        DefVariant::Constructor,
                        format!("private {bclass}Impl()"),
                        cgg_core::Vis::Private,
                        attr,
                        header,
                    );
                    for (m, sig) in [
                        ("self", format!("protected {bclass}Impl self()")),
                        ("build", format!("public {built} build()")),
                    ] {
                        add(
                            &mut declared,
                            &mut want,
                            &impl_qn,
                            m,
                            0,
                            DefVariant::InherentMethod,
                            sig,
                            cgg_core::Vis::Public,
                            attr,
                            header,
                        );
                    }
                }
                add(
                    &mut declared,
                    &mut want,
                    qn,
                    name,
                    1,
                    DefVariant::Constructor,
                    format!("protected {name}({bclass} b)"),
                    cgg_core::Vis::Protected,
                    attr,
                    header,
                );
            } else {
                add(
                    &mut declared,
                    &mut want,
                    &bqn,
                    &bclass,
                    0,
                    DefVariant::Constructor,
                    format!("{bclass}()"),
                    cgg_core::Vis::Internal,
                    attr,
                    header,
                );
            }
        }

        // Emit in a stable order, one definition per (owner, name, arity).
        let mut seen = BTreeSet::new();
        for m in want {
            if seen.insert((m.owner.clone(), m.name.clone(), m.sig.clone())) {
                self.emit(m, body_r);
            }
        }
    }
}

/// Lombok's `@Singular` name for a plural collection name: `items` ->
/// `item`, `entries` -> `entry`, `boxes` -> `box`. `None` when the name
/// does not end in a plural form Lombok recognises.
fn depluralize(plural: &str) -> Option<String> {
    // Irregular forms Lombok's table carries, matched on the word's end.
    for (from, to) in [
        ("children", "child"),
        ("people", "person"),
        ("men", "man"),
        ("geese", "goose"),
        ("mice", "mouse"),
        ("feet", "foot"),
        ("teeth", "tooth"),
        ("indices", "index"),
        ("vertices", "vertex"),
        ("matrices", "matrix"),
        ("quizzes", "quiz"),
        ("ves", "f"),
    ] {
        if let Some(stem) = plural.strip_suffix(from) {
            return Some(format!("{stem}{to}"));
        }
        let upper = format!("{}{}", from[..1].to_uppercase(), &from[1..]);
        if let Some(stem) = plural.strip_suffix(upper.as_str()) {
            return Some(format!("{stem}{}{}", to[..1].to_uppercase(), &to[1..]));
        }
    }
    for (from, to) in [
        ("ies", "y"),
        ("xes", "x"),
        ("ches", "ch"),
        ("shes", "sh"),
        ("sses", "ss"),
        ("s", ""),
    ] {
        if let Some(stem) = plural.strip_suffix(from)
            && !stem.is_empty()
            && !plural.ends_with("ss")
        {
            return Some(format!("{stem}{to}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs(src: &str) -> Vec<DefRecord> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let mut facts = FileFacts::new(
            cgg_core::FileId::new(0),
            std::path::PathBuf::from("X.java"),
            "java",
        );
        synthesize(
            tree.root_node(),
            src.as_bytes(),
            &mut facts,
            &crate::lombok::LombokConfig::default(),
        );
        facts.definitions
    }

    fn names(src: &str) -> Vec<String> {
        let mut v: Vec<String> =
            defs(src).into_iter().map(|d| d.qualified_name).collect();
        v.sort();
        v
    }

    #[test]
    fn data_generates_accessors_constructor_and_object_methods() {
        let n = names(
            "package p;\nimport lombok.Data;\n@Data class D {\n  final int x;\n  String name;\n  boolean active;\n  static int S;\n}\n",
        );
        assert_eq!(
            n,
            [
                "p.D.D",
                "p.D.canEqual",
                "p.D.equals",
                "p.D.getName",
                "p.D.getX",
                "p.D.hashCode",
                "p.D.isActive",
                "p.D.setActive",
                "p.D.setName",
                "p.D.toString",
            ]
        );
    }

    #[test]
    fn a_non_lombok_value_annotation_generates_nothing() {
        let n = names(
            "import org.springframework.beans.factory.annotation.Value;\n\
             class C { @Value(\"${x}\") String x; }\n",
        );
        assert!(n.is_empty(), "{n:?}");
        assert!(names("class C { @Data int x; }").is_empty());
    }

    #[test]
    fn explicit_members_are_not_generated_twice() {
        let n = names(
            "import lombok.*;\n@Getter @Setter class C {\n  int x;\n  public int getX() { return 1; }\n}\n",
        );
        assert_eq!(n, ["C.setX"]);
    }

    #[test]
    fn builder_and_wither_and_fluent_accessors() {
        let n = names(
            "import lombok.*;\nimport lombok.experimental.Accessors;\n\
             @Builder(toBuilder = true) class B {\n  private final int done = 1;\n  private int yes;\n  @Singular private java.util.List<String> items;\n}\n\
             @Accessors(fluent = true) @Getter class F { int size; }\n\
             class W { @With final int a; W(int a) { this.a = a; } }\n",
        );
        for want in [
            "B.builder",
            "B.toBuilder",
            "B.BBuilder.yes",
            "B.BBuilder.item",
            "B.BBuilder.items",
            "B.BBuilder.clearItems",
            "B.BBuilder.build",
            "B.B",
            "F.size",
            "W.withA",
        ] {
            assert!(n.iter().any(|x| x == want), "{want} missing from {n:?}");
        }
        assert!(!n.iter().any(|x| x == "B.BBuilder.done"), "{n:?}");
    }

    #[test]
    fn record_components_get_accessors_and_a_canonical_constructor() {
        let n = names("record P(int x, String y) { public String y() { return y; } }\n");
        assert_eq!(n, ["P.P", "P.equals", "P.hashCode", "P.toString", "P.x"]);
    }

    #[test]
    fn spans_are_zero_width_and_unique() {
        let d = defs("import lombok.Data;\n@Data class D { int a; int b; }\n");
        let mut starts: Vec<u32> = d.iter().map(|x| x.start_byte).collect();
        assert!(d.iter().all(|x| x.start_byte == x.end_byte));
        starts.sort();
        starts.dedup();
        assert_eq!(starts.len(), d.len());
        assert!(d.iter().all(|x| x.attributes[0].starts_with("derive:")));
    }
}
