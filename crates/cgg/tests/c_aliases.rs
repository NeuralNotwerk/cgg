//! C and C++ names that stand for other functions: object-like macros,
//! `alias` attributes, Clang's `overloadable`, and the macros a framework
//! puts around a definition.

use std::path::Path;

use assert_cmd::cargo::cargo_bin_cmd;
use serde_json::Value;
use tempfile::TempDir;

fn graph(root: &Path) -> Value {
    let out = cargo_bin_cmd!("cgg")
        .args(["-t", "json"])
        .arg(root)
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

fn tree(files: &[(&str, &str)]) -> (TempDir, Value) {
    let dir = TempDir::new().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let g = graph(dir.path());
    (dir, g)
}

/// `(caller, callee, confidence)` of every edge, sorted.
fn edges(g: &Value) -> Vec<(String, String, String)> {
    let name = |e: &Value, k: &str| {
        g["callables"][e[k].as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let mut out: Vec<_> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                name(e, "src"),
                name(e, "dst"),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

fn has(g: &Value, src: &str, dst: &str, confidence: &str) -> bool {
    edges(g).contains(&(src.into(), dst.into(), confidence.into()))
}

fn dead(root: &Path) -> Vec<String> {
    let out = cargo_bin_cmd!("cgg")
        .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
        .args(["--dead-code-confidence", "low"])
        .arg(root)
        .output()
        .unwrap();
    let g: Value = serde_json::from_slice(&out.stdout).unwrap();
    g["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_macro_that_stands_for_one_function_is_that_function() {
    let (dir, g) = tree(&[(
        "a.c",
        "#define alias helper
#define chain (alias)
#define KEEP(x) (x)
static int helper(int x) { return x; }
int use(void) { return alias(1); }
int use2(void) { return KEEP(chain(1)); }
void reg(int (*cb)(int));
void use3(void) { reg(alias); }
",
    )]);
    assert!(has(&g, "use", "helper", "high"), "{:?}", edges(&g));
    assert!(has(&g, "use2", "helper", "high"), "{:?}", edges(&g));
    assert!(!g["unresolved"].to_string().contains("alias"));
    assert!(!dead(dir.path()).contains(&"helper".to_string()));
}

#[test]
fn a_cpp_alias_may_name_a_scope() {
    let (_dir, g) = tree(&[(
        "a.cpp",
        "namespace n { int helper(int x) { return x; } struct T { static int s(int x) { return x; } }; }
#define alias n::helper
#define salias n::T::s
int use() { return alias(1); }
int use2() { return salias(1); }
",
    )]);
    assert!(has(&g, "use", "n::helper", "high"), "{:?}", edges(&g));
    assert!(has(&g, "use2", "n::T::s", "high"), "{:?}", edges(&g));
}

#[test]
fn an_alias_with_several_definitions_is_a_guess() {
    let (_dir, g) = tree(&[
        (
            "a.h",
            "#ifndef A_H
#define A_H
#ifdef FAST
#define hash hash_fast
#else
#define hash hash_slow
#endif
#define yylex jq_yylex
#define trace printf
int hash_fast(int);
int hash_slow(int);
#endif
",
        ),
        (
            "a.c",
            "#include \"a.h\"
int hash_fast(int x) { return x; }
int hash_slow(int x) { return x; }
int yylex(void) { return 1; }
void trace(int x) {}
int main(void) { trace(1); return hash(1) + yylex(); }
",
        ),
        // The same name elsewhere, alone in its own file.
        (
            "b.c",
            "static int impl(int x) { return x; }\n#define hash impl\nint other(void) { return hash(2); }\n",
        ),
    ]);
    let e = edges(&g);
    assert!(has(&g, "main", "hash_fast", "medium"), "{e:?}");
    assert!(has(&g, "main", "hash_slow", "medium"), "{e:?}");
    assert!(has(&g, "other", "impl", "medium"), "{e:?}");
    // The function is written under the alias, and the tree has no
    // `jq_yylex` or `printf`: the name stands.
    assert!(has(&g, "main", "yylex", "high"), "{e:?}");
    assert!(has(&g, "main", "trace", "high"), "{e:?}");
}

#[test]
fn a_macro_in_a_macro_body_is_followed() {
    let (_dir, g) = tree(&[(
        "a.c",
        "int read_ts(void) { return 1; }
int hidden(void) { return 1; }
#define DROP(x) 0
#define GET_TIMESTAMP() (read_ts() + DROP(hidden()))
#define micros() (GET_TIMESTAMP())
int use(void) { return micros(); }
",
    )]);
    let e = edges(&g);
    assert!(has(&g, "micros", "GET_TIMESTAMP", "medium"), "{e:?}");
    assert!(has(&g, "use", "read_ts", "medium"), "{e:?}");
    assert!(!e.iter().any(|(_, d, _)| d == "hidden"), "{e:?}");
}

const LIBC_H: &str = "#define weak_alias(old, new) \\
\textern __typeof(old) new __attribute__((__weak__, __alias__(#old)))
#define _strong(name, a) extern __typeof (name) a __attribute__ ((alias (#name)));
#define strong(name, a) _strong(name, a)
void nap(int);
int direct(int);
int typed(int);
int twice(int);
void hook(void);
";

#[test]
fn an_alias_attribute_defines_the_second_name() {
    let (dir, g) = tree(&[
        ("libc.h", LIBC_H),
        (
            "a.c",
            "#include \"libc.h\"
static void __nap(int x) {}
weak_alias(__nap, nap);
int __d(int x) { return x; }
extern int direct(int) __attribute__((alias(\"__d\")));
extern __typeof(__d) typed __attribute__((__weak__, alias(\"__d\")));
strong(__d, twice)
extern int var __attribute__((alias(\"other_var\")));
",
        ),
        (
            "b.c",
            "#include \"libc.h\"
void use(void) { nap(1); direct(1); typed(1); twice(1); }
int main(void) { use(); return 0; }
",
        ),
    ]);
    let e = edges(&g);
    for (alias, body) in [
        ("nap", "__nap"),
        ("direct", "__d"),
        ("typed", "__d"),
        ("twice", "__d"),
    ] {
        assert!(has(&g, alias, body, "high"), "{alias}: {e:?}");
        assert!(has(&g, "use", alias, "high"), "{alias}: {e:?}");
    }
    let d = dead(dir.path());
    assert!(!d.contains(&"__nap".to_string()), "{d:?}");
}

#[test]
fn a_weak_stand_in_yields_to_the_definition() {
    let (dir, g) = tree(&[
        ("libc.h", LIBC_H),
        (
            "a.c",
            "#include \"libc.h\"\nstatic void dummy(void) {}\nweak_alias(dummy, hook);\nvoid one(void) { hook(); }\n",
        ),
        (
            "hook.c",
            "#include \"libc.h\"\nvoid hook(void) { nap(1); }\n",
        ),
        ("b.c", "#include \"libc.h\"\nvoid two(void) { hook(); }\n"),
    ]);
    let e = edges(&g);
    assert!(!e.iter().any(|(_, d, _)| d == "dummy"), "{e:?}");
    assert!(has(&g, "two", "hook", "high"), "{e:?}");
    assert!(e.iter().any(|(s, d, _)| s == "one" && d == "hook"), "{e:?}");
    assert!(!dead(dir.path()).contains(&"dummy".to_string()));
}

#[test]
fn overloadable_functions_are_overloads() {
    let (_dir, g) = tree(&[(
        "a.c",
        "#define _ov static __attribute__((__overloadable__))
_ov int f(int a) { return a; }
_ov int f(int a, int b) { return a + b; }
static int __attribute__((overloadable)) g(int a) { return a; }
static int __attribute__((overloadable)) g(float a) { return 1; }
int one(void) { return f(1); }
int two(void) { return g(1); }
",
    )]);
    let e = edges(&g);
    assert_eq!(e.iter().filter(|(s, _, _)| s == "one").count(), 1, "{e:?}");
    assert!(has(&g, "one", "f", "high"), "{e:?}");
    let two: Vec<_> = e.iter().filter(|(s, _, _)| s == "two").collect();
    assert_eq!(two.len(), 2, "{e:?}");
    assert!(two.iter().all(|(_, d, c)| d == "g" && c == "medium"));
}

#[test]
fn a_header_s_overloads_are_told_apart_too() {
    let (_dir, g) = tree(&[
        (
            "simd.h",
            "#define OV static __inline__ __attribute__((overloadable))
OV int add(int a) { return a; }
OV int add(int a, int b) { return a + b; }
OV int neg(int a) { return a; }
OV int neg(float a) { return 1; }
",
        ),
        (
            "m.c",
            "#include \"simd.h\"
int one(void) { return add(1); }
int two(void) { return neg(1); }
",
        ),
    ]);
    let sig = |k: &str| {
        let c = &g["callables"];
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| c[e["src"].as_str().unwrap()]["simple_name"] == k)
            .map(|e| {
                let text = &c[e["dst"].as_str().unwrap()]["signature_hint"];
                (
                    text.as_str().unwrap().contains("int b"),
                    e["confidence"].as_str().unwrap().to_string(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sig("one"), [(false, "high".to_string())]);
    assert_eq!(sig("two"), vec![(false, "medium".to_string()); 2]);
}

#[test]
fn a_macro_with_a_string_before_a_definition_is_its_attribute() {
    let (_dir, g) = tree(&[(
        "a.c",
        "#include <bpf/bpf_helpers.h>
SEC(\"kprobe/x\")
int prog(struct pt_regs *ctx) { return 0; }
SEC(\"fentry/tc\") /* why */
int BPF_PROG(fentry_tc, struct sk_buff *skb) { return 0; }
char LICENSE[] SEC(\"license\") = \"GPL\";
int plain(void) { return 0; }
",
    )]);
    let attrs = |name: &str| {
        g["callables"]
            .as_object()
            .unwrap()
            .values()
            .find(|c| c["qualified_name"] == name)
            .unwrap()["attributes"]
            .to_string()
    };
    assert!(attrs("prog").contains("kprobe/x"));
    assert!(attrs("fentry_tc").contains("fentry/tc"));
    assert!(!attrs("plain").contains("SEC"));
}

#[test]
fn postgres_functions_are_called_by_the_server() {
    let (dir, g) = tree(&[(
        "v.c",
        "#include \"postgres.h\"
#include \"fmgr.h\"
static int dist(int a) { return a; }
FUNCTION_PREFIX PG_FUNCTION_INFO_V1(l2_distance);
Datum
l2_distance(PG_FUNCTION_ARGS)
{
\tPG_RETURN_INT32(dist(1));
}
PGDLLEXPORT PG_FUNCTION_INFO_V1(cosine);
Datum cosine(PG_FUNCTION_ARGS) { PG_RETURN_INT32(dist(2)); }
void _PG_init(void) {}
static int unused(int a) { return a; }
",
    )]);
    assert!(!g["callables"].to_string().contains("PG_FUNCTION_INFO_V1"));
    assert_eq!(dead(dir.path()), ["unused"]);
}

#[test]
fn a_symbol_list_implements_nothing() {
    let (_dir, g) = tree(&[
        (
            "libc.S",
            "#define W .weak\n.text\n.globl far\n.type far, %function;\nfar:\nW near\nnear:\n",
        ),
        ("real.S", ".globl code\ncode:\n  ret\n"),
        (
            "a.c",
            "int far(int); int near(int); int code(int);\nint use(void) { return far(1) + near(1) + code(1); }\n",
        ),
        ("n.c", "int near(int x) { return x; }\n"),
    ]);
    let asm = |name: &str| {
        g["callables"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c["language"] == "asm" && c["qualified_name"] == name)
    };
    assert!(!asm("far") && !asm("near") && asm("code"));
    assert!(has(&g, "use", "near", "high"), "{:?}", edges(&g));
}

/// The library file that includes `codec.h` sits in `lib/a`, whose own file
/// `extra` holds a `main` of some kind; `tool` is a program with a copy.
fn codec_tree(extra: (&str, &str)) -> Value {
    let (_d, g) = tree(&[
        (
            "src/run.c",
            "#include \"io/codec.h\"\nint main(void) { return decode(1); }\n",
        ),
        (
            "src/lib/a/io/codec.h",
            "static int decode(int x) { return x; }\n",
        ),
        (
            "src/tools/deep/er/io/codec.h",
            "static int decode(int x) { return -x; }\n",
        ),
        ("src/lib/a/io/note.c", "int note(void) { return 0; }\n"),
        extra,
    ]);
    g
}

fn decode_file(g: &Value) -> String {
    let c = &g["callables"];
    let e = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| c[e["dst"].as_str().unwrap()]["qualified_name"] == "decode")
        .expect("an edge to decode");
    let file = c[e["dst"].as_str().unwrap()]["file"].as_str().unwrap();
    g["files"][file]["path"]
        .as_str()
        .unwrap()
        .replace('\\', "/")
}

#[test]
fn a_self_test_main_does_not_make_a_program_directory() {
    let own = "src/lib/a/io/codec.h";
    for extra in [
        (
            "src/lib/a/io/parse.c",
            "int parse(void) { return 1; }\n#ifdef SELF_TEST\nint main(void) { return parse(); }\n#endif\n",
        ),
        (
            "src/lib/a/io/parse_test.c",
            "int main(void) { return 0; }\n",
        ),
    ] {
        let g = codec_tree(extra);
        assert!(decode_file(&g).ends_with(own), "{}", extra.0);
    }
    // A program of its own still loses, whichever platform's `main` is built.
    for text in [
        "int main(void) { return 0; }\n",
        "#ifdef _WIN32\nint wmain(void) { return 0; }\n#else\nint main(void) { return 0; }\n#endif\n",
    ] {
        let g = codec_tree(("src/lib/a/io/tool.c", text));
        assert!(!decode_file(&g).ends_with(own), "{text}");
    }
}
