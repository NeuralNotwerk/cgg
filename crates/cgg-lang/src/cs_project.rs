//! The C# `using`s a file has without writing them: its project's.
//!
//! A `global using` in any file, a `<Using Include="…"/>` item of the
//! project file or of a `Directory.Build.props`/`.targets` above it, and
//! the namespaces the .NET SDK opens under `<ImplicitUsings>enable</…>`
//! are in force in every file of the project, and in no other project's.
//! [`ProjectUsings`] reads them before extraction, so that every pass that
//! asks a file what it imports sees them.
//!
//! A file's project is the nearest directory at or above it holding a
//! `*.csproj`; the files under none form one project together, except one
//! some project compiles by a link (`<Compile Include="..\Shared\X.cs"/>`),
//! which has the `using`s of every project that does. Only files
//! the walk admitted are read ([`TreeFiles::admit`]), so a project file
//! outside the scanned tree contributes nothing.
//!
//! The project files are read with a tag scan, not evaluated by MSBuild:
//! an item under a `Condition` counts, a path or value holding a
//! `$(Property)` other than the two directory properties is ignored, and
//! so are `<Using>` items a NuGet package brings, [`PACKAGE_USINGS`]
//! aside.
//!
//! A Razor view has one more source: the `@using`s of the
//! `_ViewImports.cshtml` files of its directory and those above it, up to
//! its project's.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use cgg_core::{FileFacts, ImportRecord};

use crate::TreeFiles;
use crate::tree_files::lexical_normalize;

/// The file whose `@using`s every Razor view beside and below it has.
const VIEW_IMPORTS: &str = "_ViewImports.cshtml";

/// A project file larger than this is not read.
const MAX_PROJECT_BYTES: u64 = 4 << 20;

/// How much of a source file is read to find its `global using`s, which
/// the language requires ahead of everything else in the file. A longer
/// header is read whole.
const HEADER_BYTES: u64 = 16 << 10;

/// How many `<Import>`s deep a project file is followed.
const MAX_IMPORT_DEPTH: u8 = 8;

/// One `using` directive.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Using {
    pub global: bool,
    pub is_static: bool,
    /// The namespace or type, without a leading `global::`.
    pub path: String,
    /// `A` of `using A = B;`, else empty.
    pub alias: String,
}

impl Using {
    /// The import record kind: `using-static` or `using`.
    pub fn kind(&self) -> &'static str {
        if self.is_static {
            "using-static"
        } else {
            "using"
        }
    }

    /// Reads a directive's text, `global using static N.T;` with or
    /// without its `;`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut rest = text.trim().trim_end_matches(';').trim_end();
        let global = eat_word(&mut rest, "global");
        if !eat_word(&mut rest, "using") {
            return None;
        }
        let mut is_static = eat_word(&mut rest, "static");
        // C# 12: `using unsafe P = int*;`, `using static unsafe N.T;`.
        if eat_word(&mut rest, "unsafe") {
            is_static |= eat_word(&mut rest, "static");
        }
        let (alias, path) = match rest.split_once('=') {
            Some((a, p)) => (a.trim(), p.trim()),
            None => ("", rest),
        };
        let path = path
            .strip_prefix("global")
            .and_then(|r| r.trim_start().strip_prefix("::"))
            .map_or(path, str::trim_start);
        (!path.is_empty()).then(|| Self {
            global,
            is_static,
            path: path.to_string(),
            alias: alias.to_string(),
        })
    }
}

/// Drops `word` and the whitespace after it from the front of `rest`.
fn eat_word(rest: &mut &str, word: &str) -> bool {
    match rest.strip_prefix(word) {
        Some(r) if r.starts_with(char::is_whitespace) => {
            *rest = r.trim_start();
            true
        }
        _ => false,
    }
}

/// The `global using`s at the head of a source text, and whether the
/// header ended inside it (`false`: `text` is cut short).
fn header_usings(text: &str) -> (Vec<Using>, bool) {
    let mut out = Vec::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    loop {
        rest = rest.trim_start();
        let skip_to = if rest.is_empty() {
            None
        } else if rest.starts_with("//") || rest.starts_with('#') {
            rest.find('\n')
        } else if let Some(comment) = rest.strip_prefix("/*") {
            comment.find("*/").map(|i| i + 3)
        } else {
            let mut words = rest;
            let directive = eat_word(&mut words, "extern")
                || eat_word(&mut words, "global") && eat_word(&mut words, "using");
            if !directive {
                // Anything else ends the header, unless it is a word the
                // cut may have split.
                return (out, rest.len() > "global using ".len());
            }
            let end = rest.find(';');
            if let Some(end) = end {
                out.extend(Using::parse(&rest[..end]));
            }
            end
        };
        match skip_to {
            Some(i) => rest = &rest[i + 1..],
            None => return (out, false),
        }
    }
}

/// The `global using`s a C# source file declares.
pub fn global_usings_of(file: &Path) -> Vec<Using> {
    use std::io::Read;
    let read = |limit: u64| -> Option<Vec<u8>> {
        let mut buf = Vec::new();
        std::fs::File::open(file)
            .ok()?
            .take(limit)
            .read_to_end(&mut buf)
            .ok()?;
        Some(buf)
    };
    let Some(head) = read(HEADER_BYTES) else {
        return Vec::new();
    };
    let (out, ended) = header_usings(&String::from_utf8_lossy(&head));
    if ended || (head.len() as u64) < HEADER_BYTES {
        return out;
    }
    read(u64::MAX).map_or(out, |all| header_usings(&String::from_utf8_lossy(&all)).0)
}

/// Whether `path` is C# source that may hold `global using`s.
pub fn is_source(path: &Path) -> bool {
    has_extension(path, "cs")
}

fn has_extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// The namespaces every .NET SDK opens under `ImplicitUsings`.
const SDK_USINGS: &[&str] = &[
    "System",
    "System.Collections.Generic",
    "System.IO",
    "System.Linq",
    "System.Net.Http",
    "System.Threading",
    "System.Threading.Tasks",
];

/// What `Microsoft.NET.Sdk.Web` adds.
const WEB_SDK_USINGS: &[&str] = &[
    "System.Net.Http.Json",
    "Microsoft.AspNetCore.Builder",
    "Microsoft.AspNetCore.Hosting",
    "Microsoft.AspNetCore.Http",
    "Microsoft.AspNetCore.Routing",
    "Microsoft.Extensions.Configuration",
    "Microsoft.Extensions.DependencyInjection",
    "Microsoft.Extensions.Hosting",
    "Microsoft.Extensions.Logging",
];

/// What `Microsoft.NET.Sdk.Worker` adds.
const WORKER_SDK_USINGS: &[&str] = &[
    "Microsoft.Extensions.Configuration",
    "Microsoft.Extensions.DependencyInjection",
    "Microsoft.Extensions.Hosting",
    "Microsoft.Extensions.Logging",
];

/// What `<UseWindowsForms>` adds.
const WINFORMS_USINGS: &[&str] = &["System.Drawing", "System.Windows.Forms"];

/// What `<UseWPF>` takes away.
const WPF_REMOVED: &[&str] = &["System.IO", "System.Net.Http"];

/// What `<UseMaui>` adds.
const MAUI_USINGS: &[&str] = &[
    "Microsoft.Extensions.DependencyInjection",
    "Microsoft.Maui",
    "Microsoft.Maui.Accessibility",
    "Microsoft.Maui.ApplicationModel",
    "Microsoft.Maui.Controls",
    "Microsoft.Maui.Controls.Hosting",
    "Microsoft.Maui.Controls.Xaml",
    "Microsoft.Maui.Devices",
    "Microsoft.Maui.Dispatching",
    "Microsoft.Maui.Graphics",
    "Microsoft.Maui.Hosting",
    "Microsoft.Maui.Storage",
];

/// The namespaces a NuGet package's own build files open. No code of a
/// project shows these, and a class whose base or a method whose attribute
/// comes through one names no namespace at all.
struct PackageUsings {
    /// Package ids, any of which brings them; one ending in `.` is a
    /// prefix.
    packages: &'static [&'static str],
    /// Project SDKs that reference such a package themselves.
    sdks: &'static [&'static str],
    namespaces: &'static [&'static str],
    /// Whether the package ships them as `buildTransitive` assets, in force
    /// in the projects referencing the one that references it too. `build`
    /// assets stop at the referencing project.
    transitive: bool,
    /// The property that turns them off (`false`), when they do not follow
    /// `<ImplicitUsings>`.
    switch: Option<&'static str>,
}

const PACKAGE_USINGS: &[PackageUsings] = &[
    PackageUsings {
        packages: &["Microsoft.Orleans."],
        sdks: &[],
        namespaces: &["Orleans", "Orleans.Hosting", "Orleans.Runtime"],
        transitive: false,
        switch: None,
    },
    PackageUsings {
        packages: &[
            "MSTest",
            "MSTest.TestFramework",
            "Microsoft.Playwright.MSTest",
        ],
        sdks: &["MSTest.Sdk"],
        namespaces: &["Microsoft.VisualStudio.TestTools.UnitTesting"],
        transitive: true,
        switch: None,
    },
    PackageUsings {
        packages: &[
            "TUnit",
            "TUnit.AspNetCore",
            "TUnit.Core",
            "TUnit.Engine",
            "TUnit.Playwright",
        ],
        sdks: &[],
        namespaces: &["TUnit.Core"],
        transitive: true,
        switch: Some("TUnitImplicitUsings"),
    },
    PackageUsings {
        packages: &[
            "TUnit",
            "TUnit.AspNetCore",
            "TUnit.Assertions",
            "TUnit.Playwright",
        ],
        sdks: &[],
        namespaces: &["TUnit.Assertions", "TUnit.Assertions.Extensions"],
        transitive: true,
        switch: Some("TUnitAssertionsImplicitUsings"),
    },
    PackageUsings {
        packages: &["Aspire.Hosting.AppHost"],
        sdks: &["Aspire.AppHost.Sdk"],
        namespaces: &["Aspire.Hosting", "Aspire.Hosting.ApplicationModel"],
        transitive: false,
        switch: None,
    },
];

/// What one project's build files say.
#[derive(Default)]
struct Evaluation {
    sdks: BTreeSet<String>,
    implicit: bool,
    winforms: bool,
    wpf: bool,
    maui: bool,
    packages: BTreeSet<String>,
    /// Of those, the ones kept from referencing projects
    /// (`PrivateAssets="all"`).
    private: BTreeSet<String>,
    /// The project files referenced.
    references: BTreeSet<PathBuf>,
    /// The [`PackageUsings::switch`] properties set to `false`.
    off: BTreeSet<&'static str>,
    usings: BTreeSet<Using>,
    removed: BTreeSet<String>,
    /// C# files compiled from elsewhere (`<Compile Include="..\G.cs"/>`).
    linked: BTreeSet<PathBuf>,
    /// The files read, so that an import cycle ends.
    seen: BTreeSet<PathBuf>,
}

impl Evaluation {
    fn has_sdk(&self, name: &str) -> bool {
        self.sdks.iter().any(|s| s.eq_ignore_ascii_case(name))
    }

    /// Whether this project itself references a package bringing `p`; one
    /// that lets its own referencing projects have it, if `for_others`.
    fn brings(&self, p: &PackageUsings, for_others: bool) -> bool {
        p.sdks.iter().any(|s| self.has_sdk(s))
            || self
                .packages
                .iter()
                .filter(|id| !for_others || !self.private.contains(*id))
                .any(|id| {
                    p.packages.iter().any(|w| {
                        w.eq_ignore_ascii_case(id)
                            || w.ends_with('.') && id.starts_with(w)
                    })
                })
    }

    /// The namespaces the SDK opens in this project, and those of the
    /// packages it has (`packages`).
    fn sdk_usings<'p>(
        &self,
        packages: impl Iterator<Item = &'p PackageUsings>,
    ) -> Vec<String> {
        let mut out: BTreeSet<&str> = BTreeSet::new();
        if self.implicit {
            out.extend(self.implicit_usings());
        }
        for p in packages {
            if p.switch.map_or(self.implicit, |s| !self.off.contains(s)) {
                out.extend(p.namespaces);
            }
        }
        out.into_iter()
            .filter(|n| !self.removed.contains(*n))
            .map(str::to_string)
            .collect()
    }

    /// What `<ImplicitUsings>` opens.
    fn implicit_usings(&self) -> BTreeSet<&'static str> {
        let has = |name: &str| self.has_sdk(name);
        let mut out: BTreeSet<&str> = SDK_USINGS.iter().copied().collect();
        if has("Microsoft.NET.Sdk.Web") {
            out.extend(WEB_SDK_USINGS);
        }
        if has("Microsoft.NET.Sdk.Worker") {
            out.extend(WORKER_SDK_USINGS);
        }
        if self.winforms {
            out.extend(WINFORMS_USINGS);
        }
        if self.maui {
            out.extend(MAUI_USINGS);
        }
        if self.wpf {
            out.retain(|n| !WPF_REMOVED.contains(n));
        }
        out
    }
}

/// The build files of the tree, by path.
struct BuildFiles<'a> {
    tree: &'a TreeFiles,
}

impl BuildFiles<'_> {
    fn read(&self, path: &Path) -> Option<String> {
        let file = self.tree.admit(path)?;
        let meta = std::fs::metadata(&file).ok()?;
        if !meta.is_file() || meta.len() > MAX_PROJECT_BYTES {
            return None;
        }
        let bytes = std::fs::read(&file).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The nearest `name` at or above `dir`: the one MSBuild imports.
    fn above(&self, dir: &Path, name: &str) -> Option<PathBuf> {
        dir.ancestors()
            .map(|d| d.join(name))
            .find(|p| self.tree.admit(p).is_some())
    }

    fn evaluate(&self, path: &Path, project: &Path, ev: &mut Evaluation, depth: u8) {
        let path = lexical_normalize(path);
        if depth > MAX_IMPORT_DEPTH || !ev.seen.insert(path.clone()) {
            return;
        }
        let Some(text) = self.read(&path) else {
            return;
        };
        let here = path.parent().unwrap_or(Path::new(""));
        for tag in tags(&strip_comments(&text)) {
            let on = |v: &str| {
                let v = v.trim();
                v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("enable")
            };
            match tag.name {
                "Project" => {
                    if let Some(sdks) = tag.attr("Sdk") {
                        ev.sdks.extend(sdks.split(';').map(sdk_name));
                    }
                }
                "Sdk" => ev.sdks.extend(tag.attr("Name").map(sdk_name)),
                "Import" => {
                    ev.sdks.extend(tag.attr("Sdk").map(sdk_name));
                    let Some(target) = tag.attr("Project") else {
                        continue;
                    };
                    // The idiom that chains one directory's props to the
                    // next one's above.
                    let next = if target.contains("OfFileAbove") {
                        ["Directory.Build.props", "Directory.Build.targets"]
                            .into_iter()
                            .find(|n| target.contains(n))
                            .and_then(|n| self.above(here.parent()?, n))
                    } else {
                        file_of(target, here, project)
                    };
                    if let Some(next) = next {
                        self.evaluate(&next, project, ev, depth + 1);
                    }
                }
                // A conditional `disable` leaves the other condition's
                // `enable` in force.
                "ImplicitUsings" if on(tag.text) => ev.implicit = true,
                "ImplicitUsings" if tag.attr("Condition").is_none() => {
                    ev.implicit = false;
                }
                "UseWindowsForms" => ev.winforms |= on(tag.text),
                "UseWPF" => ev.wpf |= on(tag.text),
                "UseMaui" => ev.maui |= on(tag.text),
                "PackageReference" => {
                    let private = tag
                        .attr("PrivateAssets")
                        .is_some_and(|v| v.trim().eq_ignore_ascii_case("all"));
                    for id in tag.items("Include") {
                        ev.packages.insert(id.to_string());
                        if private {
                            ev.private.insert(id.to_string());
                        }
                    }
                }
                "ProjectReference"
                    if !tag
                        .attr("ReferenceOutputAssembly")
                        .is_some_and(|v| v.trim().eq_ignore_ascii_case("false")) =>
                {
                    ev.references.extend(
                        tag.items("Include")
                            .filter_map(|p| file_of(p, here, project)),
                    );
                }
                "Using" => {
                    for n in tag.items("Remove") {
                        ev.usings.retain(|u| u.path != n);
                        ev.removed.insert(n.to_string());
                    }
                    for n in tag.items("Include") {
                        let n = n.strip_prefix("global::").unwrap_or(n);
                        ev.removed.remove(n);
                        ev.usings.insert(Using {
                            global: true,
                            is_static: tag.attr("Static").is_some_and(on),
                            path: n.to_string(),
                            alias: tag.attr("Alias").unwrap_or("").trim().to_string(),
                        });
                    }
                }
                "Compile" => ev.linked.extend(
                    tag.items("Include")
                        .filter(|p| is_source(Path::new(p)))
                        .filter_map(|p| file_of(p, here, project)),
                ),
                name if tag.text.trim().eq_ignore_ascii_case("false") => {
                    ev.off.extend(
                        PACKAGE_USINGS
                            .iter()
                            .filter_map(|p| p.switch)
                            .filter(|s| *s == name),
                    );
                }
                _ => {}
            }
        }
    }
}

/// `Microsoft.NET.Sdk.Web/8.0.100` without its version.
fn sdk_name(s: &str) -> String {
    s.split('/').next().unwrap_or(s).trim().to_string()
}

/// The file a project file in `here` names, when its path is literal but
/// for the two directory properties.
fn file_of(path: &str, here: &Path, project: &Path) -> Option<PathBuf> {
    let path = path.trim().replace('\\', "/");
    let (base, rest) = if let Some(r) = path.strip_prefix("$(MSBuildThisFileDirectory)") {
        (here, r)
    } else if let Some(r) = path.strip_prefix("$(MSBuildProjectDirectory)") {
        (project, r)
    } else {
        (here, path.as_str())
    };
    let rest = rest.trim_start_matches('/');
    (!rest.is_empty() && !rest.contains(['$', '*', '%', '?', ':', ';']))
        .then(|| lexical_normalize(&base.join(rest)))
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        match rest[i..].find("-->") {
            Some(j) => rest = &rest[i + j + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// An opening tag: its name, its attribute text, and the text up to the
/// next tag.
struct Tag<'a> {
    name: &'a str,
    attrs: &'a str,
    text: &'a str,
}

impl<'a> Tag<'a> {
    fn attr(&self, name: &str) -> Option<&'a str> {
        let mut rest = self.attrs;
        while let Some((key, r)) = rest.split_once('=') {
            let r = r.trim_start();
            let quote = r.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let (value, after) = r[1..].split_once(quote)?;
            if key.trim() == name {
                return Some(value);
            }
            rest = after;
        }
        None
    }

    /// The `;`-separated literal items of an attribute.
    fn items(&self, name: &str) -> impl Iterator<Item = &'a str> + use<'a> {
        self.attr(name)
            .unwrap_or("")
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

fn tags(text: &str) -> Vec<Tag<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        // The `>` closing the tag, past any inside a quoted value
        // (`Condition="'$(V)' > '6'"`).
        let mut quote = None;
        let Some(end) = rest.find(|c: char| match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                false
            }
            None if matches!(c, '"' | '\'') => {
                quote = Some(c);
                false
            }
            None => c == '>',
        }) else {
            break;
        };
        let inner = &rest[..end];
        let name_end = inner
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(inner.len());
        rest = &rest[end + 1..];
        out.push(Tag {
            name: &inner[..name_end],
            attrs: &inner[name_end..],
            text: &rest[..rest.find('<').unwrap_or(rest.len())],
        });
    }
    out
}

/// What every file of one project has in force.
#[derive(Debug, Default)]
struct Project {
    /// `global using`s and `<Using>` items.
    declared: Vec<Using>,
    /// The SDK's implicit namespaces.
    sdk: Vec<String>,
}

/// The `using`s of every C# project of one run.
#[derive(Debug, Default)]
pub struct ProjectUsings {
    by_dir: HashMap<PathBuf, Project>,
    /// The files under no project directory that projects compile by a
    /// link, with what those projects have in force.
    linked: HashMap<PathBuf, Project>,
    /// The other files under no project directory.
    loose: Project,
    /// The `@using`s of each `_ViewImports.cshtml`, by its directory.
    views: HashMap<PathBuf, Vec<Using>>,
}

/// For each [`PACKAGE_USINGS`] entry, whether each project has it: its own,
/// or one a referenced project passes on.
fn packages_in_force(projects: &[(PathBuf, Evaluation)]) -> Vec<Vec<bool>> {
    let index: HashMap<&Path, usize> = projects
        .iter()
        .enumerate()
        .map(|(i, (file, _))| (file.as_path(), i))
        .collect();
    let mut referenced_by: Vec<Vec<usize>> = vec![Vec::new(); projects.len()];
    for (i, (_, ev)) in projects.iter().enumerate() {
        for to in ev.references.iter().filter_map(|r| index.get(r.as_path())) {
            referenced_by[*to].push(i);
        }
    }
    let from = |package: &PackageUsings| {
        let mut has: Vec<bool> = projects
            .iter()
            .map(|(_, ev)| ev.brings(package, false))
            .collect();
        if !package.transitive {
            return has;
        }
        let mut passed = vec![false; projects.len()];
        let mut queue: Vec<usize> = (0..projects.len())
            .filter(|i| projects[*i].1.brings(package, true))
            .collect();
        while let Some(i) = queue.pop() {
            for &by in &referenced_by[i] {
                if !std::mem::replace(&mut passed[by], true) {
                    has[by] = true;
                    queue.push(by);
                }
            }
        }
        has
    };
    PACKAGE_USINGS.iter().map(from).collect()
}

impl ProjectUsings {
    /// `files` are the walked files; `globals` the `global using`s of each
    /// C# source file that declares some ([`global_usings_of`]).
    pub fn build<'p>(
        files: impl IntoIterator<Item = &'p Path>,
        globals: &[(&Path, Vec<Using>)],
        tree: &TreeFiles,
    ) -> Self {
        let build = BuildFiles { tree };
        let mut project_files: Vec<PathBuf> = Vec::new();
        let mut views = HashMap::new();
        for p in files {
            if has_extension(p, "csproj") {
                project_files.push(lexical_normalize(p));
            } else if p.file_name().is_some_and(|n| n == VIEW_IMPORTS)
                && let Some(text) = build.read(p)
            {
                let usings: Vec<Using> = crate::razor::usings(text.as_bytes())
                    .iter()
                    .filter_map(|u| Using::parse(&format!("using {u}")))
                    .collect();
                if let Some(dir) = lexical_normalize(p).parent() {
                    views.insert(dir.to_path_buf(), usings);
                }
            }
        }
        project_files.sort();
        let mut evaluated: HashMap<PathBuf, (BTreeSet<Using>, BTreeSet<String>)> =
            HashMap::new();
        let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
        let by_path: HashMap<PathBuf, &Vec<Using>> = globals
            .iter()
            .map(|(p, u)| (lexical_normalize(p), u))
            .collect();
        let mut projects: Vec<(PathBuf, Evaluation)> = Vec::new();
        for file in project_files {
            let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
            let mut ev = Evaluation::default();
            for part in [
                build.above(&dir, "Directory.Build.props"),
                Some(file.clone()),
                build.above(&dir, "Directory.Build.targets"),
            ]
            .into_iter()
            .flatten()
            {
                build.evaluate(&part, &dir, &mut ev, 0);
            }
            projects.push((file, ev));
        }
        let packages = packages_in_force(&projects);
        for (i, (file, ev)) in projects.into_iter().enumerate() {
            let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
            let mine = PACKAGE_USINGS
                .iter()
                .zip(&packages)
                .filter(|(_, has)| has[i]);
            links.extend(ev.linked.iter().map(|f| (f.clone(), dir.clone())));
            // Two project files of one directory share its sources.
            let (declared, sdk) = evaluated.entry(dir).or_default();
            sdk.extend(ev.sdk_usings(mine.map(|(p, _)| p)));
            for linked in &ev.linked {
                if let Some(u) = by_path.get(linked) {
                    declared.extend(u.iter().cloned());
                }
            }
            declared.extend(ev.usings);
        }
        let mut loose: BTreeSet<Using> = BTreeSet::new();
        for (path, usings) in &by_path {
            path.ancestors()
                .skip(1)
                .find_map(|d| evaluated.get(d).map(|_| d.to_path_buf()))
                .and_then(|d| evaluated.get_mut(&d))
                .map_or(&mut loose, |(declared, _)| declared)
                .extend(usings.iter().cloned());
        }
        let mut linked: HashMap<PathBuf, (BTreeSet<Using>, BTreeSet<String>)> =
            HashMap::new();
        for (file, dir) in links {
            if file.ancestors().skip(1).any(|d| evaluated.contains_key(d)) {
                continue;
            }
            if let Some((declared, sdk)) = evaluated.get(&dir) {
                let all = linked.entry(file).or_default();
                all.0.extend(declared.iter().cloned());
                all.1.extend(sdk.iter().cloned());
            }
        }
        let project = |(declared, sdk): (BTreeSet<Using>, BTreeSet<String>)| Project {
            declared: declared.into_iter().collect(),
            sdk: sdk.into_iter().collect(),
        };
        Self {
            linked: linked.into_iter().map(|(f, p)| (f, project(p))).collect(),
            by_dir: evaluated
                .into_iter()
                .map(|(dir, p)| (dir, project(p)))
                .collect(),
            loose: Project {
                declared: loose.into_iter().collect(),
                sdk: Vec::new(),
            },
            views,
        }
    }

    /// Adds the `using`s in force at `path` to what its file writes: a
    /// project's own as [ambient](ImportRecord::is_ambient) import
    /// records, the SDK's as [`FileFacts::implicit_usings`].
    pub fn apply(&self, path: &Path, facts: &mut FileFacts) {
        let path = lexical_normalize(path);
        let project = if self.by_dir.is_empty() {
            &self.loose
        } else {
            path.ancestors()
                .skip(1)
                .find_map(|d| self.by_dir.get(d))
                .or_else(|| self.linked.get(&path))
                .unwrap_or(&self.loose)
        };
        let mut views: Vec<&Using> = Vec::new();
        if !self.views.is_empty() && crate::razor::is_razor(&path) {
            for dir in path.ancestors().skip(1) {
                views.extend(self.views.get(dir).into_iter().flatten());
                if self.by_dir.contains_key(dir) {
                    break;
                }
            }
        }
        let written = facts.imports.len();
        let mut seen: BTreeSet<&Using> = BTreeSet::new();
        for u in project.declared.iter().chain(views) {
            if !seen.insert(u) {
                continue;
            }
            if facts.imports[..written].iter().any(|i| {
                i.scope.is_none()
                    && i.kind == u.kind()
                    && i.path == u.path
                    && i.alias == u.alias
            }) {
                continue;
            }
            facts.imports.push(ImportRecord {
                kind: u.kind().into(),
                path: u.path.clone(),
                alias: u.alias.clone(),
                site_line: 0,
                site_byte: 0,
                scope: None,
            });
        }
        facts.implicit_usings = project.sdk.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn using(text: &str) -> (bool, bool, String, String) {
        let u = Using::parse(text).unwrap();
        (u.global, u.is_static, u.path, u.alias)
    }

    #[test]
    fn directives_in_every_form() {
        let row = |g, s, p: &str, a: &str| (g, s, p.to_string(), a.to_string());
        for (text, want) in [
            ("using A.B;", row(false, false, "A.B", "")),
            ("using global::A.B;", row(false, false, "A.B", "")),
            ("using static A.T;", row(false, true, "A.T", "")),
            ("global using A.B;", row(true, false, "A.B", "")),
            ("global  using\tglobal::A ;", row(true, false, "A", "")),
            ("global using static A.T;", row(true, true, "A.T", "")),
            (
                "global using static\n  global::A.T;",
                row(true, true, "A.T", ""),
            ),
            ("global using X = A.T;", row(true, false, "A.T", "X")),
            ("using X = global::A.T;", row(false, false, "A.T", "X")),
            (
                "global using unsafe P = int*;",
                row(true, false, "int*", "P"),
            ),
            // Names that only start with a keyword.
            ("using staticLib;", row(false, false, "staticLib", "")),
            (
                "using globalStuff.X;",
                row(false, false, "globalStuff.X", ""),
            ),
        ] {
            assert_eq!(using(text), want, "{text}");
        }
        assert_eq!(Using::parse("using ;"), None);
        assert_eq!(Using::parse("global::A.B();"), None);
    }

    #[test]
    fn package_namespaces_follow_their_own_switch() {
        let opened = |ev: &Evaluation| {
            ev.sdk_usings(PACKAGE_USINGS.iter().filter(|p| ev.brings(p, false)))
        };
        let with = |package: &str, implicit: bool| Evaluation {
            implicit,
            packages: [package.to_string()].into(),
            ..Default::default()
        };
        // TUnit's do not wait for `<ImplicitUsings>`.
        let mut tunit = with("TUnit", false);
        let all = [
            "TUnit.Assertions",
            "TUnit.Assertions.Extensions",
            "TUnit.Core",
        ];
        assert_eq!(opened(&tunit), all);
        tunit.off = ["TUnitAssertionsImplicitUsings"].into();
        assert_eq!(opened(&tunit), ["TUnit.Core"]);
        for (package, implicit, namespace, has) in [
            ("Aspire.Hosting.AppHost", true, "Aspire.Hosting", true),
            ("Aspire.Hosting.AppHost", false, "Aspire.Hosting", false),
            ("Aspire.Hosting.Redis", true, "Aspire.Hosting", false),
            ("Microsoft.Orleans.Server", true, "Orleans", true),
            (
                "MSTest.TestAdapter",
                true,
                "Microsoft.VisualStudio.TestTools.UnitTesting",
                false,
            ),
        ] {
            let got = opened(&with(package, implicit));
            assert_eq!(got.iter().any(|n| n == namespace), has, "{package}");
        }
        let host = Evaluation {
            implicit: true,
            sdks: ["Aspire.AppHost.Sdk".to_string()].into(),
            ..Default::default()
        };
        assert!(opened(&host).iter().any(|n| n == "Aspire.Hosting"));
    }

    #[test]
    fn a_header_ends_at_the_first_other_token() {
        let paths = |t: &str| -> Vec<String> {
            header_usings(t).0.into_iter().map(|u| u.path).collect()
        };
        assert_eq!(
            paths(
                "\u{feff}// global using No;\n/* global using No; */\n#if NET8_0\n\
                 extern alias Z;\nglobal using A;\n#endif\nglobal using static B.T;\n\
                 using C;\nglobal using TooLate;\n"
            ),
            ["A", "B.T"]
        );
        assert!(paths("class C { string s = \"global using A;\"; }").is_empty());
        // Cut inside the header: the caller reads on.
        assert!(!header_usings("global using A;\nglobal us").1);
        assert!(!header_usings("/* a long licence").1);
        assert!(header_usings("namespace A.B.C.D { }").1);
    }

    #[test]
    fn tags_and_attributes() {
        let text = strip_comments(
            "<Project Sdk=\"Microsoft.NET.Sdk.Web/8.0\"><!-- <Using Include=\"No\"/> -->\
             <Using Condition=\"'$(V)' > '6'\" Include='A;B' /></Project>",
        );
        let t = tags(&text);
        assert_eq!(t.len(), 2);
        assert_eq!(sdk_name(t[0].attr("Sdk").unwrap()), "Microsoft.NET.Sdk.Web");
        assert_eq!(t[1].items("Include").collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(t[1].attr("Static"), None);
    }
}
