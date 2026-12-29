//! Every integration test of the `cgg` crate, as one test binary.
//!
//! Each `tests/*.rs` file used to be its own binary: about a hundred links
//! per build, and cargo runs test binaries one after another, so the
//! suite's wall time was the sum of each file's slowest test. As modules
//! of one binary they link once and every test runs in one parallel pool.
//! The files stay where they are and keep their names; a test's path is
//! now `FILE::test_name` (`cargo test -p cgg --test integration determinism::`
//! runs what `--test determinism` used to).
//!
//! Adding a test file: create `tests/NAME.rs` and add `pub mod NAME;` below
//! (`every_test_file_is_a_module_of_this_binary` fails until you do).
//! The modules are `pub` so that a file's `pub` items stay exempt from
//! the dead-code lint, as they were at the root of their own binary.

pub mod angularjs;
pub mod apex;
pub mod asm;
pub mod audit_reconcile;
pub mod bare_fields;
pub mod bare_scope;
pub mod base_declarations;
pub mod base_scope;
pub mod bash_forms;
pub mod c_aliases;
pub mod c_macro_calls;
pub mod cfam_values;
pub mod channel_mounts;
pub mod channels;
pub mod channels_bridges;
pub mod channels_events;
pub mod channels_gpu;
pub mod channels_graphql;
pub mod channels_http;
pub mod channels_mobile;
pub mod channels_queues;
pub mod channels_realtime;
pub mod channels_rpc;
pub mod channels_shaders;
pub mod channels_stomp;
pub mod channels_trpc;
pub mod cli;
pub mod cli_surface;
pub mod clojure_calls;
pub mod cmake_calls;
pub mod confidence;
pub mod cpp_classes;
pub mod cpp_scopes;
pub mod cpp_visibility;
pub mod crowded;
pub mod cs_accessors;
pub mod cs_project_usings;
pub mod cs_scopes;
pub mod cs_values;
pub mod csharp_di;
pub mod dart_members;
pub mod dart_values;
pub mod deep_nesting;
pub mod deploy_templates;
pub mod detect;
pub mod detect_prefixes;
pub mod determinism;
pub mod dispatch_certainty;
pub mod dynamic_symbols;
pub mod eex;
pub mod element_values;
pub mod elixir_names;
pub mod entry_scoping;
pub mod erb;
pub mod erlang_calls;
pub mod everyday_calls;
pub mod externals;
pub mod externals_classes;
pub mod externals_ffi;
pub mod externals_handles;
pub mod externals_handoffs;
pub mod externals_imported;
pub mod externals_names;
pub mod externals_process;
pub mod externals_receivers;
pub mod externals_signals;
pub mod facade_fields;
pub mod field_receivers;
pub mod file_routes;
pub mod formats;
pub mod fortran_names;
pub mod framework_gating;
pub mod frameworks;
pub mod frameworks_apps_b;
pub mod frameworks_c_test_macros;
pub mod frameworks_dotnet_go;
pub mod frameworks_dotnet_members;
pub mod frameworks_false_entries;
pub mod frameworks_false_entries_b;
pub mod frameworks_js_ui;
pub mod frameworks_jvm;
pub mod frameworks_jvm_callbacks;
pub mod frameworks_jvm_hosted;
pub mod frameworks_mobile;
pub mod frameworks_native;
pub mod frameworks_perl_r_julia_ps;
pub mod frameworks_php_rows;
pub mod frameworks_routers;
pub mod frameworks_ruby_php;
pub mod frameworks_rust_markers;
pub mod frameworks_scripting;
pub mod fsharp_names;
pub mod go_entries;
pub mod go_held;
pub mod go_types;
pub mod go_values;
pub mod groovy_calls;
pub mod groovy_types;
pub mod haml;
pub mod handler_factories;
pub mod harness_coverage;
pub mod haskell_names;
pub mod hcl_refs;
pub mod hierarchy_lookup;
pub mod idl_names;
pub mod inheritance_scope;
pub mod inherited_overrides;
pub mod inversify;
pub mod java_lombok;
pub mod java_types;
pub mod jinja;
pub mod js_framework_roots;
pub mod js_objects;
pub mod js_receiver_types;
pub mod js_route_owners;
pub mod js_server_shapes;
pub mod js_values;
pub mod jsp;
pub mod jsx_components;
pub mod julia_calls;
pub mod jvm_construct;
pub mod jvm_locals;
pub mod jvm_scopes;
pub mod kivy;
pub mod known_names;
pub mod kotlin_core;
pub mod kotlin_types;
pub mod lang_bindings;
pub mod language_modules;
pub mod lean_names;
pub mod lib_api;
pub mod link;
pub mod long_tail_languages;
pub mod lua_calls;
pub mod member_values;
pub mod module_scope;
pub mod module_scoped_imports;
pub mod native_extraction_cfam;
pub mod native_extraction_rustnix;
pub mod native_misc;
pub mod nix_sets;
pub mod objc_messages;
pub mod ocaml_calls;
pub mod outside_overrides;
pub mod perl_calls;
pub mod php_dispatch;
pub mod php_scope;
pub mod powershell_calls;
pub mod property_edges;
pub mod python_agent_frameworks;
pub mod python_callables;
pub mod python_framework_rows;
pub mod python_frameworks;
pub mod python_typing;
pub mod python_values;
pub mod ql_names;
pub mod r_calls;
pub mod razor;
pub mod receiver_copies;
pub mod receiver_scope;
pub mod registrar_engine;
pub mod registrar_shapes;
pub mod resolve;
pub mod rollup;
pub mod root_spelling;
pub mod route_prefixes;
pub mod ruby_types;
pub mod rust_method_locals;
pub mod rust_names;
pub mod rust_receiver_values;
pub mod rust_roots;
pub mod scala_core;
pub mod scala_jvm;
pub mod scala_values;
pub mod scope_fixes_0192;
pub mod scoped_imports;
pub mod shared_state;
pub mod since_deleted;
pub mod since_security;
pub mod skip_minified;
pub mod solidity_types;
pub mod sql;
pub mod sql_text;
pub mod sql_text_dotnet_go_php;
pub mod sql_text_groups;
pub mod sql_text_groups_jvm_dotnet;
pub mod sql_text_groups_multiline;
pub mod sql_text_groups_native_scripting;
pub mod sql_text_jvm;
pub mod sql_text_native;
pub mod sql_text_paren_less;
pub mod sql_text_precision;
pub mod sql_text_scripting;
pub mod ssm;
pub mod starlark_names;
pub mod swift_names;
pub mod swift_objc;
pub mod swift_values;
pub mod timeout;
pub mod top_level_calls;
pub mod tree_gate;
pub mod ts_namespaces;
pub mod ts_typing;
pub mod ts_values;
pub mod user_rules;
pub mod value_types;
pub mod verilog_calls;
pub mod vuex;
pub mod walker;
pub mod zig_receivers;

/// Every `tests/*.rs` file must be a module above: with `autotests = false`
/// cargo no longer builds a file it is not told about, so a new test file
/// left out of this list would silently never run.
#[test]
fn every_test_file_is_a_module_of_this_binary() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let me = include_str!("integration.rs");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        if stem != "integration" && !me.contains(&format!("\npub mod {stem};\n")) {
            missing.push(stem);
        }
    }
    assert!(
        missing.is_empty(),
        "tests/{}.rs not listed in tests/integration.rs: add `pub mod NAME;` for each",
        missing.join(".rs, tests/")
    );
}
