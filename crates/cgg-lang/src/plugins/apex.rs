//! Salesforce Apex (`.cls`, `.trigger`), through the Java walker.
//!
//! Apex's grammar (tree-sitter-sfapex) has Java's shape: classes,
//! interfaces, enums, methods, constructors, `method_invocation`,
//! `object_creation_expression`, annotations under `modifiers`. The one
//! structural difference, each modifier keyword wrapped in a `modifier`
//! node, the shared walker reads through. On top of Java it records:
//!
//! - a `trigger T on Obj (before insert, …)` as a callable `T` carrying
//!   `trigger:Obj(before insert, …)`, which the platform runs on the
//!   object's data events;
//! - `webservice` (a modifier) as an attribute;
//! - `testMethod` (a modifier) likewise;
//! - a property accessor with a body as a callable `A.size.get`;
//! - the enclosing class's sharing mode on every member, `sharing:with`,
//!   `sharing:without`, `sharing:inherited` or `sharing:unspecified`: the
//!   method's authorization context.
//!
//! SOQL and SOSL queries are expressions the walker passes by. Apex is
//! case-insensitive: once every file is read, [`settle_case`] rewrites the
//! names the files use to the spelling that declares them. What each call
//! reaches is settled by the declared types ([`cgg_core::apex::ApexFacts`],
//! `cgg_resolve::apex_types`).

use crate::LanguagePlugin;
use cgg_core::{FileFacts, ids::FileId};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::Tree;

#[derive(Debug)]
pub struct ApexPlugin;

impl LanguagePlugin for ApexPlugin {
    fn id(&self) -> &'static str {
        "apex"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".cls", ".trigger"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            unreachable: true,
            visibility: true,
            attributes: true,
            impls: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_sfapex::apex::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts =
            super::java::extract_java_like("apex", ctx, file, path, tree, source);
        facts.apex = Some(Box::new(super::apex_facts::read(tree, source)));
        if ctx.deadcode_signals {
            facts.property_uses = super::apex_facts::property_uses(tree, source);
        }
        facts
    }
}

/// The spellings a set of declarations gives each name, by the name in
/// lower case.
#[derive(Default)]
struct Spellings(HashMap<String, Vec<String>>);

impl Spellings {
    fn declare(&mut self, name: &str) {
        let of = self.0.entry(name.to_ascii_lowercase()).or_default();
        if !of.iter().any(|s| s == name) {
            of.push(name.to_string());
        }
    }

    /// The declared spelling of `name`; as written where a declaration has
    /// it, or where several spell it differently.
    fn of(&self, name: &str) -> Option<&str> {
        match self.0.get(&name.to_ascii_lowercase())?.as_slice() {
            [one] => Some(one),
            several => several.iter().find(|s| *s == name).map(String::as_str),
        }
    }

    /// The first spelling declared.
    fn first(&self, name: &str) -> Option<&str> {
        self.0
            .get(&name.to_ascii_lowercase())?
            .first()
            .map(String::as_str)
    }
}

/// Rewrites the class, method and variable names of the Apex files to the
/// spelling of their declarations, so that `UTIL.FMT()` reads as the
/// `Util.fmt()` it calls.
pub fn settle_case(facts: &mut [&mut FileFacts]) {
    let mut types = Spellings::default();
    let mut methods = Spellings::default();
    let mut fields = Spellings::default();
    for f in facts.iter() {
        for c in &f.classes {
            types.declare(c.class_qn.rsplit('.').next().unwrap_or(&c.class_qn));
        }
        for d in &f.definitions {
            methods.declare(&d.simple_name);
        }
        for t in &f.field_types {
            fields.declare(&t.field);
        }
    }
    for f in facts.iter_mut() {
        let mut own_fields = Spellings::default();
        for t in &f.field_types {
            own_fields.declare(&t.field);
        }
        // Where each local is in scope, by its name in lower case: outside,
        // `Util` is the class, whatever parameter another method calls
        // `util`.
        let mut locals: HashMap<String, Vec<(u32, u32, String)>> = HashMap::new();
        for l in &f.locals {
            locals
                .entry(l.name.to_ascii_lowercase())
                .or_default()
                .push((l.start_byte.min(l.decl_byte), l.end_byte, l.name.clone()));
        }
        let names = Names {
            types: &types,
            methods: &methods,
            fields: &fields,
            own_fields: &own_fields,
            locals: &locals,
        };
        for t in &mut f.field_types {
            t.type_name = names.expression(&t.type_name, 0, true);
        }
        for t in &mut f.local_types {
            t.type_name = names.expression(&t.type_name, t.scope_byte, true);
        }
        for d in &mut f.definitions {
            for b in &mut d.base_types {
                *b = names.expression(b, 0, true);
            }
        }
        for c in &mut f.classes {
            for b in &mut c.base_types {
                *b = names.expression(b, 0, true);
            }
        }
        for r in &mut f.references {
            r.receiver_hint =
                names.expression(&r.receiver_hint, r.site_byte, r.typed_receiver);
            r.name = match r.name.rsplit_once('.') {
                // `new Outer.Inner()`.
                Some(_) => names.expression(&r.name, r.site_byte, true),
                None => methods
                    .of(&r.name)
                    .or_else(|| types.of(&r.name))
                    .unwrap_or(&r.name)
                    .to_string(),
            };
        }
    }
}

struct Names<'a> {
    types: &'a Spellings,
    methods: &'a Spellings,
    fields: &'a Spellings,
    /// The fields the file itself declares.
    own_fields: &'a Spellings,
    /// The file's parameters and locals: scope and declared spelling.
    locals: &'a HashMap<String, Vec<(u32, u32, String)>>,
}

impl Names<'_> {
    /// The innermost local or parameter in scope at `at`.
    fn local(&self, lower: &str, at: u32) -> Option<String> {
        self.locals
            .get(lower)?
            .iter()
            .filter(|(start, end, _)| *start <= at && at < *end)
            .max_by_key(|(start, _, _)| *start)
            .map(|(_, _, name)| name.clone())
    }

    fn field(&self, word: &str) -> Option<String> {
        self.own_fields
            .first(word)
            .or_else(|| self.fields.of(word))
            .map(str::to_string)
    }

    /// `text`, written at the byte `at`, with each identifier in its
    /// declared spelling; `is_type` where a type is written and no variable
    /// can be.
    fn expression(&self, text: &str, at: u32, is_type: bool) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        // What precedes the identifier.
        let (mut member, mut constructed, mut of_type) = (false, false, false);
        while let Some(c) = rest.chars().next() {
            if c == '\'' {
                let end = rest[1..].find('\'').map_or(rest.len(), |e| e + 2);
                out.push_str(&rest[..end]);
                rest = &rest[end..];
                continue;
            }
            if !(c.is_alphabetic() || c == '_') {
                member = c == '.' || member && (c.is_whitespace() || c == '?');
                constructed &= c == '.' || c.is_whitespace();
                out.push(c);
                rest = &rest[c.len_utf8()..];
                continue;
            }
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            let word = &rest[..end];
            rest = &rest[end..];
            let called = rest.trim_start().starts_with('(');
            let lower = word.to_ascii_lowercase();
            if !member && matches!(lower.as_str(), "this" | "super" | "new") {
                out.push_str(&lower);
                (constructed, of_type) = (lower == "new", false);
                continue;
            }
            let ty = self.types.of(word).map(str::to_string);
            let (spelled, names_type) = if is_type || constructed {
                (ty, true)
            } else if called {
                (self.methods.of(word).map(str::to_string), false)
            } else if member && of_type {
                let names_type = ty.is_some();
                (ty.or_else(|| self.field(word)), names_type)
            } else if member {
                (self.field(word), false)
            } else {
                let variable = self
                    .local(&lower, at)
                    .or_else(|| self.own_fields.first(word).map(str::to_string));
                match variable {
                    Some(v) => (Some(v), false),
                    None => {
                        let names_type = ty.is_some();
                        let field = self.fields.of(word).map(str::to_string);
                        (ty.or(field), names_type)
                    }
                }
            };
            out.push_str(spelled.as_deref().unwrap_or(word));
            (member, of_type) = (false, names_type);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(src: &str) -> FileFacts {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&ApexPlugin.ts_language()).unwrap();
        let tree = p.parse(src, None).unwrap();
        ApexPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            Path::new("a.cls"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn names_take_the_spelling_that_declares_them() {
        let mut a = extract(
            "public class Util { public static void fmt() {} class Part {} void getId() {} }",
        );
        let mut b = extract(
            "class B extends UTIL { Util Tool; void getID() {} void m(Util kit) {\n\
             \x20 UTIL.FMT(); KIT.fmt(); new Util().fmt(); TOOL.fmt(); NEW util.PART().go(); this.tool.FMT(); GETID(); getid(); } }",
        );
        // `util` is a parameter for the first call only.
        let first = b.references.iter().find(|r| r.receiver_hint == "UTIL");
        let site = first.unwrap().site_byte;
        b.locals = vec![
            cgg_core::LocalBinding {
                name: "util".into(),
                start_byte: site - 5,
                end_byte: site + 5,
                ..Default::default()
            },
            cgg_core::LocalBinding {
                name: "kit".into(),
                start_byte: 0,
                end_byte: u32::MAX,
                ..Default::default()
            },
        ];
        settle_case(&mut [&mut a, &mut b]);
        assert_eq!(b.classes[0].base_types, ["Util"]);
        let calls: Vec<(&str, &str)> = b
            .references
            .iter()
            .map(|r| (r.receiver_hint.as_str(), r.name.as_str()))
            .collect();
        // A parameter named like the class is the parameter.
        assert!(calls.contains(&("util", "fmt")), "{calls:?}");
        assert!(calls.contains(&("kit", "fmt")), "{calls:?}");
        assert!(calls.contains(&("Util", "fmt")), "{calls:?}");
        assert!(calls.contains(&("Tool", "fmt")), "{calls:?}");
        assert!(calls.contains(&("this.Tool", "fmt")), "{calls:?}");
        // Two declarations spell it differently: as written.
        assert!(calls.contains(&("", "GETID")), "{calls:?}");
    }

    #[test]
    fn visibility_of_apex_members() {
        let f = extract(
            "global class A { global void g() {} webservice static void w() {} void p() {} public void u() {} interface I { void i(); } }",
        );
        let vis = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap()
                .vis
        };
        use cgg_core::Vis::*;
        assert_eq!(
            [vis("g"), vis("w"), vis("p"), vis("u"), vis("i")],
            [Public, Public, Private, Public, Public]
        );
    }

    #[test]
    fn classes_triggers_annotations_and_sharing() {
        let f = extract(
            "@RestResource(urlMapping='/x/*')\nglobal with sharing class Svc extends Base implements Queueable {\n\
             \x20 @AuraEnabled(cacheable=true)\n  public static List<Contact> getList(String q) {\n\
             \x20   List<Contact> cs = [SELECT Id FROM Contact WHERE Name = :q];\n    Helper.run(cs);\n    return cs;\n  }\n\
             \x20 webservice static void ws() { new Other().go(); }\n  public void execute(QueueableContext c) {}\n}\n",
        );
        let get = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Svc.getList")
            .unwrap();
        assert!(
            get.attributes.iter().any(|a| a.starts_with("@AuraEnabled")),
            "{:?}",
            get.attributes
        );
        assert!(
            get.attributes.iter().any(|a| a == "sharing:with"),
            "{:?}",
            get.attributes
        );
        assert_eq!(get.variant, cgg_core::DefVariant::StaticMethod);
        let ws = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Svc.ws")
            .unwrap();
        assert!(
            ws.attributes.iter().any(|a| a == "webservice"),
            "{:?}",
            ws.attributes
        );
        let exec = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Svc.execute")
            .unwrap();
        assert!(
            exec.base_types.iter().any(|b| b == "Queueable"),
            "{:?}",
            exec.base_types
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "run" && r.receiver_hint == "Helper")
        );
        assert!(f.references.iter().any(|r| r.name == "go"));

        let t = extract(
            "trigger AccountTrigger on Account (before insert, after update) {\n  new AccountHandler().run();\n}\n",
        );
        let trig = t
            .definitions
            .iter()
            .find(|d| d.qualified_name == "AccountTrigger")
            .unwrap();
        assert!(
            trig.attributes
                .iter()
                .any(|a| a == "trigger:Account(before insert, after update)"),
            "{:?}",
            trig.attributes
        );
    }
}
