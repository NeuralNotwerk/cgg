//! `--externals` process exits: every way a program runs another
//! program, forks itself, or hands a string to a shell is a `process`
//! exit, in every language that has the concept (0.19.3).
//!
//! Each row is a small tree and the `(program, symbol, caller)` triples
//! the report must hold. The program is read from a literal (first word,
//! path dropped; a shell string or a wrapper names the program inside),
//! `<dynamic>` otherwise, and `<fork>` for a fork that runs no new
//! program. A call inside a closure attaches to the enclosing function.
//! `every_language_has_a_process_row_or_a_reason` makes "every language"
//! a gate.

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

/// Every process site as `(program, symbol, caller)`; a top-level
/// caller reads `<toplevel>`.
fn process_sites(dir: &Path) -> Vec<(String, String, String)> {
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
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut v = Vec::new();
    for l in doc["libraries"].as_array().unwrap() {
        if l["kind"] != "process" {
            continue;
        }
        for s in l["sites"].as_array().cloned().unwrap_or_default() {
            let c = s["caller_qualified_name"].as_str().unwrap_or("");
            let c = if c.starts_with("<toplevel>") {
                "<toplevel>"
            } else {
                c
            };
            v.push((
                l["name"].as_str().unwrap_or("").to_string(),
                s["symbol"].as_str().unwrap_or("").to_string(),
                c.to_string(),
            ));
        }
    }
    v
}

/// Languages with no way to run a program cgg can read, and why.
const PROCESS_NA: &[(&str, &str)] = &[
    (
        "apex",
        "the Salesforce platform runs no operating-system process; Apex has no spawn, fork or shell API",
    ),
    (
        "asm",
        "a `syscall`/`int 0x80` takes its number (execve, fork) from a register set at run time and per ABI; it is not decoded",
    ),
    ("asyncapi", "an interface description; it runs nothing"),
    ("openapi", "an interface description; it runs nothing"),
    ("graphql", "an interface description; it runs nothing"),
    ("proto", "an interface description; it runs nothing"),
    ("smithy", "an interface description; it runs nothing"),
    (
        "glsl",
        "a shader runs on the GPU and cannot start a process",
    ),
    (
        "kivy",
        "KV is declarative; the Python it calls into is read by the Python plugin",
    ),
    ("ql", "a CodeQL query cannot run a program"),
    (
        "solidity",
        "the EVM has no processes; external calls are contract calls",
    ),
    (
        "vhdl",
        "VHDL has no standard way to run a program (simulator-specific foreign subprograms only)",
    ),
];

struct Row {
    lang: &'static str,
    files: &'static [(&'static str, &'static str)],
    expect: &'static [(&'static str, &'static str, &'static str)],
    forbid: &'static [&'static str],
}

const ROWS: &[Row] = &[
    Row {
        lang: "bash",
        files: &[(
            "a.sh",
            "#!/bin/bash\nhelper() { echo x; }\nrun() {\n  helper\n  git status\n  ls -l | grep x\n  out=$(curl -s http://x)\n  v=`date +%s`\n  exec nginx -g x\n  eval \"make all\"\n  sudo systemctl restart x\n  env FOO=1 python3 a.py\n  nohup java -jar x &\n  command rsync a b\n  xargs rm < f\n  \"$CMD\" arg\n  bash -c \"docker ps\"\n}\n",
        )],
        expect: &[
            ("<dynamic>", "", "run"),
            ("curl", "", "run"),
            ("date", "", "run"),
            ("docker", "bash", "run"),
            ("git", "", "run"),
            ("grep", "", "run"),
            ("java", "nohup", "run"),
            ("ls", "", "run"),
            ("make", "eval", "run"),
            ("nginx", "exec", "run"),
            ("python3", "env", "run"),
            ("rm", "xargs", "run"),
            ("rsync", "command", "run"),
            ("systemctl", "sudo", "run"),
        ],
        forbid: &[],
    },
    Row {
        lang: "c",
        files: &[(
            "a.c",
            "#include <stdlib.h>\n#include <unistd.h>\n#include <spawn.h>\n#include <windows.h>\nvoid lit(void) { system(\"ls -l\"); popen(\"git log\", \"r\"); execl(\"/bin/sh\", \"sh\", \"-c\", \"echo hi\", NULL); execvp(\"make\", argv); }\nvoid dyn(char *c) { system(c); }\nvoid forks(void) { pid_t p = fork(); vfork(); daemon(0,0); forkpty(0,0,0,0); clone(fn, stk, 0, 0); }\nvoid sp(void) { posix_spawn(&pid, \"/bin/tar\", 0, 0, argv, env); posix_spawnp(&pid, \"gzip\", 0, 0, argv, env); }\nvoid win(void) { CreateProcessA(NULL, \"cmd.exe /c dir\", 0,0,0,0,0,0,0,0); CreateProcessW(L\"notepad.exe\", NULL, 0,0,0,0,0,0,0,0); ShellExecuteA(0, \"open\", \"calc.exe\", 0, 0, 1); WinExec(\"mspaint.exe\", 1); CreateProcessAsUserA(tok, \"x.exe\", 0,0,0,0,0,0,0,0,0); ShellExecuteExA(&info); _execvp(\"y.exe\", argv); _spawnlp(0, \"z.exe\", \"z\", 0); }\n",
        )],
        expect: &[
            ("<dynamic>", "ShellExecuteExA", "win"),
            ("<dynamic>", "system", "dyn"),
            ("<fork>", "clone", "forks"),
            ("<fork>", "daemon", "forks"),
            ("<fork>", "fork", "forks"),
            ("<fork>", "forkpty", "forks"),
            ("<fork>", "vfork", "forks"),
            ("calc.exe", "ShellExecuteA", "win"),
            ("dir", "CreateProcessA", "win"),
            ("git", "popen", "lit"),
            ("gzip", "posix_spawnp", "sp"),
            ("ls", "system", "lit"),
            ("make", "execvp", "lit"),
            ("mspaint.exe", "WinExec", "win"),
            ("notepad.exe", "CreateProcessW", "win"),
            ("sh", "execl", "lit"),
            ("tar", "posix_spawn", "sp"),
            ("x.exe", "CreateProcessAsUserA", "win"),
            ("y.exe", "_execvp", "win"),
            ("z.exe", "_spawnlp", "win"),
        ],
        forbid: &[],
    },
    Row {
        lang: "clojure",
        files: &[(
            "a.clj",
            "(ns a (:require [clojure.java.shell :refer [sh]] [babashka.process :as p]))\n(defn lit [] (sh \"ls\" \"-l\") (p/process [\"git\" \"status\"]) (p/shell \"make\"))\n",
        )],
        expect: &[
            ("git", "p/process", "a/lit"),
            ("ls", "clojure.java.shell/sh", "a/lit"),
            ("make", "p/shell", "a/lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "cmake",
        files: &[(
            "CMakeLists.txt",
            "execute_process(COMMAND git status)\nadd_custom_command(OUTPUT x COMMAND protoc a.proto)\nadd_custom_target(t COMMAND make all)\nfunction(f)\n  execute_process(COMMAND ls)\nendfunction()\n",
        )],
        expect: &[
            ("git", "execute_process", "<toplevel>"),
            ("ls", "execute_process", "f"),
            ("make", "add_custom_target", "<toplevel>"),
            ("protoc", "add_custom_command", "<toplevel>"),
        ],
        forbid: &[],
    },
    Row {
        lang: "cpp",
        files: &[(
            "a.cpp",
            "#include <cstdlib>\n#include <unistd.h>\n#include <QProcess>\nvoid lit() { std::system(\"ls\"); ::system(\"pwd\"); fork(); }\nvoid qt() { QProcess p; p.start(\"git\", QStringList()); QProcess::execute(\"make\"); QProcess::startDetached(\"calc\"); }\nvoid lam() { auto f = [](){ system(\"du\"); }; f(); }\nvoid bp() { boost::process::system(\"g++ a.cpp\"); boost::process::child c(\"ls\"); }\n",
        )],
        expect: &[
            ("<dynamic>", "QProcess::start", "qt"),
            ("<fork>", "fork", "lit"),
            ("calc", "QProcess::startDetached", "qt"),
            ("du", "system", "lam"),
            ("g++", "boost::process::system", "bp"),
            ("make", "QProcess::execute", "qt"),
            ("pwd", "system", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "csharp",
        files: &[(
            "a.cs",
            "using System.Diagnostics;\nclass W {\n  void Lit() { Process.Start(\"notepad.exe\"); Process.Start(new ProcessStartInfo(\"git\", \"status\")); }\n  void Init() { var psi = new ProcessStartInfo { FileName = \"dotnet\", Arguments = \"build\" }; Process.Start(psi); }\n  void Dyn(string c) { Process.Start(c); }\n  void Lam() { System.Action a = () => Process.Start(\"calc.exe\"); }\n  void Cw() { CliWrap.Cli.Wrap(\"docker\").ExecuteAsync(); }\n}\n",
        )],
        expect: &[
            ("<dynamic>", "Process.Start", "W.Dyn"),
            ("calc.exe", "Process.Start", "W.Lam"),
            ("docker", "CliWrap.Cli.Wrap", "W.Cw"),
            ("dotnet", "Process.Start", "W.Init"),
            ("git", "Process.Start", "W.Lit"),
            ("notepad.exe", "Process.Start", "W.Lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "dart",
        files: &[(
            "a.dart",
            "import 'dart:io';\nvoid lit() { Process.run('ls', ['-l']); Process.start('git', []); Process.runSync('make', []); }\nvoid lam() { [1].forEach((_) => Process.run('du', [])); }\n",
        )],
        expect: &[
            ("<dynamic>", "Process.run", "lam"),
            ("git", "Process.start", "lit"),
            ("ls", "Process.run", "lit"),
            ("make", "Process.runSync", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "elixir",
        files: &[(
            "a.ex",
            "defmodule A do\n  def lit do\n    System.cmd(\"git\", [\"status\"])\n    System.shell(\"ls -l\")\n    :os.cmd('make')\n    Port.open({:spawn, \"top\"}, [])\n    Port.open({:spawn_executable, \"/bin/ps\"}, [])\n  end\nend\n",
        )],
        expect: &[
            ("git", "System.cmd", "A::lit"),
            ("ls", "System.shell", "A::lit"),
            ("make", ":os.cmd", "A::lit"),
            ("ps", "Port.open", "A::lit"),
            ("top", "Port.open", "A::lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "erlang",
        files: &[(
            "a.erl",
            "-module(a).\n-export([lit/0]).\nlit() -> os:cmd(\"ls -l\"), open_port({spawn, \"git log\"}, []), erlang:open_port({spawn_executable, \"/bin/ps\"}, []).\n",
        )],
        expect: &[
            ("git", "open_port", "a:lit"),
            ("ls", "os:cmd", "a:lit"),
            ("ps", "erlang:open_port", "a:lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "fortran",
        files: &[(
            "a.f90",
            "program p\n  call execute_command_line(\"ls -l\")\n  call system(\"git log\")\nend program\nsubroutine s\n  call execute_command_line(\"make\")\nend subroutine\n",
        )],
        expect: &[
            ("git", "system", "p"),
            ("ls", "execute_command_line", "p"),
            ("make", "execute_command_line", "s"),
        ],
        forbid: &[],
    },
    Row {
        lang: "fsharp",
        files: &[(
            "a.fs",
            "module A\nopen System.Diagnostics\nlet lit () = Process.Start(\"git\", \"status\") |> ignore\nlet dyn (c: string) = Process.Start(c) |> ignore\n",
        )],
        expect: &[
            ("<dynamic>", "Process.Start", "A.dyn"),
            ("git", "Process.Start", "A.lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "go",
        files: &[(
            "main.go",
            "package main\nimport (\n  \"os\"\n  \"os/exec\"\n  \"syscall\"\n)\nfunc lit() { exec.Command(\"git\", \"status\").Run() }\nfunc dyn(c string) { exec.Command(c).Run(); _ = exec.Cmd{Path: \"/bin/ls\"} }\nfunc sys() { syscall.ForkExec(\"/bin/ls\", nil, nil); syscall.Exec(\"/bin/sh\", nil, nil); os.StartProcess(\"/usr/bin/top\", nil, nil); syscall.StartProcess(\"/bin/ps\", nil, nil) }\nfunc lam() { f := func() { exec.CommandContext(nil, \"curl\").Run() }; f() }\n",
        )],
        expect: &[
            ("<dynamic>", "exec.Command", "main.dyn"),
            ("curl", "exec.CommandContext", "main.f"),
            ("git", "exec.Command", "main.lit"),
            ("ls", "exec.Cmd", "main.dyn"),
            ("ls", "syscall.ForkExec", "main.sys"),
            ("ps", "syscall.StartProcess", "main.sys"),
            ("sh", "syscall.Exec", "main.sys"),
            ("top", "os.StartProcess", "main.sys"),
        ],
        forbid: &[],
    },
    Row {
        lang: "groovy",
        files: &[(
            "a.groovy",
            "def lit() { \"ls -l\".execute(); [\"git\", \"status\"].execute(); Runtime.getRuntime().exec(\"pwd\") }\ndef dyn(c) { c.execute() }\n",
        )],
        expect: &[
            ("git", "execute", "lit"),
            ("ls", "execute", "lit"),
            ("pwd", "Runtime.getRuntime().exec", "lit"),
        ],
        forbid: &["c.execute"],
    },
    Row {
        lang: "haskell",
        files: &[(
            "A.hs",
            "module A where\nimport System.Process\nimport System.Posix.Process\nlit = do\n  callCommand \"ls -l\"\n  callProcess \"git\" [\"status\"]\n  readProcess \"make\" [] \"\"\n  forkProcess (return ())\n  executeFile \"vim\" True [] Nothing\n",
        )],
        expect: &[
            ("<fork>", "forkProcess", "A.lit"),
            ("git", "callProcess", "A.lit"),
            ("ls", "callCommand", "A.lit"),
            ("make", "readProcess", "A.lit"),
            ("vim", "executeFile", "A.lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "hcl",
        files: &[(
            "main.tf",
            "resource \"null_resource\" \"build\" {\n  provisioner \"local-exec\" {\n    command = \"make all\"\n  }\n}\nresource \"null_resource\" \"multi\" {\n  provisioner \"local-exec\" {\n    command = <<EOT\n      ./deploy.sh prod\n    EOT\n  }\n}\ndata \"external\" \"ver\" {\n  program = [\"python3\", \"${path.module}/v.py\"]\n}\n",
        )],
        expect: &[
            ("deploy.sh", "local-exec", "resource::null_resource::multi"),
            ("make", "local-exec", "resource::null_resource::build"),
            ("python3", "external", "data::external::ver"),
        ],
        forbid: &[],
    },
    Row {
        lang: "java",
        files: &[(
            "A.java",
            "import java.io.*;\npublic class A {\n  void lit() throws Exception { Runtime.getRuntime().exec(\"ls -l\"); new ProcessBuilder(\"git\", \"status\").start(); }\n  void dyn(String c) throws Exception { Runtime.getRuntime().exec(c); new ProcessBuilder(c).start(); }\n  void lam() { Runnable r = () -> { try { Runtime.getRuntime().exec(new String[]{\"curl\", \"x\"}); } catch (Exception e) {} }; }\n  void ce() { org.apache.commons.exec.CommandLine.parse(\"make all\"); }\n}\n",
        )],
        expect: &[
            ("<dynamic>", "ProcessBuilder", "A.dyn"),
            ("<dynamic>", "Runtime.getRuntime().exec", "A.dyn"),
            ("curl", "Runtime.getRuntime().exec", "A.lam"),
            ("git", "ProcessBuilder", "A.lit"),
            ("ls", "Runtime.getRuntime().exec", "A.lit"),
            ("make", "org.apache.commons.exec.CommandLine.parse", "A.ce"),
        ],
        forbid: &[],
    },
    Row {
        lang: "javascript",
        files: &[(
            "app.js",
            "const cp = require('child_process');\nconst exec = require('child_process').exec;\nconst { spawn, execSync } = require('child_process');\nconst execa = require('execa');\nconst shell = require('shelljs');\nconst crossSpawn = require('cross-spawn');\nfunction lit() { cp.exec('git status'); spawn('ls', ['-l']); execSync('make'); }\nfunction dyn(cmd) { exec(cmd); cp.fork('./worker.js'); }\nfunction lib() { execa('npm', ['i']); execa.command('yarn build'); shell.exec('rm -rf x'); crossSpawn('node', ['a']); }\nfunction lam() { [1].forEach(() => { execSync('du -sh'); }); }\nfunction deno() { Deno.run({cmd: [\"deno\", \"fmt\"]}); new Deno.Command(\"deno\", {args: []}); }\nfunction notspawn(re, s) { return re.exec(s); }\n",
        )],
        expect: &[
            ("<dynamic>", "child_process.exec", "dyn"),
            ("deno", "Deno.Command", "deno"),
            ("deno", "Deno.run", "deno"),
            ("du", "child_process.execSync", "lam"),
            ("git", "cp.exec", "lit"),
            ("ls", "child_process.spawn", "lit"),
            ("make", "child_process.execSync", "lit"),
            ("node", "cross-spawn.crossSpawn", "lib"),
            ("npm", "execa", "lib"),
            ("rm", "shell.exec", "lib"),
            ("worker.js", "cp.fork", "dyn"),
            ("yarn", "execa.command", "lib"),
        ],
        forbid: &["re.exec"],
    },
    Row {
        lang: "julia",
        files: &[(
            "a.jl",
            "function lit()\n    run(`ls -l`)\n    read(`git log`, String)\n    x = `make all`\n    run(pipeline(`ps`, `grep x`))\nend\n",
        )],
        expect: &[
            ("git", "read", "lit"),
            ("ls", "run", "lit"),
            ("ps", "pipeline", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "kotlin",
        files: &[(
            "A.kt",
            "fun lit() { Runtime.getRuntime().exec(\"ls\"); ProcessBuilder(\"git\", \"log\").start() }\nfun dyn(c: String) { ProcessBuilder(c).start() }\nfun lam() { listOf(1).forEach { Runtime.getRuntime().exec(arrayOf(\"du\")) } }\n",
        )],
        expect: &[
            ("<dynamic>", "ProcessBuilder", "dyn"),
            ("du", "Runtime.getRuntime().exec", "lam"),
            ("git", "ProcessBuilder", "lit"),
            ("ls", "Runtime.getRuntime().exec", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "lean",
        files: &[(
            "A.lean",
            "def lit : IO Unit := do\n  let _ ← IO.Process.spawn { cmd := \"git\", args := #[\"status\"] }\n  let _ ← IO.Process.output { cmd := \"ls\" }\n",
        )],
        expect: &[
            ("git", "IO.Process.spawn", "lit"),
            ("ls", "IO.Process.output", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "lua",
        files: &[(
            "a.lua",
            "local function lit() os.execute(\"ls -l\"); io.popen(\"git log\") end\nlocal function dyn(c) os.execute(c) end\n",
        )],
        expect: &[
            ("<dynamic>", "os.execute", "dyn"),
            ("git", "io.popen", "lit"),
            ("ls", "os.execute", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "nix",
        files: &[(
            "default.nix",
            "{ pkgs }:\nlet f = x: pkgs.runCommand \"name\" {} \"ls > $out\"; in\n{ a = pkgs.writeShellScript \"s\" \"git status\"; }\n",
        )],
        expect: &[
            ("git", "pkgs.writeShellScript", "default.nix"),
            ("ls", "pkgs.runCommand", "f"),
        ],
        forbid: &[],
    },
    Row {
        lang: "objc",
        files: &[(
            "a.m",
            "#import <Foundation/Foundation.h>\n@implementation T\n- (void)run { system(\"ls\"); NSTask *t = [[NSTask alloc] init]; t.launchPath = @\"/usr/bin/git\"; [t launch]; [NSTask launchedTaskWithLaunchPath:@\"/bin/ls\" arguments:@[]]; fork(); }\n- (void)ws { [[NSWorkspace sharedWorkspace] launchApplication:@\"Safari\"]; }\n@end\n",
        )],
        expect: &[
            ("<fork>", "fork", "T::run"),
            ("Safari", "launchApplication", "T::ws"),
            ("git", "t.launch", "T::run"),
            ("ls", "NSTask::launchedTaskWithLaunchPath", "T::run"),
            ("ls", "system", "T::run"),
        ],
        forbid: &[],
    },
    Row {
        lang: "ocaml",
        files: &[(
            "a.ml",
            "let lit () = ignore (Sys.command \"ls -l\"); ignore (Unix.system \"git log\"); ignore (Unix.fork ()); Unix.execvp \"make\" [||]\n",
        )],
        expect: &[
            ("<fork>", "Unix.fork", "lit"),
            ("git", "Unix.system", "lit"),
            ("ls", "Sys.command", "lit"),
            ("make", "Unix.execvp", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "perl",
        files: &[(
            "a.pl",
            "use IPC::Run qw(run);\nuse IPC::Cmd;\nsub lit { system(\"ls -l\"); my $x = `git log`; my $y = qx(make); exec(\"vim\"); open(my $fh, \"-|\", \"curl x\"); open(FH, \"ps aux |\"); run([\"tar\", \"x\"]); IPC::Cmd::run(command => \"du\"); my $p = fork(); }\n",
        )],
        expect: &[
            ("<dynamic>", "IPC::Cmd::run", "lit"),
            ("<fork>", "fork", "lit"),
            ("git", "qx", "lit"),
            ("ls", "system", "lit"),
            ("make", "qx", "lit"),
            ("vim", "exec", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "php",
        files: &[(
            "a.php",
            "<?php\nfunction lit() { exec(\"ls\"); shell_exec(\"git log\"); system(\"make\"); passthru(\"tar x\"); $x = `whoami`; proc_open([\"curl\", \"x\"], [], $p); popen(\"ps\", \"r\"); pcntl_exec(\"/bin/sh\"); }\nfunction forks() { $pid = pcntl_fork(); }\nfunction sym() { $p = new Symfony\\Component\\Process\\Process([\"git\", \"pull\"]); $q = Process::fromShellCommandline(\"npm i\"); }\n",
        )],
        expect: &[
            ("<fork>", "pcntl_fork", "forks"),
            ("curl", "proc_open", "lit"),
            ("git", "Symfony\\Component\\Process\\Process", "sym"),
            ("git", "shell_exec", "lit"),
            ("ls", "exec", "lit"),
            ("make", "system", "lit"),
            ("ps", "popen", "lit"),
            ("sh", "pcntl_exec", "lit"),
            ("tar", "passthru", "lit"),
            ("whoami", "backticks", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "powershell",
        files: &[(
            "a.ps1",
            "function Go-Run {\n    Start-Process -FilePath \"git\" -ArgumentList \"status\"\n    & \"C:\\tools\\x.exe\" -a\n    & $cmd\n    Invoke-Expression \"ls\"\n    cmd /c dir\n    git status\n    notepad.exe a.txt\n}\n",
        )],
        expect: &[
            ("<dynamic>", "&", "Go-Run"),
            ("dir", "cmd", "Go-Run"),
            ("git", "", "Go-Run"),
            ("git", "Start-Process", "Go-Run"),
            ("ls", "Invoke-Expression", "Go-Run"),
            ("notepad.exe", "", "Go-Run"),
            ("x.exe", "&", "Go-Run"),
        ],
        forbid: &[],
    },
    Row {
        lang: "python",
        files: &[(
            "app.py",
            "import os, subprocess, pty\nfrom os import system as sysc\nimport commands\ndef lit():\n    subprocess.run([\"git\", \"status\"])\n    os.system(\"ls -l\")\n    sysc(\"make all\")\ndef dyn(cmd):\n    os.system(cmd)\n    subprocess.Popen(cmd, shell=True)\n    subprocess.getoutput(\"whoami\")\n    subprocess.getstatusoutput(cmd)\ndef forks():\n    pid = os.fork()\n    os.forkpty()\n    os.spawnvp(os.P_WAIT, \"tar\", [\"tar\", \"x\"])\n    os.spawnlp(os.P_WAIT, \"cp\", \"cp\", \"a\", \"b\")\n    os.execvpe(\"env\", [\"env\"], {})\n    os.execlpe(\"sh\", \"sh\", {})\n    os.execle(\"/bin/echo\", \"echo\", {})\ndef lam():\n    f = lambda: subprocess.call([\"curl\", \"x\"])\n    return f\ndef shell():\n    subprocess.run(\"sh -c 'rsync a b'\", shell=True)\n    subprocess.run([\"bash\", \"-c\", \"docker ps\"])\n",
        )],
        expect: &[
            ("<dynamic>", "os.system", "app.dyn"),
            ("<dynamic>", "subprocess.Popen", "app.dyn"),
            ("<dynamic>", "subprocess.getstatusoutput", "app.dyn"),
            ("<fork>", "os.fork", "app.forks"),
            ("<fork>", "os.forkpty", "app.forks"),
            ("cp", "os.spawnlp", "app.forks"),
            ("curl", "subprocess.call", "app.lam.f"),
            ("docker", "subprocess.run", "app.shell"),
            ("echo", "os.execle", "app.forks"),
            ("env", "os.execvpe", "app.forks"),
            ("git", "subprocess.run", "app.lit"),
            ("ls", "os.system", "app.lit"),
            ("make", "os.system", "app.lit"),
            ("rsync", "subprocess.run", "app.shell"),
            ("sh", "os.execlpe", "app.forks"),
            ("tar", "os.spawnvp", "app.forks"),
            ("whoami", "subprocess.getoutput", "app.dyn"),
        ],
        forbid: &[],
    },
    Row {
        lang: "r",
        files: &[(
            "a.R",
            "lit <- function() { system(\"ls -l\"); system2(\"git\", \"status\"); processx::run(\"make\"); sys::exec_wait(\"tar\"); shell(\"dir\") }\n",
        )],
        expect: &[
            ("dir", "shell", "lit"),
            ("git", "system2", "lit"),
            ("ls", "system", "lit"),
            ("make", "processx.run", "lit"),
            ("tar", "sys.exec_wait", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "ruby",
        files: &[(
            "a.rb",
            "require 'open3'\nrequire 'pty'\nclass A\n  def lit\n    system(\"ls -l\")\n    `git status`\n    %x(make all)\n    Open3.capture3(\"curl\", \"x\")\n    Open3.pipeline_r(\"ps\")\n    PTY.spawn(\"top\")\n    Process.spawn(\"du\")\n    IO.popen(\"tar x\")\n    Kernel.`(\"date\")\n  end\n  def forks\n    fork { puts 1 }\n    Process.fork\n    Process.exec(\"vim\")\n    exec(\"vi\")\n  end\nend\n",
        )],
        expect: &[
            ("<fork>", "Process::fork", "A::forks"),
            ("<fork>", "fork", "A::forks"),
            ("curl", "Open3::capture3", "A::lit"),
            ("date", "Kernel::`", "A::lit"),
            ("du", "Process::spawn", "A::lit"),
            ("git", "backticks", "A::lit"),
            ("ls", "system", "A::lit"),
            ("make", "backticks", "A::lit"),
            ("ps", "Open3::pipeline_r", "A::lit"),
            ("tar", "IO::popen", "A::lit"),
            ("top", "PTY::spawn", "A::lit"),
            ("vi", "exec", "A::forks"),
            ("vim", "Process::exec", "A::forks"),
        ],
        forbid: &[],
    },
    Row {
        lang: "rust",
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[dependencies]\nnix = \"1\"\nlibc = \"1\"\nduct = \"1\"\ntokio = \"1\"\n",
            ),
            (
                "src/main.rs",
                "use std::process::Command;\nuse nix::unistd::{fork, execvp};\nfn lit() { Command::new(\"git\").arg(\"status\").status().unwrap(); }\nfn dyn_(c: &str) { Command::new(c).status().unwrap(); }\nfn forks() { unsafe { fork() }; unsafe { libc::fork() }; unsafe { libc::system(b\"ls\\0\".as_ptr() as _) }; nix::unistd::execvp(&c, &[]); }\nfn tok() { tokio::process::Command::new(\"curl\"); duct::cmd!(\"make\", \"x\"); duct::cmd(\"tar\", &[\"x\"]); }\nfn lam() { let f = || { Command::new(\"du\").status() }; f(); }\nfn main() {}\n",
            ),
        ],
        expect: &[
            ("<dynamic>", "Command::new", "a::dyn_"),
            ("<dynamic>", "duct::cmd", "a::tok"),
            ("<dynamic>", "libc::system", "a::forks"),
            ("<dynamic>", "nix::unistd::execvp", "a::forks"),
            ("<fork>", "libc::fork", "a::forks"),
            ("<fork>", "nix::unistd::fork", "a::forks"),
            ("curl", "tokio::process::Command::new", "a::tok"),
            ("du", "Command::new", "a::f"),
            ("git", "Command::new", "a::lit"),
            ("tar", "duct::cmd", "a::tok"),
        ],
        forbid: &[],
    },
    Row {
        lang: "scala",
        files: &[(
            "A.scala",
            "import scala.sys.process._\nobject A {\n  def lit(): Unit = { \"ls -l\".!; Seq(\"git\", \"status\").!!; Process(\"make\").run(); Runtime.getRuntime().exec(\"pwd\") }\n}\n",
        )],
        expect: &[
            ("git", "!!", "A::lit"),
            ("ls", "!", "A::lit"),
            ("make", "Process", "A::lit"),
            ("pwd", "Runtime.getRuntime().exec", "A::lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "sql",
        files: &[(
            "a.sql",
            "CREATE PROCEDURE p AS BEGIN EXEC xp_cmdshell 'dir c:\\'; END\n",
        )],
        expect: &[("dir", "XP_CMDSHELL", "p")],
        forbid: &[],
    },
    Row {
        lang: "starlark",
        files: &[(
            "BUILD",
            "genrule(name = \"g\", cmd = \"protoc x\", outs = [\"y\"])\ndef _impl(ctx):\n    ctx.actions.run(executable = \"gcc\", arguments = [])\n    ctx.actions.run_shell(command = \"ls -l\")\n",
        )],
        expect: &[
            ("gcc", "ctx.actions.run", "_impl"),
            ("ls", "ctx.actions.run_shell", "_impl"),
            ("protoc", "genrule", "<toplevel>"),
        ],
        forbid: &[],
    },
    Row {
        lang: "swift",
        files: &[(
            "a.swift",
            "import Foundation\nfunc lit() { let p = Process(); p.executableURL = URL(fileURLWithPath: \"/usr/bin/git\"); try? p.run(); p.launchPath = \"/bin/ls\"; p.launch(); system(\"pwd\"); posix_spawn(&pid, \"/bin/tar\", nil, nil, argv, nil) }\n",
        )],
        expect: &[
            ("git", "Process.run", "lit"),
            ("ls", "Process.launch", "lit"),
            ("pwd", "system", "lit"),
            ("tar", "posix_spawn", "lit"),
        ],
        forbid: &[],
    },
    Row {
        lang: "typescript",
        files: &[(
            "app.ts",
            "import { exec, spawn } from 'child_process';\nimport * as cp from 'node:child_process';\nimport { $ } from 'zx';\nexport function lit(): void { exec('git status'); cp.spawnSync('ls'); }\nexport function dyn(cmd: string): void { spawn(cmd); }\nexport async function z(): Promise<void> { await $`ls -la`; }\nexport const arrow = () => { cp.execFileSync('tar', ['x']); };\n",
        )],
        expect: &[
            ("<dynamic>", "child_process.spawn", "dyn"),
            ("git", "child_process.exec", "lit"),
            ("ls", "cp.spawnSync", "lit"),
            ("ls", "zx.$", "z"),
            ("tar", "cp.execFileSync", "arrow"),
        ],
        forbid: &[],
    },
    Row {
        lang: "verilog",
        files: &[(
            "a.sv",
            "module tb;\n  initial begin\n    $system(\"make gen\");\n    $display(\"x\");\n  end\nendmodule\n",
        )],
        expect: &[("make", "$system", "tb")],
        forbid: &[],
    },
    Row {
        lang: "zig",
        files: &[(
            "a.zig",
            "const std = @import(\"std\");\npub fn lit() void { var c = std.process.Child.init(&.{\"git\", \"status\"}, a); _ = std.process.Child.run(.{.argv = &.{\"ls\"}}); std.posix.fork(); std.process.execv(a, &.{\"sh\"}); }\n",
        )],
        expect: &[
            ("<fork>", "std.posix.fork", "lit"),
            ("git", "std.process.Child.init", "lit"),
            ("ls", "std.process.Child.run", "lit"),
            ("sh", "std.process.execv", "lit"),
        ],
        forbid: &[],
    },
];

#[test]
fn every_language_reports_its_process_exits() {
    let mut failures = Vec::new();
    for row in ROWS {
        let tmp = TempDir::new().unwrap();
        for (n, b) in row.files {
            write(tmp.path(), n, b);
        }
        let got = process_sites(tmp.path());
        for (p, s, c) in row.expect {
            if !got.iter().any(|g| g.0 == *p && g.1 == *s && g.2 == *c) {
                failures
                    .push(format!("{}: missing ({p}, {s}, {c}) in {got:?}", row.lang));
            }
        }
        for f in row.forbid {
            if got.iter().any(|g| g.1 == *f) {
                failures.push(format!("{}: {f} must not be a process exit", row.lang));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_language_has_a_process_row_or_a_reason() {
    let reg = cgg_lang::PluginRegistry::with_v1_plugins();
    let missing: Vec<&str> = reg
        .all()
        .iter()
        .map(|p| p.id())
        .filter(|id| {
            !ROWS.iter().any(|r| r.lang == *id)
                && !PROCESS_NA.iter().any(|(l, _)| l == id)
        })
        .collect();
    assert!(missing.is_empty(), "no process row for: {missing:?}");
}

/// The backlog case: a bare spawn bound to a module names the module in
/// its symbol even when the program is dynamic.
#[test]
fn a_dynamic_spawn_keeps_its_module() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.js",
        "const exec = require('child_process').exec;\nconst cp = require('child_process');\nconst util = require('util');\nconst pexec = util.promisify(cp.execFile);\nfunction run(cmd) { exec(cmd); }\nasync function later() {\n  const { spawnSync } = await import('node:child_process');\n  spawnSync('git', ['log']);\n  await pexec('make');\n}\nfunction other() {\n  const sh = require('child_process').execSync;\n  sh('ls');\n}\n",
    );
    write(
        tmp.path(),
        "b.py",
        "import os\ndef run(cmd):\n    os.system(cmd)\n",
    );
    let got = process_sites(tmp.path());
    assert!(
        got.contains(&(
            "<dynamic>".into(),
            "child_process.exec".into(),
            "run".into()
        )),
        "{got:?}"
    );
    assert!(
        got.contains(&("<dynamic>".into(), "os.system".into(), "b.run".into())),
        "{got:?}"
    );
    // Bindings the import table does not record: a destructured dynamic
    // import, `util.promisify(cp.execFile)`, a renamed member.
    for (p, sym, caller) in [
        ("git", "node:child_process.spawnSync", "later"),
        ("make", "child_process.execFile", "later"),
        ("ls", "child_process.execSync", "other"),
    ] {
        assert!(
            got.contains(&(p.into(), sym.into(), caller.into())),
            "{p} {sym} {caller}: {got:?}"
        );
    }
}
