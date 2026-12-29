#!/usr/bin/env python3
"""Did a change make an opt-in flag slower by doing more, or by accident?

    python3 scripts/flag-cost-diff.py OLD.json NEW.json [--top 15]

OLD and NEW are two `scripts/flag-cost.py` results (target/flag-cost/*.json)
for the same flags, each saved when its build was the current one: an old
version of cgg is never run to make OLD. Each repo carries three
numbers per binary: `base_ms` (flag off), `flag_ms` (flag on) and the size
of what the flag produced (`report_bytes`, `sites`, `libraries`).

A slower flag is acceptable when the time pays for output. This splits the
change in what the flag costs into the two kinds:

* **control** — `base_ms` with the flag off. Both binaries do the same
  work there unless the change touched the default path, so its spread is
  the measurement noise, and a shifted total is a default-path cost that
  must be explained on its own.
* **overhead** — `flag_ms - base_ms`, per binary. Its change is what the
  change cost the flag.
* **output** — `report_bytes` (and `sites`). A repo whose overhead grew
  while its report grew is doing more work ("expected"); one whose overhead
  grew while its report did not is the kind to chase ("unexplained").

A repo counts as slower only above its noise band (the same bands as
the corpus-wide perf rule: under 5 s, 50%; under 30 s, 20%; under 60 s,
10%; above, 10%; never under 1 s absolute). Totals and medians are over
every repo both runs measured; nothing is picked by hand. Judge the
corpus-wide rows first: the unexplained share of the overhead change,
and whether it is spread across languages or confined to one.
"""

from __future__ import annotations

import argparse
import collections
import json
import statistics
import sys
from pathlib import Path


def band(base_ms: float) -> float:
    pct = 0.5 if base_ms < 5000 else 0.2 if base_ms < 30000 else 0.1
    return max(pct * base_ms, 1000.0)


def load(path: str) -> tuple[dict, dict]:
    d = json.loads(Path(path).read_text())
    return {(r["table"], r["repo"]): r for r in d["results"]}, d


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("old")
    ap.add_argument("new")
    ap.add_argument("--top", type=int, default=15)
    a = ap.parse_args()
    old, od = load(a.old)
    new, nd = load(a.new)
    if od.get("flags") != nd.get("flags"):
        print(f"flags differ: {od.get('flags')} vs {nd.get('flags')}", file=sys.stderr)
        return 2
    keys = sorted(old.keys() & new.keys())
    only = sorted(old.keys() ^ new.keys())

    rows = []
    for k in keys:
        o, n = old[k], new[k]
        oo = o["flag_ms"] - o["base_ms"]
        no = n["flag_ms"] - n["base_ms"]
        rows.append(
            {
                "repo": f"{k[0]}:{k[1]}",
                "lang": n.get("dominant_language", "?"),
                "base_old": o["base_ms"],
                "base_new": n["base_ms"],
                "ov_old": oo,
                "ov_new": no,
                "d_ov": no - oo,
                "d_bytes": n["report_bytes"] - o["report_bytes"],
                "d_sites": n["sites"] - o["sites"],
                "bytes_old": o["report_bytes"],
                "slower": (no - oo) > band(o["flag_ms"]),
            }
        )
    if not rows:
        print("no repo in both runs", file=sys.stderr)
        return 2

    def s(xs):
        return sum(xs) / 1000.0

    base_d = [r["base_new"] - r["base_old"] for r in rows]
    base_pct = [
        100 * (r["base_new"] - r["base_old"]) / r["base_old"]
        for r in rows
        if r["base_old"]
    ]
    print(f"## {od.get('flags')}: {Path(a.old).name} → {Path(a.new).name}\n")
    print(f"{len(rows)} repos in both runs; {len(only)} in one only (excluded).\n")
    print("### Control (flag off: same work in both binaries)\n")
    print(
        f"- total {s(r['base_old'] for r in rows):.1f} s → {s(r['base_new'] for r in rows):.1f} s "
        f"({100 * sum(base_d) / sum(r['base_old'] for r in rows):+.1f}%), "
        f"median per repo {statistics.median(base_pct):+.1f}%, "
        f"median |Δ| {statistics.median(abs(x) for x in base_pct):.1f}% (the noise floor)"
    )

    grew = [r for r in rows if r["d_bytes"] > 0]
    same = [r for r in rows if r["d_bytes"] == 0]
    shrank = [r for r in rows if r["d_bytes"] < 0]
    tot_ov_old = s(r["ov_old"] for r in rows)
    tot_ov_new = s(r["ov_new"] for r in rows)
    print("\n### Flag overhead (flag on minus flag off)\n")
    print(
        f"- total {tot_ov_old:.1f} s → {tot_ov_new:.1f} s ({tot_ov_new - tot_ov_old:+.1f} s), "
        f"median per-repo change {statistics.median(r['d_ov'] for r in rows) / 1000:+.2f} s"
    )
    print(
        f"- report bytes {sum(r['bytes_old'] for r in rows):,} → "
        f"{sum(r['bytes_old'] + r['d_bytes'] for r in rows):,}; "
        f"sites {sum(r['d_sites'] for r in rows):+,}\n"
    )
    print("| output | repos | Δ overhead s | slower than band |")
    print("|---|---:|---:|---:|")
    for name, grp in (
        ("report grew (more work)", grew),
        ("report unchanged", same),
        ("report shrank", shrank),
    ):
        print(
            f"| {name} | {len(grp)} | {s(r['d_ov'] for r in grp):+.1f} | "
            f"{sum(r['slower'] for r in grp)} |"
        )

    by = collections.defaultdict(list)
    for r in rows:
        by[r["lang"]].append(r)
    print("\n### By dominant language\n")
    print(
        "| language | repos | Δ overhead s | of it, report unchanged | slower (unchanged report) |"
    )
    print("|---|---:|---:|---:|---:|")
    for lang, grp in sorted(by.items(), key=lambda kv: -sum(r["d_ov"] for r in kv[1])):
        un = [r for r in grp if r["d_bytes"] == 0]
        print(
            f"| {lang} | {len(grp)} | {s(r['d_ov'] for r in grp):+.1f} | "
            f"{s(r['d_ov'] for r in un):+.1f} | {sum(r['slower'] for r in un)} |"
        )

    print(f"\n### Slower than band, report unchanged (unexplained; top {a.top})\n")
    un = sorted(
        (r for r in rows if r["slower"] and r["d_bytes"] == 0), key=lambda r: -r["d_ov"]
    )
    if not un:
        print("none")
    for r in un[: a.top]:
        print(
            f"- {r['repo']} ({r['lang']}): overhead {r['ov_old'] / 1000:.1f} → "
            f"{r['ov_new'] / 1000:.1f} s; control {r['base_old'] / 1000:.1f} → {r['base_new'] / 1000:.1f} s"
        )
    print(f"\n### Slower than band, report grew (more work; top {a.top})\n")
    mw = sorted(
        (r for r in rows if r["slower"] and r["d_bytes"] > 0), key=lambda r: -r["d_ov"]
    )
    if not mw:
        print("none")
    for r in mw[: a.top]:
        print(
            f"- {r['repo']} ({r['lang']}): overhead {r['ov_old'] / 1000:.1f} → "
            f"{r['ov_new'] / 1000:.1f} s, report {r['d_bytes']:+,} bytes, sites {r['d_sites']:+,}"
        )
    if only:
        print(f"\nIn one run only: {', '.join(f'{t}:{n}' for t, n in only)}")
    for name, d in (("old", od), ("new", nd)):
        if d.get("timeouts"):
            print(f"\nTimed out ({name}): {', '.join(d['timeouts'])}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
