//! Julia: which methods a call reaches (by count and certain type of its
//! arguments), calls written with pipes, composition and broadcast, values
//! that are called, macros, and the methods nothing in the tree calls.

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

/// What each callable calls, as `caller -> line of callee, confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(files, &["-t", "json", "--no-entry-nodes"]);
    let node = |id: &serde_json::Value| doc["callables"][id.as_str().unwrap()].clone();
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let (src, dst) = (node(&e["src"]), node(&e["dst"]));
            format!(
                "{} -> {}:{} {}",
                src["qualified_name"].as_str().unwrap(),
                dst["qualified_name"].as_str().unwrap(),
                dst["start_line"],
                e["confidence"].as_str().unwrap()
            )
        })
        .collect()
}

fn of(all: &BTreeSet<String>, caller: &str) -> Vec<String> {
    let head = format!("{caller} -> ");
    all.iter()
        .filter_map(|e| e.strip_prefix(&head).map(str::to_string))
        .collect()
}

fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(
        files,
        &[
            "--no-graph",
            "--dead-code",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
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
fn pipes_composition_and_broadcast_are_calls() {
    let e = edges(&[(
        "a.jl",
        "f(x) = x
g(x) = x
pipe(x) = x |> f |> g
elementwise(xs) = xs .|> f
broadcast_(xs) = f.(xs)
compose(x) = (f ∘ g)(x)
invoked(x) = Base.invokelatest(f, x)
value(xs) = map(f, xs)
param(f, x) = x |> f
",
    )]);
    assert_eq!(of(&e, "pipe"), ["f:1 high", "g:2 high"]);
    assert_eq!(of(&e, "elementwise"), ["f:1 high"]);
    assert_eq!(of(&e, "broadcast_"), ["f:1 high"]);
    assert_eq!(of(&e, "compose"), ["f:1 high", "g:2 high"]);
    assert_eq!(of(&e, "invoked"), ["f:1 high"]);
    // A function handed on is a value; a parameter hides the function.
    assert!(of(&e, "value").is_empty(), "{e:?}");
    assert!(of(&e, "param").is_empty(), "{e:?}");
}

#[test]
fn methods_are_chosen_by_argument_count() {
    let e = edges(&[(
        "a.jl",
        "f(x) = 1
f(x, y; k = 1) = 2
f(x, y, z, w = 1) = 3
v(x, xs...) = 1
v() = 2
one() = f(1)
two() = f(1, 2; k = 3)
three() = f(1, 2, 3)
splat(xs) = f(1, xs...)
none() = f()
many() = v(1, 2, 3)
block(x) = f(x) do y
  y
end
",
    )]);
    assert_eq!(of(&e, "one"), ["f:1 high"]);
    assert_eq!(of(&e, "two"), ["f:2 high"]);
    assert_eq!(of(&e, "three"), ["f:3 high"]);
    assert_eq!(of(&e, "splat"), ["f:1 medium", "f:2 medium", "f:3 medium"]);
    // No method shown takes the call: it keeps them all as a guess.
    assert_eq!(of(&e, "none"), ["f:1 medium", "f:2 medium", "f:3 medium"]);
    assert_eq!(of(&e, "many"), ["v:4 high"]);
    assert_eq!(of(&e, "block"), ["f:2 high"]);
}

#[test]
fn methods_are_chosen_by_types_that_are_certain() {
    let e = edges(&[(
        "a.jl",
        "struct A end
struct B end
f(x::A) = 1
f(x::B) = 2
v(::Val{404}) = 1
v(::Val{500}) = 2
s(x::Number) = 1
s(x::AbstractString) = 2
r(::Type{MIME\"text/html\"}) = 1
r(::Type{MIME\"text/plain\"}) = 2
page() = r(MIME\"text/html\")
typed(x::A) = f(x)
unknown(x) = f(x)
again(x::A) = begin x = other(x); f(x) end
inner(x::A) = map(x -> f(x), [])
var(x::B) where B = f(x)
val() = v(Val(404))
text() = s(\"a\")
number() = s(1)
",
    )]);
    let both = ["f:3 medium", "f:4 medium"];
    assert_eq!(of(&e, "typed"), ["f:3 high"]);
    assert_eq!(of(&e, "unknown"), both);
    assert_eq!(of(&e, "again"), both);
    assert_eq!(of(&e, "inner"), both);
    assert_eq!(of(&e, "var"), both);
    assert_eq!(of(&e, "val"), ["v:5 high"]);
    assert_eq!(of(&e, "text"), ["s:8 high"]);
    assert_eq!(of(&e, "number"), ["s:7 high"]);
    assert_eq!(of(&e, "page"), ["r:9 high"]);
}

#[test]
fn a_value_of_a_type_is_called() {
    let e = edges(&[
        (
            "Net/src/Net.jl",
            "module Net
export Model, Layer
abstract type Layer end
struct Model <: Layer
  w
end
(m::Model)(x) = helper(m.w)
(l::Layer)(x, y) = 1
helper(x) = x
declared(m::Model) = m(1)
local_() = begin m = Model(1); m(2) end
built(x) = Model(1)(x)
above(m::Model) = m(1, 2)
piped(m::Model, x) = x |> m
untyped(m) = m(1)
reset(m::Model) = begin m = other(); m(1) end
end
",
        ),
        // Another package's type of the same name.
        (
            "App/src/App.jl",
            "module App\nusing Flux: Model\nuse(m::Model) = m(1)\nend\n",
        ),
    ]);
    assert_eq!(of(&e, "Net.(::Model)"), ["Net.helper:9 high"]);
    for caller in ["declared", "local_", "built", "piped"] {
        let caller = format!("Net.{caller}");
        assert_eq!(of(&e, &caller), ["Net.(::Model):7 high"], "{caller}");
    }
    assert_eq!(of(&e, "Net.above"), ["Net.(::Layer):8 high"]);
    for caller in ["Net.untyped", "Net.reset", "App.use"] {
        assert!(of(&e, caller).is_empty(), "{caller}: {e:?}");
    }
}

#[test]
fn constructors_and_the_one_julia_writes() {
    let e = edges(&[(
        "a.jl",
        "struct P
  x
  y
end
P(x) = P(x, 1)
struct Q{T}
  v::T
  Q{T}(v) where {T} = new{T}(v)
end
Q(v) = Q{Int}(v)
Base.@kwdef struct K
  a = 1
  K(a) = new(a)
end
one() = P(1)
two() = P(1, 2)
plain() = Q(1)
braces() = Q{Int}(1)
keywords() = K(; a = 1)
new(x) = x
",
    )]);
    assert_eq!(of(&e, "one"), ["P:5 high"]);
    assert!(of(&e, "two").is_empty(), "{e:?}");
    assert!(of(&e, "P").is_empty(), "{e:?}");
    assert_eq!(of(&e, "plain"), ["Q:10 high"]);
    assert_eq!(of(&e, "braces"), ["Q:8 high"]);
    // `new` in a type is no function of the tree.
    assert_eq!(of(&e, "Q"), ["Q:8 high"]);
    assert_eq!(of(&e, "keywords"), ["K:13 medium"]);
}

#[test]
fn macros_operators_and_named_closures() {
    let e = edges(&[(
        "a.jl",
        "macro m(ex) gen(ex) end
macro path_str(s) gen(s) end
gen(x) = x
a ⊗ b = gen(a)
h = x -> gen(x)
use() = @m 1
text() = path\"a/b\"
op(a, b) = a ⊗ b
call() = h(1)
default(x, y = gen(1)) = x
outside() = @test 1
",
    )]);
    assert_eq!(of(&e, "use"), ["@m:1 high"]);
    assert_eq!(of(&e, "text"), ["@path_str:2 high"]);
    assert_eq!(of(&e, "op"), ["⊗:4 high"]);
    assert_eq!(of(&e, "call"), ["h:5 high"]);
    for caller in ["@m", "@path_str", "⊗", "h", "default"] {
        assert_eq!(of(&e, caller), ["gen:3 high"], "{caller}");
    }
    assert!(of(&e, "outside").is_empty(), "{e:?}");
}

#[test]
fn a_name_from_outside_the_tree_is_not_the_trees() {
    let e = edges(&[
        ("a.jl", "using Other: zed\nf(x) = zed(x)\n"),
        ("b.jl", "zed(x) = 1\n"),
        (
            "c.jl",
            "Base.length(x::T) = 1\ng(x) = Base.length(x)\nh() = Base.length(1, 2)\n",
        ),
    ]);
    assert!(of(&e, "f").is_empty(), "{e:?}");
    // `Base` has methods the tree does not show.
    assert_eq!(of(&e, "g"), ["Base.length:1 medium"]);
    assert!(of(&e, "h").is_empty(), "{e:?}");
}

#[test]
fn methods_run_from_outside_the_tree_are_not_dead() {
    let d = dead(&[
        (
            "src/M.jl",
            "module M
import Base: show, +
include(\"b.jl\")
struct T end
function __init__() setup() end
setup() = 1
function Base.:(==)(a::T, b::T) true end
Base.:<(a::T, b::T) = true
+(a::T, b::T) = a
(t::T)(x) = 1
unused() = 1
run(; hook = by_default) = hook()
by_default() = 1
show_(x) = 1
end
",
        ),
        ("src/b.jl", "show(io, x::T) = 1\n"),
    ]);
    for live in [
        "M.__init__",
        "M.setup",
        "M.Base.==",
        "M.Base.<",
        "M.+",
        "M.(::T)",
        "M.show",
    ] {
        assert!(!d.contains(live), "{live}: {d:?}");
    }
    assert!(d.contains("M.unused") && d.contains("M.show_"), "{d:?}");
}

#[test]
fn a_function_declared_without_methods_gets_those_added_elsewhere() {
    let e = edges(&[
        (
            "P/src/P.jl",
            "module P\nmodule Api\nfunction size_of end\nuse(b) = size_of(b)\nend\nend\n",
        ),
        (
            "P/ext/Ext.jl",
            "module Ext\nusing P: Api\nApi.size_of(b::Int) = 1\ncall() = Api.size_of(1)\nend\n",
        ),
    ]);
    assert_eq!(of(&e, "P.Api.use"), ["Ext.Api.size_of:3 high"]);
    assert_eq!(of(&e, "Ext.call"), ["Ext.Api.size_of:3 high"]);
}
