//! Clojure: the ways a function is called without heading a list, what a
//! name means in its namespace and on its platform, and what runs a function
//! no code of the tree calls.

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], flags: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .arg("-q")
        .args(flags)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    run(files, &["-t", "json", "--no-entry-nodes"])
}

/// What `src` calls, as `"callee confidence"`; by reference, `"&callee …"`.
#[track_caller]
fn expect(g: &serde_json::Value, src: &str, want: &[&str]) {
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
    };
    assert!(
        g["callables"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c["qualified_name"] == src),
        "no callable {src}"
    );
    let got: BTreeSet<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == src)
        .map(|e| {
            let by = if e["via"].to_string().contains("reference") {
                "&"
            } else {
                ""
            };
            format!(
                "{by}{} {}",
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "calls of {src}");
}

fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(
        files,
        &[
            "--dead-code",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--no-graph",
        ],
    );
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn clojure_threading_steps_are_calls() {
    let g = graph(&[
        (
            "a.clj",
            "(ns a (:require [b :as b :refer [r]]))\n(defn f [x] x)\n(defn g [x y] x)\n\
             (defn t1 [x] (-> x f (g 1) b/wrap r))\n(defn t2 [x] (->> x f (g 1)))\n\
             (defn t3 [x] (some-> x f))\n(defn t4 [x] (cond-> x f g))\n\
             (defn t5 [x] (doto x f))\n(defn t6 [f x] (-> x f))\n(defn t7 [x] (as-> x $ (f $) g))\n\
             (defn t8 [x] (-> x (cond-> true f)))\n(defn t9 [xs] (->> xs (cond-> true f)))\n\
             (defn t10 [x] #(-> % f))\n(defn t11 [x] '(-> x f))\n(defn t12 [x] (-> f (g 1)))\n\
             (def app (-> f b/wrap))\n",
        ),
        ("b.clj", "(ns b)\n(defn wrap [x] x)\n(defn r [x] x)\n"),
    ]);
    expect(
        &g,
        "a/t1",
        &["a/f high", "a/g high", "b/wrap high", "b/r high"],
    );
    expect(&g, "a/t2", &["a/f high", "a/g high"]);
    expect(&g, "a/t3", &["a/f high"]);
    // The test of `cond->` is a value, the step after it a call.
    expect(&g, "a/t4", &["a/g high"]);
    expect(&g, "a/t5", &["a/f high"]);
    expect(&g, "a/t6", &[]);
    expect(&g, "a/t7", &["a/f high"]);
    // As a step of `->`, its value comes first; as one of `->>`, last.
    expect(&g, "a/t8", &["a/f high"]);
    expect(&g, "a/t9", &[]);
    expect(&g, "a/t10", &["a/f high"]);
    expect(&g, "a/t11", &[]);
    expect(&g, "a/t12", &["a/g high"]);
    expect(&g, "a/app", &["b/wrap high"]);
}

#[test]
fn clojure_calls_through_function_expressions() {
    let g = graph(&[
        (
            "a.clj",
            "(ns a (:require [b :as b]))\n(defn f [x] x)\n(defn g [x] x)\n\
             (defn u1 [xs] (apply f xs))\n(defn u2 [x] (#'b/hidden x))\n(defn u3 [x] ((var f) x))\n\
             (defn u4 [x] ((partial f 1) x))\n(defn u5 [x] ((comp f #'g :k) x))\n\
             (defn u6 [xs] (map f xs))\n(defn u7 [xs] (-> f (apply xs)))\n(defn u8 [m] (-> m (apply f)))\n\
             (defn u9 [x] ((requiring-resolve 'b/hidden) x) ((requiring-resolve 'b.c/far) x))\n\
             (def d1 (partial f 1))\n(def d2 (comp f g))\n(def d3 b/hidden)\n(def d4 b/conf)\n\
             (defmulti m f)\n(defmulti m2 \"doc\" (comp f g))\n",
        ),
        ("b.clj", "(ns b)\n(defn- hidden [x] x)\n(def conf {:a 1})\n"),
        ("c.clj", "(ns b.c)\n(defn far [x] x)\n"),
    ]);
    expect(&g, "a/u1", &["a/f high"]);
    expect(&g, "a/u2", &["b/hidden high"]);
    expect(&g, "a/u3", &["a/f high"]);
    expect(&g, "a/u4", &["a/f high"]);
    expect(&g, "a/u5", &["a/f high", "a/g high"]);
    // Handed on, not called.
    expect(&g, "a/u6", &[]);
    expect(&g, "a/u7", &[]);
    expect(&g, "a/u8", &[]);
    expect(&g, "a/u9", &["b.c/far high"]);
    expect(&g, "a/d1", &["a/f high"]);
    expect(&g, "a/d2", &["a/f high", "a/g high"]);
    expect(&g, "a/d3", &["b/hidden high"]);
    expect(&g, "a/d4", &[]);
    expect(&g, "a/m", &["a/f high"]);
    expect(&g, "a/m2", &["a/f high", "a/g high"]);
}

#[test]
fn clojure_namespace_forms_say_what_a_name_is() {
    let lib = (
        "lib.clj",
        "(ns lib.core)\n(defn one [x] x)\n(defn two [x] x)\n(defn three [x] x)\n",
    );
    for (ns, body, want) in [
        (
            "(:use [lib.core :only [one]])",
            "(one 1) (two 1)",
            &["lib.core/one high"][..],
        ),
        (
            "(:use [lib.core :exclude [one]])",
            "(one 1) (two 1)",
            &["lib.core/two high"],
        ),
        (
            "(:require [lib.core :refer [one two] :rename {one uno}])",
            "(one 1) (uno 1) (two 1)",
            &["lib.core/one high", "lib.core/two high"],
        ),
        (
            "(:require [lib.core :refer :all :exclude [one three]])",
            "(one 1) (two 1) (three 1)",
            &["lib.core/two high"],
        ),
        (
            "(:require [lib [core :as c]])",
            "(c/one 1)",
            &["lib.core/one high"],
        ),
        (
            "(:require (lib [core :refer (two)]))",
            "(two 1)",
            &["lib.core/two high"],
        ),
        (
            "(:require-macros [lib.core :as m :refer [two]])",
            "(m/one 1) (two 1)",
            &["lib.core/one high", "lib.core/two high"],
        ),
        (
            "(:require #_[lib.core :refer [one]] [lib.core :as c])",
            "(one 1) (c/two 1)",
            &["lib.core/two high"],
        ),
    ] {
        let src = format!("(ns a {ns})\n(defn u [] {body})\n");
        let g = graph(&[lib, ("a.clj", &src)]);
        expect(&g, "a/u", want);
    }
    // Outside `ns`, and a namespace over several files.
    let g = graph(&[
        lib,
        (
            "a.clj",
            "(ns a)\n(require '[lib.core :as c :refer [two]])\n(alias 'z 'lib.core)\n\
             (defn u [] (c/one 1) (two 1) (z/three 1) (impl 1))\n(defn f [x] x)\n",
        ),
        ("a_impl.clj", "(in-ns 'a)\n(defn impl [x] (f x))\n"),
        // One file, two namespaces.
        (
            "m.clj",
            "(ns m1)\n(defn f [x] x)\n(defn u [] (f 1))\n(ns m2)\n(defn v [] (f 1) (m1/f 1))\n\
             (defn w [] (f 1))\n",
        ),
    ]);
    expect(
        &g,
        "a/u",
        &[
            "lib.core/one high",
            "lib.core/two high",
            "lib.core/three high",
            "a/impl high",
        ],
    );
    expect(&g, "a/impl", &["a/f high"]);
    expect(&g, "m1/u", &["m1/f high"]);
    expect(&g, "m2/v", &["m1/f high"]);
    expect(&g, "m2/w", &[]);
}

/// `a/u`'s callees by the file each is in.
fn callee_files(g: &serde_json::Value, src: &str) -> BTreeSet<String> {
    let file = |id: &serde_json::Value| {
        let c = &g["callables"][id.as_str().unwrap()];
        let files = g["files"].as_object().unwrap();
        let path = files
            .values()
            .find(|f| f["id"] == c["file"])
            .and_then(|f| f["path"].as_str())
            .unwrap();
        let path = path.replace('\\', "/");
        let mut last: Vec<&str> = path.rsplit('/').take(2).collect();
        last.reverse();
        (
            c["qualified_name"].as_str().unwrap().to_string(),
            last.join("/"),
        )
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (file(&e["src"]), file(&e["dst"]), e))
        .filter(|((_, f), _, _)| f == src)
        .map(|(_, (_, f), e)| format!("{f} {}", e["confidence"].as_str().unwrap()))
        .collect()
}

#[test]
fn clojure_definitions_per_platform_and_per_project() {
    let g = graph(&[
        ("x/a.clj", "(ns a)\n(defn f [x] x)\n(defmacro m [x] x)\n"),
        ("x/a.cljs", "(ns a)\n(defn f [x] x)\n"),
        (
            "x/j.clj",
            "(ns j (:require [a :as a]))\n(defn u [] (a/f 1))\n",
        ),
        (
            "x/s.cljs",
            "(ns s (:require [a :as a :include-macros true]))\n(defn u [] (a/f 1) (a/m 1))\n",
        ),
        (
            "x/c.cljc",
            "(ns c (:require [a :refer [f]]))\n(defn u [] (f 1))\n",
        ),
        ("p/k.clj", "(ns k)\n(defn f [x] x)\n"),
        ("q/k.clj", "(ns k)\n(defn f [x] x)\n"),
        (
            "q/l.clj",
            "(ns l (:require [k :as k]))\n(defn u [] (k/f 1))\n",
        ),
    ]);
    let files = |src: &str| callee_files(&g, src);
    let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(files("x/j.clj"), set(&["x/a.clj high"]));
    assert_eq!(files("x/s.cljs"), set(&["x/a.clj high", "x/a.cljs high"]));
    assert_eq!(
        files("x/c.cljc"),
        set(&["x/a.clj medium", "x/a.cljs medium"])
    );
    // Two projects' copies: the nearest, as a guess.
    assert_eq!(files("q/l.clj"), set(&["q/k.clj medium"]));

    let g = graph(&[(
        "a.cljc",
        "(ns a)\n(defn f [x] x)\n(defn g [x] x)\n#?(:clj (defn p [] (f 1)) :cljs (defn p [] (g 1)))\n\
         (defn w [] (p))\n#?(:clj (defn j [] (p)))\n(if x (defn d [] 1) (defn d [] 2))\n(defn e [] (d))\n",
    )]);
    expect(&g, "a/w", &["a/p medium"]);
    expect(&g, "a/j", &["a/p high"]);
    expect(&g, "a/e", &["a/d medium"]);
}

#[test]
fn clojure_constructors_reach_their_type() {
    let files = [
        (
            "core.clj",
            "(ns my-app.core)\n(defrecord Foo [a])\n(deftype Bar [a])\n(defrecord Never [a])\n\
             (defn u [] (Foo. 1) (new Bar 1))\n(u)\n",
        ),
        (
            "b.clj",
            "(ns my-app.b (:require [my-app.core :as c]) (:import (my_app.core Foo) my_app.core.Bar))\n\
             (defn u [] (Foo. 1) (Bar. 1))\n(defn v [] (c/->Foo 1) (-> {} c/map->Foo))\n",
        ),
        (
            "c.clj",
            "(ns my-app.c (:import (java.awt Foo)))\n(defn u [] (Foo. 1) (Bar. 1))\n",
        ),
    ];
    let g = graph(&files);
    let both = &["my-app.core/Foo high", "my-app.core/Bar high"];
    expect(&g, "my-app.core/u", both);
    expect(&g, "my-app.b/u", both);
    expect(&g, "my-app.b/v", &["my-app.core/Foo high"]);
    expect(&g, "my-app.c/u", &[]);
    let dead = dead(&files);
    assert!(dead.contains("my-app.core/Never"));
    assert!(!dead.contains("my-app.core/Foo") && !dead.contains("my-app.core/Bar"));
}

#[test]
fn clojure_data_is_not_called() {
    let g = graph(&[(
        "a.clj",
        "(ns a)\n(defn f [x] x)\n(defn g [x] x)\n(defn q [] '(f 1) (quote (f 1)) '[(f 1)])\n\
         (defn c [x] (case x (f g) 1 :b (g 2) (f 3)))\n(defn c2 [x] (case x (f 1) 1))\n\
         (defn i [x] (.. x (f 1) (toString (g 2))) (. x (f 1)))\n\
         (defmacro m [x] `(do '~(f x) '(g 1)))\n(eval '(defn ghost [] 1))\n\
         (defn th [x] (-> x (case (f g) (g 1) (g 2))) (-> x (.. (f 1) (h (g 1)))))\n(defn e [x] (if-let [f x] (f 1) (f 2)))\n",
    )]);
    expect(&g, "a/q", &[]);
    expect(&g, "a/c", &["a/f high", "a/g high"]);
    expect(&g, "a/c2", &[]);
    expect(&g, "a/i", &["a/g high"]);
    expect(&g, "a/th", &["a/g high"]);
    expect(&g, "a/m", &["a/f high"]);
    // The binding of `if-let` is out of scope in its `else`.
    expect(&g, "a/e", &["a/f high"]);
    assert!(
        !g["callables"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c["simple_name"] == "ghost")
    );
}

#[test]
fn clojure_tests_are_callables() {
    let files = [
        (
            "src/a.clj",
            "(ns a)\n(defn f [x] x)\n(defn g [x] x)\n(defn unused [x] x)\n",
        ),
        (
            "test/a_test.clj",
            "(ns a-test (:require [clojure.test :as t :refer [deftest is]] [a :as a]))\n\
             (defn helper [] (a/f 1))\n(deftest ^:slow f-test (is (helper)))\n\
             (t/deftest g-test (letfn [(k [] (a/g 1))] (k)))\n(defspec sp 100 (a/g 1))\n",
        ),
    ];
    let g = graph(&files);
    expect(&g, "a-test/f-test", &["a-test/helper high"]);
    expect(&g, "a-test/g-test", &["a-test/g-test.k high"]);
    expect(&g, "a-test/sp", &["a/g high"]);
    assert_eq!(dead(&files), BTreeSet::from(["a/unused".to_string()]));
}

#[test]
fn clojure_gen_class_methods_are_entries() {
    let dead = dead(&[
        (
            "m.clj",
            "(ns m (:gen-class :methods [[foo [] int] ^:static [bar [] int]] :prefix \"p-\" :init init))\n\
             (defn p-foo [this] 1)\n(defn p-bar [] 1)\n(defn p-init [] 1)\n(defn p-main [& a] 1)\n\
             (defn p-toString [this] 1)\n(defn p-other [] 1)\n(defn -foo [] 1)\n",
        ),
        (
            "n.clj",
            "(ns n (:gen-class :extends java.lang.Thread))\n(defn -run [this] 1)\n(defn plain [] 1)\n",
        ),
        (
            "o.clj",
            "(ns o (:gen-class))\n(defn -main [] 1)\n(defn -zoo [] 1)\n",
        ),
        (
            "p.clj",
            "(ns p)\n(gen-class :name p.X :prefix \"x-\" :methods [[foo [] int]])\n(defn x-foo [this] 1)\n",
        ),
    ]);
    let want = ["m/-foo", "m/p-other", "n/plain", "o/-zoo"];
    assert_eq!(dead, want.iter().map(|s| s.to_string()).collect());
}

#[test]
fn clojure_letfn_body_values_are_uses() {
    let dead = dead(&[(
        "a.clj",
        "(ns a)\n(defn u [] (letfn [(k [x] x) (i [x] x) (gone [x] x)] {:a k :b [i]}))\n(u)\n\
         (defn v [] (letfn [(k [x] x)] k))\n(v)\n(defn w [] 1)\n(defn x [r] (with-open [y r] w))\n(x 1)\n",
    )]);
    assert_eq!(dead, BTreeSet::from(["a/u.gone".to_string()]));
}

#[test]
fn clojure_locals_of_threads_and_key_patterns() {
    let g = graph(&[(
        "a.clj",
        "(ns a)\n(defn f [x] x)\n(defn g [x] x)\n(defn u [x] (as-> x f (f 1) (g f)))\n\
         (defn v [x] (-> x (as-> f (f 1) (g f))))\n(defn w [x] (as-> (f x) y (g y)))\n\
         (defn x [{:keys [::f :g]}] (f 1) (g 1))\n",
    )]);
    expect(&g, "a/u", &["a/g high"]);
    expect(&g, "a/v", &["a/g high"]);
    expect(&g, "a/w", &["a/f high", "a/g high"]);
    expect(&g, "a/x", &[]);
}
