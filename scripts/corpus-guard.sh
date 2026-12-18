# shellcheck shell=bash
# Refuse a full-corpus scan unless the caller says it is the release's.
# Source this file, then call
#
#   corpus_guard "$0" "<how to name repos>" "$SELECTED" "$FULL"
#
# where SELECTED is 1 when the caller named its repos and FULL is 1 when
# it passed --full-corpus-release-scan. See scripts/corpus_guard.py for
# the rule; the message is the same.

CORPUS_GUARD_FLAG="--full-corpus-release-scan"

corpus_guard() {
    local script="$1" how="$2" selected="${3:-0}" full="${4:-0}"
    if [ "$selected" = 1 ] || [ "$full" = 1 ]; then
        return 0
    fi
    cat >&2 <<EOF
$(basename "$script"): refusing to scan the full corpus without $CORPUS_GUARD_FLAG.

A full-corpus scan runs only at release time: scripts/release.sh passes
$CORPUS_GUARD_FLAG. Anywhere else, name the repos to scan one by one
($how). When testing a cgg change, choose every corpus repo whose source
reaches the changed code path (its languages, or the APIs and forms it
changed), and nothing beyond them.
EOF
    exit 2
}
