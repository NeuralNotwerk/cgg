//! TypeScript plugin — callable extraction.
//!
//! Reuses the JavaScript walker since tree-sitter-typescript produces
//! the same node kinds for callables, imports, and call expressions
//! (it just adds type annotations which the walker ignores).

use std::path::Path;

use cgg_core::{FileFacts, ids::FileId};
use tree_sitter::Tree;

use super::javascript::JsWalker;
use crate::LanguagePlugin;

#[derive(Debug)]
pub struct TypeScriptPlugin;

impl LanguagePlugin for TypeScriptPlugin {
    fn id(&self) -> &'static str {
        "typescript"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".ts", ".tsx", ".mts", ".cts"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["ts-node", "tsx", "deno", "bun"]
    }
    /// The TypeScript plugin reuses `JsWalker` wholesale, so it produces
    /// exactly the signals the JavaScript plugin does. Declaring the
    /// default here would tell the dead-code capability table that cgg
    /// never looked for TypeScript decorators — the difference between a
    /// finding and a guess, and wrong in the direction that hides a gap.
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            unreachable: true,
            dyn_uses: true,
            attributes: true,
            impls: true,
            value_refs: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    }

    /// `.ts` / `.mts` / `.cts` files are parsed with the TypeScript
    /// grammar, `.tsx` (and anything else) with the TSX one. The two
    /// disagree on `<`: in a `.ts` file `<Foo>x` is a type assertion and
    /// `<T>(x: T) => x` a generic arrow function, and the TSX grammar
    /// reads both as an unclosed JSX element, turning the rest of the
    /// file into one error node whose calls were never recorded.
    fn ts_language_for(&self, path: &Path) -> tree_sitter::Language {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if matches!(ext, "ts" | "mts" | "cts") {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        } else {
            self.ts_language()
        }
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "typescript");
        let manifest = super::manifest::js_module_manifest(path, ctx.tree_files());
        facts.packages = manifest.names;
        let own_package = manifest.own;
        let exported_as = manifest.exported_as;
        let grammar = crate::Grammar::new(&tree.language());
        let mut w = JsWalker::new(
            super::javascript::value_position_ctx(ctx, source),
            source,
            &grammar,
            &mut facts,
        );
        w.walk(tree.root_node());
        let assigned = std::mem::take(&mut w.assigned_requires);
        let mut built = std::mem::take(&mut w.built_fields);
        let js = std::mem::take(&mut w.names).finish(tree.root_node(), source, w.facts);
        let mut out = facts;
        super::javascript::scope_assigned_requires(&mut out, &assigned, tree, source);
        out.js = js;
        super::javascript::push_package_name(&mut out, own_package, exported_as);
        super::javascript::mark_default_exports(&mut out, tree.root_node(), source);
        mark_module_augmentations(&mut out, tree.root_node(), source);
        out.ts_scopes = super::ts_namespaces::scopes(tree.root_node(), source);
        super::ts_namespaces::hiding(tree.root_node(), source, &grammar, &mut out);
        super::ts_namespaces::keep_own_value_reads(&mut out);
        super::vuex::collect(tree.root_node(), source, &mut out);
        // A minified file writes no types.
        if crate::longest_line_bytes(source) <= crate::MINIFIED_LINE_BYTES {
            out.typescript = crate::ts_values::collect(tree, source).map(Box::new);
        }
        built.extend(super::js_fields::built_by_functions(
            tree.root_node(),
            source,
        ));
        super::javascript::settle_built_fields(&mut out, built);
        super::javascript::note_stored(&mut out, tree.root_node(), source, &grammar);
        // Angular: injector-constructed classes, and the members their
        // templates call.
        super::angular::collect(tree, source, path, ctx.tree_files(), &mut out);
        // Same passes the JavaScript plugin runs. They were missing
        // here, which meant TypeScript silently produced none of the
        // dead-code signals its `signals()` manifest now declares.
        if ctx.deadcode_signals {
            out.unreachable =
                super::cfg::unreachable_after_terminator(tree, &super::cfg::JS);
            out.dyn_uses = super::dynuse::extract(tree, source, "typescript");
            out.property_uses = super::js_properties::collect(tree, source);
        }
        out
    }
}

/// Attribute on a member declared inside a module augmentation
/// (`declare module 'lib' { interface Router { mountAll(): void } }`):
/// `ts-augments:<specifier>`. A receiver typed with `lib`'s `Router`
/// reaches it, while every other member of `Router` stays `lib`'s.
pub const TS_AUGMENTS_ATTR: &str = "ts-augments:";

/// Marks the definitions inside each `declare module '<specifier>'`
/// block (top level, or inside a module's own statements) with
/// [`TS_AUGMENTS_ATTR`].
fn mark_module_augmentations(
    facts: &mut FileFacts,
    root: tree_sitter::Node,
    source: &[u8],
) {
    let mut spans: Vec<(u32, u32, String)> = Vec::new();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        let decl = if stmt.kind() == "export_statement" {
            stmt.named_child(0)
        } else {
            Some(stmt)
        };
        let Some(decl) = decl.filter(|d| d.kind() == "ambient_declaration") else {
            continue;
        };
        let mut dc = decl.walk();
        for m in decl.named_children(&mut dc) {
            if m.kind() != "module" {
                continue;
            }
            let Some(name) = m
                .child_by_field_name("name")
                .filter(|n| n.kind() == "string")
            else {
                continue;
            };
            let spec = name
                .utf8_text(source)
                .unwrap_or("")
                .trim_matches(|c| c == '\'' || c == '"' || c == '`')
                .to_string();
            if spec.is_empty() {
                continue;
            }
            spans.push((m.start_byte() as u32, m.end_byte() as u32, spec));
        }
    }
    if spans.is_empty() {
        return;
    }
    for d in &mut facts.definitions {
        if let Some((_, _, spec)) = spans
            .iter()
            .find(|(s, e, _)| *s <= d.start_byte && d.start_byte < *e)
        {
            d.attributes.push(format!("{TS_AUGMENTS_ATTR}{spec}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::{DefVariant, ids::FileId};
    use std::path::PathBuf;
    use tree_sitter::Parser;

    /// Members declared in `declare module 'x' { … }` carry
    /// `ts-augments:x`; others, and a `declare global` block, do not.
    #[test]
    fn module_augmentation_members_are_marked() {
        let f = extract(
            "import { Router } from 'lib';\ndeclare module 'lib' {\n  interface Router {\n    mountAll(p: string): void;\n  }\n}\ndeclare global {\n  interface Window {\n    boot(): void;\n  }\n}\nexport class Own {\n  run() {}\n}\n",
        );
        let marked = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted: {:?}", f.definitions))
                .attributes
                .iter()
                .any(|a| a == "ts-augments:lib")
        };
        assert!(marked("mountAll"));
        assert!(!marked("run"));
        assert!(f.definitions.iter().all(|d| d.simple_name == "mountAll"
            || !d.attributes.iter().any(|a| a.starts_with(TS_AUGMENTS_ATTR))));
    }

    // WS20 gap 5: the `override` marker is recorded so dead-code can
    // cap an override of an out-of-tree base at medium.
    #[test]
    fn override_modifier_is_recorded() {
        let f = extract(
            "class A extends Ext {\n  override hook() { return 1; }\n  plain() { return 2; }\n}\n",
        );
        let marked = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted"))
                .attributes
                .iter()
                .any(|a| a == "override")
        };
        assert!(marked("hook"));
        assert!(!marked("plain"));
    }

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_typescript::LANGUAGE_TSX.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        TypeScriptPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.ts"),
            &tree,
            src.as_bytes(),
        )
    }

    /// A `.ts` file is parsed with the TypeScript grammar: `<Foo>o` is a
    /// type assertion there, where the TSX grammar opened a JSX element
    /// and lost every later call. A `.tsx` file keeps the TSX grammar.
    #[test]
    fn ts_files_use_the_typescript_grammar() {
        let src = "function r(o: any) {\n  (<Foo>o).m();\n  later();\n}\n";
        let path = PathBuf::from("/tmp/__cgg_test__/x.ts");
        let mut p = Parser::new();
        p.set_language(&TypeScriptPlugin.ts_language_for(&path))
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        assert!(!tree.root_node().has_error());
        let f = TypeScriptPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &path,
            &tree,
            src.as_bytes(),
        );
        let m = f.references.iter().find(|r| r.name == "m").unwrap();
        assert_eq!((m.receiver_hint.as_str(), m.typed_receiver), ("Foo", true));
        assert!(f.references.iter().any(|r| r.name == "later"));
        let tsx = PathBuf::from("/tmp/__cgg_test__/x.tsx");
        let mut p = Parser::new();
        p.set_language(&TypeScriptPlugin.ts_language_for(&tsx))
            .unwrap();
        assert!(
            !p.parse("const a = <div/>;\n", None)
                .unwrap()
                .root_node()
                .has_error()
        );
    }

    /// `import x = require('./m')` binds `x` to the module, like a
    /// CommonJS `const x = require('./m')` (FINDINGS A4).
    #[test]
    fn import_equals_require_binds_the_module() {
        let f = extract("import x = require('./cjs');\nx.run();\n");
        let imp: Vec<(&str, &str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(imp, vec![("import", "./cjs", "x")]);
    }

    /// `export = value` is CommonJS `module.exports = value`: a name, a
    /// required module, or a value cgg cannot read (FINDINGS R12).
    #[test]
    fn export_assignment_is_the_default_export() {
        let records = |src: &str| -> Vec<(String, String, String)> {
            extract(src)
                .imports
                .iter()
                .filter(|i| i.kind == "local-export" || i.kind == "re-export")
                .map(|i| (i.kind.clone(), i.path.clone(), i.alias.clone()))
                .collect()
        };
        let own =
            |k: &str, p: &str, a: &str| (k.to_string(), p.to_string(), a.to_string());
        assert_eq!(
            records("function load() {}\nexport = load;\n"),
            vec![own("local-export", "", "load as default")]
        );
        assert_eq!(
            records("export = require('./impl');\n"),
            vec![own("re-export", "./impl", "*, default")]
        );
        assert_eq!(
            records("import { make } from './m';\nexport = make();\n"),
            vec![own("local-export", "", "<value> as default")]
        );
    }

    #[test]
    fn typed_function_declaration() {
        let src = "function greet(name: string): void {}\nasync function fetch(): Promise<void> {}\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"greet"), "got: {names:?}");
        assert!(names.contains(&"fetch"), "got: {names:?}");
    }

    #[test]
    fn typed_arrow_function() {
        let src = "const add = (a: number, b: number): number => a + b;\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(|d| d.simple_name == "add"));
    }

    #[test]
    fn class_with_types() {
        let src = r#"
class Service {
    private name: string;
    constructor(name: string) { this.name = name; }
    run(): void {}
    static create(): Service { return new Service(""); }
}
"#;
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.variant))
            .collect();
        assert_eq!(by["constructor"], DefVariant::Constructor);
        assert_eq!(by["run"], DefVariant::InherentMethod);
        assert_eq!(by["create"], DefVariant::StaticMethod);
    }

    #[test]
    fn class_member_visibility_is_read_from_the_grammar() {
        // FINDINGS C5: TypeScript recorded no visibility at all.
        use cgg_core::Vis;
        let src = r#"
export class Service {
  constructor(private readonly name: string) {}
  private hidden(): void {}
  protected hook(): void {}
  public shown(): void {}
  plain(): void {}
  #hard(): void {}
  @Decorated("public")
  private decorated(): void {}
  private static make(): void {}
  private get value(): string { return ""; }
}
class Singleton { private constructor() {} }
"#;
        let f = extract(src);
        let vis = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .unwrap_or_else(|| panic!("{qn} not extracted"))
                .vis
        };
        assert_eq!(vis("Service.hidden"), Vis::Private);
        assert_eq!(vis("Service.hook"), Vis::Protected);
        assert_eq!(vis("Service.shown"), Vis::Public);
        // No modifier: public, the language default for class members.
        assert_eq!(vis("Service.plain"), Vis::Public);
        // ECMAScript private name.
        assert_eq!(vis("Service.#hard"), Vis::Private);
        // A decorator argument is not a modifier.
        assert_eq!(vis("Service.decorated"), Vis::Private);
        assert_eq!(vis("Service.make"), Vis::Private);
        assert_eq!(vis("Service.value"), Vis::Private);
        // A parameter property's `private` belongs to the field, not to
        // the constructor.
        assert_eq!(vis("Service.constructor"), Vis::Public);
        assert_eq!(vis("Singleton.constructor"), Vis::Private);
        // The native token stays empty, so the capability table does not
        // read class members as module-level visibility support.
        assert!(f.definitions.iter().all(|d| d.visibility.is_empty()));
    }

    #[test]
    fn functions_and_object_methods_have_no_visibility() {
        // Near-miss: module-level visibility (`export`) is not modelled,
        // and an object literal's method has none of its own.
        let src = "export function f(): void {}\nfunction g(): void {}\nconst h = (): void => {};\nconst o = { m(): void {} };\n";
        let f = extract(src);
        for name in ["f", "g", "h", "m"] {
            let d = f
                .definitions
                .iter()
                .find(|d| d.simple_name == name)
                .unwrap_or_else(|| panic!("{name} not extracted"));
            assert_eq!(d.vis, cgg_core::Vis::Unknown, "{name}");
        }
    }

    #[test]
    fn import_from_captured() {
        let src =
            "import { helper } from './utils';\nimport type { Config } from './types';\n";
        let f = extract(src);
        // type-only imports are still import_statement nodes.
        assert!(f.imports.iter().any(|i| i.path == "./utils"));
    }

    #[test]
    fn call_expressions() {
        let src = "function f() { greet('x'); obj.run(); }\n";
        let f = extract(src);
        assert!(f.references.iter().any(|r| r.name == "greet"));
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "run" && r.receiver_hint == "obj")
        );
    }

    #[test]
    fn interface_and_abstract_members_are_bodiless_declarations() {
        let f = extract(
            "interface Shape extends Base { area(): number; size: number; }\nabstract class A extends B implements Shape, L<X> { abstract render(): void; draw() { this.render(); } }\ntype T = { z(): void };\n",
        );
        let get = |qn: &str| f.definitions.iter().find(|d| d.qualified_name == qn);
        let area = get("Shape.area").expect("interface member");
        assert_eq!(area.variant, DefVariant::TraitMethod);
        assert!(area.attributes.iter().any(|a| a == "abstract"));
        assert_eq!(area.base_types, vec!["Base"]);
        assert!(get("A.render").is_some(), "abstract member");
        // The abstract class owns its concrete members too.
        let draw = get("A.draw").expect("abstract class scope");
        assert_eq!(draw.base_types, vec!["B", "Shape", "L<X>"]);
        // An object type's member belongs to no class; a property is not
        // a method.
        assert!(f.definitions.iter().all(|d| d.simple_name != "z"));
        assert!(f.definitions.iter().all(|d| d.simple_name != "size"));
    }

    // WS22 gap 8: a TypeScript class field holding a function is a
    // method, with its accessibility read.
    #[test]
    fn class_field_functions_are_methods() {
        let f = extract(
            "class C {\n  private save = (x: number): void => {};\n  count: number = 0;\n}\n",
        );
        let save = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "C.save")
            .expect("C.save");
        assert_eq!(save.vis, cgg_core::Vis::Private);
        assert!(!f.definitions.iter().any(|d| d.qualified_name == "C.count"));
    }
}
