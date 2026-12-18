"""Refuse a full-corpus scan unless the caller says it is the release's.

The whole benchmark corpus (~500 repos) is scanned once per release, by
`scripts/release.sh`. Development and agent testing scan only the repos
that exercise the code a change touched, named one by one. A script that
would scan the whole corpus therefore needs `--full-corpus-release-scan`.
Without it the script exits before doing any work and says why.

Shell scripts use the same rule through `scripts/corpus-guard.sh`.
"""

from __future__ import annotations

import argparse
import sys

FLAG = "--full-corpus-release-scan"

MESSAGE = """\
{script}: refusing to scan the full corpus without {flag}.

A full-corpus scan runs only at release time: scripts/release.sh passes
{flag}. Anywhere else, name the repos to scan one by one
({how}). When testing a cgg change, choose every corpus repo whose source
reaches the changed code path (its languages, or the APIs and forms it
changed), and nothing beyond them.
"""


def add_flag(ap: argparse.ArgumentParser) -> None:
    """Add `--full-corpus-release-scan` to a script's arguments."""
    ap.add_argument(
        FLAG,
        dest="full_corpus_release_scan",
        action="store_true",
        help="scan the whole corpus. Only scripts/release.sh passes this; "
        "anything else names its repos one by one",
    )


def require(args: argparse.Namespace, selected: bool, script: str, how: str) -> None:
    """Exit with status 2 if this run would scan the full corpus unasked.

    `selected` is true when the caller named its repos explicitly; `how`
    is the option that names them (`--repos a,b,c`).
    """
    if selected or getattr(args, "full_corpus_release_scan", False):
        return
    sys.stderr.write(MESSAGE.format(script=script, flag=FLAG, how=how))
    sys.exit(2)
