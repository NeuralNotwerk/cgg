//! Objective-C messages by the class of the receiver and the whole selector
//! (`cgg_resolve::objc_calls`), what an Objective-C file declares beside its
//! classes (macros, `@import`, headers), and the C++ of an `.mm` file.
//!
//! Edges are `(caller qn, callee qn, confidence)`.

use std::collections::BTreeSet;
use std::fs;

use cgg::{RunOptions, RunOutcome, analyze};
use cgg_core::audit::AuditEvent;

type Edge = (String, String, String);

fn run(files: &[(&str, &str)], set: impl Fn(&mut RunOptions)) -> RunOutcome {
    let td = tempfile::TempDir::new().unwrap();
    for (name, body) in files {
        let p = td.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
    }
    let mut o = RunOptions::new(vec![td.path().to_path_buf()]);
    set(&mut o);
    analyze(&o).expect("analyze")
}

fn edges_of(o: &RunOutcome) -> BTreeSet<Edge> {
    let g = &o.graph;
    g.edges
        .iter()
        .filter_map(|e| {
            let s = g.callables.get(&e.src)?;
            let d = g.callables.get(&e.dst)?;
            Some((
                s.qualified_name.clone(),
                d.qualified_name.clone(),
                format!("{:?}", e.confidence).to_lowercase(),
            ))
        })
        .collect()
}

fn edges(files: &[(&str, &str)]) -> BTreeSet<Edge> {
    edges_of(&run(files, |_| {}))
}

/// What `src` calls, as `callee confidence`.
fn from(es: &BTreeSet<Edge>, src: &str) -> Vec<String> {
    es.iter()
        .filter(|(s, _, _)| s == src)
        .map(|(_, d, c)| format!("{d} {c}"))
        .collect()
}

const BASE_H: &str = "#import <Foundation/Foundation.h>\n\
    @interface Base : NSObject\n- (void)log;\n- (void)setup;\n+ (void)register;\n@end\n";
const BASE_M: &str = "#import \"Base.h\"\n@implementation Base\n- (void)log {}\n\
    - (void)setup {}\n+ (void)register {}\n@end\n";
const OTHER_M: &str = "@interface Other : NSObject\n@end\n@implementation Other\n\
    - (void)log {}\n- (void)setup {}\n- (void)tidy {}\n@end\n";

#[test]
fn inherited_super_and_category_methods_of_other_files() {
    let es = edges(&[
        ("Base.h", BASE_H),
        ("Base.m", BASE_M),
        ("Other.m", OTHER_M),
        (
            "Base+Tidy.m",
            "#import \"Base.h\"\n@implementation Base (Tidy)\n- (void)tidy {}\n@end\n",
        ),
        (
            "Child.m",
            "#import \"Base.h\"\n@interface Child : Base\n@end\n@implementation Child\n\
             - (void)setup { [super setup]; }\n\
             - (void)go { [self log]; [self tidy]; [Child register]; }\n\
             + (void)make { [self register]; }\n@end\n",
        ),
    ]);
    assert_eq!(from(&es, "Child::setup"), ["Base::setup high"]);
    assert_eq!(
        from(&es, "Child::go"),
        ["Base::log high", "Base::register high", "Base::tidy high"]
    );
    assert_eq!(from(&es, "Child::make"), ["Base::register high"]);
}

#[test]
fn init_of_a_class_that_declares_none_is_not_a_neighbours() {
    let es = edges(&[(
        "x.m",
        "@interface A : NSObject\n@end\n@implementation A\n\
         - (instancetype)init { return self; }\n@end\n\
         @interface B : NSObject\n@end\n@implementation B\n\
         - (instancetype)initWithX:(int)x { self = [self init]; return self; }\n@end\n\
         @interface C : A\n@end\n@implementation C\n\
         - (instancetype)initWithX:(int)x { self = [self init]; return self; }\n@end\n",
    )]);
    assert!(from(&es, "B::initWithX").is_empty(), "{es:?}");
    assert_eq!(from(&es, "C::initWithX"), ["A::init high"]);
}

const STORE: &str = "@interface Store : NSObject\n\
    @property (nonatomic) Store *next;\n+ (instancetype)shared;\n- (void)save;\n\
    - (void)save:(int)x;\n- (void)save:(int)x to:(int)y;\n@end\n\
    @implementation Store\n+ (instancetype)shared { return nil; }\n+ (void)save {}\n\
    - (void)save {}\n- (void)save:(int)x {}\n- (void)save:(int)x to:(int)y {}\n@end\n";
const DECOY: &str = "@interface Decoy : NSObject\n@end\n@implementation Decoy\n\
    - (void)save {}\n- (void)save:(int)x {}\n- (void)next {}\n@end\n";

/// The signatures `T::go` calls in a file declaring `ivars` and `body`.
fn store_calls(ivars: &str, body: &str) -> Vec<String> {
    let t = format!(
        "#import \"Store.h\"\n@interface T : NSObject {{ {ivars} }}\n\
         @property (nonatomic) Store *store;\n@end\n\
         @implementation T\n- (void)go {{ {body} }}\n@end\n"
    );
    let (h, m) = STORE.split_once("@implementation").unwrap();
    let m = format!("#import \"Store.h\"\n@implementation{m}");
    let o = run(
        &[
            ("Store.h", h),
            ("Store.m", &m),
            ("Decoy.m", DECOY),
            ("T.m", &t),
        ],
        |_| {},
    );
    let g = &o.graph;
    let mut out: Vec<String> = g
        .edges
        .iter()
        .filter(|e| g.callables[&e.src].qualified_name == "T::go")
        .map(|e| {
            let d = &g.callables[&e.dst];
            let owner = d.qualified_name.split("::").next().unwrap();
            format!(
                "{owner} {} {:?}",
                cgg_core::objc::selector_of(&d.signature_hint)
                    .unwrap()
                    .trim_start_matches(['-', '+']),
                e.confidence
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_typed_receiver_reaches_its_own_class_by_the_whole_selector() {
    for (ivars, body, want) in [
        ("", "Store *s = f(); [s save:1];", "Store save: High"),
        (
            "",
            "Store *s = f(); [s save:1 to:2];",
            "Store save:to: High",
        ),
        ("Store *_s;", "[_s save];", "Store save High"),
        ("", "[self.store save];", "Store save High"),
        ("", "[_store save];", "Store save High"),
        ("", "[self.store.next save];", "Store save High"),
        ("", "[[Store new] save];", "Store save High"),
        ("", "run(^{ [self.store save]; });", "Store save High"),
        ("", "run(^(Store *s) { [s save]; });", "Store save High"),
        ("", "for (Store *s in xs) { [s save]; }", "Store save High"),
    ] {
        assert_eq!(store_calls(ivars, body), [want], "{body}");
    }
    let chain = store_calls("", "[[Store shared] save:1];");
    assert_eq!(chain, ["Store save: High", "Store shared High"]);
}

#[test]
fn an_unknown_receiver_keeps_the_instance_methods_of_the_selector() {
    let got = store_calls("", "id s = f(); [s next];");
    assert_eq!(got, ["Decoy next Medium"]);
    let class = |name: &str| {
        format!(
            "@interface {name} : NSObject\n@end\n@implementation {name}\n\
             + (void)put:(int)x {{}}\n- (void)put:(int)x {{}}\n\
             - (void)put:(int)x at:(int)y {{}}\n@end\n"
        )
    };
    let (a, b) = (class("A"), class("B"));
    let o = run(
        &[
            ("a.m", &a),
            ("b.m", &b),
            ("u.m", "void f(id x) { [x put:1]; }\n"),
        ],
        |o| o.fanout_cap = 8,
    );
    let g = &o.graph;
    assert_eq!(g.edges.len(), 2, "{:?}", edges_of(&o));
    for e in &g.edges {
        let to = &g.callables[&e.dst].signature_hint;
        assert_eq!(to, "- (void)put:(int)x");
    }
}

#[test]
fn an_accessor_and_an_outside_class_answer_no_tree_method() {
    assert!(store_calls("", "[[Store shared] next];") == ["Store shared High"]);
    assert!(store_calls("", "NSUserDefaults *d = f(); [d save];").is_empty());
}

#[test]
fn a_category_on_an_outside_class_answers_its_receivers() {
    let es = edges(&[
        (
            "NSString+T.m",
            "@implementation NSString (T)\n- (id)trimmed { return self; }\n@end\n",
        ),
        (
            "a.m",
            "@interface Q : NSObject\n@end\n@implementation Q\n\
             - (id)trimmed { return self; }\n\
             - (void)go:(NSString *)s { [s trimmed]; }\n@end\n",
        ),
    ]);
    assert_eq!(from(&es, "Q::go"), ["NSString::trimmed high"]);
}

/// Classes of the tree named like a type of a library or another language.
#[test]
fn tree_classes_with_everyday_names_stay_the_trees() {
    for name in ["View", "Node", "Result", "Entry", "Iterator", "NSView"] {
        let a = format!(
            "@interface {name} : NSObject\n- (void)draw;\n@end\n\
             @implementation {name}\n- (void)draw {{}}\n@end\n"
        );
        let b = format!(
            "#import \"a.h\"\n@interface U : NSObject\n@end\n@implementation U\n\
             - (void)draw {{}}\n- (void)go:({name} *)v {{ [v draw]; }}\n@end\n"
        );
        let es = edges(&[("a.m", a.as_str()), ("b.m", b.as_str())]);
        assert_eq!(from(&es, "U::go"), [format!("{name}::draw high")]);
    }
}

#[test]
fn a_self_send_with_overrides_below_is_a_guess() {
    let es = edges(&[(
        "x.m",
        "@interface A : NSObject\n@end\n@implementation A\n- (void)hook {}\n\
         - (void)go { [self hook]; }\n@end\n\
         @interface B : A\n@end\n@implementation B\n- (void)hook {}\n@end\n",
    )]);
    assert_eq!(from(&es, "A::go"), ["A::hook medium", "B::hook medium"]);
}

#[test]
fn a_header_protocol_has_its_requirements_and_reaches_adopters() {
    let es = edges(&[
        (
            "Drawable.h",
            "#import <Foundation/Foundation.h>\n@protocol Drawable <NSObject>\n\
             - (void)draw:(int)x;\n@end\n",
        ),
        (
            "Circle.m",
            "#import \"Drawable.h\"\n@interface Circle : NSObject <Drawable>\n@end\n\
             @implementation Circle\n- (void)draw:(int)x {}\n@end\n",
        ),
        (
            "Pen.m",
            "@interface Pen : NSObject\n@end\n@implementation Pen\n\
             - (void)draw:(int)x {}\n@end\n",
        ),
        (
            "use.m",
            "#import \"Drawable.h\"\nvoid render(id<Drawable> d) { [d draw:1]; }\n",
        ),
    ]);
    assert_eq!(
        from(&es, "render"),
        ["Circle::draw medium", "Drawable::draw high"]
    );
}

/// A header C and C++ read too keeps its language, and its classes.
#[test]
fn a_guarded_header_stays_c() {
    let o = run(
        &[
            (
                "both.h",
                "int plain(int x);\n#ifdef __OBJC__\n@interface S : NSObject\n\
                 @property S *next;\n- (void)go;\n@end\n#endif\n",
            ),
            (
                "s.m",
                "#import \"both.h\"\n@implementation S\n- (void)go { [self.next go]; }\n@end\n",
            ),
            (
                "p.c",
                "#include \"both.h\"\nint plain(int x) { return x; }\n",
            ),
            ("only.h", "@interface O : NSObject\n- (void)go;\n@end\n"),
        ],
        |_| {},
    );
    let lang = |name: &str| {
        let f = o.graph.files.values().find(|f| f.path.ends_with(name));
        f.map(|f| f.language.clone()).unwrap()
    };
    assert_eq!(lang("both.h"), "c");
    assert_eq!(lang("only.h"), "objc");
    assert_eq!(from(&edges_of(&o), "S::go"), ["S::go high"]);
}

#[test]
fn a_function_defining_macro_defines_functions_in_an_m_file() {
    let es = edges(&[(
        "m.m",
        "#define DEFINE(name) static int name##_get(void) { return low(); }\n\
         static int low(void) { return 1; }\nDEFINE(one)\n\
         int use(void) { return one_get(); }\n",
    )]);
    assert_eq!(from(&es, "use"), ["one_get high"]);
    assert_eq!(from(&es, "one_get"), ["low high"]);
}

#[test]
fn exported_react_methods_parse() {
    let o = run(
        &[(
            "Cal.m",
            "@implementation Cal\nRCT_EXPORT_MODULE();\n- (void)helper {}\n\
             RCT_EXPORT_METHOD(create:(NSString *)n at:(int)x)\n{\n  [self helper];\n}\n\
             RCT_REMAP_METHOD(find, findWith:(int)r\n  other:(int)q) {\n  [self helper];\n}\n\
             RCT_EXPORT_VIEW_PROPERTY(color, UIColor)\n- (void)after { [self helper]; }\n@end\n",
        )],
        |o| o.no_entry_nodes = true,
    );
    let status = o.events.iter().find_map(|e| match e {
        AuditEvent::FileAnalyzed(f) => Some(f.parse_status.clone()),
        _ => None,
    });
    assert_eq!(status.as_deref(), Some("ok"));
    let es = edges_of(&o);
    for m in ["Cal::create", "Cal::findWith", "Cal::after"] {
        assert_eq!(from(&es, m), ["Cal::helper high"], "{m}");
    }
}

#[test]
fn a_module_import_names_its_framework() {
    let o = run(
        &[(
            "t.m",
            "@import XCTest;\n@interface FooTests : XCTestCase\n@end\n\
             @implementation FooTests\n- (void)testA {}\n@end\n",
        )],
        |_| {},
    );
    let es = edges_of(&o);
    assert!(
        es.iter()
            .any(|(s, d, _)| s.contains("xctest") && d == "FooTests::testA"),
        "{es:?}"
    );
}

#[test]
fn a_scope_operator_is_no_keyword_of_the_selector() {
    let es = edges(&[(
        "a.mm",
        "MACRO_LINE\n\n@class R;\n@interface R : NSObject\n@end\n@implementation R\n\
         + (id)with:(int)r { return nil; }\n- (void)up:(int)d and:(int)e {}\n\
         - (void)go {\n  R *x = [R with:ns::range(1)];\n\
         \x20 [self up:a::b::C and:2];\n}\n@end\n",
    )]);
    assert_eq!(from(&es, "R::go"), ["R::up high", "R::with high"]);
}

#[test]
fn an_mm_file_has_its_cpp_members() {
    let files = [
        (
            "eng.h",
            "namespace eng {\nclass Engine {\n public:\n  void run();\n  void step();\n};\n}\n",
        ),
        (
            "eng.mm",
            "#import \"eng.h\"\n@interface W : NSObject\n@end\nnamespace eng {\n\
             void Engine::run() { step(); [W ping:^(int x) { step(); }]; }\n\
             void Engine::step() { helper(); }\n\
             struct Pt { int x; int len() const { return x; } };\n}\n\
             static void helper() {}\n\
             @implementation W\n+ (void)ping:(id)b {}\n- (void)run { helper(); }\n@end\n",
        ),
        (
            "main.cc",
            "#include \"eng.h\"\nint main() { eng::Engine e; e.run(); return 0; }\n",
        ),
    ];
    let o = run(&files, |_| {});
    let lang = |qn: &str| {
        let mut of = o
            .graph
            .callables
            .values()
            .filter(|c| c.qualified_name == qn);
        let first = of.next().map(|c| c.language.clone());
        assert!(of.next().is_none(), "{qn} twice");
        first
    };
    assert_eq!(lang("eng::Engine::run").as_deref(), Some("cpp"));
    assert_eq!(lang("eng::Pt::len").as_deref(), Some("cpp"));
    assert_eq!(lang("W::run").as_deref(), Some("objc"));
    assert_eq!(lang("run"), None);
    let es = edges_of(&o);
    assert_eq!(
        from(&es, "eng::Engine::run"),
        ["W::ping high", "eng::Engine::step high"]
    );
    assert_eq!(from(&es, "eng::Engine::step"), ["helper high"]);
    assert_eq!(from(&es, "main"), ["eng::Engine::run high"]);
}

/// `NS_ASSUME_NONNULL_BEGIN` above an `@interface` does not lose the types
/// the interface declares, in a header C reads too as well.
#[test]
fn a_macro_line_above_an_interface_keeps_its_types() {
    let interface = "@class L;\nNS_ASSUME_NONNULL_BEGIN\n\
                     API_AVAILABLE(ios(13.0))\n@interface D : NSObject\n\
                     @property (strong) L *list;\n+ (D *)shared;\n@end\n\
                     NS_ASSUME_NONNULL_END\n";
    let guarded = format!("#ifdef __OBJC__\n{interface}#endif\n");
    for header in [interface, &guarded] {
        let es = edges(&[
            ("D.h", header),
            (
                "D.m",
                "#import \"D.h\"\n@implementation D\n+ (D *)shared { return 0; }\n@end\n",
            ),
            ("L.h", "@interface L : NSObject\n- (void)stop;\n@end\n"),
            (
                "L.m",
                "#import \"L.h\"\n@implementation L\n- (void)stop { }\n@end\n",
            ),
            (
                "E.m",
                "#import \"D.h\"\n#import \"L.h\"\n@implementation E\n\
                 - (void)stop:(id)x { [[D shared].list stop]; }\n@end\n",
            ),
        ]);
        assert_eq!(
            from(&es, "E::stop"),
            ["D::shared high", "L::stop high"],
            "{header}"
        );
    }
}

/// C++ files keep their edges where a class also has members in `.mm`
/// files: a second platform body, a mock per test file, a factory's result.
#[test]
fn cpp_calls_survive_members_in_mm_files() {
    let files = [
        (
            "fml/loop.h",
            "namespace fml { class Loop { public: static int Create(int n = 1); }; }\n",
        ),
        (
            "fml/loop.cc",
            "#include \"loop.h\"\nnamespace fml { int Loop::Create(int n) { return 1; } }\n",
        ),
        (
            "fml/darwin/loop.mm",
            "#include \"../loop.h\"\nnamespace fml { int Loop::Create(int n) { return 2; } }\n",
        ),
        (
            "fml/use.cc",
            "#include \"loop.h\"\nvoid use() { fml::Loop::Create(); }\n",
        ),
    ];
    let g = run(&files, |_| {}).graph;
    let mut to: Vec<_> = g
        .edges
        .iter()
        .filter(|e| g.callables[&e.src].simple_name == "use")
        .map(|e| {
            let file = &g.files[&g.callables[&e.dst].file].path;
            (
                file.file_name().unwrap().to_string_lossy().into_owned(),
                e.confidence,
            )
        })
        .collect();
    to.sort_by(|a, b| a.0.cmp(&b.0));
    let medium = cgg_core::Confidence::Medium;
    assert_eq!(to, [("loop.cc".into(), medium), ("loop.mm".into(), medium)]);

    let mocks: Vec<(String, String)> = (0..6)
        .map(|i| {
            (
                format!("t/mock{i}.mm"),
                format!("class Mock{i} {{ public: void OnFrame() {{}} }};\n"),
            )
        })
        .collect();
    let mut files: Vec<(&str, &str)> = vec![
        ("shell.h", "class Shell { public: void OnFrame() {} };\n"),
        ("view.cc", "void View::Frame() { delegate_.OnFrame(); }\n"),
    ];
    files.extend(mocks.iter().map(|(p, s)| (p.as_str(), s.as_str())));
    let es = edges(&files);
    assert_eq!(from(&es, "View::Frame"), ["Shell::OnFrame medium"]);

    let es = edges(&[
        (
            "ctx.h",
            "template <class T> class Ref { public: T* operator->(); };\n\
             class Ctx { public: bool Ok(); };\n\
             class CtxMtl : public Ctx { public: static Ref<Ctx> Make(); };\n",
        ),
        (
            "ctx.cc",
            "#include \"ctx.h\"\nbool Ctx::Ok() { return true; }\n",
        ),
        (
            "ctx_mtl.mm",
            "#include \"ctx.h\"\nRef<Ctx> CtxMtl::Make() { return {}; }\n",
        ),
        (
            "other.cc",
            "class Other { public: bool Ok() { return false; } };\n",
        ),
        (
            "go.cc",
            "#include \"ctx.h\"\nvoid go() { auto c = CtxMtl::Make(); c->Ok(); }\n",
        ),
    ]);
    assert_eq!(from(&es, "go"), ["Ctx::Ok high", "CtxMtl::Make high"]);
}

/// A fixture's hooks stay entries where their bodies are in an `.mm` file.
#[test]
fn a_gtest_fixture_of_an_mm_file_has_its_entries() {
    let es = edges(&[
        (
            "fix.h",
            "#include <gtest/gtest.h>\nclass Fix : public ::testing::Test {\n\
             \x20protected:\n  void SetUp() override;\n};\n",
        ),
        (
            "fix.mm",
            "#import \"fix.h\"\nvoid Fix::SetUp() { prepare(); }\n\
             static void prepare() {}\n",
        ),
    ]);
    assert_eq!(
        from(&es, "<framework-entry>::test::gtest-fixture"),
        ["Fix::SetUp low"]
    );
    assert_eq!(from(&es, "Fix::SetUp"), ["prepare high"]);
}

#[test]
fn a_selector_value_names_the_method_of_the_whole_selector() {
    let o = run(
        &[(
            "s.m",
            "@interface S : NSObject\n@end\n@implementation S\n- (void)tap:(id)x {}\n\
             - (void)go { [b on:@selector(tap:)]; }\n@end\n\
             @interface D : NSObject\n@end\n@implementation D\n- (void)tap {}\n@end\n",
        )],
        |o| o.reference_edges = true,
    );
    assert_eq!(from(&edges_of(&o), "S::go").len(), 1);
    assert!(from(&edges_of(&o), "S::go")[0].starts_with("S::tap"));
}

/// An override is one of the same selector: `save:to:` below is none of
/// `save:`, and says nothing for it.
#[test]
fn a_dead_method_is_not_kept_by_another_selector_below() {
    let o = run(
        &[(
            "x.m",
            "@interface A : NSObject\n@end\n@implementation A\n- (void)save:(int)x {}\n\
             @end\n@interface B : A\n@end\n@implementation B\n\
             - (void)save:(int)x to:(int)y {}\n- (void)go { [self save:1 to:2]; }\n@end\n",
        )],
        |o| o.dead_code = true,
    );
    let report = o.dead_code.expect("report");
    let a = report
        .findings
        .iter()
        .find(|f| f.qualified_name == "A::save")
        .expect("A::save is unreferenced");
    let ev = format!("{:?}", a.evidence);
    assert!(!ev.contains("Override"), "{ev}");
}

#[test]
fn messages_do_not_depend_on_worker_count() {
    let files = [
        ("Base.h", BASE_H),
        ("Base.m", BASE_M),
        ("Other.m", OTHER_M),
        ("Store.m", STORE),
        ("Decoy.m", DECOY),
        ("u.m", "void f(id x) { [x save:1]; [x log]; [x setup]; }\n"),
    ];
    let one = edges_of(&run(&files, |o| o.jobs = 1));
    let many = edges_of(&run(&files, |o| o.jobs = 6));
    assert!(!one.is_empty());
    assert_eq!(one, many);
}

/// A C++ class above an unnamed namespace does not take the namespace's
/// functions with it.
#[test]
fn a_class_before_an_unnamed_namespace_keeps_its_functions() {
    for body in ["\nvoid launch(int) {}\n", " void launch(int) {} "] {
        let src = format!(
            "struct Dev {{ void take() {{}} }};\nnamespace {{{body}}}\nvoid own(Dev& d) {{ launch(2); }}\n"
        );
        let es = edges(&[("a.mm", &src)]);
        assert_eq!(from(&es, "own"), ["(anonymous)::launch high"], "{es:?}");
    }
}

/// A function in a namespace of an `.mm` file has the namespace in its name,
/// so a header's prototype and the callers in C++ files are its own,
/// whatever Objective-C its body holds.
#[test]
fn a_namespace_function_of_an_mm_file_keeps_its_namespace() {
    let bodies = [
        "return early(a);",
        "if (@available(macOS 10.11, *)) { return early(a); } return 0;",
        "@autoreleasepool { return early(a); }",
        "@try { return early(a); } @catch (NSException *e) { return 1; }",
        "@synchronized(x) { return early(a); }",
        "for (NSString *s in arr) { early(1); } return 0;",
        "for (id s in [d keys]) { early(1); } return 0;",
        "NSArray *s = @[ @1, @(a) ]; [o run:^(int z) { early(z); }]; return 0;",
        "for (auto& y : v) { early(y); } return early(a);",
    ];
    for body in bodies {
        let mm = format!(
            "#import \"f.h\"\nnamespace n {{\n\
             static int early(int a) {{ return a; }}\n\
             int f(int a) {{ {body} }}\n\
             std::optional<int> opt(int a) {{ return early(a); }}\n\
             int K::m() {{ return early(3); }}\n}}\n\
             @implementation W\n- (void)run {{ n::f(1); }}\n@end\n"
        );
        let o = run(
            &[
                (
                    "f.h",
                    "namespace n { int f(int); struct K { int m(); }; }\n",
                ),
                ("f.mm", &mm),
                (
                    "c.cc",
                    "#include \"f.h\"\nnamespace n { int go() { return f(1); } }\n",
                ),
            ],
            |_| {},
        );
        let mut names: Vec<&str> = o
            .graph
            .callables
            .values()
            .map(|c| c.qualified_name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["W::run", "n::K::m", "n::early", "n::f", "n::go", "n::opt"],
            "{body}"
        );
        let es = edges_of(&o);
        assert_eq!(from(&es, "n::go"), ["n::f high"], "{body}");
        assert_eq!(from(&es, "n::opt"), ["n::early high"], "{body}");
        assert_eq!(from(&es, "n::K::m"), ["n::early high"], "{body}");
        assert_eq!(from(&es, "W::run"), ["n::f high"], "{body}");
    }
}

/// The prototype of a namespace's function and its body are one node in an
/// `.mm` file, and a call between them reaches the body.
#[test]
fn a_prototype_in_a_namespace_of_an_mm_file_is_its_bodys_node() {
    let mm = "namespace {\nvoid Handle(bool handled);\n}\n\
              namespace n { int named(int a); }\n\
              @implementation R\n- (void)go { Handle(1); n::named(1); }\n@end\n\
              namespace {\nvoid Handle(bool handled) { }\n}\n\
              namespace n { int named(int a) { return a; } }\n";
    let o = run(&[("a.mm", mm)], |_| {});
    let mut names: Vec<&str> = o
        .graph
        .callables
        .values()
        .map(|c| c.qualified_name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["(anonymous)::Handle", "R::go", "n::named"]);
    assert_eq!(
        from(&edges_of(&o), "R::go"),
        ["(anonymous)::Handle high", "n::named high"]
    );
}

/// A namespace's function of an `.mm` file handed over as a value is used,
/// and is no method that a selector names.
#[test]
fn a_namespace_function_of_an_mm_file_is_a_value_and_no_selector() {
    let mm = "namespace {\nvoid Handle(bool handled) { }\nvoid tick() { }\n}\n\
              @implementation R\n\
              - (void)go { _send(1, Handle, 0); }\n\
              - (void)arm { [t every:@selector(tick)]; }\n@end\n";
    let o = run(&[("a.mm", mm)], |o| o.dead_code = true);
    let es = edges_of(&o);
    assert_eq!(from(&es, "R::arm"), Vec::<String>::new());
    let report = o.dead_code.expect("report");
    let dead: Vec<&str> = report
        .findings
        .iter()
        .map(|f| f.qualified_name.as_str())
        .collect();
    assert!(!dead.contains(&"(anonymous)::Handle"), "{dead:?}");
    assert!(dead.contains(&"(anonymous)::tick"), "{dead:?}");
}
