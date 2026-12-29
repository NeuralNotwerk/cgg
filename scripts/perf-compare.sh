#!/usr/bin/env bash
#
# scripts/perf-compare.sh — this build's latency against a released
# version's CACHED timings, for the CHANGELOG's `### Performance` section.
#
# IT NEVER BUILDS OR RUNS AN OLD VERSION OF CGG. The old timings are the
# ones that version's own release left in target/ab-cache/compare. Only the
# new build is timed, once per repo state: a rerun reads the cache too.
# There is no side-by-side mode, on a busy machine either: say the machine
# was busy, and re-run only the new build later if a jump is huge.
#
# Usage:
#   CGG_PERF_REPOS=a,b scripts/perf-compare.sh [OLD_VERSION] [options]
#     OLD_VERSION     a released version (default: the newest v* tag that is
#                     not the version being built)
#     --bin PATH      the new build (default: build target/release/cgg)
#     anything else is passed to scripts/compare-release.py
#
#   CGG_BENCH_DIR     corpus location (default /storage/cgg-test_repos)
#   CGG_PERF_REPOS    comma list of corpus repos to time. Without it the
#                     whole corpus is timed, which needs
#                     --full-corpus-release-scan (scripts/release.sh only).
#   CGG_REPO_TIMEOUT, CGG_TOTAL_BUDGET   bounds, see compare-release.py

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

OLD=""
BIN=""
PASS=()
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) sed -n '3,25p' "$0"; exit 0 ;;
        --bin) BIN="${2:?--bin needs a path}"; shift 2 ;;
        --out|--release-as|--jobs|--limit|--repos) PASS+=("$1" "${2:?$1 needs a value}"); shift 2 ;;
        -*) PASS+=("$1"); shift ;;
        *)
            [ -z "$OLD" ] || { echo "error: unexpected argument $1" >&2; exit 2; }
            OLD="$1"; shift ;;
    esac
done
[ -n "${CGG_PERF_REPOS:-}" ] && PASS+=(--repos "$CGG_PERF_REPOS")

if [ -z "$OLD" ]; then
    now="v$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
    OLD="$(git tag --list 'v*' --sort=-v:refname | grep -vxF "$now" | head -1)"
    [ -n "$OLD" ] || { echo "error: no v* tag; name the released version" >&2; exit 1; }
fi

# Without --bin the guard runs first: a refused scan should not cost a build.
if [ -z "$BIN" ]; then
    # shellcheck source=corpus-guard.sh
    . "$ROOT/scripts/corpus-guard.sh"
    full=0; named=0
    for a in "${PASS[@]+"${PASS[@]}"}"; do
        [ "$a" = "$CORPUS_GUARD_FLAG" ] && full=1
        [ "$a" = "--repos" ] && named=1
    done
    corpus_guard "$0" "CGG_PERF_REPOS=a,b,c" "$named" "$full"
    cargo build --release -p cgg --quiet
    BIN="$ROOT/target/release/cgg"
fi

exec python3 scripts/compare-release.py "$OLD" "$BIN" --jobs 1 "${PASS[@]+"${PASS[@]}"}"
