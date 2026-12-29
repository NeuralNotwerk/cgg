#!/usr/bin/env python3
"""Full-corpus graph + dead-code A/B between two cgg binaries.

Usage: graph-ab.py OLD_BIN NEW_BIN OUTDIR [--repos a,b,c] [--parallel 6]
                   [--no-dead]

For every repo in $CGG_BENCH_DIR (default /storage/cgg-test_repos, the
directory scripts/benchmark.sh clones into) plus any directories listed
in $CGG_AB_EXTRA (colon-separated), runs each binary twice under
`timeout`:
  1. default graph:  -t json -o OUT/<side>/<repo>.json
  2. dead-code:      --no-graph --dead-code --dead-code-format json
                     --dead-code-report OUT/<side>/<repo>.dead.json
then diffs them. Edges are compared as a MULTISET keyed by
(src lang, src qn, src path, dst qn, dst path, site_line, via kind);
a key present on both sides whose confidence/resolver changed is a
"changed" edge, not a drop+add.

Writes to OUTDIR:
  summary.tsv          per repo: edges, callables, unresolved, dead high,
                       files analyzed, timeouts — old vs new
  by_language.tsv      net per language (edges, callables, unresolved,
                       dead-high) from metrics.by_language + findings
  dropped.jsonl / added.jsonl / changed.jsonl
                       one row per edge, with the call-site source line
  dead_changed.jsonl   high-band dead findings that appeared/disappeared
  report.txt           human summary

Bounded: CGG_REPO_TIMEOUT (default 60) per run; a repo either side
times out on is NAMED and excluded from the diff, never averaged in.
Graph output is deterministic, so runs execute in parallel; this tool
measures NOTHING about latency (scripts/compare-release.py does).

Results are cached in $CGG_AB_CACHE (default target/ab-cache) by build
identity and repo state, so a build already run on an unchanged repo is
never run again, whichever copy or rebuild of it is passed: the identity
is `cgg --version` (crates/cgg/build.rs stamps it: `X.Y.Z` for an
official build, `X.Y.Z (dev g<commit>[+d<diff>])` for any other, the
diff hash covering uncommitted and untracked sources), and the binary's
sha256 only when the version cannot be read or predates the stamp
(0.11.0). GRAPH_AB_NO_CACHE=1 bypasses the cache.

**A released version is never run as OLD.** Pass its version (`0.23.4`) or
its binary: its graphs are read from the cache, and a repo without one is
named and excluded. A dev build as OLD (the commit a change starts from)
runs once per repo state, then comes from the cache like any other. Nothing
here is a timing.

Null test: run with OLD_BIN == NEW_BIN; every diff must be empty.
"""

from __future__ import annotations

import argparse
import collections
import concurrent.futures as cf
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import threading
import time

import corpus_guard

BENCH = os.environ.get("CGG_BENCH_DIR", "/storage/cgg-test_repos")
EXTRA = [p for p in os.environ.get("CGG_AB_EXTRA", "").split(":") if p]
TIMEOUT = int(os.environ.get("CGG_REPO_TIMEOUT", "60"))


def repo_paths(only):
    paths = {}
    for name in sorted(os.listdir(BENCH)):
        p = os.path.join(BENCH, name)
        if os.path.isdir(p):
            paths[name] = p
    for p in EXTRA:
        if os.path.isdir(p):
            paths[os.path.basename(p)] = p
    if only:
        want = set(only)
        missing = want - set(paths)
        if missing:
            sys.exit(f"unknown repos: {sorted(missing)}")
        paths = {k: v for k, v in paths.items() if k in want}
    return paths


def run(bin_, args, log):
    t0 = time.time()
    try:
        r = subprocess.run(
            ["timeout", str(TIMEOUT), bin_, *args],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        rc = r.returncode
        err = r.stderr[-2000:]
    except Exception as e:  # noqa: BLE001
        rc, err = -1, str(e)
    with open(log, "a") as f:
        f.write(f"{bin_} {' '.join(args)} rc={rc} {time.time() - t0:.1f}s\n{err}\n")
    return rc


# Result cache: a run is a pure function of (binary bytes, flags, repo
# contents), so a binary that was already measured on an unchanged repo is
# never rerun -- one workstream's "before" is the previous one's "after".
# Keyed by the binary's sha256 and the repo's git HEAD + `git status`;
# repos that are not git checkouts are never cached, and only clean
# (rc 0) results are stored. Files are hard-linked, so a hit costs no space.
CACHE = os.environ.get("CGG_AB_CACHE") or os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "target", "ab-cache"
)
_sha_cache: dict = {}
_state_cache: dict = {}
_cache_lock = threading.Lock()


def bin_sha(bin_):
    with _cache_lock:
        if bin_ not in _sha_cache:
            h = hashlib.sha256()
            with open(bin_, "rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            _sha_cache[bin_] = h.hexdigest()[:20]
        return _sha_cache[bin_]


_key_cache: dict = {}
_VERSION = re.compile(
    r"cgg (\d+)\.(\d+)\.(\d+)(?: \(dev (g[0-9a-f]+(?:\+d[0-9a-f]+)?(?:~[a-z0-9_-]+)?)\))?"
)
# The first release whose --version tells a dev build from an official one.
_STAMPED_SINCE = (0, 11, 0)


def version_key(version):
    """Cache key for a `cgg --version` line, or None when it cannot be
    trusted to name one build (unreadable, or older than the stamp)."""
    m = _VERSION.fullmatch(version.strip())
    if not m or tuple(int(x) for x in m.group(1, 2, 3)) < _STAMPED_SINCE:
        return None
    base = "cgg-{}.{}.{}".format(*m.group(1, 2, 3))
    return f"{base}-{m.group(4)}" if m.group(4) else base


# The status of a repo a released version has no cached graph of.
NO_BASELINE = "no cached graph; a released version is never run"


def is_release(key):
    return re.fullmatch(r"cgg-\d+\.\d+\.\d+", key) is not None


def bin_key(bin_):
    """The cache directory name for a binary: its build identity, so every
    copy and rebuild of one source shares results; the content hash only
    when the identity cannot be read."""
    if m := re.fullmatch(r"v?(\d+\.\d+\.\d+)", bin_):
        return f"cgg-{m.group(1)}"
    with _cache_lock:
        if bin_ in _key_cache:
            return _key_cache[bin_]
    try:
        v = subprocess.run(
            [bin_, "--version"], capture_output=True, text=True, timeout=30, check=False
        ).stdout
    except Exception:  # noqa: BLE001
        v = ""
    key = version_key(v) or bin_sha(bin_)
    with _cache_lock:
        _key_cache[bin_] = key
    return key


_legacy: dict = {}


def legacy_dirs(key):
    """Cache directories written before entries were keyed by identity
    (named by content hash, BUILD.json recording the version) that hold
    the same build, so their results are reused rather than recomputed."""
    with _cache_lock:
        if not _legacy:
            _legacy["_"] = []
            for d in sorted(os.listdir(CACHE)) if os.path.isdir(CACHE) else []:
                bj = os.path.join(CACHE, d, "BUILD.json")
                if re.fullmatch(r"[0-9a-f]{20}", d) and os.path.exists(bj):
                    try:
                        with open(bj) as f:
                            k = version_key(json.load(f).get("version", ""))
                    except (OSError, ValueError):
                        k = None
                    if k:
                        _legacy.setdefault(k, []).append(os.path.join(CACHE, d))
        return list(_legacy.get(key, []))


def bin_identity(bin_):
    """sha256 + `--version` (which carries the build's commit and diff
    fingerprint for any non-release build, crates/cgg/build.rs). Written
    beside every cache entry and into report.txt, so a result can always
    be traced to the exact binary -- an interim build is never mistaken
    for a release."""
    try:
        v = subprocess.run(
            [bin_, "--version"], capture_output=True, text=True, timeout=30, check=False
        ).stdout.strip()
    except Exception as e:  # noqa: BLE001
        v = f"unknown ({e})"
    return {"sha256": bin_sha_full(bin_), "version": v, "path": os.path.abspath(bin_)}


def bin_sha_full(bin_):
    h = hashlib.sha256()
    with open(bin_, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def record_identity(bin_):
    if not os.path.exists(bin_) and is_release(bin_key(bin_)):
        key = bin_key(bin_)
        return {"sha256": "-", "version": key, "path": "(cache)", "cache_key": key}
    ident = bin_identity(bin_)
    ident["cache_key"] = bin_key(bin_)
    d = os.path.join(CACHE, ident["cache_key"])
    os.makedirs(d, exist_ok=True)
    p = os.path.join(d, "BUILD.json")
    if not os.path.exists(p):
        with open(p, "w") as f:
            json.dump(ident, f, indent=1)
    return ident


def repo_state(path):
    with _cache_lock:
        if path in _state_cache:
            return _state_cache[path]
    try:
        head = subprocess.run(
            ["git", "-C", path, "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        st = subprocess.run(
            ["git", "-C", path, "status", "--porcelain", "--untracked-files=all"],
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
        )
        if head.returncode or st.returncode:
            key = None
        else:
            key = hashlib.sha256((head.stdout + st.stdout).encode()).hexdigest()[:20]
    except Exception:  # noqa: BLE001
        key = None
    with _cache_lock:
        _state_cache[path] = key
    return key


def _link(src, dst):
    if os.path.exists(dst):
        os.remove(dst)
    try:
        os.link(src, dst)
    except OSError:
        shutil.copyfile(src, dst)


def run_repo(side, bin_, name, path, out, dead):
    d = os.path.join(out, side)
    g = os.path.join(d, f"{name}.json")
    dj = os.path.join(d, f"{name}.dead.json")
    log = os.path.join(d, f"{name}.log")
    if os.path.exists(log):
        os.remove(log)
    state = None if os.environ.get("GRAPH_AB_NO_CACHE") else repo_state(path)
    cdir = None
    if state:
        key = bin_key(bin_)
        cdir = os.path.join(CACHE, key, f"{name}@{state}")
        for src in [cdir] + [
            os.path.join(d, f"{name}@{state}") for d in legacy_dirs(key)
        ]:
            cg, cd = os.path.join(src, "g.json"), os.path.join(src, "dead.json")
            if os.path.exists(cg) and (not dead or os.path.exists(cd)):
                _link(cg, g)
                if dead:
                    _link(cd, dj)
                if src != cdir:  # adopt a legacy entry under the identity
                    os.makedirs(cdir, exist_ok=True)
                    _link(cg, os.path.join(cdir, "g.json"))
                    if os.path.exists(cd):
                        _link(cd, os.path.join(cdir, "dead.json"))
                with open(log, "a") as f:
                    f.write(f"cache hit {src}\n")
                return side, name, 0, 0
    if side == "old" and is_release(bin_key(bin_)):
        return side, name, NO_BASELINE, NO_BASELINE
    rc = run(bin_, [path, "-t", "json", "-o", g, "--jobs", "4"], log)
    rcd = 0
    if dead:
        rcd = run(
            bin_,
            [
                path,
                "--no-graph",
                "--dead-code",
                "--dead-code-format",
                "json",
                "--dead-code-report",
                dj,
                "--jobs",
                "4",
            ],
            log,
        )
    if cdir and rc == 0 and os.path.exists(g):
        os.makedirs(cdir, exist_ok=True)
        _link(g, os.path.join(cdir, "g.json"))
        if dead and rcd == 0 and os.path.exists(dj):
            _link(dj, os.path.join(cdir, "dead.json"))
    return side, name, rc, rcd


_line_cache: dict = {}


def line_text(path, line):
    if not path or not line:
        return ""
    lines = _line_cache.get(path)
    if lines is None:
        try:
            with open(path, "rb") as f:
                lines = f.read().decode("utf-8", "replace").split("\n")
        except OSError:
            lines = []
        if len(_line_cache) > 2000:
            _line_cache.clear()
        _line_cache[path] = lines
    if 0 < line <= len(lines):
        return lines[line - 1].strip()[:240]
    return ""


def load_graph(p):
    with open(p) as f:
        g = json.load(f)
    files = g["files"]
    calls = g["callables"]

    def node(cid):
        c = calls.get(cid)
        if c is None:
            return ("?", cid, "", "")
        fp = files.get(c["file"], {}).get("path", "")
        return (c["language"], c["qualified_name"], fp, c.get("kind", ""))

    edges = collections.Counter()
    meta = {}
    for e in g["edges"]:
        s = node(e["src"])
        t = node(e["dst"])
        k = (s[0], s[1], s[2], t[1], t[2], e.get("site_line"), e["via"]["kind"])
        edges[k] += 1
        meta.setdefault(k, []).append((e["confidence"], e["resolver"]))
    m = g.get("metrics", {})
    return edges, meta, m, len(calls), len(g["unresolved"])


def load_dead(p):
    try:
        with open(p) as f:
            d = json.load(f)
    except (OSError, ValueError):
        return None
    out = {}
    for x in d.get("findings", []):
        out[
            (x["language"], x["qualified_name"], x.get("path", ""), x.get("start_line"))
        ] = x["confidence"]
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("old")
    ap.add_argument("new")
    ap.add_argument("out")
    ap.add_argument("--repos", default="")
    ap.add_argument("--parallel", type=int, default=6)
    ap.add_argument("--no-dead", action="store_true")
    corpus_guard.add_flag(ap)
    a = ap.parse_args()
    corpus_guard.require(a, bool(a.repos), "graph-ab.py", "--repos a,b,c")
    dead = not a.no_dead
    repos = repo_paths([r for r in a.repos.split(",") if r])
    for side in ("old", "new"):
        os.makedirs(os.path.join(a.out, side), exist_ok=True)
    ident = {"old": record_identity(a.old), "new": record_identity(a.new)}
    with open(os.path.join(a.out, "binaries.json"), "w") as f:
        json.dump(ident, f, indent=1)
    t0 = time.time()
    status = collections.defaultdict(dict)
    jobs = []
    same = ident["old"]["cache_key"] == ident["new"]["cache_key"]
    if same:
        print(
            f"old and new are one build ({ident['old']['cache_key']}): running it once",
            file=sys.stderr,
            flush=True,
        )
    passes = [("old", "new")] if not same else [("old",), ("new",)]
    with cf.ThreadPoolExecutor(a.parallel) as ex:
        for sides in passes:
            jobs = [
                ex.submit(run_repo, side, getattr(a, side), name, path, a.out, dead)
                for name, path in repos.items()
                for side in sides
            ]
            for j in cf.as_completed(jobs):
                side, name, rc, rcd = j.result()
                status[name][side] = (rc, rcd)
    elapsed = time.time() - t0

    # Closed together after the diff loop below.
    fo = {
        k: open(os.path.join(a.out, f"{k}.jsonl"), "w")  # noqa: SIM115
        for k in ("dropped", "added", "changed", "dead_changed")
    }
    summary = [
        (
            "repo",
            "edges_old",
            "edges_new",
            "dropped",
            "added",
            "changed",
            "callables_old",
            "callables_new",
            "unres_old",
            "unres_new",
            "files_old",
            "files_new",
            "deadhigh_old",
            "deadhigh_new",
            "note",
        )
    ]
    by_lang = collections.defaultdict(lambda: collections.Counter())
    excluded = []
    for name in sorted(repos):
        st = status[name]
        (ro, rdo), (rn, rdn) = st.get("old", (-9, -9)), st.get("new", (-9, -9))
        if ro != 0 or rn != 0:
            excluded.append(f"{name}: graph rc old={ro} new={rn}")
            continue
        eo, mo, meto, co, uo = load_graph(os.path.join(a.out, "old", f"{name}.json"))
        en, mn, metn, cn, un = load_graph(os.path.join(a.out, "new", f"{name}.json"))
        dropped = eo - en
        added = en - eo
        changed = 0
        for k in eo.keys() & en.keys():
            if sorted(mo[k]) != sorted(mn[k]):
                changed += 1
                fo["changed"].write(
                    json.dumps(
                        {
                            "repo": name,
                            "lang": k[0],
                            "src": k[1],
                            "dst": k[3],
                            "dst_path": k[4],
                            "site_path": k[2],
                            "site_line": k[5],
                            "via": k[6],
                            "old": sorted(mo[k]),
                            "new": sorted(mn[k]),
                            "line": line_text(k[2], k[5]),
                        }
                    )
                    + "\n"
                )
        for kind, cnt, meta in (("dropped", dropped, mo), ("added", added, mn)):
            for k, n in sorted(cnt.items()):
                for i in range(n):
                    conf = meta[k][min(i, len(meta[k]) - 1)]
                    fo[kind].write(
                        json.dumps(
                            {
                                "repo": name,
                                "lang": k[0],
                                "src": k[1],
                                "dst": k[3],
                                "dst_path": k[4],
                                "site_path": k[2],
                                "site_line": k[5],
                                "via": k[6],
                                "confidence": conf[0],
                                "resolver": conf[1],
                                "line": line_text(k[2], k[5]),
                            }
                        )
                        + "\n"
                    )
                    by_lang[k[0]][f"edges_{kind}"] += 1
        for lang in set(meto.get("by_language", {})) | set(metn.get("by_language", {})):
            lo = meto.get("by_language", {}).get(lang, {})
            ln = metn.get("by_language", {}).get(lang, {})
            for f in ("files", "callables", "edges", "unresolved"):
                by_lang[lang][f"{f}_delta"] += ln.get(f, 0) - lo.get(f, 0)
        dho = dhn = ""
        note = ""
        if dead:
            if rdo != 0 or rdn != 0:
                note = f"dead rc old={rdo} new={rdn}"
            else:
                do = load_dead(os.path.join(a.out, "old", f"{name}.dead.json")) or {}
                dn = load_dead(os.path.join(a.out, "new", f"{name}.dead.json")) or {}
                dho = sum(1 for v in do.values() if v == "high")
                dhn = sum(1 for v in dn.values() if v == "high")
                for k in sorted(set(do) | set(dn)):
                    vo, vn = do.get(k), dn.get(k)
                    if vo != vn and "high" in (vo, vn):
                        fo["dead_changed"].write(
                            json.dumps(
                                {
                                    "repo": name,
                                    "lang": k[0],
                                    "qn": k[1],
                                    "path": k[2],
                                    "line": k[3],
                                    "old": vo,
                                    "new": vn,
                                }
                            )
                            + "\n"
                        )
                        by_lang[k[0]]["deadhigh_delta"] += (vn == "high") - (
                            vo == "high"
                        )
        summary.append(
            (
                name,
                sum(eo.values()),
                sum(en.values()),
                sum(dropped.values()),
                sum(added.values()),
                changed,
                co,
                cn,
                uo,
                un,
                meto.get("files_analyzed"),
                metn.get("files_analyzed"),
                dho,
                dhn,
                note,
            )
        )
    for f in fo.values():
        f.close()
    with open(os.path.join(a.out, "summary.tsv"), "w") as f:
        f.writelines("\t".join(str(x) for x in row) + "\n" for row in summary)
    with open(os.path.join(a.out, "by_language.tsv"), "w") as f:
        cols = [
            "edges_dropped",
            "edges_added",
            "edges_delta",
            "callables_delta",
            "unresolved_delta",
            "files_delta",
            "deadhigh_delta",
        ]
        f.write("lang\t" + "\t".join(cols) + "\n")
        for lang in sorted(by_lang):
            f.write(lang + "\t" + "\t".join(str(by_lang[lang][c]) for c in cols) + "\n")
    changed_repos = [
        r
        for r in summary[1:]
        if r[3]
        or r[4]
        or r[5]
        or r[6] != r[7]
        or r[8] != r[9]
        or r[10] != r[11]
        or r[12] != r[13]
    ]
    with open(os.path.join(a.out, "report.txt"), "w") as f:
        for side in ("old", "new"):
            f.write(
                f"{side}: {ident[side]['version']}  sha256={ident[side]['sha256']}\n"
            )
        f.write(
            f"old={a.old}\nnew={a.new}\nrepos={len(repos)} elapsed={elapsed:.0f}s\n"
        )
        f.write(f"excluded (timeout/error, NOT diffed): {len(excluded)}\n")
        f.writelines(f"  {x}\n" for x in excluded)
        f.write(f"repos changed: {len(changed_repos)}\n")
        f.writelines(
            f"  {r[0]}: edges {r[1]}->{r[2]} (-{r[3]} +{r[4]} ~{r[5]}) "
            f"callables {r[6]}->{r[7]} unresolved {r[8]}->{r[9]} "
            f"files {r[10]}->{r[11]} deadhigh {r[12]}->{r[13]} {r[14]}\n"
            for r in changed_repos
        )
        f.write("by language: see by_language.tsv\n")
    with open(os.path.join(a.out, "report.txt")) as f:
        print(f.read())


if __name__ == "__main__":
    main()
