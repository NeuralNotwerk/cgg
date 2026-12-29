//! Core data model for `cgg`.
//!
//! This crate defines the internal representation (IR) that every stage
//! of the pipeline manipulates:
//!
//! * [`Graph`] — callables, files, edges, unresolved calls, and metrics.
//! * [`CallableNode`] / [`FileRecord`] — audit-grade nodes and file
//!   provenance.
//! * [`CallEdge`] — edges tagged with `confidence`, `via`, and the
//!   `resolver` id that produced them.
//! * [`audit`] — per-file and run-level audit records.
//!
//! The IR is deliberately formatter-agnostic: every output shape
//! (mermaid, json, dot, graphml) is a thin transform over [`Graph`].

#![deny(missing_debug_implementations)]
#![warn(unreachable_pub)]

pub mod annotation;
pub mod apex;
pub mod audit;
pub mod cpu;
pub mod csharp;
pub mod deadcode;
pub mod deadline;
pub mod elements;
pub mod external;
pub mod externals;
pub mod facts;
pub mod fortran;
pub mod frameworks;
pub mod graph;
pub mod idl;
pub mod ids;
pub mod java;
pub mod kotlin;
pub mod lang_family;
pub mod lean;
pub mod lua;
pub mod nesting;
pub mod nix;
pub mod objc;
pub mod profile;
pub mod py_types;
pub mod ql;
pub mod r_facts;
pub mod rust_types;
pub mod solidity;
pub mod starlark;
pub mod stdlib;
pub mod testfile;
pub mod typescript;
mod verilog;
pub mod version;

pub use annotation::{declared_type, js_array_type};
pub use audit::{
    AuditEvent, AuditFfiRecord, AuditFileRecord, AuditUnresolvedCall, AuditWriter,
    CandidateCounts, FileAuditBuilder, JsonAuditWriter, JsonlAuditWriter,
    ReceiverProvenance, RunAuditBuilder, RunMetrics, SkipReason, UnresolvedReason,
};
pub use deadcode::{
    DEAD_CODE_DISCLAIMER, DEFAULT_MIN_ROOT_COVERAGE_PCT, DeadCodeConfig, DeadCodeFinding,
    DeadCodeReport, DeadCodeSummary, DeadRegion, Evidence, FindingCategory,
    LanguageCapabilityReport, LanguageClass, LanguageSignals, LivenessProof, Polarity,
    ProofHop, RegionRole, RootKind, RootRecord, SignalSupport, SiteRef,
    SuppressedCategory, SuppressionReason,
};
pub use external::{
    ClassifyResult, FileAliases, build_alias_map, build_known_names, classify_external,
    classify_external_with_locals,
};
pub use externals::{
    EXTERNALS_DISCLAIMER, EXTERNALS_SCHEMA, ExternalEvidence, ExternalKind, ExternalUse,
    ExternalUseKind, ExternalsReport, ExternalsSpec, ReceiverBinding,
};
pub use facts::{
    AMBIENT_DECLARATION, ARG_VAR_PREFIX, AccessorUse, AssocCallLocal,
    AttributedContainer, BuiltField, CLOJURE_CLJ_BRANCH, CLOJURE_CLJS_BRANCH,
    CLOJURE_EXCLUDE_KIND, CLOJURE_GEN_CLASS_ATTR, CLOJURE_GEN_CLASS_MAIN_ATTR,
    CLOJURE_LETFN_ATTR, CLOJURE_MULTIMETHOD_ATTR, CLOJURE_PROTOCOL_ATTR,
    CLOJURE_REEXPORT_KIND, CLOJURE_REFER_AS_KIND, CLinkage, CallAssign, ClassDecl,
    ClassFieldDecl, ClosureArg, Construction, CppMacroLine, CppPlace, CppScopeMacro,
    CppTyped, CppUsing, DEFAULT_EXPORT_ATTR, DEREF_SUFFIX, DISABLED_CODE,
    DPI_EXPORT_ATTR, DYN_BEAN_PROPERTY, DYN_MEMBERS_OF, DYN_MODULE_LOADERS,
    DYN_NAME_PATTERN, DefRecord, DefVariant, DynUse, EntryName, ErlangFacts,
    ErlangImport, ExportRecord, FIELD_VALUE_SUFFIX, FORTRAN_PROGRAM_ATTR, FRIEND_ATTR,
    FSHARP_AUTO_OPEN_ATTR, FSHARP_EXTENSION_ATTR, FSHARP_MODULE_ATTR, FSHARP_REC_ATTR,
    FieldType, FieldValue, FileFacts, FnMacro, ForeignDecl, FunctionReturn,
    GENERATED_OWNER_ATTR, GoExpr, GoFacts, GoGeneric, GoHanded, GoHead, GoHeld,
    GoReceiver, GoSlot, GoStep, GoType, GoValue, HASKELL_TYPECLASS_MEMBER_ATTR,
    HDL_INTERFACE_ATTR, HDL_TESTBENCH_ATTR, HELD_OBJECT_ATTR, HandedFunction,
    HandlerFactory, HaskellClass, HaskellExport, HaskellFacts, HaskellImport,
    HaskellTypeItem, HclFacts, HclRef, HeldTarget, INDEXER_NAME, ImportList,
    ImportRecord, InlineModule, JsFacts, JsFunctionForm, JsHanded, JsMember,
    JsMemberValue, JsObject, JsRead, JsStoredParam, JsWrite, JuliaCall, JuliaMethod,
    JuliaModule, JuliaScopes, JuliaType, KeyedObject, LEAN_SYNTAX_ATTR, LUA_KEYED_ATTR,
    LocalBinding, LocalType, MODULE_SCOPE_ATTR, MODULE_SCOPE_DEF_INDEX, MacroAlias,
    MacroInvocation, ManifestDeps, ManifestTarget, MarkupBinding, MemberAlias,
    MemberPtrTake, ModuleType, NESTED_FN_ATTR, NIX_FILE_ATTR, NameMention, NsCall,
    NsHidden, OBJC_SELECTOR_RECEIVER, OPERATOR_USE_CONTEXT, OPTION_PAYLOAD_SUFFIX,
    OcamlArg, OcamlBinding, OcamlBound, OcamlFill, OcamlFillTo, OcamlInterface,
    OcamlLibrary, OcamlModuleExpr, OcamlRead, OcamlSlot, OcamlUnit, OutsideReceiver,
    PARTIAL_DECLARATION, ParamField, PropertyAccessor, PropertyUses, PyFacts,
    QUALIFIER_SLOT, RANDOMIZE_HOOK_ATTR, REASSIGNED_LOCAL, RPackage, RUST_FN_BASE,
    RUST_UNIT_BASE, RefRecord, RubyFacts, RubyIvar, RubyLevel, RubyMethod, RubyMixin,
    RubyType, RustDeclared, RustMade, SQL_TRIGGER_ATTR, STRING_REF_HINT, ScopedType,
    SymbolLookup, TestRole, TsHiding, TsMemberKind, TsScope, TsScopeMember, TypeSpan,
    UnifiedDecl, UnreachableRegion, VALUE_REF_HINT, VHDL_ARCHITECTURE_ATTR,
    VHDL_PROCESS_ATTR, ValueCopy, VhdlAlias, VhdlArg, VhdlBare, VhdlCall, VhdlExpr,
    VhdlFacts, VhdlObject, VhdlParam, VhdlPart, VhdlSite, VhdlSubprogram, VhdlText,
    VhdlType, VhdlTypeDef, VhdlUse, ViewRef, Vis, VuexCall, VuexFacts, VuexOn, ZigSite,
    ZigValue, first_template_arg, is_declaration_file, last_scope_segment,
    looks_like_type_name, template_pointee,
};
pub use fortran::{
    FortranArg, FortranBinding, FortranEntity, FortranFacts, FortranIndex, FortranScope,
    FortranScopeKind, FortranSeg, FortranSite, FortranSiteKind, FortranType,
    FortranTypeRef, FortranUse, FortranValue, FortranVar,
};
pub use frameworks::{
    EntryShape, FRAMEWORK_ENTRY_DISCLAIMER, FRAMEWORK_ENTRY_SENTINEL, FrameworkCoverage,
    FrameworkEntry, FrameworkRule, REACHABILITY_NOT_TAINT, RecognisedFramework,
    SeenFramework, TrustKind, UncoveredLanguage,
};
pub use graph::{
    CallEdge, CallableKind, CallableNode, Confidence, FileRecord, Graph,
    SENTINEL_PARSE_STATUS, SyntheticKind, TOPLEVEL_ATTR, Via,
};
pub use ids::{CallableId, FileId, ResolverId};
pub use lang_family::{language_family, same_family};
pub use lean::{
    LeanDecl, LeanDeclKind, LeanExpr, LeanFacts, LeanHead, LeanOpen, LeanScope, LeanSite,
    LeanType, LeanUse,
};
pub use lua::{LuaCall, LuaExpr, LuaFacts, LuaField};
pub use nix::{NixExpr, NixFacts, NixSite};
pub use r_facts::{
    RAlias, RBound, RClass, RClassKind, RDispatch, RDispatchKind, RFacts, RField,
    r_s4_generic,
};
pub use testfile::{TestFileReason, classify_test_file};
pub use verilog::{
    VerilogFacts, VerilogObject, VerilogObjectKind, VerilogPart, VerilogScope,
    VerilogScopeKind, VerilogSite, VerilogSiteKind,
};
pub use version::CGG_VERSION;

/// The name a JVM static initializer block (`static { … }`) is extracted
/// under: the JVM's own name for it.
pub const STATIC_INITIALIZER_NAME: &str = "<clinit>";

/// The name an instance initializer block (Java/Groovy `{ … }` in a class
/// body, Kotlin `init { … }`) is extracted under.
pub const INSTANCE_INITIALIZER_NAME: &str = "<instance-init>";

/// The name C#'s top-level statements are extracted under, a method of
/// `Program`. The compiler writes `<Main>$`; the `$` is left out because a
/// `--filter` pattern reads it as an anchor.
pub const TOP_LEVEL_STATEMENTS_NAME: &str = "<Main>";

/// The method a JSP page's body becomes (`cgg_lang::jsp`); the page's
/// class is `Jsp_<stem>`, a tag file's `Tag_<stem>` with `doTag()`.
pub const JSP_SERVICE_METHOD: &str = "_jspService";

/// The method a Razor view's body becomes (`cgg_lang::razor`); the view's
/// class is `Razor_<stem>`, its `@functions` continuations `Execute_N`.
pub const RAZOR_PAGE_METHOD: &str = "Execute";

/// The method a HAML view's Ruby runs in (`cgg_lang::haml`), and the
/// prefix of its class (`Haml_<stem>`).
/// Named as ActionView's own internal step, never `render`: templates call
/// Rails' `render partial: …` all the time, which must not bind the view
/// to itself.
pub const HAML_VIEW_METHOD: &str = "_render_template";
pub const HAML_CLASS_PREFIX: &str = "Haml_";

/// The prefix of an ERB template's class (`cgg_lang::erb`); its method is
/// [`HAML_VIEW_METHOD`] too.
pub const ERB_CLASS_PREFIX: &str = "Erb_";

/// The prefix of an EEx/HEEx template's module (`cgg_lang::eex`); its
/// function is [`HAML_VIEW_METHOD`] too.
pub const EEX_CLASS_PREFIX: &str = "Eex_";

/// Name prefix of the Python function a Jinja or Django template is read
/// as (`cgg_lang::jinja`): `Jinja_<file name>`.
pub const JINJA_FUNCTION_PREFIX: &str = "Jinja_";

/// The Ruby view classes the template rewrites make (HAML, ERB).
pub const RUBY_VIEW_CLASS_PREFIXES: &[&str] = &[HAML_CLASS_PREFIX, ERB_CLASS_PREFIX];

/// Whether `qualified_name` is a Ruby view class or one of its members
/// (`Haml_show`, `Erb__form_html::_render_template`).
pub fn is_ruby_view_class(qualified_name: &str) -> bool {
    RUBY_VIEW_CLASS_PREFIXES
        .iter()
        .any(|p| qualified_name.starts_with(p))
}

/// The class prefixes the view rewrites (`cgg_lang::jsp`, `razor`, `haml`, `erb`)
/// give a template's class, by the language the template is read as.
pub const VIEW_CLASS_PREFIXES: &[(&str, &[&str])] = &[
    ("java", &["Jsp_", "Tag_"]),
    ("csharp", &["Razor_"]),
    ("ruby", RUBY_VIEW_CLASS_PREFIXES),
    ("elixir", &[EEX_CLASS_PREFIX]),
];

/// Whether `qualified_name` is a member of a class a view rewrite made of
/// a template (JSP page or tag file, Razor view, HAML view). Such a member
/// is reached through its class (an include, partial or tag call) or by
/// dispatch, never by its name alone: a view's `render`/`Execute` would
/// otherwise join every same-named by-name candidate set and push real
/// callees over the fan-out cap.
pub fn is_view_member(language: &str, qualified_name: &str) -> bool {
    let Some((_, prefixes)) = VIEW_CLASS_PREFIXES.iter().find(|(l, _)| *l == language)
    else {
        return false;
    };
    let segments: Vec<&str> = qualified_name
        .split("::")
        .flat_map(|s| s.split('.'))
        .collect();
    segments.len() >= 2
        && segments[..segments.len() - 1]
            .iter()
            .any(|seg| prefixes.iter().any(|p| seg.starts_with(p)))
}

#[cfg(test)]
mod view_member_tests {
    use super::is_view_member;

    #[test]
    fn view_members_by_language() {
        assert!(is_view_member("ruby", "Haml_show::render"));
        assert!(is_view_member("ruby", "Erb__form_html::render"));
        assert!(is_view_member("elixir", "Eex_show_html::_render_template"));
        assert!(is_view_member("csharp", "Razor_Index.Execute"));
        assert!(is_view_member("csharp", "Razor_Index::Execute_1"));
        assert!(is_view_member("java", "Jsp_index._jspService"));
        assert!(is_view_member("java", "Tag_layout::doTag"));
        assert!(!is_view_member("ruby", "Haml_show"));
        assert!(!is_view_member("ruby", "InlineRenderer::render"));
        assert!(!is_view_member("csharp", "Haml_x::render"));
        assert!(!is_view_member("python", "Haml_x::render"));
    }
}
