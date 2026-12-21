#!/usr/bin/env python3
"""Compare two cgg builds across the whole corpus: latency and graph output.

A note on "precision" and "recall", because the words promise more than
any of this can deliver: **there is no ground-truth call graph** for
these repositories. Nobody has hand-labelled the true edge set of
ripgrep. So this reports *proxies*, and names them as proxies:

  recall proxy      callables found vs `ctags` symbol count, where ctags
                    supports the language. This is the README's existing
                    methodology. It bounds "did we find the definitions",
                    not "did we find the edges".
  precision proxy   the unresolved-call rate — call sites cgg saw and
                    could not bind — plus the confidence mix of the edges
                    it did emit. A build that resolves more sites at the
                    same or higher confidence is doing better; a build
                    that emits more edges *and* more unresolved sites may
                    just be seeing more code.

Neither is a true precision or recall figure and neither should be
quoted as one. What IS exact and comparable: latency, node counts, edge
counts, entry counts, dead-code finding counts, and the confidence
histogram — all deterministic, all directly measured on both builds.

Latency method: one discarded warm-up per repo, then two timed runs, and
the MINIMUM is taken (interference only ever adds time).

A binary is measured ONCE per repo state, never again: each build's
latency, counts and dead-code findings are cached in
$CGG_AB_CACHE/compare (default target/ab-cache/compare), keyed by the
build's identity (graph-ab.py `bin_key`: `cgg-X.Y.Z` for an official
build, `cgg-X.Y.Z-g<commit>[+d<diff>]` for a dev build, the sha256 only
when the version is unreadable), so no copy or rebuild of one build is
timed twice, and
the repo's git HEAD + `git status`. The baseline release was measured by
the previous release, so a release times only its own new build. The two
sides' samples may come from different days; a per-repo delta is a
signal to look at, not a paired measurement. COMPARE_NO_CACHE=1 bypasses
the cache (it still writes it).

Usage: compare-release.py OLD_BIN NEW_BIN [--out report.json] [--limit N]
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import corpus_guard

_spec = importlib.util.spec_from_file_location(
    "graph_ab", Path(__file__).resolve().parent / "graph-ab.py"
)
_graph_ab = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_graph_ab)
repo_state = _graph_ab.repo_state
CACHE = Path(_graph_ab.CACHE) / "compare"
NO_CACHE = bool(os.environ.get("COMPARE_NO_CACHE"))


def binary_ident(binary: Path) -> str:
    """The build's identity (graph-ab.py `bin_key`): `cgg-X.Y.Z` for an
    official build, `cgg-X.Y.Z-g<commit>[+d<diff>]` for a dev build, so a
    copy or rebuild of one source is never timed twice; the content hash
    (`sha-…`) only when the version cannot be read."""
    key = _graph_ab.bin_key(str(binary))
    return key if key.startswith("cgg-") else f"sha-{key}"


CORPUS = Path(os.environ.get("CGG_BENCH_DIR", "/storage/cgg-test_repos"))
ROOT = Path(__file__).resolve().parent.parent
BENCH = ROOT / "scripts/benchmark.sh"

SUMMARY = re.compile(
    r"(\d+) callables, (\d+) edges \((\d+) cross-file\), (\d+) unresolved"
)
DEAD = re.compile(
    r"(\d+) callable\(s\) marked unreferenced at high confidence, (\d+) withheld"
)


def ctags_langs() -> dict[str, tuple[str, str, str]]:
    """repo name -> (ctags language, kinds, src subdir) from benchmark.sh."""
    text = BENCH.read_text()
    m = re.search(r"REPOS=\(\s*\n(.*?)\n\)", text, re.DOTALL)
    out: dict[str, tuple[str, str, str]] = {}
    if not m:
        return out
    for line in m.group(1).splitlines():
        line = line.strip().strip('"')
        p = line.split("|")
        if len(p) >= 6 and p[4]:
            out[p[0]] = (p[4], p[5], p[3])
    return out


# Bounded like every other corpus script (see CLAUDE.md, "Corpus runs are
# time-bounded"). Each cgg invocation is capped per repo, and the sweep as
# a whole stops starting new repositories once the budget is spent; those
# are named in the output rather than silently left out.
REPO_TIMEOUT = float(os.environ.get("CGG_REPO_TIMEOUT", "300"))
TOTAL_BUDGET = float(os.environ.get("CGG_TOTAL_BUDGET", "3600"))
STARTED = time.monotonic()


def run(binary: Path, repo: Path, extra: list[str]) -> tuple[float, str]:
    tmp = Path(tempfile.mkdtemp(prefix="cgg-cmp-"))
    try:
        start = time.monotonic()
        proc = subprocess.run(
            [
                str(binary),
                str(repo),
                "-o",
                str(tmp / "g.mmd"),
                "--no-update-check",
                *extra,
            ],
            capture_output=True,
            text=True,
            timeout=REPO_TIMEOUT,
            check=False,
        )
        return (time.monotonic() - start) * 1000, proc.stderr
    except subprocess.TimeoutExpired:
        return float("nan"), ""
    finally:
        subprocess.run(["rm", "-rf", str(tmp)], capture_output=True, check=False)


def parse(stderr: str) -> dict:
    out = {"callables": 0, "edges": 0, "cross": 0, "unresolved": 0, "entries": 0}
    m = SUMMARY.search(stderr)
    if m:
        out.update(
            callables=int(m.group(1)),
            edges=int(m.group(2)),
            cross=int(m.group(3)),
            unresolved=int(m.group(4)),
        )
    e = re.search(r"framework entries: (\d+) node\(s\) minted", stderr)
    if e:
        out["entries"] = int(e.group(1))
    return out


def ctags_count(repo: Path, lang: str, kinds: str, sub: str) -> int:
    scan = repo / sub if sub and (repo / sub).is_dir() else repo
    try:
        p = subprocess.run(
            [
                "ctags",
                "-R",
                f"--languages={lang}",
                f"--kinds-{lang}={kinds}",
                "--exclude=test*",
                "--exclude=*_test*",
                "--exclude=spec",
                "--exclude=vendor",
                "--exclude=node_modules",
                "-f",
                "-",
                str(scan),
            ],
            capture_output=True,
            timeout=600,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return 0
    names = set()
    for line in p.stdout.decode(errors="replace").splitlines():
        f = line.split("\t")
        if not f or line.startswith("!"):
            continue
        n = f[0]
        if not n or "__anon" in n or n.isupper():
            continue
        names.add(n)
    return len(names)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("old_bin")
    ap.add_argument("new_bin")
    ap.add_argument("--out", default="")
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument(
        "--jobs",
        type=int,
        default=8,
        help="repos measured concurrently (1 for published numbers)",
    )
    ap.add_argument("--repos", default="", help="comma list of corpus dir names")
    ap.add_argument(
        "--release-as",
        default="",
        metavar="X.Y.Z",
        help="the version NEW_BIN is about to ship as: its records are also "
        "filed under cgg-X.Y.Z, where the next release's baseline looks",
    )
    corpus_guard.add_flag(ap)
    args = ap.parse_args()
    corpus_guard.require(args, bool(args.repos), "compare-release.py", "--repos a,b,c")

    old, new = Path(args.old_bin), Path(args.new_bin)
    for b in (old, new):
        if not b.exists():
            sys.exit(f"missing binary {b}")
    if old.read_bytes() == new.read_bytes():
        sys.exit("the two binaries are byte-identical — nothing to compare")

    old_ident, new_ident = binary_ident(old), binary_ident(new)
    # The new build is timed before its tag exists, so it is a dev build
    # keyed by sha. The next release reaches this version as an official
    # build keyed `cgg-X.Y.Z`; file the records there too, or that release
    # would time an unchanged version again. Reads stay by sha (exact), and
    # a re-run at the same version overwrites, so the last run before the
    # tag (the shipped build) is what the next release reads.
    alias = f"cgg-{args.release_as}" if args.release_as else ""
    if alias == new_ident:
        alias = ""
    print(f"old: {old_ident}  new: {new_ident}  cache: {CACHE}", flush=True)
    tags = ctags_langs()
    repos = sorted(d for d in CORPUS.iterdir() if d.is_dir())
    if args.repos:
        want = set(args.repos.split(","))
        repos = [d for d in repos if d.name in want]
    if args.limit:
        repos = repos[: args.limit]

    def measure(repo: Path) -> dict:
        name = repo.name
        if time.monotonic() - STARTED > TOTAL_BUDGET:
            print(f"  BUDGET EXHAUSTED — skipped {name}", file=sys.stderr, flush=True)
            return {"repo": name, "skipped": "budget"}
        state = repo_state(str(repo))

        def promote(rec: dict, alias: str) -> None:
            if alias and state and rec["ms"] == rec["ms"]:
                out = CACHE / alias / f"{name}-{state}.json"
                out.parent.mkdir(parents=True, exist_ok=True)
                out.write_text(
                    json.dumps({k: v for k, v in rec.items() if k != "cached"})
                )

        def side(binary: Path, ident: str, skipmin: bool, alias: str = "") -> dict:
            path = CACHE / ident / f"{name}-{state}.json" if state else None
            if path and not NO_CACHE and path.exists():
                rec = json.loads(path.read_text())
                if not skipmin or "skipmin" in rec:
                    promote(rec, alias)
                    rec["cached"] = True
                    return rec
            run(binary, repo, [])  # warm the page cache; discarded
            t1, s1 = run(binary, repo, [])
            t2, _ = run(binary, repo, [])
            _, d = run(binary, repo, ["--dead-code"])
            m = DEAD.search(d)
            rec = {
                "ms": min(t1, t2),
                "stats": parse(s1),
                "dead": (int(m.group(1)) + int(m.group(2))) if m else 0,
            }
            # `--skip-minified` on the new binary only: the flag does not
            # exist on every baseline, and the point is to watch what it
            # costs and saves relative to this same build's default. Untimed;
            # counts are deterministic.
            if skipmin:
                _, ds = run(binary, repo, ["--skip-minified"])
                rec["skipmin"] = parse(ds)
            if path and rec["ms"] == rec["ms"]:  # never cache a timeout (nan)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(json.dumps(rec))
            promote(rec, alias)
            return rec

        a = side(old, old_ident, False)
        b = side(new, new_ident, True, alias)
        row = {
            "repo": name,
            "old_ms": a["ms"],
            "new_ms": b["ms"],
            "old": a["stats"],
            "new": b["stats"],
            "old_dead": a["dead"],
            "new_dead": b["dead"],
            "new_skipmin": b["skipmin"],
            "old_cached": bool(a.get("cached")),
            "new_cached": bool(b.get("cached")),
        }
        if name in tags:
            lang, kinds, sub = tags[name]
            row["ctags"] = ctags_count(repo, lang, kinds, sub)
        return row

    # cgg itself only parallelises parse/extract, and measured 114-212%
    # CPU on a 64-core box — so running several repos at once uses
    # hardware that would otherwise sit idle. Timing is the MINIMUM of two
    # samples; a build measured under contention keeps that sample in the
    # cache, so keep `--jobs 1` for numbers being published.
    rows = []
    skipped: list[str] = []
    done = 0
    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        for row in pool.map(measure, repos):
            done += 1
            if "skipped" in row:
                skipped.append(row["repo"])
                print(
                    f"[{done}/{len(repos)}] {row['repo']:<28} SKIPPED ({row['skipped']})",
                    flush=True,
                )
                continue
            ga, gb = row["old"], row["new"]
            rows.append(row)
            print(
                f"[{done}/{len(repos)}] {row['repo']:<28} "
                f"{row['old_ms']:>8.0f} -> {row['new_ms']:>8.0f} ms  "
                f"nodes {ga['callables']:>6}->{gb['callables']:<6} "
                f"edges {ga['edges']:>6}->{gb['edges']:<6} "
                f"entry {ga['entries']:>5}->{gb['entries']:<5}",
                flush=True,
            )

    if args.out:
        Path(args.out).write_text(json.dumps(rows, indent=1))
    print(
        f"\ndone: {len(rows)} repos "
        f"(old from cache: {sum(r['old_cached'] for r in rows)}, "
        f"new from cache: {sum(r['new_cached'] for r in rows)})",
        flush=True,
    )
    if skipped:
        # Named, never averaged in: a repo past the budget is excluded.
        print(
            f"NOT MEASURED (budget {TOTAL_BUDGET:.0f}s): {len(skipped)} — {', '.join(skipped)}",
            flush=True,
        )

    # --- what `--skip-minified` did on THIS build ----------------------
    #
    # Tracked every release because the flag is the one switch that
    # removes real, parseable source from the default graph. Two numbers
    # matter and they pull against each other: how much it drops, and how
    # many repositories it touches at all. A sudden jump in either means
    # the heuristic widened — most likely the average-line-length probe
    # catching hand-written source — and that is a correctness question,
    # not a performance one.
    #
    # Callables are the honest denominator here. Edges are reported too but
    # read less cleanly: the whole-graph count falls simply because skipped
    # files take their own edges with them. The subtler effect is confined
    # to the files that SURVIVE, where dropping a file also drops fan-out
    # candidates, so a call site that previously exceeded `--fanout-cap`
    # and emitted nothing can fall under the cap and resolve — measured at
    # 0.8.4, app-wordpress gains 55 edges among surviving files while its
    # whole-graph total still falls. The `gained` line below is whole-graph
    # and so will not show that; it is here to catch the louder case where
    # skipping files somehow grows the graph outright.
    touched = [
        r for r in rows if r["new_skipmin"]["callables"] != r["new"]["callables"]
    ]
    cal = sum(r["new"]["callables"] for r in rows)
    cal_s = sum(r["new_skipmin"]["callables"] for r in rows)
    edg = sum(r["new"]["edges"] for r in rows)
    edg_s = sum(r["new_skipmin"]["edges"] for r in rows)
    print("\n--skip-minified, new build against its own default:")
    print(f"  repos affected : {len(touched)} of {len(rows)}")
    if cal:
        print(
            f"  callables      : {cal:,} -> {cal_s:,} ({(cal_s - cal) / cal * 100:+.1f}%)"
        )
    if edg:
        print(
            f"  edges          : {edg:,} -> {edg_s:,} ({(edg_s - edg) / edg * 100:+.1f}%)"
        )
    gained = [r["repo"] for r in rows if r["new_skipmin"]["edges"] > r["new"]["edges"]]
    if gained:
        print(f"  repos where the skip ADDED edges: {len(gained)} {gained[:6]}")
    for r in sorted(
        touched, key=lambda r: r["new_skipmin"]["callables"] - r["new"]["callables"]
    )[:8]:
        d = r["new_skipmin"]["callables"] - r["new"]["callables"]
        print(f"     {r['repo']:<28} callables {d:+,}")


if __name__ == "__main__":
    main()
