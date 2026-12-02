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
//! - the enclosing class's sharing mode on every member, `sharing:with`,
//!   `sharing:without`, `sharing:inherited` or `sharing:unspecified`: the
//!   method's authorization context.
//!
//! SOQL and SOSL queries are expressions the walker passes by; Apex is
//! case-insensitive, and names are matched as written.

use crate::LanguagePlugin;
use cgg_core::{FileFacts, ids::FileId};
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
        super::java::extract_java_like("apex", ctx, file, path, tree, source)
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
