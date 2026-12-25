//! Everyday Bash: files sourced in a loop, a bats test's `load`, functions
//! defined twice, functions named like a builtin, a command handed to a
//! function that runs its arguments, and names built at run time.

use super::everyday_calls::{dead, edges, run};
use std::collections::BTreeSet;

fn from(files: &[(&str, &str)], caller: &str) -> BTreeSet<String> {
    let head = format!("{caller} -> ");
    edges(files)
        .iter()
        .filter_map(|e| e.strip_prefix(&head).map(str::to_string))
        .collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_loop_sources_every_file_it_names() {
    let lib = [
        ("lib/x.sh", "xf() { :; }\n"),
        ("lib/y.sh", "yf() { :; }\n"),
        ("lib/notes.txt", "zf\n"),
        ("other/x.sh", "xf() { :; }\nzf() { :; }\n"),
    ];
    for (body, want) in [
        (
            "for f in \"$(dirname \"$0\")\"/lib/*.sh; do\n  source \"$f\"\ndone\n",
            "high",
        ),
        ("for f in x y; do . \"./lib/$f.sh\"; done\n", "high"),
        ("for f in \"$ROOT\"/lib/*.sh; do . $f; done\n", "medium"),
    ] {
        let main = format!("{body}main() {{ xf; yf; zf; }}\n");
        let mut files = lib.to_vec();
        files.push(("main.sh", &main));
        let got = from(&files, "main");
        assert!(got.contains(&format!("xf {want}")), "{body}: {got:?}");
        assert!(got.contains(&format!("yf {want}")), "{body}: {got:?}");
        assert!(!got.contains("zf high"), "{body}: {got:?}");
        assert_eq!(got.iter().filter(|e| e.starts_with("xf")).count(), 1);
    }
}

#[test]
fn a_bats_test_loads_its_helper() {
    let helper = (
        "test/test_helper.bash",
        "check() { :; }\nload lib/extra\nload_it() { :; }\n",
    );
    let extra = ("test/lib/extra.bash", "more() { :; }\n");
    let other = ("other/test_helper.bash", "check() { :; }\n");
    for (path, load) in [
        ("test/a.bats", "load test_helper"),
        ("test/a.bats", "load 'test_helper.bash'"),
        ("test/sub/a.bats", "load '../test_helper'"),
        (
            "test/sub/a.bats",
            "load \"$BATS_TEST_DIRNAME/../test_helper\"",
        ),
        (
            "test/a.bats",
            "source \"${BATS_TEST_DIRNAME}/test_helper.bash\"",
        ),
    ] {
        let test = format!("{load}\nsetup() {{ check; run more; }}\n");
        let got = from(&[helper, extra, other, (path, &test)], "setup");
        assert_eq!(got, set(&["check high", "more high"]), "{path}: {load}");
    }
    // What a sourced file sources is in scope too, a cycle included.
    let chain = [
        (
            "main.sh",
            "source \"$(dirname \"$0\")/lib/all.sh\"\nmain() { log; build; }\n",
        ),
        (
            "lib/all.sh",
            ". ./log.sh\nfor m in ./mods/*.sh; do . \"$m\"; done\n",
        ),
        ("lib/log.sh", ". ./all.sh\nlog() { :; }\n"),
        ("lib/mods/b.sh", "build() { :; }\n"),
    ];
    assert_eq!(from(&chain, "main"), set(&["log high", "build medium"]));
    let library = (
        "libs/bats-x/load.bash",
        "source \"$(dirname \"${BASH_SOURCE[0]}\")/src/a.bash\"\n",
    );
    let got = from(
        &[
            library,
            ("libs/bats-x/src/a.bash", "assert_x() { :; }\n"),
            (
                "test/a.bats",
                "setup() { bats_load_library bats-x; assert_x; }\n",
            ),
        ],
        "setup",
    );
    assert_eq!(got, set(&["assert_x medium"]));
    // A file's own `load` is a function like any other.
    let own = ("a.bash", "load() { :; }\nf() { load x; }\n");
    assert_eq!(from(&[own], "f"), set(&["load high"]));
}

#[test]
fn a_redefined_function_is_the_one_in_force() {
    let lib = "if [ \"$(uname)\" = Darwin ]; then\n  p() { a1; }\nelse\n  p() { a2; }\nfi\n\
               q() { a1; }\nq() { a2; }\n\
               die() { a1; }\ncommand -v x || die() { a2; }\n\
               a1() { :; }\na2() { :; }\n\
               own() { p; q; die; }\n";
    let main = ". ./lib.sh\nmain() { p; q; die; }\n";
    let files = [("lib.sh", lib), ("main.sh", main)];
    for caller in ["own", "main"] {
        assert_eq!(
            from(&files, caller),
            set(&["p medium", "q high", "die medium"]),
            "{caller}"
        );
    }
    // The first `q` is replaced before anything can call it.
    assert!(dead(&files).contains_key("q"));
    // Beside a definition of its own branch, a caller has that one.
    let beside = "f() { :; }\nif x; then\n  f() { h1; }\n  h() { f; }\nfi\ng() { f; }\n";
    assert_eq!(from(&[("a.sh", beside)], "h"), set(&["f high"]));
    assert_eq!(from(&[("a.sh", beside)], "g"), set(&["f medium"]));
    // A file's function replaces that of a file it sourced before it.
    let base = ("base.sh", "log() { :; }\nkeep() { :; }\n");
    for (mid, want) in [
        (". ./base.sh\nlog() { keep; }\n", "log high"),
        ("log() { :; }\n. ./base.sh\n", "log medium"),
        (". ./base.sh\nif x; then log() { :; }; fi\n", "log medium"),
    ] {
        let files = [
            base,
            ("mid.sh", mid),
            ("a.sh", ". ./mid.sh\na() { log; }\n"),
        ];
        assert_eq!(from(&files, "a"), set(&[want]), "{mid}");
    }
    // A test's own stand-in, not the file's or another test's.
    let mocks = "git() { real; }\nreal() { :; }\nm1() { :; }\nm2() { :; }\n\
                 t1() { git() { m1; }; git; }\nt2() { git() { m2; }; git; }\n\
                 t3() { git; }\n";
    for t in ["t1", "t2", "t3"] {
        assert_eq!(from(&[("a.sh", mocks)], t), set(&["git high"]), "{t}");
    }
}

#[test]
fn a_function_named_like_a_builtin_takes_its_calls() {
    let a = "cd() { builtin cd \"$@\" && ls; }\necho() { printf x; }\n\
             f() { cd /tmp; echo hi; printf y; }\n\
             g() { kill 1; }\nt() { kill() { :; }; }\n";
    let files = [("a.sh", a)];
    assert_eq!(from(&files, "f"), set(&["cd high", "echo high"]));
    // One a test defines for itself leaves the others the builtin.
    assert_eq!(from(&files, "g"), set(&[]));
}

#[test]
fn a_command_runs_the_function_its_arguments_name() {
    let a = "work() { :; }\n\
             run() { echo \"+ $*\"; \"$@\"; }\n\
             retry() { local n=$1; shift; until \"$@\"; do n=$((n-1)); done; }\n\
             late() { \"${@:2}\"; }\n\
             maybe() { if [ x ]; then shift; fi; \"$@\"; }\n\
             export -f work\n";
    for (call, reached) in [
        ("run work x", true),
        ("retry 3 work", true),
        ("late msg work", true),
        ("retry work 3", false),
        ("run echo work", false),
        ("maybe work", false),
        ("retry \"$@\" work", false),
        ("eval work", true),
        ("eval \"work $x\"", true),
        ("eval \"echo 'a; work b'\"", false),
        ("eval \"$(other work)\"", false),
        ("ls | xargs -I{} bash -c 'work {}'", true),
        ("coproc work", true),
        ("\"work\" x", true),
        ("\\work", true),
        ("command work", false),
    ] {
        let src = format!("{a}f() {{ {call}; }}\n");
        let got = from(&[("a.sh", &src)], "f");
        assert_eq!(got.contains("work high"), reached, "{call}: {got:?}");
    }
    // A child shell sees no function that was not exported.
    let src = "work() { :; }\nf() { bash -c 'work x'; }\n";
    assert_eq!(from(&[("a.sh", src)], "f"), set(&[]));
}

#[test]
fn a_name_built_at_run_time_doubts_a_dead_finding() {
    let files = [
        (
            "main.sh",
            "go() {\n  add=\"${1}_add\"\n  \"$add\" x\n}\ngo \"$1\"\n",
        ),
        ("dns.sh", "one_add() { :; }\none_rm() { :; }\n"),
    ];
    let doc = run(
        &files,
        &[
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
        ],
    );
    let screened = |name: &str| {
        let f = doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["qualified_name"] == name)
            .unwrap_or_else(|| panic!("{name} is no finding"));
        f["evidence"].to_string().contains("built-name")
    };
    assert!(screened("one_add"));
    assert!(!screened("one_rm"));
    // No edge is drawn for the guess.
    assert_eq!(from(&files, "go"), set(&[]));
}
