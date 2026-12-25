//! Everyday Lua calls: module tables, `self`, constructors and inheritance,
//! `require` in its forms, locals by scope, and functions under string keys.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The graph of `files`.
fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// The edges of `files`, one `file:line callee:line confidence` each, are
/// `want` and no others.
#[track_caller]
fn edges(files: &[(&str, &str)], want: &[&str]) {
    let doc = graph(files);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap_or("")];
    let file = |n: &serde_json::Value| {
        let path = &doc["files"][n["file"].as_str().unwrap_or("")]["path"];
        let path = path.as_str().unwrap_or("").replace('\\', "/");
        let known = files.iter().map(|(f, _)| *f);
        known
            .filter(|f| path.ends_with(&format!("/{f}")))
            .max_by_key(|f| f.len())
            .unwrap_or("")
    };
    let mut got: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{} -> {}:{} {} {}",
                file(node(&e["src"])),
                e["site_line"],
                file(node(&e["dst"])),
                node(&e["dst"])["start_line"],
                node(&e["dst"])["qualified_name"].as_str().unwrap_or(""),
                e["confidence"].as_str().unwrap_or("")
            )
        })
        .collect();
    got.sort();
    let mut want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
}

/// A value read from an outside member is the library's function, though the
/// file replaces the member; only a call of the member reaches the function
/// written there. In a table of the tree the original is known.
#[test]
fn a_wrapped_library_function_is_the_librarys() {
    edges(
        &[
            (
                "w.lua",
                "local http = require(\"resty.http\")
local request_uri = http.request_uri
local function wrap(self, uri) return request_uri(self, uri) end
http.request_uri = wrap
local sock = require(\"socket\")
local real = sock.tcp
sock.tcp = function() return real() end
local fmt = string.format
string.format = function(...) return fmt(...) end
local function use() sock.tcp() http.request_uri({}, \"x\") string.format(\"a\") end
use()
local T = {}
function T.f() end
local old = T.f
T.f = function() old() end
",
            ),
            (
                "more.lua",
                "local s = require(\"sock\")
local old = s.k
function s.k() return old() end
local T = { orig = s.k }
T.keep = s.k
local function get() return s.k end
local function use() T.orig(); T.keep(); get()(); s.k(); s:k() end
s.r = function() return s.r() end
",
            ),
            (
                "host.lua",
                "local fmt = string.format
string.format = function(...) return fmt(...) end
local note = vim.notify
vim.notify = function(...) return note(...) end
local log = ngx.log
function ngx.log(...) return log(...) end
local real = require(\"http\").get
local function wrap(...) return real(...) end
require(\"http\").get = wrap
",
            ),
        ],
        &[
            "more.lua:7 -> more.lua:3 s.k high",
            "more.lua:7 -> more.lua:3 s.k high",
            "more.lua:7 -> more.lua:6 get high",
            "more.lua:8 -> more.lua:8 s.r high",
            "w.lua:10 -> w.lua:3 wrap high",
            "w.lua:10 -> w.lua:7 sock.tcp high",
            "w.lua:10 -> w.lua:9 string.format high",
            "w.lua:15 -> w.lua:13 T.f high",
        ],
    );
}

/// The caller `require`s the file that adds the member and returns the
/// table.
#[test]
fn a_module_that_returns_an_extended_library() {
    edges(
        &[
            ("s.lua", "function string.trim(s) return s end
table.copy = function(t) return t end
local M = require(\"ext\")
function M.extra() end
local function same() string.trim(\"a\") table.copy({}) string.format(\"x\") (\"a\"):trim() M.extra() end
same()
return M
"),
            ("t.lua", "local S = require(\"s\")
local function other() string.trim(\"b\") table.insert({}, 1) S.extra() S.gone() end
other()
"),
        ],
        &[
            "s.lua:5 -> s.lua:1 string.trim high",
            "s.lua:5 -> s.lua:1 string.trim medium",
            "s.lua:5 -> s.lua:2 table.copy high",
            "s.lua:5 -> s.lua:4 M.extra high",
            "t.lua:2 -> s.lua:1 string.trim high",
            "t.lua:2 -> s.lua:4 M.extra high",
        ],
    );
}

/// What a file writes onto a module from outside the tree is that member in
/// the file, and a guess in another; the module's own members have no edge.
#[test]
fn members_written_onto_an_outside_module() {
    edges(
        &[
            (
                "far.lua",
                "local tasty = require 'tasty'
local function f() tasty.helper() tasty.nothere() end
f()
",
            ),
            (
                "noise.lua",
                "local N = {}
function N.other() end
function N.close() end
function N.nothere() end
return N
",
            ),
            (
                "t.lua",
                "local tasty = require 'tasty'
local assert = tasty.assert
assert.is_function = function(x) return x end
function tasty.helper() end
local function patched() assert.is_function(1) tasty.helper() assert.other(2) end
patched()
local s = require(\"socket\")
s.connect = function() end
local function later() s.connect() s.close() end
later()
",
            ),
        ],
        &[
            "far.lua:2 -> t.lua:4 tasty.helper medium",
            "t.lua:5 -> t.lua:3 assert.is_function high",
            "t.lua:5 -> t.lua:4 tasty.helper high",
            "t.lua:9 -> t.lua:8 s.connect high",
        ],
    );
    edges(
        &[
            (
                "more.lua",
                "local M = require(\"ext\")
function M.extra() end
M.dup = function() end
M.dup = function() end
local old = M.log
M.log = function() old() end
M.log = old
local function near() M.extra(); M.dup(); M.log(); M.sub.extra(); M.new().extra() end
local e = M.extra
local function al() e() end
M.self = M.self
local function cyc() M.self() end
return M
",
            ),
            (
                "via.lua",
                "local m = require(\"more\")
local function via() m.extra(); m.zilch() end
",
            ),
            (
                "fix_spec.lua",
                "local M = require(\"ext\")
function M.stub() end
M.stub()
",
            ),
            (
                "use.lua",
                "local M = require(\"ext\")
local function use() M.stub() end
",
            ),
        ],
        &[
            "more.lua:8 -> more.lua:2 M.extra high",
            "more.lua:8 -> more.lua:3 M.dup medium",
            "more.lua:8 -> more.lua:4 M.dup medium",
            "more.lua:8 -> more.lua:6 M.log medium",
            "via.lua:2 -> more.lua:2 M.extra high",
        ],
    );
}

/// `string.trim = function` and the like.
#[test]
fn members_written_onto_a_host_table() {
    edges(
        &[
            ("a.lua", "function string.trim(s) end
table.copy = function(t) end
function math.round(x) end
vim.foo = function() end
ngx.x = function() end
function vim.api.mine() end
local function go() string.trim(\"a\"); table.copy({}); math.round(1); vim.foo(); ngx.x(); vim.api.mine(); string.format(\"x\"); vim.bar(); (\"x\"):trim() end
"),
            ("b.lua", "local function far() string.trim(\"a\"); table.copy({}); math.round(1); vim.foo(); ngx.x(); vim.api.mine(); table.insert({}, 1); vim.bar() end
"),
        ],
        &[
            "a.lua:7 -> a.lua:1 string.trim high",
            "a.lua:7 -> a.lua:2 table.copy high",
            "a.lua:7 -> a.lua:3 math.round high",
            "a.lua:7 -> a.lua:4 vim.foo high",
            "a.lua:7 -> a.lua:5 ngx.x high",
            "a.lua:7 -> a.lua:6 vim.api.mine medium",
            "b.lua:1 -> a.lua:1 string.trim high",
            "b.lua:1 -> a.lua:2 table.copy high",
            "b.lua:1 -> a.lua:3 math.round high",
            "b.lua:1 -> a.lua:4 vim.foo medium",
            "b.lua:1 -> a.lua:5 ngx.x medium",
            "b.lua:1 -> a.lua:6 vim.api.mine medium",
        ],
    );
}

/// A module's functions through a local, `require` in place, `self` and `:`.
#[test]
fn a_module_tables_functions() {
    edges(
        &[
            (
                "m.lua",
                "local M = {}
local function priv() end
function M.f() priv() end
function M:g() self:h(); self.f() end
function M:h() M.f() end
M.k = function() M.f() end
return M
",
            ),
            (
                "a.lua",
                "local m = require(\"m\")
local function go() m.f(); m:g(); m.k() end
go()
",
            ),
            (
                "b.lua",
                "local function go2() require(\"m\").f(); require(\"m\"):g() end
go2()
",
            ),
        ],
        &[
            "a.lua:2 -> m.lua:3 M.f high",
            "a.lua:2 -> m.lua:4 M:g high",
            "a.lua:2 -> m.lua:6 M.k high",
            "b.lua:1 -> m.lua:3 M.f high",
            "b.lua:1 -> m.lua:4 M:g high",
            "m.lua:3 -> m.lua:2 priv high",
            "m.lua:4 -> m.lua:3 M.f high",
            "m.lua:4 -> m.lua:5 M:h high",
            "m.lua:5 -> m.lua:3 M.f high",
            "m.lua:6 -> m.lua:3 M.f high",
        ],
    );
    edges(
        &[
            (
                "foo/init.lua",
                "local M = {}
function M.start() end
return M
",
            ),
            (
                "foo/bar.lua",
                "local M = {}
function M.start() end
return M
",
            ),
            (
                "main.lua",
                "local foo = require \"foo\"
local bar = require \"foo.bar\"
local function go() foo.start(); bar.start() end
",
            ),
        ],
        &[
            "main.lua:3 -> foo/bar.lua:2 M.start high",
            "main.lua:3 -> foo/init.lua:2 M.start high",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local function f(x) end
local function go() f \"x\"; f { 1 }; f [[x]]; M.g \"y\"; M:h { 2 } end
M = {}
function M.g() end
function M:h() end
",
        )],
        &[
            "a.lua:2 -> a.lua:1 f high",
            "a.lua:2 -> a.lua:1 f high",
            "a.lua:2 -> a.lua:1 f high",
            "a.lua:2 -> a.lua:4 M.g high",
            "a.lua:2 -> a.lua:5 M:h high",
        ],
    );
    edges(
        &[
            (
                "m.lua",
                "local M = {}
function M.f() end
return M
",
            ),
            (
                "n.lua",
                "local M = {}
function M.f() end
return M
",
            ),
            (
                "a.lua",
                "local function a() local x = require(\"m\"); x.f() end
local function b() local x = require(\"n\"); x.f() end
",
            ),
        ],
        &["a.lua:1 -> m.lua:2 M.f high", "a.lua:2 -> n.lua:2 M.f high"],
    );
}

/// A local function is one from its statement to the end of its block; a
/// name another block or file holds is not called.
#[test]
fn a_local_function_is_seen_in_its_block() {
    edges(
        &[
            (
                "a.lua",
                "local function before() later() end
local function later() end
local function after() later() end
do
  local function inner() end
  inner()
end
local function out() inner() end
local function shadow() later() local function later() end later() end
",
            ),
            (
                "b.lua",
                "local function x() later(); priv2() end
",
            ),
            (
                "c.lua",
                "local function priv2() end
",
            ),
        ],
        &[
            "a.lua:3 -> a.lua:2 later high",
            "a.lua:9 -> a.lua:2 later high",
            "a.lua:9 -> a.lua:9 later high",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local fact
fact = function(n) return fact(n-1) end
local fwd
local function go() fwd() end
function fwd() end
local f2 = function() f2() end
",
        )],
        &[
            "a.lua:2 -> a.lua:2 fact high",
            "a.lua:4 -> a.lua:5 fwd high",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local function f() end
local function g() f() end
local function f() end
local function h() f() end
",
        )],
        &["a.lua:2 -> a.lua:1 f high", "a.lua:4 -> a.lua:3 f high"],
    );
    edges(
        &[(
            "a.lua",
            "local M = {}
function M.run()
  local function step() end
  local function loop() step(); loop() end
  loop()
end
function M.other() step() end
return M
",
        )],
        &[
            "a.lua:4 -> a.lua:3 step high",
            "a.lua:4 -> a.lua:4 loop high",
            "a.lua:5 -> a.lua:4 loop high",
        ],
    );
    edges(
        &[
            (
                "a.lua",
                "local M = {}
function M.setup() end
return M
",
            ),
            (
                "b.lua",
                "local M = {}
function M.go() M.setup() end
return M
",
            ),
        ],
        &[],
    );
}

/// Functions under string keys, in nested tables and in a returned literal.
#[test]
fn functions_of_returned_and_nested_tables() {
    edges(
        &[
            (
                "t.lua",
                "local function helper() end
return {
  run = function() helper() end,
  stop = helper,
  [\"quoted\"] = function() end,
  nested = { deep = function() end },
}
",
            ),
            (
                "other.lua",
                "local O = {}
function O.run() end
return O
",
            ),
            (
                "main.lua",
                "local t = require(\"t\")
local function go() t.run(); t.stop(); t.quoted(); t[\"quoted\"](); t.nested.deep() end
",
            ),
        ],
        &[
            "main.lua:2 -> t.lua:1 helper high",
            "main.lua:2 -> t.lua:3 t.run high",
            "main.lua:2 -> t.lua:5 t.quoted high",
            "main.lua:2 -> t.lua:5 t.quoted high",
            "main.lua:2 -> t.lua:6 t.nested.deep high",
            "t.lua:3 -> t.lua:1 helper high",
        ],
    );
    edges(
        &[
            (
                "a.lua",
                "local M = { api = {} }
function M.api.get() end
function M.api:post() self.get() end
M.api.v2 = { put = function() end }
local function go() M.api.get(); M.api:post(); M.api.v2.put() end
return M
",
            ),
            (
                "b.lua",
                "local m = require(\"a\")
local function go() m.api.get(); m.api:post(); m.api.v2.put() end
",
            ),
        ],
        &[
            "a.lua:3 -> a.lua:2 M.api.get high",
            "a.lua:5 -> a.lua:2 M.api.get high",
            "a.lua:5 -> a.lua:3 M.api:post high",
            "a.lua:5 -> a.lua:4 M.api.v2.put high",
            "b.lua:2 -> a.lua:2 M.api.get high",
            "b.lua:2 -> a.lua:3 M.api:post high",
            "b.lua:2 -> a.lua:4 M.api.v2.put high",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local M = {}
M[\"get\"] = function() end
M[\"a-b\"] = function() end
local function go() M.get(); M[\"get\"](); M[\"a-b\"]() end
return M
",
        )],
        &[
            "a.lua:4 -> a.lua:2 M.get high",
            "a.lua:4 -> a.lua:2 M.get high",
            "a.lua:4 -> a.lua:3 M[\"a-b\"] high",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local k = \"x\"
local t = { [k] = function() end, [\"y\"] = function() end, z = function() end }
local u = {}
u[k] = function() end
local function go() t.y(); t.z()  end
",
        )],
        &["a.lua:5 -> a.lua:2 t.y high", "a.lua:5 -> a.lua:2 t.z high"],
    );
}

/// `return build` gives the caller `build`.
#[test]
fn a_module_that_is_a_function() {
    edges(
        &[
            (
                "f.lua",
                "return function(x) return x end
",
            ),
            (
                "g.lua",
                "local function build(x) return x end
return build
",
            ),
            (
                "main.lua",
                "local f = require(\"f\")
local g = require(\"g\")
local function go() f(1); g(2); require(\"g\")(3) end
",
            ),
        ],
        &[
            "main.lua:3 -> g.lua:1 build high",
            "main.lua:3 -> g.lua:1 build high",
        ],
    );
    edges(
        &[
            (
                "a.lua",
                "local M = {}
local function impl() end
M.f = impl
M.g = M.f
return M
",
            ),
            (
                "b.lua",
                "local m = require \"a\"
local function go() m.f(); m.g() end
",
            ),
        ],
        &[
            "b.lua:2 -> a.lua:2 impl high",
            "b.lua:2 -> a.lua:2 impl high",
        ],
    );
}

/// What a constructor returns has its class's members, and its base's.
#[test]
fn objects_have_their_classs_members() {
    edges(
        &[
            ("animal.lua", "local Animal = {}
Animal.__index = Animal
function Animal.new(name) local self = setmetatable({}, Animal); self:init(name); return self end
function Animal:init(name) self.name = name end
function Animal:speak() end
function Animal:eat() self:speak() end
return Animal
"),
            ("dog.lua", "local Animal = require(\"animal\")
local Dog = setmetatable({}, {__index = Animal})
Dog.__index = Dog
function Dog.new(name) local o = Animal.new(name); return setmetatable(o, Dog) end
function Dog:speak() Animal.speak(self); self:eat() end
return Dog
"),
            ("car.lua", "local Car = {}
Car.__index = Car
function Car.new() return setmetatable({}, Car) end
function Car:speak() end
function Car:drive() end
return Car
"),
            ("main.lua", "local Dog = require(\"dog\")
local Car = require(\"car\")
local function go()
  local d = Dog.new(\"x\")
  d:speak()
  d:eat()
  local c = Car.new()
  c:speak()
  c:drive()
  Car.new():drive()
end
"),
        ],
        &[
            "animal.lua:3 -> animal.lua:4 Animal:init high",
            "animal.lua:6 -> animal.lua:5 Animal:speak high",
            "dog.lua:4 -> animal.lua:3 Animal.new high",
            "dog.lua:5 -> animal.lua:5 Animal:speak high",
            "dog.lua:5 -> animal.lua:6 Animal:eat high",
            "main.lua:10 -> car.lua:3 Car.new high",
            "main.lua:10 -> car.lua:5 Car:drive high",
            "main.lua:4 -> dog.lua:4 Dog.new high",
            "main.lua:5 -> dog.lua:5 Dog:speak high",
            "main.lua:6 -> animal.lua:6 Animal:eat high",
            "main.lua:7 -> car.lua:3 Car.new high",
            "main.lua:8 -> car.lua:4 Car:speak high",
            "main.lua:9 -> car.lua:5 Car:drive high",
        ],
    );
    edges(
        &[
            (
                "a.lua",
                "local M = {}
function M:connect() end
function M:close() end
function M.new() return setmetatable({}, { __index = M }) end
return M
",
            ),
            (
                "d.lua",
                "local D = {}
function D:connect() end
return D
",
            ),
            (
                "b.lua",
                "local db = require(\"a\")
local S = {}
S.__index = S
function S.new() local o = setmetatable({}, S); o.db = db.new(); return o end
function S:run() self.db:connect(); self.db:close() end
return S
",
            ),
        ],
        &[
            "b.lua:4 -> a.lua:4 M.new high",
            "b.lua:5 -> a.lua:2 M:connect high",
            "b.lua:5 -> a.lua:3 M:close high",
        ],
    );
    edges(
        &[
            (
                "a.lua",
                "local B = {}
B.__index = B
function B:where() return self end
function B:limit() return self end
function B.new() return setmetatable({}, B) end
return B
",
            ),
            (
                "c.lua",
                "local C = {}
function C:limit() return self end
return C
",
            ),
            (
                "b.lua",
                "local B = require \"a\"
local function go() B.new():where():limit() end
",
            ),
        ],
        &[
            "b.lua:2 -> a.lua:3 B:where high",
            "b.lua:2 -> a.lua:4 B:limit high",
            "b.lua:2 -> a.lua:5 B.new high",
        ],
    );
    edges(
        &[
            ("a.lua", "local mt = { __index = { get = function(self) self:raw() end, raw = function() end } }
local _M = {}
local mt2 = { __index = _M }
function _M.new() return setmetatable({}, mt2) end
function _M.get(self) self:raw() end
function _M.raw(self) end
return _M
"),
            ("b.lua", "local x = require \"a\"
local function go() local o = x.new(); o:get(); local p, err = x:new(); p:raw() end
"),
            ("c.lua", "local _M = {}
function _M.get() end
function _M.raw() end
return _M
"),
        ],
        &[
            "a.lua:1 -> a.lua:1 mt.__index.raw high",
            "a.lua:5 -> a.lua:6 _M.raw high",
            "b.lua:2 -> a.lua:4 _M.new high",
            "b.lua:2 -> a.lua:4 _M.new high",
            "b.lua:2 -> a.lua:5 _M.get high",
            "b.lua:2 -> a.lua:6 _M.raw high",
        ],
    );
}

/// The table the receiver is, not another with the same method.
#[test]
fn two_tables_with_one_method_name() {
    edges(
        &[
            (
                "a.lua",
                "local A = {}
function A.handle() end
return A
",
            ),
            (
                "b.lua",
                "local B = {}
function B.only() end
return B
",
            ),
            (
                "main.lua",
                "local function go(x) x.handle(); x:only(); y.only(); handle() end
",
            ),
        ],
        &[
            "main.lua:1 -> a.lua:2 A.handle medium",
            "main.lua:1 -> b.lua:2 B.only medium",
            "main.lua:1 -> b.lua:2 B.only medium",
        ],
    );
    edges(
        &[
            (
                "a.lua",
                "local A = {}
local B = {}
function A.run() end
function B.run() end
function A:go() self.run(); self:run(); B.run() end
function B:go() self:run() end
local function f(x) x:run(); x.run() end
return A
",
            ),
            (
                "main.lua",
                "local a = require(\"a\")
local function go() a.run(); a:go() end
",
            ),
        ],
        &[
            "a.lua:5 -> a.lua:3 A.run high",
            "a.lua:5 -> a.lua:3 A.run high",
            "a.lua:5 -> a.lua:4 B.run high",
            "a.lua:6 -> a.lua:4 B.run high",
            "a.lua:7 -> a.lua:3 A.run medium",
            "a.lua:7 -> a.lua:3 A.run medium",
            "a.lua:7 -> a.lua:4 B.run medium",
            "a.lua:7 -> a.lua:4 B.run medium",
            "main.lua:2 -> a.lua:3 A.run high",
            "main.lua:2 -> a.lua:5 A:go high",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local M = {}
if x then
  function M.f() end
else
  function M.f() end
end
function M.g() M.f() end
return M
",
        )],
        &[
            "a.lua:7 -> a.lua:3 M.f medium",
            "a.lua:7 -> a.lua:5 M.f medium",
        ],
    );
}

/// Globals of another file: a function by its bare name is a guess, since
/// it may be another program's.
#[test]
fn a_global_of_another_file() {
    edges(
        &[
            (
                "a.lua",
                "function gfun() end
Util = {}
function Util.f() end
function Util:m() end
",
            ),
            (
                "b.lua",
                "function gfun2() gfun(); Util.f(); Util:m() end
",
            ),
        ],
        &[
            "b.lua:1 -> a.lua:1 gfun medium",
            "b.lua:1 -> a.lua:3 Util.f high",
            "b.lua:1 -> a.lua:4 Util:m high",
        ],
    );
    edges(
        &[
            (
                "p.lua",
                "module(\"p\", package.seeall)
function open() helper() end
function helper() end
",
            ),
            (
                "q.lua",
                "require \"p\"
local function go() p.open() end
",
            ),
        ],
        &[
            "p.lua:2 -> p.lua:3 helper high",
            "q.lua:2 -> p.lua:2 open medium",
        ],
    );
}

/// `local f = M.f`, `M.f = impl` and a module that hands on others.
#[test]
fn an_alias_is_the_function_it_holds() {
    edges(
        &[
            (
                "m.lua",
                "local M = {}
function M.f() end
local function use() local f = M.f; f() end
local g = M.f
local function use2() g() end
return M
",
            ),
            (
                "a.lua",
                "local m = require(\"m\")
local f = m.f
local function go() f(); local h = m.f; h() end
local x = require(\"m\").f
local function go2() x() end
",
            ),
        ],
        &[
            "a.lua:3 -> m.lua:2 M.f high",
            "a.lua:3 -> m.lua:2 M.f high",
            "a.lua:5 -> m.lua:2 M.f high",
            "m.lua:3 -> m.lua:2 M.f high",
            "m.lua:5 -> m.lua:2 M.f high",
        ],
    );
    edges(
        &[
            (
                "init.lua",
                "return { a = require(\"lib.a\"), b = require \"lib.b\" }
",
            ),
            (
                "lib/a.lua",
                "local M = {}
function M.go() end
return M
",
            ),
            (
                "lib/b.lua",
                "local M = {}
function M.go() end
return M
",
            ),
            (
                "lib/main.lua",
                "local M = {}
M.a = require(\"lib.a\")
function M.x() M.a.go() end
local function y() require(\"lib.b\").go() end
",
            ),
        ],
        &[
            "lib/main.lua:3 -> lib/a.lua:2 M.go high",
            "lib/main.lua:4 -> lib/b.lua:2 M.go high",
        ],
    );
}

/// `pcall(require, "m")` binds its second result.
#[test]
fn a_protected_require_loads_the_module() {
    edges(
        &[
            ("mod.lua", "local M = {}
function M.f() end
return M
"),
            ("a.lua", "local ok, mod = pcall(require, \"mod\")
local function go() if ok then mod.f() end end
"),
            ("b.lua", "local function go() local ok, m = pcall(require, \"mod\"); m.f(); local ok2, z = xpcall(require, debug.traceback, \"mod\"); z.f() end
"),
            ("c.lua", "local M = {}
function M.f() end
return M
"),
        ],
        &[
            "a.lua:2 -> mod.lua:2 M.f high",
            "b.lua:1 -> mod.lua:2 M.f high",
            "b.lua:1 -> mod.lua:2 M.f high",
        ],
    );
}

/// A member another file replaces may be either function; the one kept in a
/// local beforehand is not its replacement.
#[test]
fn a_replaced_member_is_either() {
    edges(
        &[
            (
                "a.lua",
                "T = {}
function T.pick(a) end
function T.go() T.pick(1) end
",
            ),
            (
                "b.lua",
                "local old = T.pick
function T.pick(a) return old(a) end
T.sel = T.pick
",
            ),
            (
                "c.lua",
                "function T.sel() end
function T.use() T.sel(); T.pick() end
",
            ),
        ],
        &[
            "a.lua:3 -> a.lua:2 T.pick medium",
            "a.lua:3 -> b.lua:2 T.pick medium",
            "b.lua:2 -> a.lua:2 T.pick high",
            "c.lua:2 -> a.lua:2 T.pick medium",
            "c.lua:2 -> a.lua:2 T.pick medium",
            "c.lua:2 -> b.lua:2 T.pick medium",
            "c.lua:2 -> b.lua:2 T.pick medium",
            "c.lua:2 -> c.lua:1 T.sel medium",
        ],
    );
    edges(
        &[(
            "a.lua",
            "local host = require(\"host\")
local seen = host.log
host.log = function() end
host.log(\"x\")
host.log = seen
local function go() host.log(\"y\") end
",
        )],
        &["a.lua:6 -> a.lua:3 host.log medium"],
    );
}

/// `require("zip")` is more likely a library than `plugins/zip.lua`.
#[test]
fn a_module_out_of_place_is_a_guess() {
    edges(
        &[
            (
                "plugins/zip.lua",
                "local M = {}
function M.new() end
function M.pack() end
return M
",
            ),
            (
                "core/use.lua",
                "local ok, zip = pcall(require, \"zip\")
local function go() zip.pack(); zip.level() end
",
            ),
            (
                "core/level.lua",
                "local M = {}
function M.level() end
return M
",
            ),
        ],
        &["core/use.lua:2 -> plugins/zip.lua:3 M.pack medium"],
    );
}

/// A module's `insert` is not `table.insert`.
#[test]
fn names_of_the_host_library() {
    edges(
        &[
            (
                "t.lua",
                "local M = {}
function M.insert() end
function M.format() end
function M.print() end
function M.foo() end
return M
",
            ),
            (
                "a.lua",
                "local t = {}
local function go() foo(); table.insert(t, 1); string.format(\"x\"); print(t) end
local m = require(\"t\")
local function mine() m.insert(t, 1); m.format(\"x\"); m.print(t) end
",
            ),
        ],
        &[
            "a.lua:4 -> t.lua:2 M.insert high",
            "a.lua:4 -> t.lua:3 M.format high",
            "a.lua:4 -> t.lua:4 M.print high",
        ],
    );
    edges(
        &[
            ("a.lua", "local M = {}
function M.format() end
function M:sub() end
function M.insert() end
local function go(s) s:sub(1); (\"x\"):format(1); s:format(); string.format(\"x\"); table.insert({}, 1) end
return M
"),
        ],
        &[
        ],
    );
    edges(
        &[
            ("a.lua", "local function gen() coroutine.yield(1) end
local function go() local c = coroutine.create(gen); coroutine.resume(c); local w = coroutine.wrap(function() gen() end); w() end
local M = {}
function M.yield() end
function M.create() end
return M
"),
        ],
        &[
            "a.lua:2 -> a.lua:1 gen high",
        ],
    );
}

/// Callbacks handed to a function.
#[test]
fn a_handed_function_is_called_by_its_name() {
    edges(
        &[(
            "a.lua",
            "local function cb() end
local function each(f) f() end
local function go() each(cb); each(function() cb() end); pcall(cb); xpcall(cb, print) end
",
        )],
        &[
            "a.lua:3 -> a.lua:1 cb high",
            "a.lua:3 -> a.lua:2 each high",
            "a.lua:3 -> a.lua:2 each high",
        ],
    );
}

/// A function under a key is called by what has the table: never a certain
/// dead one, and what it calls runs.
#[test]
fn a_keyed_function_keeps_what_it_calls() {
    let dir = TempDir::new().unwrap();
    let body = "local function used() end\nlocal function unused() end\n\
                return { [\"a/b\"] = function() used() end }\n";
    fs::write(dir.path().join("a.lua"), body).unwrap();
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["--dead-code", "--no-graph", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    let mut got: Vec<(&str, &str)> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let of = |k: &str| f[k].as_str().unwrap_or("");
            (of("qualified_name"), of("confidence"))
        })
        .collect();
    got.sort();
    assert_eq!(got, [("a[\"a/b\"]", "low"), ("unused", "medium")]);
}
