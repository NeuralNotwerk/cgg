//! `--externals`: a foreign-function declaration's native exit hangs off
//! the callable it declares (or, for a declaration no plugin records a
//! callable for, off each call using it), never off the file.
//!
//! One row per language with a foreign-declaration form. A row names the
//! `(library, symbol, caller)` sites the report must hold; no
//! `foreign-declaration` site of a row may sit at the top level unless the
//! row lists it there.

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

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// `(library, symbol, caller)` of every foreign-declaration site.
fn ffi_sites(dir: &Path) -> Vec<(String, String, String)> {
    let doc: serde_json::Value = serde_json::from_str(&run(
        dir,
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    ))
    .unwrap();
    let mut out = Vec::new();
    for l in doc["libraries"].as_array().unwrap() {
        for s in l["sites"].as_array().unwrap() {
            // A call through a loaded handle reads as the handle's
            // (`loaded-library-receiver`); the declaration names the same
            // library and symbol.
            // A module-level lookup through a handle (`lib.func(…)` at top
            // level) is the handle's own top-level site, not a declaration.
            let caller = s["caller_qualified_name"].as_str().unwrap_or("");
            if s["evidence"] == "foreign-declaration"
                || (s["evidence"] == "loaded-library-receiver"
                    && !caller.starts_with("<toplevel>"))
            {
                out.push((
                    l["name"].as_str().unwrap().to_string(),
                    s["symbol"].as_str().unwrap().to_string(),
                    s["caller_qualified_name"].as_str().unwrap().to_string(),
                ));
            }
        }
    }
    out.sort();
    out
}

struct Row {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(library, symbol, caller)`; a caller starting `<toplevel>` is a
    /// declaration nothing calls.
    sites: &'static [(&'static str, &'static str, &'static str)],
}

const ROWS: &[Row] = &[
    Row {
        lang: "csharp",
        files: &[(
            "a.cs",
            "using System.Runtime.InteropServices;\npartial class W {\n  [DllImport(\"user32.dll\")] static extern int MessageBox(int h, string t);\n  [DllImport(\"kernel32.dll\",\n     EntryPoint = \"GetTickCount64\")]\n  static extern ulong Ticks();\n  [LibraryImport(\"libz\", EntryPoint = \"compress\")]\n  private static partial int Compress(byte[] d);\n  void Show() { MessageBox(0, \"x\"); Ticks(); Compress(null); }\n}\n",
        )],
        sites: &[
            ("kernel32.dll", "GetTickCount64", "W.Ticks"),
            ("libz", "compress", "W.Compress"),
            ("user32.dll", "MessageBox", "W.MessageBox"),
        ],
    },
    Row {
        lang: "fsharp",
        files: &[(
            "a.fs",
            "module A\nopen System.Runtime.InteropServices\n[<DllImport(\"libc\", EntryPoint = \"getpid\")>]\nextern int pid()\nlet run () = pid ()\n",
        )],
        sites: &[("libc", "getpid", "A.run")],
    },
    Row {
        lang: "powershell",
        files: &[(
            "a.ps1",
            "$sig = @'\n[DllImport(\"user32.dll\")]\npublic static extern int MessageBox(IntPtr h, String t, String c, int o);\n'@\nAdd-Type -MemberDefinition $sig -Name W -Namespace Win32\nfunction Run { [Win32.W]::MessageBox(0, \"a\", \"b\", 0) }\n",
        )],
        sites: &[("user32.dll", "MessageBox", "Run")],
    },
    Row {
        lang: "rust",
        files: &[(
            "src/lib.rs",
            "#[link(name = \"z\")]\nextern \"C\" {\n    fn compress(d: *mut u8) -> i32;\n    #[link_name = \"uncompress\"]\n    fn unz(d: *mut u8) -> i32;\n}\npub fn run() { unsafe { compress(std::ptr::null_mut()); unz(std::ptr::null_mut()); } }\n",
        )],
        sites: &[
            ("z", "compress", "crate::compress"),
            ("z", "uncompress", "crate::unz"),
        ],
    },
    Row {
        lang: "java",
        files: &[
            (
                "p/N.java",
                "package p;\npublic class N {\n  static { System.loadLibrary(\"native-lib\"); }\n  public native int add(int a, int b);\n  int run() { return add(1, 2); }\n}\n",
            ),
            (
                "p/J.java",
                "package p;\nimport com.sun.jna.Library;\nimport com.sun.jna.Native;\npublic class J {\n  public interface CLib extends Library {\n    CLib INSTANCE = Native.load(\"c\", CLib.class);\n    int printf(String fmt, Object... args);\n  }\n}\n",
            ),
        ],
        sites: &[
            ("c", "printf", "p.J.CLib.printf"),
            ("native-lib", "add", "p.N.add"),
        ],
    },
    Row {
        lang: "kotlin",
        files: &[(
            "K.kt",
            "package p\nclass K {\n  external fun add(a: Int, b: Int): Int\n  fun run(): Int = add(1, 2)\n  companion object { init { System.loadLibrary(\"klib\") } }\n}\n",
        )],
        sites: &[("klib", "add", "p.K.add")],
    },
    Row {
        lang: "scala",
        files: &[(
            "S.scala",
            "package p\nclass S {\n  @native def add(a: Int, b: Int): Int\n  def run(): Int = add(1, 2)\n}\n",
        )],
        sites: &[("<jni>", "add", "S::add")],
    },
    Row {
        lang: "go",
        files: &[(
            "g.go",
            "package main\nimport _ \"unsafe\"\n//go:linkname nanotime runtime.nanotime\nfunc nanotime() int64\nfunc run() { nanotime() }\n",
        )],
        sites: &[("runtime", "nanotime", "main.nanotime")],
    },
    Row {
        lang: "python",
        files: &[(
            "c.py",
            "from cffi import FFI\nffi = FFI()\nffi.cdef(\"int add(int a, int b);\")\nlib = ffi.dlopen(\"libm.so.6\")\ndef run():\n    return lib.add(1, 2)\n",
        )],
        sites: &[("libm.so.6", "add", "c.run")],
    },
    Row {
        lang: "javascript",
        files: &[(
            "k.js",
            "const koffi = require('koffi');\nconst ffi = require('ffi-napi');\nconst lib = koffi.load('user32.dll');\nconst MessageBoxA = lib.func('int __stdcall MessageBoxA(void *h, str t, str c, uint u)');\nconst libm = ffi.Library('libm', { ceil: ['double', ['double']] });\nfunction run() { MessageBoxA(null, 'a', 'b', 0); libm.ceil(1.5); }\n",
        )],
        sites: &[
            ("libm", "ceil", "run"),
            ("user32.dll", "MessageBoxA", "run"),
        ],
    },
    Row {
        lang: "typescript",
        files: &[(
            "d.ts",
            "const dylib = Deno.dlopen(\"libfoo.so\", { add: { parameters: [\"i32\", \"i32\"], result: \"i32\" } });\nexport function run() { return dylib.symbols.add(1, 2); }\n",
        )],
        sites: &[("libfoo.so", "add", "run")],
    },
    Row {
        lang: "dart",
        files: &[(
            "d.dart",
            "import 'dart:ffi';\n@Native<Int32 Function(Int32, Int32)>(symbol: 'add', assetId: 'package:x/x.dart')\nexternal int add(int a, int b);\nint run() => add(1, 2);\n",
        )],
        sites: &[("package:x/x.dart", "add", "run")],
    },
    Row {
        lang: "swift",
        files: &[(
            "s.swift",
            "@_silgen_name(\"swift_retain\")\nfunc myRetain(_ p: UnsafeRawPointer) -> UnsafeRawPointer\nfunc run(p: UnsafeRawPointer) { _ = myRetain(p) }\n",
        )],
        sites: &[("<silgen-name>", "swift_retain", "run")],
    },
    Row {
        lang: "julia",
        files: &[(
            "j.jl",
            "function run(x)\n    ccall((:compress, \"libz\"), Cint, (Ptr{UInt8},), x)\n    @ccall \"libc\".getpid()::Cint\nend\n",
        )],
        sites: &[("libc", "getpid", "run"), ("libz", "compress", "run")],
    },
    Row {
        lang: "haskell",
        files: &[(
            "F.hs",
            "module F where\nforeign import ccall \"math.h sin\" c_sin :: Double -> Double\nrun :: Double -> Double\nrun x = c_sin x\n",
        )],
        sites: &[("math.h", "sin", "F.run")],
    },
    Row {
        lang: "ocaml",
        files: &[(
            "m.ml",
            "external caml_sin : float -> float = \"caml_sin_float\" \"sin\" [@@unboxed]\nlet run x = caml_sin x\n",
        )],
        sites: &[("<c-stubs>", "caml_sin_float", "run")],
    },
    Row {
        lang: "lean",
        files: &[(
            "L.lean",
            "@[extern \"lean_add\"]\nopaque myAdd : UInt32 → UInt32 → UInt32\ndef run (x : UInt32) : UInt32 := myAdd x x\n",
        )],
        sites: &[("<c-ffi>", "lean_add", "myAdd")],
    },
    Row {
        lang: "zig",
        files: &[(
            "z.zig",
            "extern \"user32\" fn MessageBoxA(h: ?*anyopaque, t: [*:0]const u8) callconv(.C) c_int;\npub fn run() void { _ = MessageBoxA(null, \"a\"); }\n",
        )],
        sites: &[("user32", "MessageBoxA", "MessageBoxA")],
    },
    Row {
        lang: "fortran",
        files: &[(
            "m.f90",
            "module m\n  use iso_c_binding\n  interface\n    function c_abs(x) bind(c, name=\"abs\") result(r)\n      import :: c_int\n      integer(c_int), value :: x\n      integer(c_int) :: r\n    end function\n  end interface\ncontains\n  subroutine run()\n    print *, c_abs(-1)\n  end subroutine\nend module\n",
        )],
        sites: &[("<c-abi>", "abs", "m::c_abs")],
    },
    Row {
        lang: "erlang",
        files: &[(
            "n.erl",
            "-module(n).\n-export([add/2, run/0]).\n-on_load(init/0).\ninit() -> erlang:load_nif(\"./n_nif\", 0).\nadd(_A, _B) -> erlang:nif_error(nif_library_not_loaded).\nrun() -> add(1, 2).\n",
        )],
        sites: &[("./n_nif", "add", "n:add")],
    },
    Row {
        lang: "elixir",
        files: &[(
            "n.ex",
            "defmodule N do\n  use Rustler, otp_app: :app, crate: \"n_nif\"\n  def add(_a, _b), do: :erlang.nif_error(:nif_not_loaded)\n  def run, do: add(1, 2)\nend\n",
        )],
        sites: &[("n_nif", "add", "N::add")],
    },
    Row {
        lang: "ruby",
        files: &[(
            "f.rb",
            "require 'ffi'\nmodule LibC\n  extend FFI::Library\n  ffi_lib 'c'\n  attach_function :puts, [:string], :int\nend\ndef run; LibC.puts(\"hi\"); end\n",
        )],
        sites: &[("c", "puts", "run")],
    },
    Row {
        lang: "php",
        files: &[(
            "f.php",
            "<?php\nfunction run() {\n  $ffi = FFI::cdef(\"int abs(int);\", \"libc.so.6\");\n  return $ffi->abs(-1);\n}\n",
        )],
        sites: &[("libc.so.6", "abs", "run")],
    },
    Row {
        lang: "perl",
        files: &[(
            "f.pl",
            "use FFI::Platypus 2.00;\nmy $ffi = FFI::Platypus->new( api => 2 );\n$ffi->lib('libz.so');\n$ffi->attach( [ 'zlibVersion' => 'zv' ] => [] => 'string' );\nsub run { zv(); }\n",
        )],
        sites: &[("libz.so", "zlibVersion", "run")],
    },
    Row {
        lang: "lua",
        files: &[(
            "f.lua",
            "local ffi = require(\"ffi\")\nffi.cdef[[\nint printf(const char *fmt, ...);\n]]\nlocal function run() ffi.C.printf(\"x\") end\n",
        )],
        sites: &[("<ffi.C>", "printf", "run")],
    },
    Row {
        lang: "r",
        files: &[(
            "f.R",
            "run <- function(x) {\n  .Call(\"C_add\", x, PACKAGE = \"mypkg\")\n}\n",
        )],
        sites: &[("mypkg", "C_add", "run")],
    },
    Row {
        lang: "c",
        files: &[(
            "w.c",
            "#pragma comment(lib, \"user32.lib\")\n__declspec(dllimport) int __stdcall ImportedF(int x);\nint run(void) { return ImportedF(1); }\n",
        )],
        sites: &[("user32.lib", "ImportedF", "ImportedF")],
    },
];

#[test]
fn foreign_declarations_hang_off_what_they_declare() {
    let mut failures = Vec::new();
    for row in ROWS {
        let dir = TempDir::new().unwrap();
        for (name, body) in row.files {
            write(dir.path(), name, body);
        }
        let got = ffi_sites(dir.path());
        let want: Vec<(String, String, String)> = row
            .sites
            .iter()
            .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
            .collect();
        for w in &want {
            if !got.contains(w) {
                failures.push(format!("{}: missing {w:?}; got {got:?}", row.lang));
            }
        }
        for g in &got {
            if g.2.starts_with("<toplevel>") && !want.contains(g) {
                failures.push(format!("{}: top-level exit {g:?}", row.lang));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The graph: the caller reaches the library through the in-tree edge to
/// the declaration, and the declaration's own edge to the native leaf.
#[test]
fn the_caller_reaches_the_library_through_the_declaration() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "b.cs",
        "using System.Runtime.InteropServices;\nclass W {\n  [DllImport(\"user32.dll\")] static extern int MessageBox(int h, string t, string c, int f);\n  void Show() { MessageBox(0, \"x\", \"y\", 0); }\n}\n",
    );
    let mmd = run(dir.path(), &["--externals=native", "-q"]);
    let name_of = |label: &str| -> String {
        let line = mmd
            .lines()
            .find(|l| l.contains(&format!("[\"{label}\"]")))
            .unwrap_or_else(|| panic!("no node {label} in\n{mmd}"));
        line.trim().split('[').next().unwrap().to_string()
    };
    let show = name_of("W.Show");
    let decl = name_of("W.MessageBox");
    let leaf = name_of("&lt;native&gt;::user32.dll::MessageBox");
    assert!(mmd.contains(&format!("{show} --> {decl}")), "{mmd}");
    assert!(mmd.contains(&format!("{decl} -->|ext| {leaf}")), "{mmd}");
    assert!(!mmd.contains("toplevel"), "{mmd}");
}

/// A declaration nothing calls keeps its exit where it is written; it is
/// not dropped.
#[test]
fn an_uncalled_declaration_still_names_its_library() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "F.hs",
        "module F where\nforeign import ccall unsafe \"getpid\" getpid :: IO Int\n",
    );
    let got = ffi_sites(dir.path());
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str()),
        ("<ccall>", "getpid")
    );
    assert!(
        got[0].2.starts_with("<toplevel>") && got[0].2.ends_with("F.hs"),
        "{got:?}"
    );
}
