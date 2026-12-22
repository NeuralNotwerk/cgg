//! Package manifests, for `--rollup-by package`: which file names mark a
//! directory as a package root, and the name a manifest declares for its
//! project.
//!
//! The declared name is read with a line scan per manifest kind — no TOML,
//! XML or Gradle parser — because all it feeds is a group label, and a
//! manifest the scan cannot read falls back to `.` rather than to a guess.
//! Reading the name is what keeps a rolled-up graph from naming its root
//! group after whatever directory the checkout happens to sit in (a
//! temporary clone's hash, a CI workspace path): a fact about the
//! machine, not about the code.

use std::path::Path;

/// Manifest file names that mark a directory as a package root. A leading
/// `*.` matches by extension.
///
/// Deliberately a list of *file names*, not a language mapping: the
/// question "what package is this file in?" is answered by the nearest
/// ancestor directory carrying a build manifest, whatever language wrote
/// it, and a polyglot monorepo answers it correctly for every language at
/// once. Only package (or project) manifests belong here, never lock
/// files or tool configuration.
pub const PACKAGE_MANIFESTS: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "deno.json",
    "deno.jsonc",
    "go.mod",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "build.sbt",
    "composer.json",
    "Gemfile",
    "*.gemspec",
    "mix.exs",
    "rebar.config",
    "pubspec.yaml",
    "Package.swift",
    "CMakeLists.txt",
    "*.csproj",
    "*.fsproj",
    "*.vbproj",
    "*.cabal",
    "dune-project",
    "Project.toml",
    "*.nimble",
    "*.rockspec",
    "project.clj",
    "deps.edn",
    "build.zig.zon",
    "Makefile.PL",
    // An R package's manifest. The name is common enough elsewhere that
    // it counts only when it reads as one (`is_r_description`).
    "DESCRIPTION",
];

/// Whether `dir` holds a package manifest.
pub fn has_manifest(dir: &Path) -> bool {
    PACKAGE_MANIFESTS
        .iter()
        .any(|m| manifest_in(dir, m).is_some())
}

/// The manifest file in `dir` the pattern `m` names, if there is one.
/// Several files of one extension resolve to the first by name, so the
/// answer does not depend on directory order.
fn manifest_in(dir: &Path, m: &str) -> Option<std::path::PathBuf> {
    if let Some(ext) = m.strip_prefix("*.") {
        let mut hits: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| is_regular_file(p) && p.extension().is_some_and(|x| x == ext))
            .collect();
        hits.sort();
        return hits.into_iter().next();
    }
    let p = dir.join(m);
    if !is_regular_file(&p) {
        return None;
    }
    if m == "DESCRIPTION" && !is_r_description(&p) {
        return None;
    }
    Some(p)
}

/// Whether `p` itself is a regular file. The walk follows no symlink, and
/// one named like a manifest would put a name read from outside the tree
/// into a group label.
fn is_regular_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

fn is_r_description(p: &Path) -> bool {
    read_head(p).is_some_and(|t| t.lines().any(|l| l.starts_with("Package:")))
}

/// The first 64 KiB of a regular file, lossily: a manifest's name is near
/// its top.
fn read_head(p: &Path) -> Option<String> {
    use std::io::Read;
    if !is_regular_file(p) {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(p)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut buf)
        .ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// The project name the first manifest in `dir` that declares one
/// declares, in [`PACKAGE_MANIFESTS`] order. `None` when none does.
pub fn declared_name(dir: &Path) -> Option<String> {
    PACKAGE_MANIFESTS.iter().find_map(|m| {
        let path = manifest_in(dir, m)?;
        let text = read_head(&path)?;
        let name = name_in(m, &path, &text, dir)?;
        let name = name.trim();
        // A label, not a path: one line, printable, short.
        (!name.is_empty() && name.len() <= 200 && !name.chars().any(|c| c.is_control()))
            .then(|| name.to_string())
    })
}

/// The name a manifest of kind `m` declares.
fn name_in(m: &str, path: &Path, text: &str, dir: &Path) -> Option<String> {
    match m {
        "Cargo.toml" => toml_key(text, &["package"], "name"),
        "pyproject.toml" => toml_key(text, &["project", "tool.poetry"], "name"),
        "Project.toml" => toml_key(text, &[""], "name"),
        "setup.cfg" => ini_key(text, "metadata", "name"),
        "package.json" | "deno.json" | "deno.jsonc" | "composer.json" => json_name(text),
        "go.mod" => text.lines().find_map(|l| {
            l.trim()
                .strip_prefix("module")
                .filter(|r| r.starts_with(char::is_whitespace))
                .map(|r| r.trim().trim_matches('"').to_string())
        }),
        "setup.py" => text
            .find("setup(")
            .and_then(|i| quoted_after(&text[i..], &["name="])),
        "pom.xml" => pom_artifact(text),
        "build.gradle" | "build.gradle.kts" => ["settings.gradle", "settings.gradle.kts"]
            .iter()
            .find_map(|s| read_head(&dir.join(s)))
            .and_then(|t| quoted_after(&t, &["rootProject.name="])),
        "build.sbt" => quoted_after(text, &["name:="]),
        "*.gemspec" => quoted_after(text, &[".name="]),
        "mix.exs" => text.split("app:").nth(1).and_then(|r| {
            let r = r.trim_start().strip_prefix(':')?;
            let n: String = r
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            (!n.is_empty()).then_some(n)
        }),
        "pubspec.yaml" => text.lines().find_map(|l| {
            l.strip_prefix("name:")
                .map(|r| r.trim().trim_matches(['"', '\'']).to_string())
        }),
        "Package.swift" => text
            .find("Package(")
            .and_then(|i| quoted_after(&text[i..], &["name:"])),
        "CMakeLists.txt" => {
            let lower = text.to_ascii_lowercase();
            let i = lower.find("project(")?;
            let r = text[i + "project(".len()..].trim_start();
            let n: String = r
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != ')')
                .collect();
            // `project(${NAME})` names nothing readable.
            (!n.is_empty() && !n.contains('$')).then_some(n)
        }
        "*.csproj" | "*.fsproj" | "*.vbproj" | "*.nimble" => {
            path.file_stem().map(|s| s.to_string_lossy().into_owned())
        }
        "*.cabal" => text.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("name")
                .then(|| v.trim().to_string())
        }),
        "dune-project" => text.split("(name").nth(1).and_then(|r| {
            let n: String = r
                .trim_start()
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != ')')
                .collect();
            (!n.is_empty()).then_some(n)
        }),
        "*.rockspec" => quoted_after(text, &["package="]),
        "project.clj" => text
            .split("(defproject")
            .nth(1)
            .and_then(|r| r.split_whitespace().next().map(str::to_string)),
        "build.zig.zon" => text.split(".name").nth(1).and_then(|r| {
            let r = r.trim_start().strip_prefix('=')?.trim_start();
            let n: String = r
                .trim_start_matches(['"', '.'])
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            (!n.is_empty()).then_some(n)
        }),
        "Makefile.PL" => quoted_after(text, &["NAME=>"]),
        "DESCRIPTION" => text
            .lines()
            .find_map(|l| l.strip_prefix("Package:").map(|r| r.trim().to_string())),
        _ => None,
    }
}

/// `key = "value"` inside one of `sections` of a TOML file (`""` is the
/// top level, before any header).
fn toml_key(text: &str, sections: &[&str], key: &str) -> Option<String> {
    let mut current = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(h) = t.strip_prefix('[') {
            current = h.trim_end_matches(']').trim().to_string();
            continue;
        }
        if !sections.contains(&current.as_str()) {
            continue;
        }
        if let Some((k, v)) = t.split_once('=')
            && k.trim() == key
        {
            let v = v.trim();
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                return v[1..].split(q).next().map(str::to_string);
            }
        }
    }
    None
}

/// `key = value` inside `[section]` of an INI-style file.
fn ini_key(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(h) = t.strip_prefix('[') {
            current = h.trim_end_matches(']').trim().to_string();
            continue;
        }
        if current == section
            && let Some((k, v)) = t.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// The top-level `"name"` of a JSON document (JSONC comments tolerated
/// only in that they are not read: a document serde cannot parse names
/// nothing).
fn json_name(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    v.get("name")?.as_str().map(str::to_string)
}

/// The quoted string after the first of `keys`, white space ignored
/// around the key's punctuation: `name = "x"`, `name: "x"`, `name=>'x'`.
fn quoted_after(text: &str, keys: &[&str]) -> Option<String> {
    // Compare with the white space taken out of the text, mapping each
    // position back to the original so the value keeps its own spaces.
    let (squeezed, map): (String, Vec<usize>) = text
        .char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .map(|(i, c)| (c, i))
        .unzip();
    keys.iter().find_map(|k| {
        squeezed.match_indices(k).find_map(|(at, _)| {
            // The key must start a word: `xname=` is not `name=`.
            if !k.starts_with('.')
                && squeezed[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                return None;
            }
            let orig = *map.get(at + k.len())?;
            let rest = &text[orig..];
            let q = rest.chars().next()?;
            if q != '"' && q != '\'' {
                return None;
            }
            rest[1..].split(q).next().map(str::to_string)
        })
    })
}

/// A POM's own `artifactId`: the first one outside its `<parent>`.
fn pom_artifact(text: &str) -> Option<String> {
    let mut t = text.to_string();
    if let (Some(a), Some(b)) = (t.find("<parent>"), t.find("</parent>"))
        && a < b
    {
        t.replace_range(a..b + "</parent>".len(), "");
    }
    let i = t.find("<artifactId>")? + "<artifactId>".len();
    let j = t[i..].find("</artifactId>")?;
    Some(t[i..i + j].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(m: &str, text: &str) -> Option<String> {
        name_in(m, Path::new(m), text, Path::new("/nonexistent"))
    }

    #[test]
    fn reads_the_declared_name_of_each_manifest_kind() {
        let cases = [
            (
                "Cargo.toml",
                "[workspace]\nname = \"no\"\n[package]\nname = \"cgg\"\n",
                "cgg",
            ),
            (
                "pyproject.toml",
                "[build-system]\n[project]\nname = 'atomic'\n",
                "atomic",
            ),
            ("pyproject.toml", "[tool.poetry]\nname = \"poet\"\n", "poet"),
            ("Project.toml", "name = \"Flux\"\nuuid = \"x\"\n", "Flux"),
            ("setup.cfg", "[metadata]\nname = mypkg\n", "mypkg"),
            (
                "package.json",
                "{\"name\": \"@scope/pkg\", \"v\": 1}",
                "@scope/pkg",
            ),
            (
                "go.mod",
                "module github.com/a/b\n\ngo 1.22\n",
                "github.com/a/b",
            ),
            ("setup.py", "setup(\n    name = \"flask\",\n)", "flask"),
            (
                "pom.xml",
                "<project><parent><artifactId>p</artifactId></parent><artifactId>gson</artifactId></project>",
                "gson",
            ),
            ("build.sbt", "name := \"play\"\n", "play"),
            (
                "*.gemspec",
                "Gem::Specification.new do |s|\n  s.name = 'jekyll'\n",
                "jekyll",
            ),
            (
                "mix.exs",
                "def project do\n [app: :phoenix, version: \"1\"]",
                "phoenix",
            ),
            ("pubspec.yaml", "name: flame\nversion: 1\n", "flame"),
            (
                "Package.swift",
                "let package = Package(\n    name: \"Alamofire\",\n",
                "Alamofire",
            ),
            (
                "CMakeLists.txt",
                "cmake_minimum_required(VERSION 3)\nPROJECT(jq C)\n",
                "jq",
            ),
            ("*.cabal", "cabal-version: 2.4\nName: pandoc\n", "pandoc"),
            ("dune-project", "(lang dune 3.0)\n(name dune)\n", "dune"),
            ("*.rockspec", "package = \"kong\"\n", "kong"),
            (
                "project.clj",
                "(defproject ring/ring-core \"1.0\"",
                "ring/ring-core",
            ),
            ("build.zig.zon", ".{\n    .name = .httpz,\n", "httpz"),
            (
                "Makefile.PL",
                "WriteMakefile(NAME => 'Mojolicious',",
                "Mojolicious",
            ),
            ("DESCRIPTION", "Package: ggplot2\nVersion: 3\n", "ggplot2"),
        ];
        for (m, text, want) in cases {
            assert_eq!(name(m, text).as_deref(), Some(want), "{m}: {text:?}");
        }
    }

    #[test]
    fn a_manifest_that_names_nothing_reads_none() {
        assert_eq!(name("CMakeLists.txt", "project(${NAME})"), None);
        assert_eq!(name("Cargo.toml", "[workspace]\nmembers = []\n"), None);
        assert_eq!(name("package.json", "{\"private\": true}"), None);
        assert_eq!(name("setup.py", "setup(version='1')"), None);
        assert_eq!(name("Gemfile", "source 'x'"), None);
    }
}
