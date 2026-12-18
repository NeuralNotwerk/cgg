//! `--externals`: calls through a library loaded at run time.
//!
//! One case per language with a library-load API: a handle bound to a
//! load with a literal name is that library, so member calls on it, lookups
//! of a symbol by a literal name (`dlsym(h, "cos")`) and calls through the
//! function pointer a lookup returned are `<native>::<library>::<symbol>`,
//! evidence `loaded-library-receiver` (`<dynamic>` when the load names no
//! literal, `<self>` for the process's own symbols).

use assert_cmd::Command;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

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
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Every native site as `(library, symbol, evidence)`.
fn native(doc: &serde_json::Value) -> Vec<(String, String, String)> {
    let mut v = Vec::new();
    for l in doc["libraries"].as_array().unwrap() {
        if l["kind"] != "native" {
            continue;
        }
        for s in l["sites"].as_array().unwrap() {
            v.push((
                l["name"].as_str().unwrap().to_string(),
                s["symbol"].as_str().unwrap().to_string(),
                s["evidence"].as_str().unwrap().to_string(),
            ));
        }
    }
    v
}

struct Case {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// `(library, symbol)` native sites the report must hold.
    expect: &'static [(&'static str, &'static str)],
}

const CASES: &[Case] = &[
    Case {
        lang: "python",
        files: &[(
            "a.py",
            "import subprocess, ctypes\ndef run():\n    subprocess.run([\"git\", \"status\"])\ndef native():\n    lib = ctypes.CDLL(\"libfoo.so\")\n    lib.foo_init()\ndef win():\n    ctypes.windll.user32.MessageBoxW(0, \"a\", \"b\", 0)\n    k = ctypes.windll.kernel32\n    k.GetTickCount()\nclass C:\n    def __init__(self):\n        self._lib = ctypes.CDLL(path)\n    def go(self):\n        self._lib.bar(1)\n",
        )],
        expect: &[
            ("libfoo.so", "foo_init"),
            ("user32", "MessageBoxW"),
            ("kernel32", "GetTickCount"),
            ("<dynamic>", "bar"),
        ],
    },
    Case {
        lang: "c",
        files: &[(
            "a.c",
            "#include <dlfcn.h>\nstatic void *g;\nvoid init(void) { g = dlopen(\"libz.so.1\", RTLD_NOW); }\nint run(void) {\n    void *h = dlopen(\"libm.so.6\", RTLD_LAZY);\n    double (*cosine)(double) = (double (*)(double)) dlsym(h, \"cos\");\n    void *s = dlsym(RTLD_DEFAULT, \"malloc\");\n    void *z = dlsym(g, \"deflate\");\n    return (int) cosine(2.0);\n}\n",
        )],
        expect: &[
            ("libm.so.6", "cos"),
            ("libz.so.1", "deflate"),
            ("<self>", "malloc"),
        ],
    },
    Case {
        lang: "go",
        files: &[(
            "a.go",
            "package main\n\nimport (\n	\"syscall\"\n	\"golang.org/x/sys/windows\"\n)\n\nvar (\n	modkernel32 = windows.NewLazySystemDLL(\"kernel32.dll\")\n	procGetTick = modkernel32.NewProc(\"GetTickCount\")\n)\n\nfunc tick() uint32 {\n	r, _, _ := syscall.SyscallN(procGetTick.Addr())\n	r2, _, _ := procGetTick.Call()\n	_ = r2\n	return uint32(r)\n}\n\nfunc box() {\n	u := syscall.NewLazyDLL(\"user32.dll\")\n	p := u.NewProc(\"MessageBoxW\")\n	p.Call(0, 0, 0, 0)\n	d, _ := syscall.LoadLibrary(\"advapi32.dll\")\n	a, _ := syscall.GetProcAddress(d, \"RegOpenKeyExW\")\n	_ = a\n}\n",
        )],
        expect: &[
            ("kernel32.dll", "GetTickCount"),
            ("user32.dll", "MessageBoxW"),
            ("advapi32.dll", "RegOpenKeyExW"),
        ],
    },
    Case {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"h\"\nversion = \"0.1.0\"\n[dependencies]\nlibloading = \"0.8\"\n",
            ),
            (
                "src/main.rs",
                "use libloading::{Library, Symbol};\nfn main() {\n    unsafe {\n        let lib = Library::new(\"libfoo.so\").unwrap();\n        let f: Symbol<unsafe extern \"C\" fn() -> u32> = lib.get(b\"foo_init\\0\").unwrap();\n        f();\n        let g = lib.get::<fn()>(b\"bar\").unwrap();\n    }\n}\n",
            ),
            (
                "src/wrapped.rs",
                "use libloading::{Library, Symbol};\npub fn wrapped() {\n    let lib = unsafe { Library::new(\"libbaz.so\").unwrap() };\n    let g: Symbol<fn()> = unsafe { lib.get(b\"baz_init\").unwrap() };\n}\n",
            ),
        ],
        expect: &[
            ("libfoo.so", "foo_init"),
            ("libfoo.so", "bar"),
            ("libbaz.so", "baz_init"),
        ],
    },
    Case {
        lang: "javascript",
        files: &[(
            "a.js",
            "const koffi = require('koffi');\nconst ffi = require('ffi-napi');\nfunction a() {\n  const lib = koffi.load('user32.dll');\n  const MessageBoxA = lib.func('__stdcall', 'MessageBoxA', 'int', ['void *', 'str', 'str', 'uint']);\n  const puts = lib.func('int puts(const char *s)');\n  MessageBoxA(null, 'a', 'b', 0);\n  puts('x');\n}\nfunction b() {\n  const libm = ffi.Library('libm', { ceil: ['double', ['double']] });\n  libm.ceil(1.5);\n  const d = Deno.dlopen('libsqlite3.so', { sqlite3_open: { parameters: [], result: 'i32' } });\n  d.symbols.sqlite3_open();\n}\n",
        )],
        expect: &[
            ("user32.dll", "MessageBoxA"),
            ("user32.dll", "puts"),
            ("libm", "ceil"),
            ("libsqlite3.so", "sqlite3_open"),
        ],
    },
    Case {
        lang: "java",
        files: &[(
            "A.java",
            "import com.sun.jna.Library;\nimport com.sun.jna.Native;\nimport com.sun.jna.Function;\npublic class A {\n    public interface CLib extends Library {\n        CLib INSTANCE = Native.load(\"c\", CLib.class);\n        int printf(String f);\n    }\n    void run() {\n        CLib.INSTANCE.printf(\"x\");\n        CLib lib = Native.load(\"m\", CLib.class);\n        lib.printf(\"y\");\n        Function f = Function.getFunction(\"c\", \"puts\");\n        f.invokeInt(new Object[]{\"z\"});\n    }\n}\n",
        )],
        expect: &[("c", "printf"), ("m", "printf"), ("c", "puts")],
    },
    Case {
        lang: "kotlin",
        files: &[(
            "A.kt",
            "import com.sun.jna.Native\nimport com.sun.jna.Library\ninterface CLib : Library { fun puts(s: String): Int }\nfun go() {\n    val lib = Native.load(\"c\", CLib::class.java)\n    lib.puts(\"x\")\n}\ninterface CredApi : Library {\n    fun CredFree(p: Long)\n    companion object {\n        val INSTANCE: CredApi = Native.load(\"Advapi32\", CredApi::class.java)\n    }\n}\nfun free() {\n    CredApi.INSTANCE.CredFree(0)\n}\n",
        )],
        expect: &[("c", "puts"), ("Advapi32", "CredFree")],
    },
    Case {
        lang: "csharp",
        files: &[(
            "A.cs",
            "using System;\nusing System.Runtime.InteropServices;\nclass A {\n    delegate int Add(int a, int b);\n    void Run() {\n        IntPtr h = NativeLibrary.Load(\"libnative.so\");\n        IntPtr p = NativeLibrary.GetExport(h, \"add\");\n        var add = Marshal.GetDelegateForFunctionPointer<Add>(p);\n        add(1, 2);\n    }\n}\n",
        )],
        expect: &[("libnative.so", "add")],
    },
    Case {
        lang: "lua",
        files: &[(
            "a.lua",
            "local ffi = require(\"ffi\")\nffi.cdef[[ int printf(const char *fmt, ...); ]]\nlocal function go()\n  local z = ffi.load(\"z\")\n  z.deflate(nil, 0)\n  ffi.C.printf(\"hi\")\nend\n",
        )],
        expect: &[("z", "deflate"), ("<self>", "printf")],
    },
    Case {
        lang: "ruby",
        files: &[(
            "a.rb",
            "require 'fiddle'\ndef go\n  h = Fiddle.dlopen('libm.so.6')\n  f = Fiddle::Function.new(h['floor'], [Fiddle::TYPE_DOUBLE], Fiddle::TYPE_DOUBLE)\n  f.call(1.5)\n  h.sym('ceil')\nend\n",
        )],
        expect: &[("libm.so.6", "floor"), ("libm.so.6", "ceil")],
    },
    Case {
        lang: "php",
        files: &[(
            "a.php",
            "<?php\nfunction go() {\n    $ffi = FFI::cdef(\"int printf(const char *f, ...);\", \"libc.so.6\");\n    $ffi->printf(\"hi\");\n    $x = $ffi->new(\"int\");\n}\n",
        )],
        expect: &[("libc.so.6", "printf")],
    },
    Case {
        lang: "dart",
        files: &[(
            "a.dart",
            "import 'dart:ffi';\ntypedef F = Int32 Function();\ntypedef G = int Function();\nvoid go() {\n  final lib = DynamicLibrary.open('libfoo.so');\n  final f = lib.lookupFunction<F, G>('foo_init');\n  f();\n  final p = lib.lookup<NativeFunction<F>>('bar');\n}\n",
        )],
        expect: &[("libfoo.so", "foo_init"), ("libfoo.so", "bar")],
    },
    Case {
        lang: "julia",
        files: &[(
            "a.jl",
            "using Libdl\nfunction go()\n    h = dlopen(\"libm\")\n    p = dlsym(h, :cos)\n    ccall(p, Float64, (Float64,), 1.0)\nend\n",
        )],
        expect: &[("libm", "cos")],
    },
    Case {
        lang: "zig",
        files: &[(
            "a.zig",
            "const std = @import(\"std\");\npub fn go() !void {\n    var lib = try std.DynLib.open(\"libfoo.so\");\n    const f = lib.lookup(*const fn () void, \"foo_init\") orelse return;\n    f();\n}\n",
        )],
        expect: &[("libfoo.so", "foo_init")],
    },
    Case {
        lang: "swift",
        files: &[(
            "a.swift",
            "import Foundation\nfunc go() {\n    let h = dlopen(\"libz.so\", RTLD_NOW)\n    let s = dlsym(h, \"zlibVersion\")\n}\n",
        )],
        expect: &[("libz.so", "zlibVersion")],
    },
    Case {
        lang: "haskell",
        files: &[(
            "A.hs",
            "import System.Posix.DynamicLinker\ngo = do\n  h <- dlopen \"libm.so.6\" [RTLD_NOW]\n  p <- dlsym h \"cos\"\n  return p\n",
        )],
        expect: &[("libm.so.6", "cos")],
    },
    Case {
        lang: "perl",
        files: &[(
            "a.pl",
            "use DynaLoader;\nsub go {\n    my $h = DynaLoader::dl_load_file(\"libm.so.6\");\n    my $s = DynaLoader::dl_find_symbol($h, \"cos\");\n}\n",
        )],
        expect: &[("libm.so.6", "cos")],
    },
    Case {
        lang: "r",
        files: &[(
            "a.R",
            "go <- function() {\n  d <- dyn.load(\"mylib.so\")\n  s <- getNativeSymbolInfo(\"mysum\", d)\n}\n",
        )],
        expect: &[("mylib.so", "mysum")],
    },
];

#[test]
fn calls_through_loaded_library_handles_are_the_librarys() {
    let mut failures = Vec::new();
    for case in CASES {
        let tmp = TempDir::new().unwrap();
        for (name, body) in case.files {
            let p = tmp.path().join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        let sites = native(&report(tmp.path()));
        for (lib, sym) in case.expect {
            let ok = sites.iter().any(|(l, s, e)| {
                l == lib
                    && s == sym
                    && if *lib == "<dynamic>" {
                        e == "none"
                    } else {
                        e == "loaded-library-receiver" || e == "literal-argument"
                    }
            });
            if !ok {
                failures
                    .push(format!("{}: missing {lib}::{sym} in {sites:?}", case.lang));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A handle's own methods are not the library's functions, and a name
/// rebound to something else is not followed.
#[test]
fn handle_methods_and_rebound_names_are_not_symbols() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    fs::write(
        d.join("a.php"),
        "<?php\nfunction go() {\n    $ffi = FFI::cdef(\"int f(void);\", \"libx.so\");\n    $p = $ffi->new(\"int\");\n    $ffi->f();\n}\n",
    )
    .unwrap();
    fs::write(
        d.join("b.py"),
        "import ctypes\ndef go(flag):\n    lib = ctypes.CDLL(\"liba.so\")\n    if flag:\n        lib = make()\n    lib.run()\ndef other(lib):\n    lib.run2()\n",
    )
    .unwrap();
    let sites = native(&report(d));
    assert!(
        sites.iter().any(|(l, s, _)| l == "libx.so" && s == "f"),
        "{sites:?}"
    );
    assert!(!sites.iter().any(|(_, s, _)| s == "new"), "{sites:?}");
    assert!(
        !sites.iter().any(|(_, s, _)| s == "run" || s == "run2"),
        "{sites:?}"
    );
}
