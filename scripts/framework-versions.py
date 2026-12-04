#!/usr/bin/env python3
"""Which framework version each rule was verified against.

For every rule id that an `APPS` row in `scripts/benchmark.sh` claims,
this names the corpus application the claim rests on, the commit that
checkout is at (`git rev-parse --short HEAD`), and, where one of the
application's lockfiles or build manifests states it, the version of the
framework package the rule detects. It writes the table to
`dev_docs/frameworks/verified-versions.md`.

The package a rule stands for is read from the rule's own `detect`
prefixes in `crates/cgg-core/src/frameworks/rules.rs`, by the rule's
language: an npm package name, a Python import (its distribution name
after PEP 503 normalisation), a Go module path, a Java package (the Maven
group that is a prefix of it, or that it is a prefix of), a gem, a Rust
crate, a Mix dependency, a NuGet id, a Dart package or a SwiftPM
identity. A version is written only when a file states it literally;
otherwise the cell is "—". Nothing is guessed from a range, a property
the file does not define, or a framework's release history.

Bounded: per application only files at most three directories below its
root are read, never under `node_modules`, `vendor` or a hidden
directory, none over 64 MiB, and the whole run stops reading lockfiles
after `--budget` seconds (default 100), writing "—" for what is left.

Usage:
    scripts/framework-versions.py [--out FILE] [--budget SECONDS]

Reads the corpus from $CGG_BENCH_DIR (default /storage/cgg-test_repos);
it never clones.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import textwrap
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
BENCH_SH = REPO_ROOT / "scripts/benchmark.sh"
RULES_RS = REPO_ROOT / "crates/cgg-core/src/frameworks/rules.rs"
OUT = REPO_ROOT / "dev_docs/frameworks/verified-versions.md"
REPOS_DIR = Path(os.environ.get("CGG_BENCH_DIR", "/storage/cgg-test_repos"))

MAX_DIR_DEPTH = 3
MAX_FILE_BYTES = 64 << 20
SKIP_DIRS = {"node_modules", "vendor", "bower_components", "target", "build", "dist"}

ECOSYSTEM = {
    "javascript": "npm",
    "typescript": "npm",
    "python": "pypi",
    "go": "go",
    "java": "maven",
    "kotlin": "maven",
    "scala": "maven",
    "groovy": "maven",
    "ruby": "gem",
    "php": "composer",
    "rust": "cargo",
    "elixir": "hex",
    "csharp": "nuget",
    "fsharp": "nuget",
    "dart": "pub",
    "swift": "swiftpm",
}

# Python imports whose distribution is named otherwise. Only names a rule
# in rules.rs detects; extend when a rule's import and package differ.
PY_DISTRIBUTIONS = {
    "socketio": "python-socketio",
    "telegram": "python-telegram-bot",
    "sklearn": "scikit-learn",
    "google.cloud.functions": "functions-framework",
    "functions_framework": "functions-framework",
    "azure.functions": "azure-functions",
}

# PHP namespaces whose Composer package is not `vendor/name` of the
# namespace's own segments.
PHP_PACKAGES = {"illuminate": "laravel/framework"}


# ---------------------------------------------------------------- inputs


def rule_detects() -> dict[str, list[tuple[str, list[str]]]]:
    """rule id -> [(language, detect prefixes)] in rules.rs order."""
    text = RULES_RS.read_text()
    start = text.index("pub const SPECS")
    end = text.index("\n];", start)
    out: dict[str, list[tuple[str, list[str]]]] = {}
    for block in re.split(r"RuleSpec\s*\{", text[start:end])[1:]:
        rid = re.search(r'\bid:\s*"([^"]+)"', block)
        lang = re.search(r'\blanguage:\s*"([^"]+)"', block)
        det = re.search(r"\bdetect:\s*&\[(.*?)\]", block, re.DOTALL)
        if not rid or not lang:
            continue
        prefixes = re.findall(r'"((?:[^"\\]|\\.)*)"', det.group(1)) if det else []
        out.setdefault(rid.group(1), []).append((lang.group(1), prefixes))
    if not out:
        sys.exit(f"framework-versions: no RuleSpec parsed from {RULES_RS}")
    return out


def manifest() -> list[tuple[str, list[str]]]:
    """APPS rows of benchmark.sh as (app, claims), `~` kept on claims."""
    text = BENCH_SH.read_text()
    m = re.search(r"APPS=\(\s*\n(.*?)\n\)", text, re.DOTALL)
    if not m:
        sys.exit(f"framework-versions: no APPS=( … ) in {BENCH_SH}")
    rows = []
    for line in m.group(1).splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.strip('"').split("|")
        rows.append((parts[0], [c for c in parts[2].split(",") if c]))
    return rows


def unverified() -> list[str]:
    text = BENCH_SH.read_text()
    m = re.search(r"APPS_UNVERIFIED=\(\n?(.*?)^\)", text, re.DOTALL | re.MULTILINE)
    if not m:
        return []
    return [
        line.strip().strip('"').split("|")[0]
        for line in m.group(1).splitlines()
        if line.strip().startswith('"')
    ]


# ------------------------------------------------------------ lockfiles


def lockfiles(root: Path) -> list[Path]:
    """Lockfiles and manifests at most MAX_DIR_DEPTH directories down."""
    found = []
    for dirpath, dirnames, filenames in os.walk(root):
        depth = len(Path(dirpath).relative_to(root).parts)
        dirnames[:] = sorted(
            d
            for d in dirnames
            if depth < MAX_DIR_DEPTH and d not in SKIP_DIRS and not d.startswith(".")
        )
        for name in sorted(filenames):
            if parser_for(name):
                found.append(Path(dirpath) / name)
    # Shallowest first, so a monorepo's root lockfile wins.
    return sorted(found, key=lambda p: (len(p.relative_to(root).parts), str(p)))


def parser_for(name: str):
    if name in ("package-lock.json", "npm-shrinkwrap.json"):
        return "npm", parse_package_lock
    if name == "yarn.lock":
        return "npm", parse_yarn_lock
    if name == "pnpm-lock.yaml":
        return "npm", parse_pnpm_lock
    if name in ("poetry.lock", "uv.lock", "pdm.lock"):
        return "pypi", parse_toml_packages
    if name == "Pipfile.lock":
        return "pypi", parse_pipfile_lock
    if name.startswith("requirements") and name.endswith(".txt"):
        return "pypi", parse_requirements
    if name == "go.mod":
        return "go", parse_go_mod
    if name == "Gemfile.lock":
        return "gem", parse_gemfile_lock
    if name == "composer.lock":
        return "composer", parse_composer_lock
    if name == "pom.xml":
        return "maven", parse_pom
    if name.endswith((".gradle", ".gradle.kts")) or name == "libs.versions.toml":
        return "maven", parse_gradle
    if name == "Cargo.lock":
        return "cargo", parse_toml_packages
    if name == "mix.lock":
        return "hex", parse_mix_lock
    if name.endswith((".csproj", ".fsproj")) or name == "Directory.Packages.props":
        return "nuget", parse_nuget
    if name == "pubspec.lock":
        return "pub", parse_pubspec_lock
    if name == "Package.resolved":
        return "swiftpm", parse_package_resolved
    return None


def parse_package_lock(text: str) -> dict[str, str]:
    data = json.loads(text)
    out = {}
    for key, val in (data.get("packages") or {}).items():
        if (
            key.count("node_modules/") == 1
            and isinstance(val, dict)
            and val.get("version")
        ):
            out.setdefault(key.split("node_modules/", 1)[1], val["version"])
    for key, val in (data.get("dependencies") or {}).items():
        if isinstance(val, dict) and val.get("version"):
            out.setdefault(key, val["version"])
    return out


def parse_yarn_lock(text: str) -> dict[str, str]:
    out = {}
    names: list[str] = []
    for line in text.splitlines():
        if line and not line.startswith((" ", "#")):
            names = []
            for spec in line.rstrip(":").split(","):
                spec = spec.strip().strip('"')
                at = spec.rfind("@")
                if at > 0:
                    names.append(spec[:at])
        else:
            m = re.match(r'\s+version:?\s+"?([^"\s]+)"?', line)
            if m and names:
                for n in names:
                    out.setdefault(n, m.group(1))
                names = []
    return out


def parse_pnpm_lock(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(
        r"^ {2}'?/?(@?[^@\s'/]+(?:/[^@\s'/]+)?)[@/](\d[^:()\s']*)", text, re.MULTILINE
    ):
        out.setdefault(m.group(1), m.group(2))
    return out


def parse_toml_packages(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(
        r'^\[\[package\]\]\s*\nname\s*=\s*"([^"]+)"\s*\nversion\s*=\s*"([^"]+)"',
        text,
        re.MULTILINE,
    ):
        out.setdefault(norm_dist(m.group(1)), m.group(2))
    return out


def parse_pipfile_lock(text: str) -> dict[str, str]:
    data = json.loads(text)
    out = {}
    for section in ("default", "develop"):
        for name, val in (data.get(section) or {}).items():
            ver = isinstance(val, dict) and val.get("version", "")
            if ver and ver.startswith("=="):
                out.setdefault(norm_dist(name), ver[2:])
    return out


def parse_requirements(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(
        r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)(?:\[[^\]]*\])?\s*===?\s*([^\s;#,]+)",
        text,
        re.MULTILINE,
    ):
        out.setdefault(norm_dist(m.group(1)), m.group(2))
    return out


def parse_go_mod(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(
        r"^\s*(?:require\s+)?([\w.\-~]+(?:/[\w.\-~]+)+)\s+(v[^\s/]+)",
        text,
        re.MULTILINE,
    ):
        out.setdefault(m.group(1), m.group(2))
    return out


def parse_gemfile_lock(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(r"^ {4}([\w.\-]+) \(([^)\s]+)\)$", text, re.MULTILINE):
        out.setdefault(m.group(1).lower(), m.group(2))
    return out


def parse_composer_lock(text: str) -> dict[str, str]:
    data = json.loads(text)
    out = {}
    for section in ("packages", "packages-dev"):
        for pkg in data.get(section) or []:
            if pkg.get("name") and pkg.get("version"):
                out.setdefault(pkg["name"].lower(), pkg["version"].lstrip("v"))
    return out


def literal(version: str, props: dict[str, str]) -> str | None:
    m = re.fullmatch(r"\$\{([^}]+)\}", version.strip())
    if m:
        version = props.get(m.group(1), "")
    version = version.strip()
    return version if re.fullmatch(r"[\w.\-+]+", version or "") else None


def parse_pom(text: str) -> dict[str, str]:
    text = re.sub(r"<!--.*?-->", "", text, flags=re.DOTALL)
    props = {}
    pm = re.search(r"<properties>(.*?)</properties>", text, re.DOTALL)
    if pm:
        props = dict(re.findall(r"<([\w.\-]+)>\s*([^<]*?)\s*</\1>", pm.group(1)))
    out = {}
    for tag in ("parent", "dependency", "plugin"):
        for block in re.findall(rf"<{tag}>(.*?)</{tag}>", text, re.DOTALL):
            g = re.search(r"<groupId>\s*([^<]+?)\s*</groupId>", block)
            a = re.search(r"<artifactId>\s*([^<]+?)\s*</artifactId>", block)
            v = re.search(r"<version>\s*([^<]+?)\s*</version>", block)
            if g and a and v:
                ver = literal(v.group(1), props)
                if ver:
                    out.setdefault(f"{g.group(1)}:{a.group(1)}", ver)
    return out


def parse_gradle(text: str) -> dict[str, str]:
    out = {}
    versions = {}
    vm = re.search(r"^\[versions\](.*?)(?=^\[|\Z)", text, re.DOTALL | re.MULTILINE)
    if vm:
        versions = dict(
            re.findall(r'^\s*([\w.\-]+)\s*=\s*"([^"]+)"', vm.group(1), re.MULTILINE)
        )
    for m in re.finditer(r"""["']([\w.\-]+):([\w.\-]+):([\w.\-+]+)["']""", text):
        out.setdefault(f"{m.group(1)}:{m.group(2)}", m.group(3))
    # Version catalog libraries: module = "g:a" or group/name, with
    # version = "x" or version.ref = "key".
    for line in re.findall(r"^\s*[\w.\-]+\s*=\s*\{([^}]*)\}", text, re.MULTILINE):
        mod = re.search(r'module\s*=\s*"([^":]+):([^"]+)"', line)
        grp = re.search(r'group\s*=\s*"([^"]+)"', line)
        name = re.search(r'name\s*=\s*"([^"]+)"', line)
        ver = re.search(r'version\s*=\s*"([^"]+)"', line)
        ref = re.search(r'version\.ref\s*=\s*"([^"]+)"', line)
        coord = f"{mod.group(1)}:{mod.group(2)}" if mod else None
        if not coord and grp and name:
            coord = f"{grp.group(1)}:{name.group(1)}"
        value = ver.group(1) if ver else versions.get(ref.group(1)) if ref else None
        if coord and value:
            out.setdefault(coord, value)
    return out


def parse_mix_lock(text: str) -> dict[str, str]:
    return {
        m.group(1): m.group(2)
        for m in re.finditer(
            r'^\s*"([\w]+)":\s*\{:hex,\s*:\w+,\s*"([^"]+)"', text, re.MULTILINE
        )
    }


def parse_nuget(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(
        r'<Package(?:Reference|Version)\s+Include="([^"]+)"\s+Version="([^"$]+)"', text
    ):
        out.setdefault(m.group(1).lower(), m.group(2))
    return out


def parse_pubspec_lock(text: str) -> dict[str, str]:
    out = {}
    for m in re.finditer(
        r"^ {2}(\w+):\n((?:^ {4}.*\n)*?)^ {4}version: \"([^\"]+)\"", text, re.MULTILINE
    ):
        # An SDK package (`source: sdk`, flutter) states no version of its own.
        if "source: sdk" not in m.group(2):
            out.setdefault(m.group(1), m.group(3))
    return out


def parse_package_resolved(text: str) -> dict[str, str]:
    data = json.loads(text)
    pins = data.get("pins") or (data.get("object") or {}).get("pins") or []
    out = {}
    for pin in pins:
        name = (pin.get("identity") or pin.get("package") or "").lower()
        ver = (pin.get("state") or {}).get("version")
        if name and ver:
            out.setdefault(name, ver)
    return out


def norm_dist(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


class AppIndex:
    """Packages an application's lockfiles state, by ecosystem."""

    def __init__(self, root: Path):
        self.root = root
        self.packages: dict[str, list[tuple[str, str, str]]] = {}
        for path in lockfiles(root):
            eco, parse = parser_for(path.name)
            try:
                if path.stat().st_size > MAX_FILE_BYTES:
                    continue
                found = parse(path.read_text(errors="replace"))
            except (OSError, ValueError, AttributeError):
                continue
            rel = str(path.relative_to(root))
            for name, ver in found.items():
                self.packages.setdefault(eco, []).append((name, ver, rel))

    def lookup(self, eco: str, wanted) -> tuple[str, str, str] | None:
        """The first stated package `wanted(name)` scores, best score first."""
        best = None
        for name, ver, rel in self.packages.get(eco, []):
            score = wanted(name)
            if score and (best is None or score > best[0]):
                best = (score, name, ver, rel)
        return best[1:] if best else None


# --------------------------------------------------- rule -> package match


def kebab(s: str) -> str:
    return re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "-", s).lower()


def snake(s: str) -> str:
    return re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", s).lower()


def matcher(eco: str, prefix: str):
    """A scorer over stated package names for one detect prefix, or None."""
    p = prefix.replace("\\\\", "\\")
    if eco == "npm":
        if p.startswith("@") and "/" not in p:
            return None
        segs = p.split("/")
        pkg = "/".join(segs[:2]) if p.startswith("@") else segs[0]
        return lambda n: 1 if n == pkg else 0
    if eco == "pypi":
        cands = [PY_DISTRIBUTIONS.get(p), PY_DISTRIBUTIONS.get(p.split(".")[0])]
        cands += [norm_dist(p), norm_dist(p.split(".")[0])]
        cands = [norm_dist(c) for c in cands if c]
        return lambda n: len(cands) - cands.index(n) if n in cands else 0
    if eco == "go":

        def go(n: str) -> int:
            if p == n or p.startswith(n + "/"):
                return len(n)
            if re.fullmatch(re.escape(p) + r"/v\d+", n):
                return len(n)
            return 0

        return go
    if eco == "maven":

        def mvn(n: str) -> int:
            group, _, artifact = n.partition(":")
            if p == group or p.startswith(group + "."):
                # Among one group's artifacts, prefer the one named by the
                # package segment after the group (`io.ktor.server` ->
                # `ktor-server-*`).
                rest = p[len(group) + 1 :].split(".")[0]
                return len(group) * 4 + 2 + (2 if rest and rest in artifact else 0)
            if group.startswith(p + ".") and p.count(".") >= 1:
                return len(p) * 4
            return 0

        return mvn
    if eco == "gem":
        base = p.lower()
        cands = [
            base,
            base.replace("/", "-"),
            base.split("/")[0],
            base.replace("_", ""),
        ]
        return lambda n: 1 if n in cands else 0
    if eco == "composer":
        segs = [s for s in re.split(r"\\+", p) if s]
        if not segs:
            return None
        vendor = kebab(segs[0])
        cands = [PHP_PACKAGES.get(segs[0].lower())]
        if len(segs) > 1:
            cands.append(f"{vendor}/{kebab(segs[1])}")
        cands.append(f"{vendor}/{vendor}")
        cands = [c for c in cands if c]
        return lambda n: len(cands) - cands.index(n) if n in cands else 0
    if eco == "cargo":
        crate = norm_dist(p.split("::")[0])
        return lambda n: 1 if n == crate else 0
    if eco == "hex":
        segs = p.split(".")
        cands = (
            [snake("".join(segs[:2])), snake(segs[0])]
            if len(segs) > 1
            else [snake(segs[0])]
        )
        return lambda n: len(cands) - cands.index(n) if n in cands else 0
    if eco == "nuget":
        low = p.lower()
        return lambda n: len(n) if low == n or low.startswith(n + ".") else 0
    if eco == "pub":
        m = re.match(r"package:([\w]+)", p)
        name = m.group(1) if m else p
        return lambda n: 1 if n == name else 0
    if eco == "swiftpm":
        low = p.lower()
        cands = [low, "swift-" + low]
        if low.startswith("nio"):
            cands.append("swift-nio")
        return lambda n: 1 if n in cands else 0
    return None


def framework_version(index: AppIndex, detects: list[tuple[str, list[str]]]):
    for lang, prefixes in detects:
        eco = ECOSYSTEM.get(lang)
        if not eco:
            continue
        for prefix in prefixes:
            score = matcher(eco, prefix)
            if score:
                hit = index.lookup(eco, score)
                if hit:
                    return hit
    return None


def short_head(app: Path) -> str:
    try:
        out = subprocess.run(
            ["git", "-C", str(app), "rev-parse", "--short", "HEAD"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return "—"
    return out.stdout.strip() or "—"


# ----------------------------------------------------------------- main


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--out", type=Path, default=OUT)
    ap.add_argument("--budget", type=float, default=100.0)
    args = ap.parse_args()
    deadline = time.monotonic() + args.budget

    rules = rule_detects()
    apps = manifest()
    claims: dict[str, list[tuple[str, bool]]] = {}
    for app, cl in apps:
        for c in cl:
            claims.setdefault(c.lstrip("~"), []).append((app, c.startswith("~")))

    indexes: dict[str, AppIndex | None] = {}
    heads: dict[str, str] = {}
    out_of_time = False

    def index_of(app: str) -> AppIndex | None:
        nonlocal out_of_time
        if app not in indexes:
            root = REPOS_DIR / app
            if not root.is_dir():
                indexes[app] = None
            elif time.monotonic() > deadline:
                out_of_time = True
                indexes[app] = None
            else:
                indexes[app] = AppIndex(root)
        return indexes[app]

    def head_of(app: str) -> str:
        if app not in heads:
            root = REPOS_DIR / app
            heads[app] = short_head(root) if root.is_dir() else "not cloned"
        return heads[app]

    rows = []
    unknown = []
    with_version = 0
    for rid in sorted(claims):
        if rid not in rules:
            unknown.append(rid)
            continue
        langs = sorted({lang for lang, _ in rules[rid]})
        # Apps that enumerate the rule; the `~` (detected only) apps only
        # when no app enumerates it.
        ordered = [a for a, t in claims[rid] if not t] or [
            a for a, t in claims[rid] if t
        ]
        chosen = None
        for app in ordered:
            idx = index_of(app)
            hit = framework_version(idx, rules[rid]) if idx else None
            if hit:
                chosen = (app, hit)
                break
        if chosen:
            with_version += 1
            app, (pkg, ver, rel) = chosen
            version, source = f"`{pkg}` {ver}", f"`{rel}`"
        else:
            app, version, source = ordered[0], "—", "—"
        tilde = "~" if app in [a for a, t in claims[rid] if t] else ""
        others = len(claims[rid]) - 1
        rows.append(
            f"| `{rid}` | {', '.join(langs)} | `{tilde}{app}` | `{head_of(app)}` "
            f"| {version} | {source} | {others} |"
        )

    lines = [
        "# Framework rules: verified-against versions",
        "",
        "Generated by `scripts/framework-versions.py`; do not edit by hand.",
        "",
        "One row per rule id that an `APPS` row of `scripts/benchmark.sh`",
        "claims. **App** is the corpus application the claim rests on (a",
        "directory of `$CGG_BENCH_DIR`; `~` = cgg detects the framework there",
        "but enumerates nothing), preferring an app that enumerates the rule",
        "and, among those, the first in `APPS` order whose lockfiles state the",
        "framework's version. **Commit** is `git rev-parse --short HEAD` of",
        "that checkout. **Version** is the package the rule's own `detect`",
        "prefixes name, as a lockfile or build manifest at most three",
        "directories below the app's root states it; **read from** is that",
        "file. A dash means no such file states it (the framework ships with",
        "the language or SDK, the rule detects no package, the manifest gives",
        "only a range or an undefined property, or no lockfile is committed).",
        "**Other apps** counts the further `APPS` rows claiming the id.",
        "Which shapes the rules read for frameworks whose API changed across",
        "major versions: [`rules-part-6.md`](rules-part-6.md#version-notes).",
        "",
        f"{len(rows)} rule ids; {with_version} with a version read.",
        "",
        "| rule id | language(s) | app | commit | version | read from | other apps |",
        "| --- | --- | --- | --- | --- | --- | --- |",
        *rows,
        "",
    ]
    unver = unverified()
    if unver:
        lines += [
            "## Rule ids with no corpus application",
            "",
            textwrap.fill(
                "Listed in `APPS_UNVERIFIED` (`scripts/benchmark.sh` gives each "
                "reason): " + ", ".join(f"`{r}`" for r in sorted(unver)) + ".",
                width=72,
                break_on_hyphens=False,
            ),
            "",
        ]
    if unknown:
        lines += [
            "## `APPS` claims naming no rule id",
            "",
            textwrap.fill(
                ", ".join(f"`{r}`" for r in unknown) + ".",
                width=72,
                break_on_hyphens=False,
            ),
            "",
        ]
    if out_of_time:
        lines += [
            f"The {args.budget:.0f} s budget ran out before every app was read;",
            "rows after that point carry no version.",
            "",
        ]
    args.out.write_text("\n".join(lines))
    print(
        f"framework-versions: {len(rows)} rule ids, {with_version} with a version -> {args.out}"
    )


if __name__ == "__main__":
    main()
