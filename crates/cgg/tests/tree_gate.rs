//! Extraction reads no file the walk did not admit.
//!
//! Markup beside a code-behind, manifests up the directory chain, the
//! files of a Lightning bundle and a header's C++ sibling were found by
//! asking the file system, past the walker's ignore files, deny list and
//! symlink guards. Each case below plants a file that must not be read and
//! looks for its content in the output; `*_are_read` is the control.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (rel, text) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    tmp
}

fn run(root: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cgg"))
        .arg(root)
        .args(["-t", "json", "--quiet"])
        .args(extra)
        .output()
        .expect("cgg runs")
}

fn json(root: &Path) -> serde_json::Value {
    let out = run(root, &[]);
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn names(root: &Path) -> Vec<String> {
    let g = json(root);
    let mut v: Vec<String> = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

/// Whether the handler `save` of the code-behind got a UI entry edge.
fn save_is_entered(root: &Path) -> bool {
    let g = json(root);
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| qn(&e["dst"]).ends_with("OnSave") && qn(&e["src"]).contains("xaml"))
}

const CODE_BEHIND: &str = "namespace App;\npublic partial class Main : Window {\n  \
     private void OnSave(object sender, RoutedEventArgs e) { }\n}\n";
const XAML: &str = "<Window>\n  <Button Click=\"OnSave\"/>\n</Window>\n";

#[test]
fn walked_markup_and_manifests_are_read() {
    let t = tree(&[("Main.xaml.cs", CODE_BEHIND), ("Main.xaml", XAML)]);
    assert!(save_is_entered(t.path()));
    let t = tree(&[
        ("Cargo.toml", "[package]\nname = \"inner\"\n"),
        ("src/lib.rs", "pub fn f() {}\n"),
    ]);
    assert_eq!(names(t.path()), ["inner::f"]);
}

#[test]
fn ignored_and_oversized_files_are_not_read() {
    let t = tree(&[
        ("Main.xaml.cs", CODE_BEHIND),
        ("Main.xaml", XAML),
        (".cggignore", "*.xaml\nCargo.toml\n"),
        ("Cargo.toml", "[package]\nname = \"inner\"\n"),
        ("src/lib.rs", "pub fn f() {}\n"),
    ]);
    assert!(!save_is_entered(t.path()));
    assert!(names(t.path()).contains(&"crate::f".to_string()));

    let pad = " ".repeat(2 * 1024 * 1024);
    let t = tree(&[
        ("Main.xaml.cs", CODE_BEHIND),
        ("Main.xaml", &format!("{XAML}{pad}")),
        ("Cargo.toml", &format!("[package]\nname = \"inner\"\n{pad}")),
        ("src/lib.rs", "pub fn f() {}\n"),
    ]);
    assert!(!save_is_entered(t.path()));
    assert!(names(t.path()).contains(&"crate::f".to_string()));
}

/// A committed `package.json` a `.gitignore` also matches still names the
/// package its own tests import; one `.cggignore` names does not.
#[test]
fn a_gitignored_manifest_is_read() {
    let files = [
        (".git/HEAD", "ref: refs/heads/main\n"),
        ("pkg/.gitignore", "**/*.js\n**/package.json\n"),
        (
            "pkg/package.json",
            r#"{"name":"zz","exports":{"./v4":{"src":"./src/v4/index.ts"}}}"#,
        ),
        (
            "pkg/src/v4/index.ts",
            "export function make() { return 1; }\n",
        ),
        (
            "pkg/src/v3/index.ts",
            "export function make() { return 2; }\n",
        ),
        (
            "pkg/src/a.test.ts",
            "import * as z from \"zz/v4\";\nexport function use() { return z.make(); }\n",
        ),
    ];
    let high = |root: &Path| {
        let g = json(root);
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["confidence"] == "high")
            .count()
    };
    let t = tree(&files);
    assert_eq!(high(t.path()), 1);
    fs::write(t.path().join("pkg/.cggignore"), "package.json\n").unwrap();
    assert_eq!(high(t.path()), 0);
}

#[cfg(unix)]
#[test]
fn symlinks_out_of_the_tree_are_not_read() {
    use std::os::unix::fs::symlink;
    let t = tree(&[
        ("out/Main.xaml", XAML),
        ("out/Cargo.toml", "[package]\nname = \"leaked\"\n"),
        ("root/Main.xaml.cs", CODE_BEHIND),
        ("root/src/lib.rs", "pub fn f() {}\n"),
    ]);
    for f in ["Main.xaml", "Cargo.toml"] {
        symlink(t.path().join("out").join(f), t.path().join("root").join(f)).unwrap();
    }
    let root = t.path().join("root");
    assert!(!save_is_entered(&root));
    assert!(names(&root).contains(&"crate::f".to_string()));
    // `--rollup-by package` labels the root by the name a manifest declares.
    let out = run(&root, &["--rollup-by", "package"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("leaked"));
}

/// An Aura bundle's scripts and an LWC module's templates come from the
/// walk, not from listing the directory.
#[cfg(unix)]
#[test]
fn a_salesforce_bundle_is_its_walked_files() {
    let t = tree(&[
        (
            "out/HHHelper.js",
            "({\n  load: function (c) {\n    c.get(\"c.getHousehold\");\n  }\n})\n",
        ),
        (
            "out/list.html",
            "<template><button onclick={leaked}></button></template>\n",
        ),
        (
            "root/classes/HH_LCTRL.cls",
            "public class HH_LCTRL {\n  @AuraEnabled\n  public static Object getHousehold(Id id) { return null; }\n}\n",
        ),
        (
            "root/aura/HH/HH.cmp",
            "<aura:component controller=\"HH_LCTRL\"></aura:component>\n",
        ),
        (
            "root/lwc/list/list.js",
            "import { LightningElement } from 'lwc';\nexport default class List extends LightningElement {\n  leaked() {}\n}\n",
        ),
    ]);
    let root = t.path().join("root");
    let entries = |g: &serde_json::Value| g["edges"].as_array().unwrap().len();
    let before = entries(&json(&root));
    let (helper, html) = (
        root.join("aura/HH/HHHelper.js"),
        root.join("lwc/list/list.html"),
    );
    std::os::unix::fs::symlink(t.path().join("out/HHHelper.js"), &helper).unwrap();
    std::os::unix::fs::symlink(t.path().join("out/list.html"), &html).unwrap();
    assert_eq!(
        entries(&json(&root)),
        before,
        "a symlinked bundle file was read"
    );
    // The control: the same template as a file of the tree binds.
    fs::remove_file(&html).unwrap();
    fs::copy(t.path().join("out/list.html"), &html).unwrap();
    assert!(
        entries(&json(&root)) > before,
        "the walked template binds nothing"
    );
}

/// A scan of a subdirectory, or of one file, is named by the manifests
/// above it inside its repository, and by none outside it.
#[test]
fn a_subdirectory_scan_reads_manifests_up_to_the_repository_root() {
    let t = tree(&[
        ("Cargo.toml", "[package]\nname = \"outside\"\n"),
        ("repo/a/src/lib.rs", "pub fn f() {}\n"),
        ("repo/pkg/__init__.py", ""),
        ("repo/pkg/m.py", "def g():\n    pass\n"),
    ]);
    let repo = t.path().join("repo");
    let (src, lib) = (repo.join("a/src"), repo.join("a/src/lib.rs"));
    fs::create_dir_all(repo.join(".git")).unwrap();
    for root in [&src, &lib] {
        assert_eq!(names(root), ["crate::f"], "{}", root.display());
    }
    fs::write(repo.join("Cargo.toml"), "[package]\nname = \"mine\"\n").unwrap();
    for root in [&src, &lib] {
        assert!(names(root)[0].starts_with("mine::"), "{}", root.display());
    }
    assert_eq!(names(&repo.join("pkg/m.py")), ["pkg.m.g"]);
    // In no repository nothing above the root is looked at.
    fs::remove_dir_all(repo.join(".git")).unwrap();
    for root in [&src, &lib] {
        assert_eq!(names(root), ["crate::f"], "{}", root.display());
    }
}

/// A subdirectory scan reads its aliases from the tsconfig above it and
/// the relative configs that extends, inside the repository only, and
/// prints none of their text.
#[test]
fn tsconfig_aliases_above_a_root() {
    let t = tree(&[
        (
            "out.json",
            "{\"compilerOptions\":{\"paths\":{\"@acme/*\":[\"./src/lib/*\"]}}}",
        ),
        ("repo/tsconfig.json", "{}"),
        ("repo/src/lib/util.ts", "export function run() {}\n"),
        ("repo/src/other/util.ts", "export function run() {}\n"),
        (
            "repo/src/main.ts",
            "import { run } from '@acme/util';\nexport function main() { run(); }\n",
        ),
    ]);
    let repo = t.path().join("repo");
    let src = repo.join("src");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let edges = || {
        let g = json(&src);
        g["edges"].as_array().unwrap().len()
    };
    let extend = |target: &str| {
        let text = format!("{{\"extends\": \"{target}\"}}");
        fs::write(repo.join("tsconfig.json"), text).unwrap();
    };
    assert_eq!(edges(), 0, "an unknown alias is a dependency's");
    // Outside the repository: by `../`, then through a symlink.
    extend("../out.json");
    assert_eq!(edges(), 0);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.path().join("out.json"), repo.join("link.json"))
            .unwrap();
        extend("./link.json");
        assert_eq!(edges(), 0);
    }
    // A cycle, whose other half holds the alias.
    fs::write(
        repo.join("base.json"),
        "{\"extends\":\"./tsconfig.json\",\"secretKey\":\"hunter2\",\
         \"compilerOptions\":{\"paths\":{\"@acme/*\":[],\"@hunter2/*\":[]}}}",
    )
    .unwrap();
    extend("./base");
    assert!(edges() > 0, "the extended config's alias is read");
    let out = run(&src, &["--externals"]);
    assert!(out.status.success());
    for stream in [&out.stdout, &out.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains("hunter2"));
    }
    fs::remove_dir_all(repo.join(".git")).unwrap();
    assert_eq!(edges(), 0, "no repository, no read above the root");
}

/// A discovered `cgg-deadcode.toml` may come with the tree. A parse error
/// quotes the line it failed on, so a symlink out of the tree is refused
/// before it is read; `--roots` names any file.
#[cfg(unix)]
#[test]
fn a_discovered_config_symlinked_out_of_the_tree_is_refused() {
    let t = tree(&[
        ("out/secret", "token = hunter2\n"),
        ("root/a.py", "def f():\n    pass\n"),
    ]);
    let root = t.path().join("root");
    let config = root.join("cgg-deadcode.toml");
    std::os::unix::fs::symlink(t.path().join("out/secret"), &config).unwrap();
    let out = run(&root, &[]);
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success());
    assert!(err.contains("--roots") && !err.contains("hunter2"), "{err}");
    let named = run(&root, &["--roots", config.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&named.stderr).contains("hunter2"));
    // A link to another file of the same repository is the project's own.
    fs::create_dir_all(t.path().join(".git")).unwrap();
    fs::write(t.path().join("out/secret"), "roots = []\n").unwrap();
    assert!(run(&root, &[]).status.success());
}

/// Whether the class `a.Impl` of a tree is rooted by a service file.
fn provider_is_live(root: &Path) -> bool {
    let out = run(
        root,
        &[
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    !doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["qualified_name"] == "a.Impl")
}

const PROVIDER: &str = "package a\nclass Impl : com.ext.Plugin\n";
const SERVICE: &str = "META-INF/services/com.ext.Plugin";

/// A `META-INF/services` file is read as the walk admits it: not when
/// ignored, not past the size cap, and never as anything but class names.
#[test]
fn service_files_are_read_through_the_walk() {
    let t = tree(&[(SERVICE, "a.Impl\n"), ("Impl.kt", PROVIDER)]);
    assert!(provider_is_live(t.path()));
    let t = tree(&[
        (".ignore", "META-INF/\n"),
        (SERVICE, "a.Impl\n"),
        ("Impl.kt", PROVIDER),
    ]);
    assert!(!provider_is_live(t.path()));
    let big = format!("a.Impl\n{}", "# x\n".repeat(80_000));
    let t = tree(&[(SERVICE, &big), ("Impl.kt", PROVIDER)]);
    assert!(!provider_is_live(t.path()));
    let t = tree(&[
        (SERVICE, "/etc/passwd\n../../secret\n$(id)\na.Impl\0\n"),
        ("Impl.kt", PROVIDER),
    ]);
    assert!(!provider_is_live(t.path()));
}

#[cfg(unix)]
#[test]
fn a_service_file_symlinked_out_of_the_tree_is_not_read() {
    let t = tree(&[
        ("out/list", "a.Impl\n"),
        ("root/META-INF/services/other.Service", "a.Gone\n"),
        ("root/Impl.kt", PROVIDER),
    ]);
    let root = t.path().join("root");
    std::os::unix::fs::symlink(t.path().join("out/list"), root.join(SERVICE)).unwrap();
    assert!(!provider_is_live(&root));
}
