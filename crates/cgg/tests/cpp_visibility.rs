//! Which file's definition a C-family call reaches when several files, none
//! linked with the others, define one name: the calling file's own, then one
//! its includes reach, then a guess among those another file could name.

use assert_cmd::cargo::cargo_bin_cmd;
use serde_json::Value;
use tempfile::TempDir;

/// `caller:line -> callee@file confidence`, sorted, each once; entry nodes
/// off.
fn edges(files: &[(&str, &str)]) -> Vec<String> {
    let dir = TempDir::new().unwrap();
    for (name, src) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, src).unwrap();
    }
    let out = cargo_bin_cmd!("cgg")
        .args(["-t", "json", "--no-entry-nodes", "."])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let g: Value = serde_json::from_slice(&out.stdout).unwrap();
    let node = |id: &Value| &g["callables"][id.as_str().unwrap()];
    let mut v: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let dst = node(&e["dst"]);
            let path = g["files"][dst["file"].to_string().trim_matches('"')]["path"]
                .as_str()
                .unwrap()
                .trim_start_matches("./")
                .to_string();
            format!(
                "{}:{} -> {}@{path} {}",
                node(&e["src"])["simple_name"].as_str().unwrap(),
                e["site_line"],
                dst["qualified_name"].as_str().unwrap(),
                e["confidence"].as_str().unwrap(),
            )
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// A `static` function, a class written in a source file and an unnamed
/// namespace are their own file's: a call elsewhere that names none of its
/// own gets no edge, in C, C++, CUDA, HIP and Objective-C++.
#[test]
fn a_source_file_keeps_its_internal_names() {
    for ext in ["cpp", "cu", "hip", "cc"] {
        let (x, y) = (format!("a/x.{ext}"), format!("b/y.{ext}"));
        let got = edges(&[
            (
                x.as_str(),
                "void one(Ext& e) { helper(1); e.take(); }\nvoid two() { launch(2); }\n",
            ),
            (
                y.as_str(),
                "static int helper(int a) { return a; }\n\
                 struct Dev { void take() {} };\n\
                 namespace { void launch(int) {} }\n\
                 void own(Dev& d) { helper(1); d.take(); launch(2); }\n",
            ),
        ]);
        assert_eq!(
            got,
            [
                format!("own:4 -> (anonymous)::launch@{y} high"),
                format!("own:4 -> Dev::take@{y} high"),
                format!("own:4 -> helper@{y} high"),
            ],
            "{ext}"
        );
    }
    let bound = "static int helper(int a) { return a; }\n";
    let c = "void one() { helper(1); }\n";
    let m = "@implementation A\n- (void)go { helper(1); }\n@end\n";
    for (caller, src) in [("a/x.c", c), ("a/x.m", m), ("a/x.mm", m)] {
        assert!(edges(&[(caller, src), ("b/y.mm", bound), ("b/z.c", bound)]).is_empty());
    }
}

/// A header's `static` function is every includer's, a source file another
/// one includes is part of it, and an external function may be anyone's.
#[test]
fn what_another_file_can_name_stays_a_target() {
    assert_eq!(
        edges(&[
            ("a/u.h", "static inline int half(int a) { return a / 2; }\n"),
            (
                "a/part.cpp",
                "static int quarter(int a) { return a / 4; }\n"
            ),
            (
                "a/x.cpp",
                "#include \"u.h\"\n#include \"part.cpp\"\nint go() { return half(4) + quarter(4) + shared(1); }\n",
            ),
            ("b/z.cpp", "int shared(int a) { return a; }\n"),
        ]),
        [
            "go:3 -> half@a/u.h high",
            "go:3 -> quarter@a/part.cpp high",
            "go:3 -> shared@b/z.cpp medium",
        ]
    );
}

/// `ops->close(f)` in C calls what the field holds, often a `static`
/// function of its name; a class of a source file is reached through the
/// base another file knows.
#[test]
fn an_internal_definition_is_reached_through_a_pointer() {
    assert_eq!(
        edges(&[
            ("ops.h", "struct ops { int (*shut)(int); };\n"),
            (
                "a.c",
                "#include \"ops.h\"\nint go(struct ops *o) { return o->shut(1); }\n",
            ),
            (
                "b.c",
                "#include \"ops.h\"\nstatic int shut(int f) { return f; }\nstruct ops all = { shut };\n",
            ),
        ]),
        ["go:2 -> shut@b.c medium"]
    );
    // The caller's own `shut` is another function.
    assert_eq!(
        edges(&[
            ("ops.h", "struct ops { int (*shut)(int); };\n"),
            (
                "a.cc",
                "#include \"ops.h\"\nstatic int shut(ops* o) { return o->shut(1); }\nint go(ops* o) { return shut(o); }\n",
            ),
            (
                "b.cc",
                "#include \"ops.h\"\nstatic int shut(int f) { return f; }\nops all = { .shut = shut };\n",
            ),
        ]),
        ["go:3 -> shut@a.cc high", "shut:2 -> shut@b.cc medium"]
    );
    // In C++, one its own file stores: by name, by address, in either form.
    for (store, reached) in [
        ("ops all = { shut };", true),
        ("ops all = { .shut = &shut };", true),
        ("void set(ops* o) { o->shut = shut; }", true),
        ("int use() { return shut(2); }", false),
    ] {
        let far = format!(
            "#include \"ops.h\"\nstatic int shut(int f) {{ return f; }}\n{store}\n"
        );
        let got = edges(&[
            ("ops.h", "struct ops { int (*shut)(int); };\n"),
            (
                "a.cc",
                "#include \"ops.h\"\nint go(ops* o) { return o->shut(1); }\nint bare() { return shut(1); }\n",
            ),
            ("b.cc", &far),
        ]);
        assert_eq!(
            got.contains(&"go:2 -> shut@b.cc medium".to_string()),
            reached,
            "{store}: {got:?}"
        );
        assert!(!got.iter().any(|e| e.starts_with("bare")), "{got:?}");
    }
    assert_eq!(
        edges(&[
            ("i.h", "struct Shape { virtual void draw() = 0; };\n"),
            (
                "round.cpp",
                "#include \"i.h\"\nstruct Round : Shape { void draw() override {} };\n",
            ),
            (
                "go.cpp",
                "#include \"i.h\"\nvoid go(Unread p) { auto q = p.get(); q->draw(); }\n"
            ),
        ])
        .iter()
        .filter(|e| e.contains("Round::draw"))
        .count(),
        1
    );
}

/// A class of a source file is reached through its base for what the base
/// declares, not for a member of its own.
#[test]
fn a_member_no_base_declares_stays_in_its_file() {
    let own = |n: u8| {
        format!(
            "#include \"b.h\"\nnamespace {{ struct R{n} : Recv {{ void move(int) override {{}} int take() {{ return 0; }} }}; }}\n"
        )
    };
    let (one, two) = (own(1), own(2));
    let got = edges(&[
        (
            "b.h",
            "struct R { virtual void move(int) = 0; };\n\
             struct Path { Path& move(int); int take(); };\n\
             using Recv = R;\n",
        ),
        (
            "b.cc",
            "#include \"b.h\"\nPath& Path::move(int) { return *this; }\nint Path::take() { return 1; }\n",
        ),
        ("r1.cc", &one),
        ("r2.cc", &two),
        (
            "x.cc",
            "#include \"b.h\"\nint go() { Path p; return p.move(1).move(2).take(); }\n",
        ),
    ]);
    let take: Vec<_> = got.iter().filter(|e| e.contains("::take@")).collect();
    assert_eq!(take, ["go:2 -> Path::take@b.cc high"]);
}

/// A prototype in a header is the function another file defines, whatever
/// `static` functions share the name.
#[test]
fn a_prototype_is_not_a_static_functions() {
    assert_eq!(
        edges(&[
            ("clock.h", "long now(void);\n"),
            (
                "clock.c",
                "#include \"clock.h\"\nlong now(void) { return 1; }\n"
            ),
            ("cli.c", "static long now(void) { return 3; }\n"),
            (
                "run.c",
                "#include \"clock.h\"\nlong run(void) { return now(); }\n"
            ),
        ]),
        ["run:2 -> now@clock.c high"]
    );
}

/// One header kept in two directories: a file has the copy it includes,
/// the bodies beside that copy, and its functions. A file that includes
/// neither may have either.
#[test]
fn a_copied_header_is_the_one_included() {
    let h = "#pragma once\nstruct S { void in() {} void out(); };\nnamespace st { inline int parse(const char* s) { return 0; } }\n";
    let body = "#include \"s.h\"\nvoid S::out() {}\n";
    let x = "#include \"s.h\"\nvoid go(S& s) { s.in(); s.out(); st::parse(\"\"); }\n";
    let got = edges(&[
        ("a/s.h", h),
        ("a/s.cpp", body),
        ("a/x.cpp", x),
        ("b/s.h", h),
        ("b/s.cpp", body),
        ("b/y.cpp", x),
        ("c/z.cpp", "struct S;\nvoid far(S& s) { s.in(); }\n"),
    ]);
    assert_eq!(
        got,
        [
            "far:2 -> S::in@a/s.h medium",
            "far:2 -> S::in@b/s.h medium",
            "go:2 -> S::in@a/s.h high",
            "go:2 -> S::in@b/s.h high",
            "go:2 -> S::out@a/s.cpp high",
            "go:2 -> S::out@b/s.cpp high",
            "go:2 -> st::parse@a/s.h high",
            "go:2 -> st::parse@b/s.h high",
        ]
    );
}

/// A member of one class with a body per platform: either may be built.
#[test]
fn a_member_with_two_bodies_keeps_both() {
    let own = "#include \"loop.h\"\nnamespace fml { int Loop::Create() { return 1; } }\n";
    let far =
        "#include \"../loop.h\"\nnamespace fml { int Loop::Create() { return 2; } }\n";
    assert_eq!(
        edges(&[
            (
                "fml/loop.h",
                "namespace fml { struct Loop { static int Create(); }; }\n"
            ),
            ("fml/loop.cc", own),
            ("fml/darwin/loop.cc", far),
            (
                "app/x.cc",
                "#include \"../fml/loop.h\"\nint go() { return fml::Loop::Create(); }\n"
            ),
        ]),
        [
            "go:2 -> fml::Loop::Create@fml/darwin/loop.cc medium",
            "go:2 -> fml::Loop::Create@fml/loop.cc medium",
        ]
    );
}

/// `T` in a template is whatever it is given, not a class the tree calls
/// `T`; outside the template it is that class.
#[test]
fn a_template_parameter_is_not_the_class_of_its_name() {
    assert_eq!(
        edges(&[(
            "a.cpp",
            "struct T { void run() {} };\n\
             void real(T& t) { t.run(); }\n\
             template <class T> void call(T& t) { t.run(); }\n\
             void after(T& t) { t.run(); }\n",
        )]),
        [
            "after:4 -> T::run@a.cpp high",
            "call:3 -> T::run@a.cpp medium",
            "real:2 -> T::run@a.cpp high",
        ]
    );
    // Nor is it the alias another file writes under the name.
    assert_eq!(
        edges(&[
            (
                "a.h",
                "struct one { void run() {} };\nstruct two { void run() {} };\n\
                 template <class I> void call(I& t) { t.run(); }\n",
            ),
            (
                "b.cpp",
                "#include \"a.h\"\nusing I = one;\nvoid go(I& i) { i.run(); }\n"
            ),
        ]),
        [
            "call:3 -> one::run@a.h medium",
            "call:3 -> two::run@a.h medium",
            "go:3 -> one::run@a.h high",
        ]
    );
}

/// One alias name for a different lower-case class in each file is each
/// file's own.
#[test]
fn an_alias_is_read_as_its_own_file_writes_it() {
    let backend = |class: &str| {
        format!(
            "struct {class} {{ void take() {{}} }};\nusing Dev = {class};\nvoid {class}_go(Dev* d) {{ d->take(); }}\n"
        )
    };
    let (sycl, cuda) = (backend("sycl_dev"), backend("cuda_dev"));
    assert_eq!(
        edges(&[("a.cpp", &sycl), ("b.cu", &cuda)]),
        [
            "cuda_dev_go:3 -> cuda_dev::take@b.cu high",
            "sycl_dev_go:3 -> sycl_dev::take@a.cpp high",
        ]
    );
}

/// `using Dev = dev;` names the class `dev`, `buf<int> b(q, N);` declares a
/// variable, and `extern "C++"` may stand in front of a template. An alias
/// of a scalar or of a class elsewhere names no class, and a field that
/// shares an alias's name is a value.
#[test]
fn lower_case_classes_are_typed_through_aliases_and_constructions() {
    assert_eq!(
        edges(&[
            (
                "a.cpp",
                "struct dev { void take() {} };\n\
                 template <class T> struct buf { buf(int, int); void up() {} };\n\
                 struct Up { void take() {} void up() {} };\n\
                 using Dev = dev;\n\
                 void one(Dev* d) { d->take(); }\n\
                 void two(int q, int n) { buf<int> b(q, n); b.up(); }\n\
                 extern \"C++\" template <class F> static void launch(F f) { f(); }\n\
                 void three() { launch([] {}); }\n",
            ),
            (
                "b.cpp",
                "struct node { void size() {} };\n\
                 struct Uses { using Graph = node; };\n",
            ),
            (
                "c.cpp",
                "struct Preset { void size() {} };\n\
                 struct Expand { Preset Graph; void go() { Graph.size(); } };\n",
            ),
        ])
        .into_iter()
        .filter(|e| !e.contains("buf::buf"))
        .collect::<Vec<_>>(),
        [
            "go:2 -> Preset::size@c.cpp high",
            "one:5 -> dev::take@a.cpp high",
            "three:8 -> launch@a.cpp high",
            "two:6 -> buf::up@a.cpp high",
        ]
    );
}

/// A source file another one includes is compiled with what stands around
/// the `#include`: `static` functions of the including file and of the
/// files it includes are in reach, those of any other file are not.
#[test]
fn an_included_source_file_sees_its_includer() {
    let part = "int control(int x) { return size_of(x) + shared(x); }\n";
    let host = "static int size_of(int x) { return x; }\n\
                int shared(int x) { return x; }\n\
                #include \"impl.c\"\n";
    let other = "static int size_of(int x) { return 2; }\n";
    assert_eq!(
        edges(&[("impl.c", part), ("one.c", host), ("other.c", other)]),
        [
            "control:1 -> shared@one.c high",
            "control:1 -> size_of@one.c high",
        ]
    );
    // Several includers: each one's.
    assert_eq!(
        edges(&[
            ("impl.c", part),
            ("one.c", host),
            ("two.c", host),
            ("other.c", other)
        ]),
        [
            "control:1 -> shared@one.c medium",
            "control:1 -> shared@two.c medium",
            "control:1 -> size_of@one.c medium",
            "control:1 -> size_of@two.c medium",
        ]
    );
    // Through a file between them.
    assert_eq!(
        edges(&[
            ("impl.c", "int control(int x) { return size_of(x); }\n"),
            ("mid.c", "#include \"impl.c\"\n"),
            (
                "one.c",
                "static int size_of(int x) { return x; }\n#include \"mid.c\"\n"
            ),
            ("other.c", other),
        ]),
        ["control:1 -> size_of@one.c high"]
    );
}

/// A unity build: one file that includes the others.
#[test]
fn files_of_a_unity_build_see_each_other() {
    let y = "int use() { return helper(); }\n";
    let helper = "namespace { int helper() { return 1; } }\n";
    assert_eq!(
        edges(&[
            ("unity.cpp", "#include \"x.cpp\"\n#include \"y.cpp\"\n"),
            ("x.cpp", helper),
            ("y.cpp", y),
            ("z.cpp", helper),
        ]),
        ["use:1 -> (anonymous)::helper@x.cpp high"]
    );
    // A free function calls no member by its bare name.
    assert_eq!(
        edges(&[
            (
                "unity.cpp",
                "struct S { int helper(); };\nint S::helper() { return 1; }\n#include \"y.cpp\"\n"
            ),
            ("y.cpp", y),
        ]),
        Vec::<String>::new()
    );
}

/// A prototype is never another source file's `static` function: with no
/// other body the call stays at the declaration.
#[test]
fn a_prototype_alone_is_not_a_static_functions() {
    let own = "int helper(void) { return 1; }\nint one(void) { return helper(); }\n";
    let hidden = format!("static {own}");
    let user = "int helper(void);\nint two(void) { return helper(); }\n";
    for ext in ["c", "cpp", "mm"] {
        let (a, b, c) = (format!("a.{ext}"), format!("b.{ext}"), format!("c.{ext}"));
        let in_a = format!("one:2 -> helper@{a} high");
        let run = |files: &[(&str, &str)]| -> Vec<String> {
            edges(files).into_iter().filter(|e| *e != in_a).collect()
        };
        let to = |file: &str| vec![format!("two:2 -> helper@{file} high")];
        assert_eq!(run(&[(&a, &hidden), (&b, user)]), to(&b));
        // A prototype of a header, and a `static` told by the prototype only.
        assert_eq!(
            run(&[
                (&a, &hidden),
                ("h.h", "int helper(void);\n"),
                (&b, "#include \"h.h\"\nint two(void) { return helper(); }\n"),
            ]),
            to("h.h")
        );
        let by_prototype = format!("static int helper(void); {own}");
        assert_eq!(run(&[(&a, &by_prototype), (&b, user)]), to(&b));
        // The file that defines it for the program, and one that includes it.
        assert_eq!(
            run(&[
                (&a, &hidden),
                (&b, user),
                (&c, "int helper(void) { return 1; }\n")
            ]),
            to(&c)
        );
        let includes = format!("#include \"{a}\"\n{user}");
        assert_eq!(
            run(&[(&a, &hidden), (&b, &includes)]),
            [format!("two:3 -> helper@{a} high")]
        );
        let unity = format!("#include \"{a}\"\n#include \"{b}\"\n");
        assert_eq!(run(&[(&a, &hidden), (&b, user), (&c, &unity)]), to(&a));
    }
}

/// Nor is one of a namespace. One whose own file includes the prototype is
/// `static` in some builds only, and another file reaches it.
#[test]
fn a_static_function_of_a_namespace_and_one_a_header_declares() {
    assert_eq!(
        edges(&[
            (
                "a.cpp",
                "namespace n { static int h() { return 1; }\nint one() { return h(); } }\n"
            ),
            (
                "b.cpp",
                "namespace n { int h();\nint two() { return h(); } }\n"
            ),
        ]),
        ["one:2 -> n::h@a.cpp high", "two:2 -> n::h@b.cpp high"]
    );
    assert_eq!(
        edges(&[
            ("k.h", "int probe(int a);\n"),
            (
                "a.c",
                "#include \"k.h\"\n#ifndef TEST\nstatic\n#endif\nint probe(int a) { return a; }\nint s(void) { return probe(1); }\n",
            ),
            (
                "b.c",
                "#include \"k.h\"\nint t(void) { return probe(1); }\n"
            ),
        ]),
        ["s:6 -> probe@a.c high", "t:2 -> probe@a.c high"]
    );
}

/// A `static` prototype is its own file's body's, whatever way that is
/// written, and a header's `static inline` body every includer's.
#[test]
fn a_static_prototype_is_its_own_files() {
    assert_eq!(
        edges(&[
            (
                "a.c",
                "static void enc(unsigned char *, int);\nvoid go(void) { enc(0, 1); }\nstatic void enc(out, n) unsigned char *out; int n; {}\n",
            ),
            (
                "b.c",
                "static int alt(void);\nint run(void) { return alt(); }\n#if A\nstatic int alt(void) { return 1; }\n#else\nstatic int alt(void) { return 2; }\n#endif\n",
            ),
            (
                "d.c",
                "static int alt2(void);\nint run2(void) { return alt2(); }\n#if A\nstatic int alt2(void) { return 1; }\n#endif\n#if B\nstatic int alt2(void) { return 2; }\n#endif\n",
            ),
            ("h.h", "static inline int inl(void) { return 1; }\n"),
            ("c.c", "#include \"h.h\"\nint use(void) { return inl(); }\n"),
        ]),
        [
            "go:2 -> enc@a.c high",
            "run2:2 -> alt2@d.c medium",
            "run:2 -> alt@b.c medium",
            "use:2 -> inl@h.h high",
        ]
    );
}

/// `STATIC int f()` with `#define STATIC static`, in the file or a header it
/// includes, is that file's own function; a macro that is empty in one
/// branch, or that nothing here defines, says nothing.
#[test]
fn a_macro_for_static_is_read() {
    for ext in ["c", "cpp", "m"] {
        let (a, b, c) = (format!("a.{ext}"), format!("b.{ext}"), format!("c.{ext}"));
        let got = edges(&[
            (
                "d.h",
                "#define local static\n#define SINL static inline /* x */\n\
                 #ifdef TEST\n#define MAYBE\n#else\n#define MAYBE static\n#endif\n",
            ),
            (
                a.as_str(),
                "#include \"d.h\"\n#define OWN static\n\
                 local int f1(int a) { return a; }\n\
                 SINL int f2(int a) { return a; }\n\
                 OWN int f3(int a) { return a; }\n\
                 MAYBE int f4(int a) { return a; }\n\
                 int ua(void) { return f1(1) + f2(2) + f3(3); }\n",
            ),
            (c.as_str(), "local int f5(int a) { return a; }\n"),
            (
                b.as_str(),
                "int f1(int a);\nint f2(int a);\nint f3(int a);\nint f4(int a);\n\
                 int f5(int a);\n\
                 int ub(void) { return f1(1) + f2(2) + f3(3) + f4(4) + f5(5); }\n",
            ),
        ]);
        assert_eq!(
            got,
            [
                format!("ua:7 -> f1@{a} high"),
                format!("ua:7 -> f2@{a} high"),
                format!("ua:7 -> f3@{a} high"),
                format!("ub:6 -> f1@{b} high"),
                format!("ub:6 -> f2@{b} high"),
                format!("ub:6 -> f3@{b} high"),
                format!("ub:6 -> f4@{a} high"),
                format!("ub:6 -> f5@{c} high"),
            ],
            "{ext}"
        );
    }
}
