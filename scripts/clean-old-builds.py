#!/usr/bin/env python3
"""Delete old compiled versions of cgg from the target folders.

`scripts/release.sh` runs this before it builds, and
`scripts/upgrade-local.sh` runs it after the release. Old means compiled
before the commit that is checked out. It covers this checkout's `target/`
and, from a worktree, the main checkout's `target/` too.

Deleted: cgg's own programs, test programs, libraries, Python and Node
modules, wheels, and their incremental caches. A file must have the name AND
the content of a compiled file. Kept: compiled dependencies, reports, and the
cached results in `target/ab-cache`, which are what a new version is compared
with (an old version is never run). A build directory cargo is using is
skipped.

Usage: clean-old-builds.py [--dry-run]
"""

import argparse
import fcntl
import os
import re
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Cached results, and the Windows VM's shared folder.
KEEP_DIRS = {"ab-cache", "windows-parity", ".git", "node_modules"}
# `integration-<hash>` is the test program of cgg and cgg-taint-trace.
NAME = re.compile(r"(lib|_)?cgg([-_.].*)?$|integration-[0-9a-f]{16}$")
# ELF, static library/rlib, rmeta, Windows, Mach-O (thin, universal), wheel.
MAGIC = (b"\x7fELF", b"!<ar", b"rust", b"MZ", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe")


def git(*args: str) -> str:
    return subprocess.check_output(["git", "-C", str(ROOT), *args], text=True).strip()


def compiled(path: str) -> bool:
    with open(path, "rb") as f:
        head = f.read(4)
    return head.startswith(MAGIC) or (path.endswith(".whl") and head[:2] == b"PK")


def in_use(profile_dir: str) -> bool:
    """Whether cargo holds the lock of this build directory."""
    try:
        with open(os.path.join(profile_dir, ".cargo-lock")) as f:
            fcntl.flock(f, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    except OSError:
        pass
    return False


def old_builds(target: Path, before: float):
    """(path, bytes) of every old compiled file and incremental cache."""
    for top, dirs, files in os.walk(target):
        if ".cargo-lock" in files and in_use(top):
            print(f"  skipped {top}: cargo is using it")
            dirs[:] = []
            continue
        dirs[:] = [d for d in dirs if d not in KEEP_DIRS]
        if os.path.basename(top) == "incremental":
            for d in [d for d in dirs if NAME.match(d)]:
                path = os.path.join(top, d)
                if os.stat(path).st_mtime < before:
                    yield (
                        path,
                        sum(
                            os.lstat(os.path.join(t, f)).st_size
                            for t, _, fs in os.walk(path)
                            for f in fs
                        ),
                    )
            dirs[:] = []
            continue
        for f in files:
            path = os.path.join(top, f)
            if not NAME.match(f) or os.path.islink(path):
                continue
            st = os.stat(path)
            if st.st_mtime < before and compiled(path):
                # A hard link's bytes are freed with its last name.
                yield path, st.st_size // st.st_nlink


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--dry-run", action="store_true", help="list, delete nothing")
    args = ap.parse_args()

    before = float(git("log", "-1", "--format=%ct"))
    common = git("rev-parse", "--path-format=absolute", "--git-common-dir")
    targets = {(ROOT / "target").resolve(), (Path(common).parent / "target").resolve()}
    for target in sorted(t for t in targets if t.is_dir()):
        found = list(old_builds(target, before))
        for path, size in found:
            if args.dry_run:
                print(f"  {size / 1e6:8.1f} MB  {path}")
            elif os.path.isdir(path):
                shutil.rmtree(path)
            else:
                os.remove(path)
        verb = "would delete" if args.dry_run else "deleted"
        total = sum(size for _, size in found) / 1e9
        print(
            f"[clean-old-builds] {verb} {len(found)} old cgg builds, {total:.1f} GB, in {target}"
        )


if __name__ == "__main__":
    main()
