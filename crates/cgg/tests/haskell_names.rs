//! Haskell: a function's equations as one callable, what a name means in a
//! module, calls through operators and `do`, class instances, template
//! quasi-quotes, and what a dead-code run counts as a use.

use super::everyday_calls::edges;
use std::collections::BTreeSet;

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The callees (with confidence) of `caller`.
fn from(files: &[(&str, &str)], caller: &str) -> BTreeSet<String> {
    let head = format!("{caller} -> ");
    edges(files)
        .iter()
        .filter_map(|e| e.strip_prefix(&head).map(str::to_string))
        .collect()
}

/// The dead functions a run over `files` names.
fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    super::everyday_calls::dead(files).into_keys().collect()
}

/// The callees of `caller` in one file.
fn calls(src: &str, caller: &str) -> BTreeSet<String> {
    from(&[("M.hs", src)], caller)
}

#[test]
fn the_equations_of_a_function_are_one_callable() {
    let src = "module M where\nf :: Int -> Int\nf 0 = a 0\n-- between\nf 1 = b 1\n\
        f n | n > 9 = c n\n    | otherwise = go n\n  where go x = d x\n\
        0 `op` y = a y\nx `op` y = b y\n\
        a x = x\nb x = x\nc x = x\nd x = x\nuse = f 1\n";
    let doc = super::everyday_calls::run(&[("M.hs", src)], &["-t", "json"]);
    let named = |n: &str| -> Vec<(u64, u64)> {
        doc["callables"]
            .as_object()
            .unwrap()
            .values()
            .filter(|c| c["qualified_name"] == n)
            .map(|c| {
                (
                    c["start_line"].as_u64().unwrap(),
                    c["end_line"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(named("M.f"), [(3, 8)]);
    assert_eq!(named("M.op"), [(9, 10)]);
    assert_eq!(
        calls(src, "M.f"),
        set(&["M.a high", "M.b high", "M.c high", "M.go high"])
    );
    assert_eq!(calls(src, "M.use"), set(&["M.f high"]));
}

#[test]
fn where_functions_of_two_equations_stay_apart() {
    let src = "module M where\nf 0 = go 0\n  where go x = a x\n\
        f n = go n\n  where go x = b x\ng x = go x\na x = x\nb x = x\n";
    let e = edges(&[("M.hs", src)]);
    assert!(e.contains("M.f -> M.go high"), "{e:?}");
    assert!(e.contains("M.go -> M.a high"), "{e:?}");
    assert!(e.contains("M.go -> M.b high"), "{e:?}");
    // Neither is in scope in `g`.
    assert_eq!(calls(src, "M.g"), set(&[]));
}

#[test]
fn operators_do_blocks_and_backticks_call() {
    let src = "module M where\nmain = do\n  setup\n  x <- readIt\n  a $ b $ x\n  \
        (a . b) x\n  x & c\n  x `d` 1\n  act >>= e\n  if x then yes else no\n\
        alias = act\nplain = f act\nlam act = do\n  act\n\
        setup = 1\nreadIt = 1\na x = x\nb x = x\nc x = x\nd x y = x\n\
        act = 1\ne x = x\nyes = 1\nno = 1\nf x = x\n";
    assert_eq!(
        calls(src, "M.main"),
        set(&[
            "M.a high",
            "M.act high",
            "M.b high",
            "M.c high",
            "M.d high",
            "M.e high",
            "M.no high",
            "M.readIt high",
            "M.setup high",
            "M.yes high",
        ])
    );
    // An argument is a value, and a parameter is not the module's function.
    assert_eq!(calls(src, "M.plain"), set(&["M.f high"]));
    assert_eq!(calls(src, "M.lam"), set(&[]));
}

const LIB: &str =
    "module Lib (foo, module Inner) where\nimport Inner\nfoo x = x\nhidden x = x\n";
const INNER: &str = "module Inner where\nbar x = x\n";
const OTHER: &str = "module Other where\nfoo x = x\nbar x = x\nlookup x = x\n";

#[test]
fn a_name_is_what_the_module_imports() {
    let user = "module M where\nimport Lib\na x = foo x\nb x = bar x\n\
        c x = hidden x\nd x = lookup x\n";
    let files = [
        ("Lib.hs", LIB),
        ("Inner.hs", INNER),
        ("Other.hs", OTHER),
        ("M.hs", user),
    ];
    assert_eq!(from(&files, "M.a"), set(&["Lib.foo high"]));
    assert_eq!(from(&files, "M.b"), set(&["Inner.bar high"]), "re-exported");
    assert_eq!(from(&files, "M.c"), set(&[]), "not exported");
    assert_eq!(from(&files, "M.d"), set(&[]), "never imported");

    let user = "module M where\nimport Lib hiding (foo)\nimport qualified Other as O\n\
        import Other (foo)\na x = foo x\nb x = O.bar x\nc x = bar x\n";
    let files = [
        ("Lib.hs", LIB),
        ("Inner.hs", INNER),
        ("Other.hs", OTHER),
        ("M.hs", user),
    ];
    assert_eq!(from(&files, "M.a"), set(&["Other.foo high"]));
    assert_eq!(from(&files, "M.b"), set(&["Other.bar high"]));
    assert_eq!(from(&files, "M.c"), set(&["Inner.bar high"]));
}

#[test]
fn of_two_copies_of_a_module_the_nearest_is_taken_as_a_guess() {
    let m = "module M where\nimport U\nf x = foo x\ng x = only x\n";
    let files = [
        ("p/U.hs", "module U where\nfoo x = x\nonly x = x\n"),
        ("q/U.hs", "module U where\n\nfoo x = x\n"),
        ("p/M.hs", m),
    ];
    assert_eq!(from(&files, "M.f"), set(&["U.foo medium"]));
    assert_eq!(from(&files, "M.g"), set(&["U.only high"]), "one has it");
}

#[test]
fn a_class_method_may_be_any_instance() {
    let src = "module M where\nclass C a where\n  op :: a -> a\n\
        instance C Int where\n  op 0 = h1 0\n  op x = h1 x\n\
        instance C Bool where\n  op x = h2 x\nh1 x = x\nh2 x = x\nuse x = op x\n";
    assert_eq!(calls(src, "M.use"), set(&["M.op medium"]));
    let e: Vec<_> = edges(&[("M.hs", src)])
        .into_iter()
        .filter(|e| e.starts_with("M.op -> "))
        .collect();
    assert_eq!(e, ["M.op -> M.h1 high", "M.op -> M.h2 high"]);
    assert_eq!(dead(&[("M.hs", src)]), set(&["M.use"]));
}

#[test]
fn a_template_quasi_quote_holds_calls() {
    let src = "{-# LANGUAGE QuasiQuotes #-}\nmodule M where\n\
        view x = [hsx|<b class={cls x}>{item x}</b>\n\
        <script>function a() { bad(1); }</script>{forEach x (\\y -> row y)}|]\n\
        page = [whamlet|<p>#{fmt x} ^{part 1} {bad 1}|]\n\
        other = [text|{bad 1}|]\n\
        cls x = x\nitem x = x\nrow x = x\nfmt x = x\npart x = x\nbad x = x\n";
    assert_eq!(
        calls(src, "M.view"),
        set(&["M.cls high", "M.item high", "M.row high"])
    );
    assert_eq!(calls(src, "M.page"), set(&["M.fmt high", "M.part high"]));
    assert_eq!(calls(src, "M.other"), set(&[]));
}

#[test]
fn reading_a_binding_is_a_use_but_no_edge() {
    let src = "module Main where\nmain = serve routes limit\nserve r l = r\n\
        routes = [idx]\nidx = 1\nlimit = 10\nunused = 5\n";
    let files = [("Main.hs", src)];
    assert_eq!(dead(&files), set(&["Main.unused"]));
    assert_eq!(calls(src, "Main.main"), set(&["Main.serve high"]));

    // Fields filled from the bindings around, a Template Haskell name, and
    // a function C calls.
    let src = "module Main where\nmain = mk\nmk = C {..}\n  where a = one\n        \
        b = 2\none = 1\nsplice ''T ['getX]\ngetX = 1\n\
        foreign export ccall start :: IO ()\nstart = go\ngo = one\ngone = one\n";
    assert_eq!(dead(&[("Main.hs", src)]), set(&["Main.gone"]));
}

#[test]
fn an_instance_is_used_as_its_class_is() {
    let mut src =
        "module Main where\nclass C a where\n  op :: a -> Int\n  un :: a -> Int\n\
        instance Show T where\n  show x = render x\nrender x = x\n"
            .to_string();
    for i in 0..7 {
        src.push_str(&format!("instance C T{i} where\n  op x = 1\n  un x = 1\n"));
    }
    src.push_str("main = print (op 1)\n");
    // `Show` is the library's; `op` is called and has too many bodies for
    // an edge; nothing calls `un`.
    let files = [("Main.hs", src.as_str())];
    assert_eq!(dead(&files), set(&["Main.un"]));
    assert_eq!(calls(&src, "Main.main"), set(&[]));
}
