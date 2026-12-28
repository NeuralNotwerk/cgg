//! A name thousands of classes in one file declare is linked through an
//! index of the ones a call can reach: what a class's calls link to is the
//! same however many other classes there are.

use std::collections::BTreeSet;
use std::fs;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The edges out of the classes numbered below 6, as `caller -> callee conf`.
fn edges(ext: &str, classes: usize, class: &dyn Fn(usize) -> String) -> BTreeSet<String> {
    let dir = TempDir::new().unwrap();
    let body: Vec<String> = (0..classes).map(class).collect();
    let file = dir.path().join(format!("a.{ext}"));
    fs::write(file, body.join("\n") + "\n").unwrap();
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| {
        let c = &doc["callables"][id.as_str().unwrap()];
        c["qualified_name"].as_str().unwrap().replace("::", ".")
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"]), &e["confidence"]))
        .filter(|(src, _, _)| (0..6).any(|i| src.contains(&format!("C{i}."))))
        .map(|(src, dst, conf)| format!("{src} -> {dst} {}", conf.as_str().unwrap()))
        .collect()
}

/// Classes in groups of three: the second extends the first and inherits
/// `help`, the third extends the second and overrides it.
fn grouped(
    class: impl Fn(usize, Option<usize>, bool) -> String,
) -> impl Fn(usize) -> String {
    move |i| class(i, (i % 3 > 0).then(|| i - 1), i % 3 != 1)
}

#[test]
fn a_shared_name_links_the_same_in_a_crowd() {
    let c_like = |ext: &'static str| {
        grouped(move |i, base, help| {
            let base = base.map(|b| match ext {
                "cs" | "swift" => format!(" : C{b}"),
                "kt" => format!(" : C{b}()"),
                "cpp" => format!(" : public C{b}"),
                _ => format!(" extends C{b}"),
            });
            let (kw, func) = match ext {
                "cs" => ("class", "public virtual void "),
                "swift" => ("class", "func "),
                "kt" => ("open class", "open fun "),
                "scala" => ("class", "def "),
                "cpp" => ("struct", "virtual void "),
                "ts" => ("class", ""),
                _ => ("class", "void "),
            };
            let eq = if ext == "scala" { ": Unit =" } else { "" };
            let this = match ext {
                "cpp" => "this->",
                "swift" => "self.",
                _ => "this.",
            };
            let help = if help {
                format!("  {func}help(){eq} {{ }}\n")
            } else {
                String::new()
            };
            let end = if ext == "cpp" { ";" } else { "" };
            let bare = if ext == "ts" { "" } else { "help();" };
            format!(
                "{kw} C{i}{} {{\n{help}  {func}go(){eq} {{ {this}help(); }}\n  \
                 {func}bare(){eq} {{ {bare} }}\n}}{end}",
                base.unwrap_or_default()
            )
        })
    };
    let python = grouped(|i, base, help| {
        let base = base.map_or(String::new(), |b| format!("(C{b})"));
        let help = if help {
            "    def help(self): pass\n"
        } else {
            ""
        };
        format!("class C{i}{base}:\n{help}    def go(self): self.help()")
    });
    let ruby = grouped(|i, base, help| {
        let base = base.map_or(String::new(), |b| format!(" < C{b}"));
        let help = if help { "  def help; end\n" } else { "" };
        format!(
            "class C{i}{base}\n{help}  def go; help; end\n  def me; self.help; end\nend"
        )
    });
    let mut wrong = Vec::new();
    let mut check = |ext: &str, class: &dyn Fn(usize) -> String| {
        let (few, crowd) = (edges(ext, 6, class), edges(ext, 99, class));
        if few.len() < 6 || few != crowd {
            wrong.push(format!("{ext}: {few:#?} in a crowd {crowd:#?}"));
        }
    };
    for ext in [
        "java", "kt", "cs", "scala", "groovy", "dart", "swift", "ts", "cpp",
    ] {
        check(ext, &c_like(ext));
    }
    check("py", &python);
    check("rb", &ruby);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Two definitions of one name in one class are both kept.
#[test]
fn overloads_in_a_crowd_are_all_seen() {
    let class = |i: usize| {
        format!(
            "class C{i} {{ void go() {{ help(1); help(\"a\", 2); }} \
             void help(int a) {{ }} void help(String s, int a) {{ }} }}"
        )
    };
    let targets = |classes: usize| {
        let dir = TempDir::new().unwrap();
        let body: Vec<String> = (0..classes).map(class).collect();
        fs::write(dir.path().join("A.java"), body.join("\n")).unwrap();
        let out = Command::cargo_bin("cgg")
            .expect("cgg binary")
            .args(["-t", "json"])
            .arg(dir.path())
            .assert()
            .success();
        let doc: serde_json::Value =
            serde_json::from_slice(&out.get_output().stdout).expect("json graph");
        let edges = doc["edges"].as_array().unwrap();
        let to: BTreeSet<&str> =
            edges.iter().map(|e| e["dst"].as_str().unwrap()).collect();
        to.len()
    };
    assert_eq!((targets(2), targets(50)), (4, 100));
}
