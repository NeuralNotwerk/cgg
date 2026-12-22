//! `--externals`: one row per language plugin.
//!
//! Each row is a small tree with an in-tree module the code calls (which
//! must never be reported), a dependency it imports and calls, and the
//! language's process / native / system forms where it has them. The row
//! names the `(kind, library)` pairs the report must contain and the
//! names it must not.
//!
//! `every_registered_language_has_a_row_or_a_reason` fails when a
//! registered plugin id has no row here and is not in `EXTERNALS_NA`, so
//! "every language" is a gate rather than a promise: a new plugin cannot
//! land without saying how it reaches outside its tree.

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

fn report(dir: &Path) -> serde_json::Value {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args([
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("externals JSON on stdout")
}

/// Languages with no external-library concept cgg can read, and why.
pub const EXTERNALS_NA: &[(&str, &str)] = &[
    (
        "glsl",
        "GLSL has no library mechanism: a shader's `#include` names files of its own tree, and every other call is a built-in function or type constructor of the shading language",
    ),
    (
        "graphql",
        "SDL has no import mechanism; a schema names only its own types",
    ),
    (
        "apex",
        "Apex has no import mechanism: platform namespaces (System, Database, Schema) are built in, and a managed package's classes are named only by namespace prefix",
    ),
    (
        "sql",
        "SQL has no import mechanism: a procedure names another by schema, and a schema belongs to the database, not to a library or package",
    ),
];

struct Row {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(kind, library)` pairs that must be reported.
    expect: &'static [(&'static str, &'static str)],
    /// Library names that must not be reported (in-tree modules).
    forbid: &'static [&'static str],
}

const ROWS: &[Row] = &[
    Row {
        lang: "rust",
        files: &[
            (
                "src/lib.rs",
                "mod util;\nuse serde_json::Value;\nuse crate::util::helper;\n\
                 #[link(name = \"z\")]\nextern \"C\" { fn compress(); }\n\
                 pub fn run() {\n    helper();\n    let v: Value = serde_json::from_str(\"1\").unwrap();\n\
                 \x20   std::process::Command::new(\"git\").status();\n    std::fs::read(\"x\");\n    unsafe { compress() };\n}\n",
            ),
            ("src/util.rs", "pub fn helper() {}\n"),
        ],
        expect: &[
            ("third-party", "serde_json"),
            ("process", "git"),
            ("stdlib", "std"),
            ("native", "z"),
        ],
        forbid: &["util", "crate"],
    },
    Row {
        lang: "python",
        files: &[
            ("app/__init__.py", ""),
            ("app/util.py", "def helper():\n    pass\n"),
            (
                "app/main.py",
                "import requests\nimport subprocess\nimport ctypes\nfrom app import util\n\
                 def run():\n    util.helper()\n    requests.get('u')\n    subprocess.run(['git', 'status'])\n    ctypes.CDLL('libz.so.1')\n",
            ),
        ],
        expect: &[
            ("third-party", "requests"),
            ("process", "git"),
            ("native", "libz.so.1"),
        ],
        forbid: &["app", "util"],
    },
    Row {
        lang: "kivy",
        files: &[
            ("app/__init__.py", ""),
            ("app/main.py", "import kivy\ndef go():\n    pass\n"),
            (
                "app/ui.kv",
                "#:import webbrowser webbrowser\n#:import mdc kivymd.uix.button\n<Root>:\n    on_press: webbrowser.open('u')\n",
            ),
        ],
        expect: &[("third-party", "kivymd")],
        forbid: &["app"],
    },
    Row {
        lang: "ql",
        files: &[
            (
                "lib/Local.qll",
                "predicate helper(int x) { x = 1 }\nclass Sink extends string { Sink() { this = \"s\" } \
                 string describe() { result = this } }\n",
            ),
            (
                "q/F.ql",
                "import semmle.M\nimport lib.Local\nfrom int x, Sink k, string s where helper(x) \
                 and M::getType() = 1 and k.describe() = s and s.toString() = \"a\" select x\n",
            ),
        ],
        // A class whose name is no file stem is the tree's; a member of a
        // primitive (`string`) is built in, never a library named for it.
        expect: &[("third-party", "semmle"), ("stdlib", "ql-builtins")],
        forbid: &["Local", "Sink", "string"],
    },
    Row {
        lang: "javascript",
        files: &[
            (
                "src/util.js",
                "function helper() {}\nmodule.exports = { helper };\n",
            ),
            (
                "src/index.js",
                "const axios = require('axios');\nconst { helper } = require('./util');\nconst cp = require('child_process');\n\
                 function run() { helper(); axios.get('u'); cp.execSync('ls -la'); }\nmodule.exports = { run };\n",
            ),
        ],
        expect: &[("third-party", "axios"), ("process", "ls")],
        forbid: &["./util", "util"],
    },
    Row {
        lang: "typescript",
        files: &[
            ("src/util.ts", "export function helper() {}\n"),
            (
                "src/index.ts",
                "import express from 'express';\nimport { helper } from './util';\nexport function run() { helper(); express(); }\n",
            ),
        ],
        expect: &[("third-party", "express")],
        forbid: &["./util", "util"],
    },
    Row {
        lang: "go",
        files: &[
            ("go.mod", "module example.com/app\n"),
            ("util/util.go", "package util\n\nfunc Helper() {}\n"),
            (
                "main.go",
                "package main\n\nimport (\n\t\"os/exec\"\n\n\t\"example.com/app/util\"\n\t\"github.com/google/uuid\"\n)\n\n\
                 func run() {\n\tutil.Helper()\n\tuuid.NewString()\n\texec.Command(\"git\", \"status\")\n}\n",
            ),
        ],
        expect: &[
            ("third-party", "github.com/google/uuid"),
            ("process", "git"),
        ],
        forbid: &["example.com/app", "example.com/app/util"],
    },
    Row {
        lang: "java",
        files: &[
            (
                "com/acme/util/Helper.java",
                "package com.acme.util;\npublic class Helper { public static void help() {} }\n",
            ),
            (
                "com/acme/Main.java",
                "package com.acme;\nimport com.google.common.collect.ImmutableList;\nimport com.acme.util.Helper;\n\
                 class Main { void run() throws Exception { Helper.help(); ImmutableList.of(); Runtime.getRuntime().exec(\"git status\"); System.loadLibrary(\"native\"); } }\n",
            ),
        ],
        expect: &[
            ("third-party", "com.google.common"),
            ("process", "git"),
            ("native", "native"),
        ],
        forbid: &["com.acme"],
    },
    Row {
        lang: "kotlin",
        files: &[
            ("a/Util.kt", "package a\nfun helper() {}\n"),
            (
                "a/Main.kt",
                "package a\nimport okhttp3.OkHttpClient\nfun run() { helper(); OkHttpClient().newBuilder() }\n",
            ),
        ],
        expect: &[("third-party", "okhttp3")],
        forbid: &["a"],
    },
    Row {
        lang: "c",
        files: &[
            ("util.h", "void helper(void);\n"),
            ("util.c", "#include \"util.h\"\nvoid helper(void) {}\n"),
            (
                "main.c",
                "#include <curl/curl.h>\n#include <unistd.h>\n#include <dlfcn.h>\n#include <stdlib.h>\n#include \"util.h\"\n\
                 void run(void) { helper(); curl_easy_init(); fork(); system(\"ls -la\"); dlopen(\"libm.so.6\", 0); }\n",
            ),
        ],
        expect: &[
            ("third-party", "curl"),
            ("system", "posix"),
            ("process", "ls"),
            ("native", "libm.so.6"),
        ],
        forbid: &["util"],
    },
    Row {
        lang: "cpp",
        files: &[
            ("util.hpp", "namespace app { void helper(); }\n"),
            (
                "util.cpp",
                "#include \"util.hpp\"\nnamespace app { void helper() {} }\n",
            ),
            (
                "main.cpp",
                "#include <boost/algorithm/string.hpp>\n#include \"util.hpp\"\nvoid run() { app::helper(); boost::split(); }\n",
            ),
        ],
        expect: &[("third-party", "boost")],
        forbid: &["app", "util"],
    },
    Row {
        lang: "csharp",
        files: &[
            (
                "Util.cs",
                "namespace App { public static class Util { public static void Helper() {} } }\n",
            ),
            (
                "Main.cs",
                "using Newtonsoft.Json;\nusing System.Diagnostics;\nnamespace App {\n class P { void Run() { Util.Helper(); JsonConvert.SerializeObject(1); Process.Start(\"git\"); } }\n}\n",
            ),
        ],
        expect: &[("third-party", "Newtonsoft.Json"), ("process", "git")],
        forbid: &["App"],
    },
    Row {
        lang: "bash",
        files: &[
            ("lib.sh", "helper() { :; }\n"),
            (
                "run.sh",
                "#!/bin/bash\nsource ./lib.sh\nrun() {\n  helper\n  git status\n  jq . f.json\n}\ncurl -s https://x\n",
            ),
        ],
        expect: &[("process", "git"), ("process", "jq"), ("process", "curl")],
        forbid: &["helper"],
    },
    Row {
        lang: "ruby",
        files: &[
            ("util.rb", "module Util\n  def self.helper; end\nend\n"),
            (
                "main.rb",
                "require 'nokogiri'\nrequire_relative 'util'\ndef run\n  Util.helper\n  Nokogiri::HTML('x')\n  system('git status')\nend\n",
            ),
        ],
        expect: &[("third-party", "nokogiri"), ("process", "git")],
        forbid: &["util", "Util"],
    },
    Row {
        lang: "swift",
        files: &[
            ("Util.swift", "func helper() {}\n"),
            (
                "Main.swift",
                "import Alamofire\nfunc run() { helper(); AF.request(\"u\") }\n",
            ),
        ],
        expect: &[("third-party", "Alamofire")],
        forbid: &["Util"],
    },
    Row {
        lang: "lua",
        files: &[
            (
                "util.lua",
                "local M = {}\nfunction M.helper() end\nreturn M\n",
            ),
            (
                "main.lua",
                "local cjson = require(\"cjson\")\nlocal util = require(\"util\")\nfunction run()\n  util.helper()\n  cjson.encode({})\n  os.execute(\"ls -la\")\nend\n",
            ),
        ],
        expect: &[("third-party", "cjson"), ("process", "ls")],
        forbid: &["util"],
    },
    Row {
        lang: "php",
        files: &[
            (
                "src/Util.php",
                "<?php\nnamespace App;\nclass Util { public static function helper() {} }\n",
            ),
            (
                "src/main.php",
                "<?php\nnamespace App;\nuse GuzzleHttp\\Client;\nfunction run() { Util::helper(); $c = new Client(); exec(\"ls -la\"); }\n",
            ),
        ],
        expect: &[("third-party", "GuzzleHttp\\Client"), ("process", "ls")],
        forbid: &["App"],
    },
    Row {
        lang: "dart",
        files: &[
            ("pubspec.yaml", "name: app\n"),
            ("lib/util.dart", "void helper() {}\n"),
            (
                "lib/main.dart",
                "import 'package:http/http.dart' as http;\nimport 'util.dart';\nimport 'dart:io';\nvoid run() { helper(); http.get(Uri()); Process.run('git', []); }\n",
            ),
        ],
        expect: &[("third-party", "http"), ("process", "git")],
        forbid: &["util.dart", "app"],
    },
    Row {
        lang: "scala",
        files: &[
            (
                "a/Util.scala",
                "package a\nobject Util { def helper(): Unit = () }\n",
            ),
            (
                "a/Main.scala",
                "package a\nimport cats.effect.IO\nobject Main { def run(): Unit = { Util.helper(); IO.println(\"x\") } }\n",
            ),
        ],
        expect: &[("third-party", "cats.effect")],
        forbid: &["a"],
    },
    Row {
        lang: "hcl",
        files: &[
            (
                "main.tf",
                "module \"vpc\" {\n  source = \"terraform-aws-modules/vpc/aws\"\n}\nmodule \"local\" {\n  source = \"./modules/local\"\n}\nprovider \"aws\" {\n  region = \"us-east-1\"\n}\n",
            ),
            ("modules/local/main.tf", "variable \"x\" {}\n"),
        ],
        expect: &[
            ("third-party", "terraform-aws-modules/vpc/aws"),
            ("third-party", "aws"),
        ],
        forbid: &["./modules/local"],
    },
    Row {
        lang: "zig",
        files: &[
            ("src/util.zig", "pub fn helper() void {}\n"),
            (
                "src/main.zig",
                "const std = @import(\"std\");\nconst zap = @import(\"zap\");\nconst util = @import(\"util.zig\");\npub fn run() void {\n    util.helper();\n    zap.start();\n}\n",
            ),
        ],
        expect: &[("third-party", "zap")],
        forbid: &["util.zig"],
    },
    Row {
        lang: "objc",
        files: &[
            ("Util.h", "@interface Util\n+ (void)helper;\n@end\n"),
            (
                "Util.m",
                "#import \"Util.h\"\n@implementation Util\n+ (void)helper {}\n@end\n",
            ),
            (
                "Main.m",
                "#import <AFNetworking/AFNetworking.h>\n#import \"Util.h\"\n@implementation Main\n- (void)run { [Util helper]; [AFHTTPSessionManager manager]; }\n@end\n",
            ),
        ],
        expect: &[("third-party", "AFNetworking")],
        forbid: &["Util"],
    },
    Row {
        lang: "r",
        files: &[
            ("R/util.R", "helper <- function() {}\n"),
            (
                "R/main.R",
                "library(dplyr)\nrun <- function(df) {\n  helper()\n  dplyr::filter(df)\n  system(\"ls -la\")\n}\n",
            ),
        ],
        expect: &[("third-party", "dplyr"), ("process", "ls")],
        forbid: &["util"],
    },
    Row {
        lang: "groovy",
        files: &[
            (
                "a/Util.groovy",
                "package a\nclass Util { static void helper() {} }\n",
            ),
            (
                "a/Main.groovy",
                "package a\nimport org.apache.commons.lang3.StringUtils\nclass Main { def run() { Util.helper(); StringUtils.isBlank('x') } }\n",
            ),
        ],
        expect: &[("third-party", "org.apache.commons")],
        forbid: &["a"],
    },
    Row {
        lang: "julia",
        files: &[
            ("src/util.jl", "function helper() end\n"),
            (
                "src/main.jl",
                "using HTTP\ninclude(\"util.jl\")\nfunction run()\n  helper()\n  HTTP.get(\"u\")\nend\n",
            ),
        ],
        expect: &[("third-party", "HTTP")],
        forbid: &["util"],
    },
    Row {
        lang: "perl",
        files: &[
            (
                "lib/App/Util.pm",
                "package App::Util;\nsub helper { }\n1;\n",
            ),
            (
                "lib/App/Main.pm",
                "package App::Main;\nuse LWP::UserAgent;\nuse App::Util;\nsub run { App::Util::helper(); my $ua = LWP::UserAgent->new; system(\"ls -la\"); }\n1;\n",
            ),
        ],
        expect: &[("third-party", "LWP"), ("process", "ls")],
        forbid: &["App"],
    },
    Row {
        lang: "elixir",
        files: &[
            (
                "lib/util.ex",
                "defmodule App.Util do\n  def helper, do: :ok\nend\n",
            ),
            (
                "lib/app.ex",
                "defmodule App do\n  alias App.Util\n  def run do\n    Util.helper()\n    Jason.encode!(%{})\n    System.cmd(\"git\", [\"status\"])\n  end\nend\n",
            ),
        ],
        expect: &[("third-party", "Jason"), ("process", "git")],
        forbid: &["App"],
    },
    Row {
        lang: "erlang",
        files: &[
            (
                "src/util.erl",
                "-module(util).\n-export([helper/0]).\nhelper() -> ok.\n",
            ),
            (
                "src/app.erl",
                "-module(app).\n-export([run/0]).\nrun() -> util:helper(), jsx:encode(#{}), os:cmd(\"ls -la\").\n",
            ),
        ],
        expect: &[("third-party", "jsx"), ("process", "ls")],
        forbid: &["util"],
    },
    Row {
        lang: "fortran",
        files: &[
            (
                "util.f90",
                "module util\ncontains\n  subroutine helper()\n  end subroutine\nend module\n",
            ),
            (
                "main.f90",
                "program p\n  use util\n  use mpi\n  integer :: ierr\n  call helper()\n  call MPI_Init(ierr)\nend program\n",
            ),
        ],
        expect: &[("third-party", "mpi")],
        forbid: &["util"],
    },
    Row {
        lang: "clojure",
        files: &[
            ("src/app/util.clj", "(ns app.util)\n(defn helper [] 1)\n"),
            (
                "src/app/core.clj",
                "(ns app.core (:require [clj-http.client :as http] [app.util :as u]))\n(defn run [] (u/helper) (http/get \"u\"))\n",
            ),
        ],
        expect: &[("third-party", "clj-http")],
        forbid: &["app"],
    },
    Row {
        lang: "haskell",
        files: &[
            (
                "src/Util.hs",
                "module Util where\nhelper :: Int\nhelper = 1\n",
            ),
            (
                "src/Main.hs",
                "module Main where\nimport Util\nimport qualified Data.Aeson as A\nimport qualified Data.Text as T\nmain = print (A.encode helper)\nf x = T.pack x\n",
            ),
        ],
        expect: &[("third-party", "Data.Aeson"), ("stdlib", "Data.Text")],
        forbid: &["Util"],
    },
    Row {
        lang: "ocaml",
        files: &[
            ("util.ml", "let helper () = ()\n"),
            ("main.ml", "let run () = Util.helper (); Lwt.return ()\n"),
        ],
        expect: &[("third-party", "Lwt")],
        forbid: &["Util"],
    },
    Row {
        lang: "powershell",
        files: &[
            ("lib.ps1", "function Invoke-Helper { }\n"),
            (
                "main.ps1",
                ". ./lib.ps1\nfunction Run { Invoke-Helper; git status }\n",
            ),
        ],
        expect: &[("process", "git")],
        forbid: &["Invoke-Helper"],
    },
    Row {
        lang: "solidity",
        files: &[(
            "contracts/A.sol",
            "pragma solidity ^0.8.0;\nimport \"@openzeppelin/contracts/token/ERC20/IERC20.sol\";\ncontract A { function run(address t) public { IERC20(t).transfer(msg.sender, 1); } }\n",
        )],
        expect: &[("third-party", "@openzeppelin/contracts")],
        forbid: &["A"],
    },
    Row {
        lang: "fsharp",
        files: &[
            ("Util.fs", "module Util\nlet helper () = ()\n"),
            (
                "App.fs",
                "module App\nopen Newtonsoft.Json\nlet run () =\n    Util.helper ()\n    JsonConvert.SerializeObject(1)\n",
            ),
        ],
        expect: &[("third-party", "Newtonsoft.Json")],
        forbid: &["Util"],
    },
    Row {
        lang: "starlark",
        files: &[
            ("tools/defs.bzl", "def helper(name):\n    pass\n"),
            (
                "BUILD",
                "load(\"@rules_cc//cc:defs.bzl\", \"cc_library\")\nload(\"//tools:defs.bzl\", \"helper\")\nhelper(name = \"a\")\ncc_library(name = \"x\")\n",
            ),
        ],
        expect: &[("third-party", "@rules_cc")],
        forbid: &["//tools:defs.bzl"],
    },
    Row {
        lang: "cmake",
        files: &[(
            "CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.20)\nfind_package(Boost REQUIRED)\nfunction(run)\n  execute_process(COMMAND git status)\nendfunction()\n",
        )],
        expect: &[("third-party", "Boost"), ("process", "git")],
        forbid: &[],
    },
    Row {
        lang: "nix",
        files: &[(
            "default.nix",
            "{ pkgs ? import <nixpkgs> {} }:\npkgs.stdenv.mkDerivation {\n  src = pkgs.fetchFromGitHub { owner = \"a\"; repo = \"b\"; rev = \"1\"; };\n}\n",
        )],
        expect: &[("third-party", "nixpkgs"), ("third-party", "github:a/b")],
        forbid: &[],
    },
    Row {
        lang: "verilog",
        files: &[
            (
                "rtl/adder.v",
                "module adder(input a, output b); assign b = a; endmodule\n",
            ),
            (
                "rtl/top.v",
                "`include \"uvm_macros.svh\"\nmodule top(input a, output b);\n  adder u0(.a(a), .b(b));\n  IBUF u1(.I(a), .O(b));\nendmodule\n",
            ),
        ],
        expect: &[("third-party", "IBUF"), ("third-party", "uvm_macros.svh")],
        forbid: &["adder"],
    },
    Row {
        lang: "vhdl",
        files: &[(
            "e.vhd",
            "library ieee;\nuse ieee.std_logic_1164.all;\nlibrary unisim;\nuse unisim.vcomponents.all;\nentity e is end e;\narchitecture rtl of e is begin end rtl;\n",
        )],
        expect: &[("third-party", "unisim"), ("stdlib", "ieee")],
        forbid: &["work", "e"],
    },
    Row {
        lang: "asm",
        files: &[(
            "start.s",
            ".intel_syntax noprefix\n.global _start\n.extern printf\n_start:\n  call printf\n  mov rax, 60\n  syscall\n",
        )],
        expect: &[("system", "syscall"), ("stdlib", "libc")],
        forbid: &["_start"],
    },
    Row {
        lang: "smithy",
        files: &[(
            "model/main.smithy",
            "$version: \"2\"\nnamespace a.b\nuse aws.protocols#restJson1\n@restJson1\nservice S { version: \"1\" }\n",
        )],
        expect: &[("third-party", "aws.protocols")],
        forbid: &["a.b"],
    },
    Row {
        lang: "proto",
        files: &[
            (
                "a/local.proto",
                "syntax = \"proto3\";\npackage a;\nmessage L {}\n",
            ),
            (
                "a/m.proto",
                "syntax = \"proto3\";\npackage a;\nimport \"google/protobuf/timestamp.proto\";\nimport \"vendor/ext.proto\";\nimport \"a/local.proto\";\nmessage M { google.protobuf.Timestamp t = 1; }\n",
            ),
        ],
        expect: &[
            ("stdlib", "google/protobuf/timestamp.proto"),
            ("third-party", "vendor/ext.proto"),
        ],
        forbid: &["a/local.proto"],
    },
    Row {
        lang: "openapi",
        files: &[(
            "api.yaml",
            "openapi: 3.0.0\ninfo: {title: t, version: '1'}\npaths: {}\ncomponents:\n  schemas:\n    Pet:\n      $ref: 'https://example.com/schemas/pet.yaml#/Pet'\n    Local:\n      $ref: '#/components/schemas/Pet'\n",
        )],
        expect: &[("third-party", "https://example.com/schemas/pet.yaml")],
        forbid: &["#/components/schemas/Pet"],
    },
    Row {
        lang: "asyncapi",
        files: &[(
            "api.yaml",
            "asyncapi: 2.6.0\ninfo: {title: t, version: '1'}\nchannels: {}\ncomponents:\n  messages:\n    M:\n      payload:\n        $ref: 'common/schemas.yaml#/Thing'\n",
        )],
        expect: &[("third-party", "common/schemas.yaml")],
        forbid: &[],
    },
    Row {
        lang: "lean",
        files: &[
            ("App/Util.lean", "def helper := 1\n"),
            (
                "App/Main.lean",
                "import Mathlib.Data.Nat.Basic\nimport App.Util\ndef run := helper\n",
            ),
        ],
        expect: &[("third-party", "Mathlib")],
        forbid: &["App"],
    },
];

fn libs(doc: &serde_json::Value) -> Vec<(String, String)> {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["kind"].as_str().unwrap().to_string(),
                l["name"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn check(row: &Row) -> Result<(), String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in row.files {
        write(tmp.path(), name, body);
    }
    let doc = report(tmp.path());
    let got = libs(&doc);
    let mut errs = Vec::new();
    for (kind, lib) in row.expect {
        if !got.iter().any(|(k, l)| k == kind && l == lib) {
            errs.push(format!("missing ({kind}, {lib})"));
        }
    }
    for lib in row.forbid {
        if got.iter().any(|(_, l)| l == lib) {
            errs.push(format!("in-tree `{lib}` reported as external"));
        }
    }
    // Accounting: every site counted once.
    let t = &doc["totals"];
    let by_kind: u64 = t["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    if by_kind != t["sites"].as_u64().unwrap() {
        errs.push(format!(
            "totals.by_kind {by_kind} != totals.sites {}",
            t["sites"]
        ));
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!("{}: {} — got {:?}", row.lang, errs.join("; "), got))
    }
}

#[test]
fn every_language_reports_its_dependencies_and_never_its_own_modules() {
    let failures: Vec<String> = ROWS.iter().filter_map(|r| check(r).err()).collect();
    assert!(
        failures.is_empty(),
        "{} of {} languages failed:\n{}",
        failures.len(),
        ROWS.len(),
        failures.join("\n")
    );
}

#[test]
fn every_registered_language_has_a_row_or_a_reason() {
    let reg = cgg_lang::PluginRegistry::with_v1_plugins();
    let missing: Vec<&str> = reg
        .all()
        .iter()
        .map(|p| p.id())
        .filter(|id| {
            !ROWS.iter().any(|r| r.lang == *id)
                && !EXTERNALS_NA.iter().any(|(l, _)| l == id)
        })
        .collect();
    assert!(missing.is_empty(), "no externals row for: {missing:?}");
}

#[test]
fn default_run_is_unchanged_and_in_tree_edges_survive_the_flag() {
    // The same tree, with and without the flag: every callable and edge of
    // the default graph is still in the externals graph, unchanged.
    let tmp = TempDir::new().unwrap();
    for (name, body) in ROWS[1].files {
        write(tmp.path(), name, body);
    }
    let run = |extra: &[&str]| -> serde_json::Value {
        let out = Command::cargo_bin("cgg")
            .unwrap()
            .arg(tmp.path())
            .args(["-t", "json", "-q"])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let plain = run(&[]);
    // Discarded; `/dev/null` does not exist on Windows.
    let sink = TempDir::new().unwrap();
    let report = sink.path().join("externals.txt");
    let ext = run(&[
        "--externals=all",
        "--externals-report",
        report.to_str().unwrap(),
    ]);
    let key = |e: &serde_json::Value| {
        (
            e["src"].as_str().unwrap().to_string(),
            e["dst"].as_str().unwrap().to_string(),
            e["site_byte"].as_u64().unwrap(),
            e["confidence"].as_str().unwrap().to_string(),
        )
    };
    let ext_edges: std::collections::HashSet<_> =
        ext["edges"].as_array().unwrap().iter().map(key).collect();
    let ext_nodes = ext["callables"].as_object().unwrap();
    for id in plain["callables"].as_object().unwrap().keys() {
        assert!(
            ext_nodes.contains_key(id),
            "callable dropped under --externals: {id}"
        );
    }
    for e in plain["edges"].as_array().unwrap() {
        let k = key(e);
        assert!(
            ext_edges.contains(&k),
            "edge changed under --externals: {k:?}"
        );
    }
}

/// The symbols attributed to library `name`.
fn symbols_of(doc: &serde_json::Value, name: &str) -> Vec<String> {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["name"] == name)
        .flat_map(|l| l["symbols"].as_array().cloned().unwrap_or_default())
        .filter_map(|s| s["symbol"].as_str().map(str::to_string))
        .collect()
}

/// C#: a project's `global using`s apply in every file of it; a
/// `Microsoft.*` package is third-party; a typed receiver is attributed
/// when the file's namespaces come from one third-party library, whatever
/// `System` namespaces sit beside them; a keyword type is `System`.
#[test]
fn csharp_global_usings_and_typed_receivers() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/App/App.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk\"/>",
    );
    write(
        d,
        "src/App/GlobalUsings.cs",
        "global using Microsoft.EntityFrameworkCore;\nglobal using System;\n",
    );
    write(
        d,
        "src/App/Data/Cfg.cs",
        "using Microsoft.EntityFrameworkCore.Metadata.Builders;\n\
         class Cfg {\n  public void Configure(EntityTypeBuilder<Item> builder) {\n\
         \x20   builder.ToTable(\"Catalog\");\n    var e = string.IsNullOrEmpty(\"a\");\n  }\n}\n\
         class Item {}\n",
    );
    // Outside the project: the globals do not apply.
    write(
        d,
        "other/Lone.cs",
        "class Lone {\n  public void Run(EntityTypeBuilder<Item> b) { b.ToTable(\"x\"); }\n}\n",
    );
    let doc = report(d);
    let ef = symbols_of(&doc, "Microsoft.EntityFrameworkCore");
    assert!(
        libs(&doc)
            .contains(&("third-party".into(), "Microsoft.EntityFrameworkCore".into())),
        "{:?}",
        libs(&doc)
    );
    assert!(ef.iter().any(|s| s.ends_with("ToTable")), "{ef:?}");
    // One site: `Lone.cs` sits outside the project the globals belong to.
    let sites: u64 = doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["name"] == "Microsoft.EntityFrameworkCore")
        .flat_map(|l| l["symbols"].as_array().cloned().unwrap_or_default())
        .filter(|s| s["symbol"].as_str().is_some_and(|x| x.ends_with("ToTable")))
        .map(|s| s["sites"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(sites, 1, "{doc}");
    assert!(
        symbols_of(&doc, "System")
            .iter()
            .any(|s| s == "string.IsNullOrEmpty"),
        "{doc}"
    );
}

/// TypeScript: a class field's or constructor parameter property's
/// declared type, and Angular `inject(T)`, type `this.<field>` calls.
#[test]
fn typescript_class_fields_type_this_receivers() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/svc.ts",
        "import { HttpClient } from '@angular/common/http';\n\
         import { ConfigService } from '@nestjs/config';\n\
         import { Logger } from 'winston';\n\
         export class Svc {\n\
         \x20 private log: Logger;\n\
         \x20 private http = inject(HttpClient);\n\
         \x20 constructor(private readonly config: ConfigService) {}\n\
         \x20 run() { this.config.get('a'); this.http.post('/x', 1); this.log.info('y'); }\n\
         }\n",
    );
    let doc = report(d);
    for (lib, sym) in [
        ("@nestjs/config", "get"),
        ("@angular/common", "post"),
        ("winston", "info"),
    ] {
        assert!(
            symbols_of(&doc, lib).iter().any(|s| s.ends_with(sym)),
            "{lib} {sym}: {:?}",
            libs(&doc)
        );
    }
}

/// A test harness's global object (`cy`, `Cypress`, `vi`) is attributed
/// to its library, with or without an in-tree method of the name; a file
/// binding the name keeps it its own.
#[test]
fn js_harness_globals_are_their_libraries() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/interceptor.ts",
        "export class AuthInterceptor {\n  intercept(req: any) { return req; }\n}\n",
    );
    write(
        d,
        "cypress/support/commands.ts",
        "export function stubApi() {\n\
         \x20 cy.intercept('GET', '/api/**', {});\n\
         \x20 Cypress.Commands.add('login', () => {});\n\
         \x20 vi.useFakeTimers();\n\
         }\n\
         export function local(cy: any) { cy.visitAll(); }\n",
    );
    let doc = report(d);
    let cypress = symbols_of(&doc, "cypress");
    for sym in ["intercept", "add"] {
        assert!(
            cypress.iter().any(|s| s.ends_with(sym)),
            "cypress {sym}: {:?}",
            libs(&doc)
        );
    }
    assert!(
        !cypress.iter().any(|s| s.ends_with("visitAll")),
        "a parameter named `cy` is not Cypress: {cypress:?}"
    );
    assert!(
        symbols_of(&doc, "vitest")
            .iter()
            .any(|s| s.ends_with("useFakeTimers")),
        "{:?}",
        libs(&doc)
    );
}

/// A Cypress custom command the run registers is project code, never
/// attributed to Cypress, whether or not the tree holds a function of its
/// name; a commented-out registration does not count.
#[test]
fn a_registered_cypress_command_is_not_cypress() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "cypress/support/commands.ts",
        "Cypress.Commands.add('getCy', (s: string) => cy.get(`[data-cy=${s}]`));\n\
         // Cypress.Commands.add('login', () => {});\n",
    );
    write(
        d,
        "cypress/e2e/a.cy.ts",
        "export function run() {\n\
         \x20 cy.getCy('go');\n\
         \x20 cy.get('x').getCy('y');\n\
         \x20 cy.login();\n\
         \x20 cy.intercept('GET', '/x');\n\
         }\n",
    );
    let doc = report(d);
    let cypress = symbols_of(&doc, "cypress");
    assert!(
        !cypress.iter().any(|s| s.ends_with("getCy")),
        "a registered command is not Cypress's: {cypress:?}"
    );
    for sym in ["login", "intercept"] {
        assert!(
            cypress.iter().any(|s| s.ends_with(sym)),
            "cypress {sym}: {:?}",
            libs(&doc)
        );
    }
}

/// Imports written inside a function or block (`ImportRecord::scope`):
/// each function's sites are attributed through the imports visible
/// there, never through a sibling's. One row per language whose plugin
/// scopes imports and whose externals pass reads them to attribute a
/// call; `SCOPED_NA` names the others.
struct ScopedRow {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(caller, library)`: the caller's sites are attributed to it.
    expect: &'static [(&'static str, &'static str)],
    /// `(caller, library)`: the caller's sites are never attributed to it.
    forbid: &'static [(&'static str, &'static str)],
}

/// Languages with scoped imports and no scoped row above, and why.
const SCOPED_NA: &[(&str, &str)] = &[
    (
        "fortran",
        "a `use` is not read as a wildcard import for attribution, file-level or scoped",
    ),
    (
        "powershell",
        "dot-sourcing names an in-tree script; external commands are attributed by name",
    ),
    (
        "perl",
        "a bare function a `use M qw(f)` imports is not attributed, file-level or scoped; \
         only a call written `Pkg::f` or through a constructed object is",
    ),
];

const SCOPED_ROWS: &[ScopedRow] = &[
    ScopedRow {
        lang: "python",
        files: &[(
            "m.py",
            "def a():\n    import requests\n    requests.get('u')\n\
             def b():\n    import httpx as requests\n    requests.get('u')\n\
             def c():\n    requests.get('u')\n",
        )],
        expect: &[("m.a", "requests"), ("m.b", "httpx")],
        forbid: &[
            ("m.a", "httpx"),
            ("m.b", "requests"),
            ("m.c", "requests"),
            ("m.c", "httpx"),
        ],
    },
    ScopedRow {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"b2\"\nversion = \"0.1.0\"\n",
            ),
            (
                "src/lib.rs",
                "pub fn a() { use serde_json as j; j::from_str(\"1\"); }\n\
                 pub fn b() { use simd_json as j; j::from_str(\"1\"); }\n",
            ),
        ],
        expect: &[("b2::a", "serde_json"), ("b2::b", "simd_json")],
        forbid: &[("b2::a", "simd_json"), ("b2::b", "serde_json")],
    },
    ScopedRow {
        lang: "javascript",
        files: &[(
            "main.js",
            "function a() {\n  const x = require('axios');\n  x.get('u');\n}\n\
             function b() {\n  const x = require('got');\n  x.get('u');\n}\n\
             module.exports = { a, b };\n",
        )],
        expect: &[("a", "axios"), ("b", "got")],
        forbid: &[("a", "got"), ("b", "axios")],
    },
    ScopedRow {
        lang: "typescript",
        files: &[(
            "main.ts",
            "export function a() {\n  const x = require('axios');\n  x.get('u');\n}\n\
             export function b() {\n  const x = require('got');\n  x.get('u');\n}\n",
        )],
        expect: &[("a", "axios"), ("b", "got")],
        forbid: &[("a", "got"), ("b", "axios")],
    },
    ScopedRow {
        lang: "lua",
        files: &[(
            "main.lua",
            "function a()\n  local x = require(\"cjson\")\n  x.encode({})\nend\n\
             function b()\n  local x = require(\"dkjson\")\n  x.encode({})\nend\n",
        )],
        expect: &[("a", "cjson"), ("b", "dkjson")],
        forbid: &[("a", "dkjson"), ("b", "cjson")],
    },
    ScopedRow {
        lang: "ocaml",
        files: &[(
            "main.ml",
            "let a () = let open Lwt in return ()\n\
             let b () = Async.(upon ())\n",
        )],
        expect: &[("a", "Lwt"), ("b", "Async")],
        forbid: &[("a", "Async"), ("b", "Lwt")],
    },
    ScopedRow {
        lang: "scala",
        files: &[(
            "Main.scala",
            "package r\nobject Main {\n\
             \x20 def a(): Unit = { import cats.effect.IO._; println2(\"x\") }\n\
             \x20 def b(): Unit = { import zio.Console._; println2(\"x\") }\n}\n",
        )],
        expect: &[("Main::a", "cats.effect"), ("Main::b", "zio")],
        forbid: &[("Main::a", "zio"), ("Main::b", "cats.effect")],
    },
    ScopedRow {
        // Selectors (`a.b.{C => D, e}`) bind each name they select.
        lang: "scala",
        files: &[(
            "Sel.scala",
            "package r\nobject Sel {\n\
             \x20 def a(): Unit = { import org.mockito.Mockito.{mock => mk, times}; mk(1); times(1) }\n\
             \x20 def b(): Unit = { import org.scalamock.MockFactory.{stub => mk}; mk(1) }\n}\n",
        )],
        expect: &[
            ("Sel::a", "org.mockito.Mockito"),
            ("Sel::b", "org.scalamock.MockFactory"),
        ],
        forbid: &[
            ("Sel::a", "org.scalamock.MockFactory"),
            ("Sel::b", "org.mockito.Mockito"),
        ],
    },
    ScopedRow {
        lang: "elixir",
        files: &[(
            "main.ex",
            "defmodule Main do\n\
             \x20 def a do\n    alias Jason, as: J\n    J.encode!(%{})\n  end\n\
             \x20 def b do\n    alias Poison, as: J\n    J.encode!(%{})\n  end\nend\n",
        )],
        expect: &[("Main::a", "Jason"), ("Main::b", "Poison")],
        forbid: &[("Main::a", "Poison"), ("Main::b", "Jason")],
    },
    ScopedRow {
        lang: "cpp",
        files: &[
            (
                "main.cpp",
                "#include <boost/algorithm/string.hpp>\n#include <absl/strings/str_split.h>\n\
             void a() { namespace x = boost::algorithm; x::split(); }\n\
             void b() { namespace x = absl; x::split(); }\n\
             namespace std { template <> struct hash<int*> {}; }\n\
             void c() { namespace x = std::filesystem; x::create_directories(\"d\"); }\n\
             void d() { namespace x = skia::textlayout; x::make(); }\n",
            ),
            ("skia/wrap.cpp", "void wrap() {}\n"),
        ],
        // `std` stays the standard library in a tree that opens it, and a
        // directory named like a namespace does not make it the tree's.
        expect: &[("a", "boost"), ("b", "absl"), ("c", "std"), ("d", "skia")],
        forbid: &[("a", "absl"), ("b", "boost"), ("c", "boost"), ("c", "absl")],
    },
    ScopedRow {
        lang: "zig",
        files: &[(
            "main.zig",
            "fn a() void {\n    const x = @import(\"zap\");\n    x.start();\n}\n\
             fn b() void {\n    const x = @import(\"httpz\");\n    x.start();\n}\n",
        )],
        expect: &[("a", "zap"), ("b", "httpz")],
        forbid: &[("a", "httpz"), ("b", "zap")],
    },
    ScopedRow {
        lang: "lean",
        files: &[(
            "Main.lean",
            "open Mathlib in\ndef a (x : Nat) : Nat := f x\n\
             open Batteries in\ndef b (x : Nat) : Nat := f x\n",
        )],
        expect: &[("a", "Mathlib"), ("b", "Batteries")],
        forbid: &[("a", "Batteries"), ("b", "Mathlib")],
    },
    ScopedRow {
        lang: "csharp",
        files: &[(
            "main.cs",
            "namespace A {\n  using Newtonsoft.Json;\n  class X { void a() { JsonConvert.SerializeObject(1); } }\n}\n\
             namespace B {\n  using Utf8Json;\n  class Y { void b() { JsonConvert.SerializeObject(1); } }\n}\n",
        )],
        expect: &[("A.X.a", "Newtonsoft.Json"), ("B.Y.b", "Utf8Json")],
        forbid: &[("A.X.a", "Utf8Json"), ("B.Y.b", "Newtonsoft.Json")],
    },
    ScopedRow {
        lang: "php",
        files: &[(
            "main.php",
            "<?php\nnamespace A;\nuse GuzzleHttp\\Client;\nfunction a() { $c = new Client(); }\n\
             namespace B;\nuse Buzz\\Client;\nfunction b() { $c = new Client(); }\n",
        )],
        expect: &[("a", "GuzzleHttp\\Client"), ("b", "Buzz\\Client")],
        forbid: &[("a", "Buzz\\Client"), ("b", "GuzzleHttp\\Client")],
    },
    ScopedRow {
        lang: "clojure",
        files: &[(
            "main.clj",
            "(ns a (:require [cheshire.core :refer [generate-string]]))\n(defn ga [] (generate-string 1))\n\
             (ns b (:require [jsonista.core :refer [generate-string]]))\n(defn gb [] (generate-string 1))\n",
        )],
        expect: &[("a/ga", "cheshire"), ("b/gb", "jsonista")],
        forbid: &[("a/ga", "jsonista"), ("b/gb", "cheshire")],
    },
    ScopedRow {
        lang: "fsharp",
        files: &[(
            "main.fs",
            "module Main\n\
             module Inner1 =\n    open Newtonsoft.Json\n    let a () = JsonConvert.SerializeObject(1)\n\
             module Inner2 =\n    open Thoth.Json.Net\n    let b () = JsonConvert.SerializeObject(1)\n",
        )],
        expect: &[
            ("Main.Inner1.a", "Newtonsoft.Json"),
            ("Main.Inner2.b", "Thoth.Json"),
        ],
        forbid: &[
            ("Main.Inner1.a", "Thoth.Json"),
            ("Main.Inner2.b", "Newtonsoft.Json"),
        ],
    },
    ScopedRow {
        lang: "ql",
        files: &[(
            "main.ql",
            "module A {\n  import semmle.M\n  predicate a() { M::getType() = 1 }\n}\n\
             module B {\n  import codeql.M\n  predicate b() { M::getType() = 1 }\n}\n",
        )],
        expect: &[("main::A::a", "semmle"), ("main::B::b", "codeql")],
        forbid: &[("main::A::a", "codeql"), ("main::B::b", "semmle")],
    },
];

/// `(caller, library)` for every attributed site's caller.
fn callers(doc: &serde_json::Value) -> Vec<(String, String)> {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| {
            let lib = l["name"].as_str().unwrap().to_string();
            l["callers"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |c| {
                    (
                        c["qualified_name"].as_str().unwrap().to_string(),
                        lib.clone(),
                    )
                })
        })
        .collect()
}

fn check_scoped(row: &ScopedRow) -> Result<(), String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in row.files {
        write(tmp.path(), name, body);
    }
    let doc = report(tmp.path());
    let got = callers(&doc);
    let has = |c: &str, l: &str| got.iter().any(|(gc, gl)| gc == c && gl == l);
    let mut errs = Vec::new();
    for (c, l) in row.expect {
        if !has(c, l) {
            errs.push(format!("missing {c} -> {l}"));
        }
    }
    for (c, l) in row.forbid {
        if has(c, l) {
            errs.push(format!(
                "{c} attributed to {l} through an import it cannot see"
            ));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(format!("{}: {} — got {:?}", row.lang, errs.join("; "), got))
    }
}

#[test]
fn scoped_imports_attribute_only_the_sites_they_are_visible_at() {
    let failures: Vec<String> = SCOPED_ROWS
        .iter()
        .filter_map(|r| check_scoped(r).err())
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} languages failed:\n{}",
        failures.len(),
        SCOPED_ROWS.len(),
        failures.join("\n")
    );
}

/// The languages `crates/cgg/tests/scoped_imports.rs` has rows for: each
/// has a scoped row here or a reason in `SCOPED_NA`.
#[test]
fn every_language_with_scoped_imports_has_a_scoped_row_or_a_reason() {
    const SCOPED_LANGS: &[&str] = &[
        "python",
        "rust",
        "scala",
        "elixir",
        "javascript",
        "typescript",
        "lua",
        "ocaml",
        "cpp",
        "fortran",
        "zig",
        "powershell",
        "lean",
        "csharp",
        "php",
        "perl",
        "clojure",
        "fsharp",
        "ql",
    ];
    let src = include_str!("scoped_imports.rs");
    for l in SCOPED_LANGS {
        assert!(
            src.contains(&format!("lang: \"{l}\"")),
            "scoped_imports.rs has no row for {l}: update SCOPED_LANGS"
        );
    }
    let langs: std::collections::BTreeSet<&str> = src
        .split("        lang: \"")
        .skip(1)
        .filter_map(|r| r.split('"').next())
        .collect();
    assert_eq!(
        langs.len(),
        SCOPED_LANGS.len(),
        "scoped_imports.rs rows changed: update SCOPED_LANGS"
    );
    let missing: Vec<&&str> = SCOPED_LANGS
        .iter()
        .filter(|l| {
            !SCOPED_ROWS.iter().any(|r| r.lang == **l)
                && !SCOPED_NA.iter().any(|(n, _)| n == *l)
        })
        .collect();
    assert!(
        missing.is_empty(),
        "no scoped externals row for: {missing:?}"
    );
}

/// Every attributed site as `(kind, library, symbol)`.
fn sites_of(doc: &serde_json::Value) -> Vec<(String, String, String)> {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| {
            let kind = l["kind"].as_str().unwrap_or("").to_string();
            let name = l["name"].as_str().unwrap_or("").to_string();
            l["sites"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |s| {
                    (
                        kind.clone(),
                        name.clone(),
                        s["symbol"].as_str().unwrap_or("").to_string(),
                    )
                })
        })
        .collect()
}

/// Rust: a method of a prelude type (`Vec`) is the standard library's,
/// never the one glob import's (`use bevy::prelude::*`); an unimported
/// capitalized type stays that import's guess.
#[test]
fn rust_prelude_types_are_not_a_glob_imports() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "Cargo.toml",
        "[package]\nname = \"g\"\nversion = \"0.1.0\"\n[dependencies]\nbevy = \"1\"\n",
    );
    write(
        d,
        "src/main.rs",
        "use bevy::prelude::*;\n\nfn main() {\n    let mut v: Vec<u32> = Vec::new();\n    v.push(1);\n    App::new();\n}\n",
    );
    let doc = report(d);
    let sites = sites_of(&doc);
    assert!(
        sites.contains(&("stdlib".into(), "std".into(), "Vec<u32>::push".into())),
        "{sites:?}"
    );
    assert!(
        !sites
            .iter()
            .any(|(_, l, s)| l == "bevy" && s.contains("Vec")),
        "{sites:?}"
    );
    assert!(
        sites.iter().any(|(_, l, s)| l == "bevy" && s == "App::new"),
        "{sites:?}"
    );
}

/// PowerShell `Start-Process` runs a program: kind `process`, never
/// the shell's standard library.
#[test]
fn powershell_start_process_is_a_process() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "run.ps1",
        "function Go-Run {\n    Start-Process -FilePath \"git\" -ArgumentList \"status\"\n    Get-ChildItem .\n}\n",
    );
    let doc = report(d);
    let sites = sites_of(&doc);
    assert!(
        sites
            .iter()
            .any(|(k, _, s)| k == "process" && s == "Start-Process"),
        "{sites:?}"
    );
    assert!(
        !sites
            .iter()
            .any(|(k, _, s)| k == "stdlib" && s == "Start-Process"),
        "{sites:?}"
    );
    assert!(
        sites
            .iter()
            .any(|(k, _, s)| k == "stdlib" && s == "Get-ChildItem"),
        "{sites:?}"
    );
}

/// JVM packages are reverse-domain: a tree declaring `com.mycorp` does
/// not own `com.google…`, nor does `io.app` own `io.circe`; a Scala
/// import relative to an enclosing package stays the tree's. A Scala
/// selective import is written once in its symbol.
#[test]
fn jvm_imports_are_internal_only_under_a_declared_package() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/main/java/com/mycorp/A.java",
        "package com.mycorp;\n\nimport com.google.common.collect.*;\nimport com.mycorp.util.Helper;\n\n\
         public class A {\n    void run() {\n        ImmutableList.of(1);\n        Helper.go();\n    }\n}\n",
    );
    write(
        d,
        "src/io/app/App.scala",
        "package io.app\n\nimport io.circe._\nimport io.circe.parser.decode\nimport models.User\n\n\
         object App {\n  def run(s: String) = {\n    Json.fromString(s)\n    decode(s)\n    User.load(s)\n  }\n}\n",
    );
    write(
        d,
        "src/io/app/models/User.scala",
        "package io.app.models\n\nobject User {\n  def load(s: String) = s\n}\n",
    );
    let doc = report(d);
    let libs = libs(&doc);
    assert!(
        libs.iter()
            .any(|(k, l)| k == "third-party" && l.starts_with("com.google")),
        "{libs:?}"
    );
    assert!(
        libs.iter()
            .any(|(k, l)| k == "third-party" && l.starts_with("io.circe")),
        "{libs:?}"
    );
    assert!(
        !libs
            .iter()
            .any(|(_, l)| l.contains("mycorp") || l.contains("models")),
        "{libs:?}"
    );
    let sites = sites_of(&doc);
    assert!(sites.iter().any(|(_, _, s)| s == "decode"), "{sites:?}");
    assert!(
        !sites.iter().any(|(_, _, s)| s == "decode.decode"),
        "{sites:?}"
    );
}

/// OCaml: a module nested in a file (`module Inner = struct … end`),
/// reached qualified or through `open`, is the tree's.
#[test]
fn ocaml_nested_modules_are_the_trees() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "main.ml",
        "module Inner = struct\n  let helper x = x + 1\nend\n\nopen Inner\n\n\
         module Db = Current.Db\n\n\
         let run () =\n  let y = helper 1 in\n  Inner.helper y;\n  Db.exec y;\n  helper2 y;\n  Lwt.return y\n",
    );
    let doc = report(d);
    let libs = libs(&doc);
    assert!(!libs.iter().any(|(_, l)| l == "Inner"), "{libs:?}");
    // An alias declares nothing: its calls stay outside the tree.
    assert!(libs.iter().any(|(_, l)| l == "Db"), "{libs:?}");
    // A module the file only names qualified (`Lwt.return`) is no `open`:
    // an unresolved bare call is not its guess.
    let sites = sites_of(&doc);
    assert!(
        !sites.iter().any(|(_, l, s)| l == "Lwt" && s == "helper2"),
        "{sites:?}"
    );
    assert!(
        libs.contains(&("third-party".into(), "Lwt".into())),
        "{libs:?}"
    );
}

/// Standard-library table rows added in 0.19.2: Terraform 1.5+ functions
/// and PHP `get_class_methods`.
#[test]
fn newer_stdlib_functions_are_stdlib() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "main.tf",
        "locals {\n  a = strcontains(\"abc\", \"b\")\n  b = templatestring(\"x\", {})\n}\n",
    );
    write(
        d,
        "a.php",
        "<?php\nfunction f($o) {\n    return get_class_methods($o);\n}\n",
    );
    let doc = report(d);
    let sites = sites_of(&doc);
    for sym in ["strcontains", "templatestring", "get_class_methods"] {
        assert!(
            sites.iter().any(|(k, _, s)| k == "stdlib" && s == sym),
            "{sym}: {sites:?}"
        );
    }
    assert!(
        doc["unattributed"].as_array().is_none_or(|u| u.is_empty()),
        "{doc}"
    );
}

/// PHP namespaces are case-insensitive: one library however the tree
/// spells it, named as it is spelled most often.
#[test]
fn php_library_names_ignore_case() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "a.php",
        "<?php\nuse GuzzleHttp\\Client;\nfunction f() { return Client::create(); }\n",
    );
    write(
        d,
        "b.php",
        "<?php\nuse GuzzleHttp\\Client;\nfunction g() { return Client::make(); }\n",
    );
    write(
        d,
        "c.php",
        "<?php\nuse guzzlehttp\\client;\nfunction h() { return client::send(); }\n",
    );
    let doc = report(d);
    let names: Vec<String> = libs(&doc)
        .into_iter()
        .filter(|(_, l)| l.eq_ignore_ascii_case("GuzzleHttp\\Client"))
        .map(|(_, l)| l)
        .collect();
    assert_eq!(names, vec!["GuzzleHttp\\Client".to_string()], "{doc}");
    assert_eq!(symbols_of(&doc, "GuzzleHttp\\Client").len(), 3, "{doc}");
}

/// C#: a local function of the file's top-level statements, handed to a
/// library call before or after its declaration, is listed as handed
/// over.
#[test]
fn csharp_top_level_local_function_is_a_handoff() {
    for (name, body) in [
        (
            "before",
            "using Hub;\n\nvar hub = new Server();\nhub.Register(OnTick);\n\nvoid OnTick(int e) { System.Console.WriteLine(e); }\n",
        ),
        (
            "after",
            "using Hub;\n\nvoid OnTick(int e) { System.Console.WriteLine(e); }\n\nvar hub = new Server();\nhub.Register(OnTick);\n",
        ),
    ] {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "Program.cs", body);
        let doc = report(tmp.path());
        let handed: Vec<String> = doc["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["name"] == "Hub")
            .flat_map(|l| l["handoffs"].as_array().cloned().unwrap_or_default())
            .filter_map(|h| h["qualified_name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(handed, vec!["OnTick".to_string()], "{name}: {doc}");
    }
}

/// PHP: a namespaced callable string at a callback position hands over
/// the function it names only in its own namespace (`'App\f'` in
/// `namespace App;`), never a same-named function of another
/// (`'Other\f'`); `'Util::fmt'` names the method through its class.
#[test]
fn php_namespaced_callable_strings_are_handoffs() {
    let handed = |body: &str| -> Vec<(String, u64)> {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "a.php", body);
        let doc = report(tmp.path());
        doc["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|l| l["handoffs"].as_array().cloned().unwrap_or_default())
            .filter_map(|h| {
                Some((
                    h["qualified_name"].as_str()?.to_string(),
                    h["line"].as_u64()?,
                ))
            })
            .collect()
    };
    let head = "<?php\nnamespace App;\n\nclass Util {\n    public static function fmt($x) { return $x; }\n}\n\nfunction helper($x) { return $x; }\n\n";
    let got = handed(&format!(
        "{head}function run($xs) {{\n    array_map('App\\helper', $xs);\n    usort($xs, 'Util::fmt');\n    array_map('Other\\helper', $xs);\n}}\n"
    ));
    assert!(got.contains(&("helper".to_string(), 11)), "{got:?}");
    assert!(got.contains(&("Util::fmt".to_string(), 12)), "{got:?}");
    assert!(!got.iter().any(|(_, l)| *l == 13), "{got:?}");
}

/// Java: `import static X.*` brings X's members, never a type: a bare
/// call is its guess, `Assertions.assertTrue` and `LOGGER.warn` are not.
#[test]
fn java_static_wildcards_supply_members_not_types() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/test/java/a/ItTest.java",
        "package a;\n\nimport org.junit.jupiter.api.*;\nimport static org.hamcrest.Matchers.*;\n\n\
         class ItTest {\n    void t() {\n        Assertions.assertTrue(true);\n        LOGGER.warn(\"x\");\n        assertThat(1, equalTo(1));\n    }\n}\n",
    );
    let sites = sites_of(&report(tmp.path()));
    assert!(
        !sites.iter().any(|(_, l, s)| l.contains("hamcrest")
            && (s.contains("Assertions") || s.contains("LOGGER"))),
        "{sites:?}"
    );
    assert!(
        sites
            .iter()
            .any(|(_, l, s)| l.contains("hamcrest") && s.ends_with("assertThat")),
        "{sites:?}"
    );
}

/// C#: `global::System.Console.WriteLine` is `System.Console`'s, the
/// alias qualifier dropped from the library's name.
#[test]
fn csharp_global_alias_is_not_part_of_the_library_name() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "A.cs",
        "class A {\n    void Run() {\n        global::System.Console.WriteLine(\"x\");\n    }\n}\n",
    );
    let doc = report(tmp.path());
    let libs = libs(&doc);
    assert!(
        libs.contains(&("stdlib".into(), "System.Console".into())),
        "{libs:?}"
    );
    assert!(
        !libs.iter().any(|(_, l)| l.contains("global::")),
        "{libs:?}"
    );
    assert_eq!(
        symbols_of(&doc, "System.Console"),
        vec!["WriteLine".to_string()]
    );
}

/// Java: `import io.micronaut.http.*` binds no name `http`, so a call
/// through a local of that name is not that package's.
#[test]
fn java_package_wildcard_binds_no_name() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/a/T.java",
        "package a;\n\nimport java.net.http.HttpClient;\nimport io.micronaut.http.*;\n\n\
         class T {\n    int t(Object r) throws Exception {\n        HttpClient http = HttpClient.newHttpClient();\n        return http.send(r, null).statusCode();\n    }\n}\n",
    );
    let sites = sites_of(&report(tmp.path()));
    assert!(
        !sites.iter().any(|(_, l, _)| l == "io.micronaut.http"),
        "{sites:?}"
    );
}

/// Python: a Jinja template read as Python (`templates/django/forms/x.html`)
/// is no module, so it does not make `from django import template` the
/// tree's (a library caller found `@register.filter()` unattributed).
#[test]
fn a_template_directory_does_not_make_a_library_the_trees() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(d, "app/__init__.py", "");
    write(d, "app/templatetags/__init__.py", "");
    write(
        d,
        "app/templatetags/perms.py",
        "from django import template\n\nregister = template.Library()\n\n\n\
         @register.filter()\ndef can_view(user, x):\n    return user.has_perm(x)\n",
    );
    write(
        d,
        "templates/django/forms/attrs.html",
        "{% for name, value in widget.attrs.items %}{{ name }}=\"{{ value }}\"{% endfor %}\n",
    );
    let sites = sites_of(&report(d));
    assert!(
        sites
            .iter()
            .any(|(_, l, s)| l == "django" && s == "template.Library.filter"),
        "{sites:?}"
    );
}

#[test]
fn a_parameter_named_like_a_stdlib_module_is_no_module() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "tags.py",
        "import token\n\n\ndef parse(parser, token):\n    return token.split_contents()\n\n\n\
         def name_of(n):\n    return token.tok_name.get(n)\n",
    );
    write(
        d,
        "b.py",
        "def action_url(parser, token):\n    return token.contents.partition(' ')\n",
    );
    let sites = sites_of(&report(d));
    assert!(
        !sites.iter().any(|(_, _, s)| s.contains("partition")),
        "{sites:?}"
    );
    assert!(
        !sites.iter().any(|(_, _, s)| s.contains("split_contents")),
        "{sites:?}"
    );
    assert!(
        sites
            .iter()
            .any(|(_, l, s)| l == "token" && s.contains("tok_name")),
        "{sites:?}"
    );
}

/// A name an import takes out of a module is part of the symbol a call
/// through it reaches: `from Crypto.Cipher import AES, DES` makes
/// `DES.new` `Cipher.DES.new`, never `Cipher.new` for both, and a renamed
/// import is written under the name the module exports. Likewise JS/TS
/// named imports and destructured `require`s, Dart `show` lists and the
/// name lists of Haskell, Erlang and Perl imports.
#[test]
fn an_imported_name_stays_in_its_symbol() {
    let has = |sites: &[(String, String, String)], lib: &str, sym: &str| {
        sites.iter().any(|(_, l, s)| l == lib && s == sym)
    };
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "app.py",
        "from Crypto.Cipher import AES, DES\nfrom Crypto.Hash import SHA256 as H\nfrom os.path import join as pj\n\n\
def weak(key, data):\n    return DES.new(key, DES.MODE_ECB).encrypt(data)\n\n\
def ok(key, data):\n    return AES.new(key, AES.MODE_GCM).encrypt_and_digest(data)\n\n\
def h(d):\n    c = H.new(d)\n    return c.hexdigest()\n\n\
def p():\n    return pj('a', 'b')\n",
    );
    let sites = sites_of(&report(d));
    for (lib, sym) in [
        ("Crypto", "Cipher.DES.new"),
        ("Crypto", "Cipher.AES.new"),
        ("Crypto", "Cipher.DES(…).encrypt"),
        ("Crypto", "Cipher.AES(…).encrypt_and_digest"),
        ("Crypto", "Hash.SHA256.new"),
        ("Crypto", "Hash.SHA256.new(…).hexdigest"),
        ("os", "path.join"),
    ] {
        assert!(has(&sites, lib, sym), "{sym}: {sites:?}");
    }
    assert!(!has(&sites, "Crypto", "Cipher.new"), "{sites:?}");

    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "app.ts",
        "import { Cipher, Hash as H } from 'crypto-lib/ciphers';\nimport Default from 'some-lib/sub';\nconst { Foo } = require('other-lib/mod');\n\
export function a(k: string) { return Cipher.create(k); }\n\
export function b(k: string) { return H.create(k); }\n\
export function c() { return Default.go(); }\n\
export function d() { return Foo.run(); }\n\
export function e() { return Default(); }\n",
    );
    let sites = sites_of(&report(d));
    for (lib, sym) in [
        ("crypto-lib", "ciphers.Cipher.create"),
        ("crypto-lib", "ciphers.Hash.create"),
        ("some-lib", "sub.go"),
        ("other-lib", "mod.Foo.run"),
        ("some-lib", "sub.Default"),
    ] {
        assert!(has(&sites, lib, sym), "{sym}: {sites:?}");
    }
    // A default import names no export: never written `default`.
    assert!(
        !sites.iter().any(|(_, _, s)| s.contains("default")),
        "{sites:?}"
    );

    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "lib/app.dart",
        "import 'package:crypto/ciphers.dart' show AES, DES;\nimport 'package:other/x.dart' as o show Thing;\n\
void a() { AES.create(); DES.create(); o.Thing.make(); }\n",
    );
    let sites = sites_of(&report(d));
    for (lib, sym) in [
        ("crypto", "package:crypto/ciphers.dart.AES.create"),
        ("crypto", "package:crypto/ciphers.dart.DES.create"),
        ("other", "package:other/x.dart.Thing.make"),
    ] {
        assert!(has(&sites, lib, sym), "{sym}: {sites:?}");
    }

    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "B.hs",
        "module B where\nimport Crypto.Cipher (encryptAES)\nimport Network.HTTP (simpleHTTP)\nimport qualified Data.Aeson (decode)\n\
a k = encryptAES k\nb r = simpleHTTP r\nc s = decode s\n",
    );
    write(
        d,
        "app.erl",
        "-module(app).\n-import(crypto, [crypto_one_time/4]).\n-export([a/1]).\n\
a(K) -> crypto_one_time(aes_128_ecb, K, <<>>, true).\n",
    );
    write(
        d,
        "b.pl",
        "use JSON::XS qw(encode_json);\nuse List::MoreUtils qw(uniq :all);\nsub a { encode_json(1); uniq(2); }\n",
    );
    let sites = sites_of(&report(d));
    for (lib, sym) in [
        ("Crypto.Cipher", "encryptAES"),
        ("Network.HTTP", "simpleHTTP"),
        ("crypto", "crypto_one_time"),
        ("JSON", "XS::encode_json"),
        ("List", "MoreUtils::uniq"),
    ] {
        assert!(has(&sites, lib, sym), "{sym}: {sites:?}");
    }
    // A Scala selector rename already names its type in the import path:
    // `JMap` is `TreeMap`, written once.
    let tmp2 = TempDir::new().unwrap();
    let d2 = tmp2.path();
    write(
        d2,
        "App.scala",
        "package app\nimport java.util.{Collections => JCollections}\n\
object App { def a() = JCollections.emptyList() }\n",
    );
    let scala = sites_of(&report(d2));
    assert!(
        scala.iter().any(|(_, _, s)| s == "Collections.emptyList"),
        "{scala:?}"
    );
    // A qualified-only import brings no bare name.
    assert!(
        !sites.iter().any(|(_, l, _)| l == "Data.Aeson"),
        "{sites:?}"
    );
}
