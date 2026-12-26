//! CMake: commands named as arguments, redefined commands, and the files a
//! call reaches through `include()`, `find_package()` and
//! `add_subdirectory()`.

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
fn a_command_named_to_cmake_language_is_called() {
    let files = [(
        "CMakeLists.txt",
        r#"function(called)
endfunction()
function(deferred)
endfunction()
function(quoted)
endfunction()
function(bracketed)
endfunction()
function(open)
endfunction()
function(run)
  cmake_language(CALL Called a b)
  cmake_language(DEFER DIRECTORY d ID i CALL deferred x)
  cmake_language(EVAL CODE "message(\"open()\")\nquoted(1)\n# open()\n${p}open()")
  cmake_language(EVAL CODE [[
    if(X)
      bracketed(1)
    endif()
  ]])
  cmake_language(CALL ${open})
  cmake_language(DEFER CANCEL_CALL open)
endfunction()
run()
"#,
    )];
    assert_eq!(
        of(&edges(&files), "run"),
        [
            "bracketed:7 high",
            "called:1 high",
            "deferred:3 high",
            "quoted:5 high"
        ]
    );
    assert_eq!(dead(&files), BTreeSet::from(["open".to_string()]));
}

#[test]
fn a_command_handed_over_as_a_callback_is_not_dead() {
    let files = [(
        "CMakeLists.txt",
        "function(watch)\nendfunction()\nfunction(provide)\nendfunction()\n\
         function(V)\nendfunction()\nvariable_watch(V watch)\n\
         cmake_language(SET_DEPENDENCY_PROVIDER provide SUPPORTED_METHODS FIND_PACKAGE)\n",
    )];
    assert_eq!(dead(&files), BTreeSet::from(["V".to_string()]));
    assert!(edges(&files).is_empty());
}

#[test]
fn a_later_definition_replaces_an_earlier_one() {
    let e = edges(&[(
        "CMakeLists.txt",
        "function(f)\nendfunction()\nfunction(f)\n  _f()\nendfunction()\n\
         if(WIN32)\n  function(g)\n  endfunction()\nelse()\n  function(g)\n  endfunction()\nendif()\n\
         function(run)\n  f()\n  g()\nendfunction()\nrun()\n",
    )]);
    assert_eq!(of(&e, "run"), ["f:3 high", "g:10 medium", "g:7 medium"]);
    assert_eq!(of(&e, "f"), ["f:1 high"]);
}

#[test]
fn a_nested_definition_leaves_the_files_own_one_alone() {
    let e = edges(&[(
        "CMakeLists.txt",
        "function(outer)\n  function(f)\n  endfunction()\n  f()\nendfunction()\n\
         function(f)\nendfunction()\nfunction(run)\n  f()\nendfunction()\nrun()\nouter()\n",
    )]);
    assert_eq!(of(&e, "outer"), ["f:2 high"]);
    assert_eq!(of(&e, "run"), ["f:6 high"]);
}

#[test]
fn an_included_file_is_followed_to_the_files_it_includes() {
    let e = edges(&[
        (
            "CMakeLists.txt",
            "include(cmake/one.cmake)\nfunction(run)\n  two()\n  three()\nendfunction()\nrun()\n",
        ),
        (
            "cmake/one.cmake",
            "include(${CMAKE_CURRENT_LIST_DIR}/two.cmake)\n",
        ),
        (
            "cmake/two.cmake",
            "include(Three)\nfunction(two)\nendfunction()\n",
        ),
        ("cmake/Three.cmake", "function(three)\nendfunction()\n"),
    ]);
    assert_eq!(of(&e, "run"), ["three:1 high", "two:2 high"]);
}

/// Each project's module and helper is its own, however many there are.
#[test]
fn projects_reach_their_own_copies() {
    let mut files: Vec<(String, String)> = Vec::new();
    for (i, p) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        let pad = "\n".repeat(i);
        files.push((
            format!("{p}/CMakeLists.txt"),
            format!(
                "include(Util)\nadd_subdirectory(src)\nfunction(top_{p})\n  util()\nendfunction()\ntop_{p}()\n"
            ),
        ));
        files.push((
            format!("{p}/cmake/Util.cmake"),
            format!("{pad}function(util)\nendfunction()\n"),
        ));
        files.push((
            format!("{p}/src/CMakeLists.txt"),
            format!("function(sub_{p})\n  util()\nendfunction()\nsub_{p}()\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let e = edges(&files);
    for (i, p) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        let want = [format!("util:{} medium", i + 1)];
        assert_eq!(of(&e, &format!("top_{p}")), want);
        assert_eq!(of(&e, &format!("sub_{p}")), want);
    }
}

/// A built-in that one project replaces is the built-in everywhere else, and
/// the replacement where it is included.
#[test]
fn a_replaced_builtin_is_replaced_where_it_is_included() {
    let files = [
        (
            "CMakeLists.txt",
            "include(ov.cmake)\nfunction(run)\n  Add_Library(x)\nendfunction()\nrun()\n",
        ),
        (
            "ov.cmake",
            "function(add_library)\n  _add_library(${ARGN})\nendfunction()\n",
        ),
        (
            "z/CMakeLists.txt",
            "function(other)\n  ADD_LIBRARY(k)\nendfunction()\nother()\n",
        ),
    ];
    let e = edges(&files);
    assert_eq!(of(&e, "run"), ["add_library:1 high"]);
    assert!(of(&e, "other").is_empty(), "{e:?}");
    let doc = run(&files, &["-t", "json"]);
    assert_eq!(doc["unresolved"].as_array().unwrap().len(), 0, "{doc}");
}

#[test]
fn a_replaced_find_package_and_a_quoted_name() {
    let files = [(
        "CMakeLists.txt",
        "macro(find_package)\n  _find_package(${ARGV})\nendmacro()\n\
         function(\"named\")\nendfunction()\n\
         function(run)\n  find_package(Z)\n  named()\nendfunction()\nrun()\n",
    )];
    assert_eq!(
        of(&edges(&files), "run"),
        ["find_package:1 high", "named:4 high"]
    );
    assert!(dead(&files).is_empty());
}
