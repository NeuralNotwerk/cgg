# Publishing cgg

What exists, what it takes to ship it, and what you personally have to do
because it needs an account only you can own.

Everything below was checked against the live registries and the workflow.
Where a claim is about the world rather than the repo, the command that
proves it is printed next to it.

Only four channels exist: crates.io, PyPI, npm and GitHub Releases. See
[What this project does not publish](#what-this-project-does-not-publish).

| Target | Artifact | Status | Blocked on |
| --- | --- | --- | --- |
| crates.io | 7 Rust crates | **published** | nothing |
| PyPI | `cgg-callgraphgenerator` wheel + sdist | **published** | nothing |
| GitHub Releases (source) | auto tarballs | shipping (39 `v*` tags) | nothing |
| GitHub Releases (binaries) | CLI + `libcgg` + `cgg.h` | **published** | nothing |
| npm | `cgg-callgraphgenerator` + 5 platform packages | **published** | nothing |

All four ship from one `v*` tag. crates.io ships from the same tag but in
its own job, which runs **only after the other three have succeeded**.

That ordering is not stylistic. A crates.io version can never be
re-uploaded — only yanked — while every other channel here is
recoverable: PyPI takes `skip-existing`, npm can be re-run, a GitHub
release can be recreated. So the recoverable channels prove themselves
first, and the one irreversible act happens last. If the wheels, the npm
packages or the release binaries fail, no crate is uploaded and the
version number is still free.

`scripts/publish-crates.sh` remains the way to do it by hand, and is what
the job runs. Run it locally if the job is disabled or the token is
missing.

```bash
git tag --list 'v*'                                    # newest: v0.17.0
gh api repos/NeuralNotwerk/cgg/releases --paginate \
  -q '.[] | "\(.tag_name) assets=\(.assets | length)"' # v0.8.2 onward: 4;
                                                       # v0.6.4-v0.8.1: 3;
                                                       # older: 0
```

The asset split is the history, not a bug: the release matrix landed in
`dbf2612`, after v0.6.1, so every tag before v0.6.4 predates it, and the
linux-aarch64 archive joined at v0.8.2.

---

## 0aa. Provisioning a machine: `scripts/setup-release-host.sh`

Releases and full testing run from a dedicated host, because
`scripts/release.sh` gates on things a laptop does not have: the ~500-repo
benchmark corpus (`$CGG_BENCH_DIR`, default `/storage/cgg-test_repos`)
behind the corpus comparison and the framework-coverage table, plus `uv` and
`node` for the `cgg-py` and `cgg-node` suites that `cargo test` does not
run at all.

```bash
scripts/setup-release-host.sh              # check only, changes nothing
scripts/setup-release-host.sh --install    # install what needs no root
scripts/setup-release-host.sh --corpus     # also clone the corpus (many GB)
```

It contains no secrets. It reports which publish credentials are present
and where each goes, and never reads, prints or transmits a value —
provisioning a host and authorising it to publish are separate acts.

Read the **optional gates** section carefully. Those gates *skip* when
their tool is missing rather than failing, so a host without them
produces a **greener** release than one with them. The script therefore
also reports a tool that is installed but not on `PATH`, which is the
form this actually takes in practice.

## 0a. Before any of it: `scripts/security-check.sh`

```bash
scripts/security-check.sh          # everything, including git history
scripts/security-check.sh --quick  # skip the history sweep
```

`release.sh` answers *is this correct?*. This answers *is it safe to make
public?* — a different question, and it has to come first, because
publishing is irreversible and a leaked credential stays leaked after you
yank the release.

Eight checks: trufflehog over the working tree **and** git history; a
direct byte-search for this machine's actual tokens in both; no
credential-shaped files in the repo; `.env` is gitignored; `cargo-deny`
advisories/licences/bans/sources and `npm audit`; no workflow step that
could print a secret; what `cargo package` and `npm pack` would actually
ship; and the permissions on your local token files.

Two things it took a wrong answer to learn, both now baked in:

* **`--results=verified,unknown` is not enough.** trufflehog only marks a
  finding `verified` when it can authenticate against the live API, so a
  real credential that has since been rotated reports as `unverified`.
  Tested against three randomly generated AWS / GitHub / npm
  credentials: that filter finds **zero** of them. The script uses
  `verified,unknown,unverified`.
* **The `Lob` detector is excluded**, narrowly and on purpose. It matches
  `test_<alnum>`, which is every pytest function name in
  `crates/cgg-py/tests`, and Lob's test endpoint accepts any such string
  — so twelve function names get reported as *verified secrets*. If a Lob
  dependency is ever added, drop the exclusion.

---

## 0. Then: `scripts/release.sh`

```bash
scripts/release.sh --purpose "what this release is for"
```

Runs every gate this project has, in order — outstanding work
(`scripts/unmerged-inventory.sh`), build, test, clippy, fmt, docs-check,
detect-prefixes, determinism, Windows parity (`scripts/windows-parity.sh`;
`--skip-windows` opts out), cargo-deny and ruff when installed,
markdownlint, the Python and Node modules with their smoke tests, and
packaging exactly as each registry receives it (`cargo package
--workspace`, `npm pack`, sdist + `twine check`) — then measures against
the previous release's cached results (`scripts/perf-compare.sh`; the old
version is never built or run), then
drafts the CHANGELOG from the measured numbers. **It never commits,
tags or pushes.** It prints the commands and stops.

`--quick` for gates only, `--skip-ai` to measure without generating prose,
`--skip-perf` to skip the corpus comparison. Version numbers come from
`Cargo.toml` unless you pass `--version`.

Published performance numbers are taken at `--jobs 1`. Do not put a number
in the CHANGELOG that this script did not produce.

---

## 1. crates.io — published

The six pipeline crates have been live since 0.13.3 and `cgg-taint-trace`
since 0.16.0; all seven are at 0.17.0.

```bash
# crates.io rejects curl's default User-Agent; -A is not optional here.
for c in cgg cgg-core cgg-walk cgg-format cgg-lang cgg-resolve cgg-taint-trace; do
  curl -s -A cgg-release-check "https://crates.io/api/v1/crates/$c" \
    | jq -r --arg c "$c" '"\($c) \(.crate.max_version)"'
done
```

```bash
scripts/publish-crates.sh --dry-run   # packages everything, uploads nothing
scripts/publish-crates.sh             # asks you to type the version
```

Prerequisites, for the record:

1. A **verified email** on the account. Without it every upload is
   rejected with `400 A verified email address is required` — nothing is
   consumed, but nothing publishes either.
2. A token from <https://crates.io/settings/tokens>, then
   `cargo login < /path/to/token`.

### Two things that bit on the first release

**New-crate rate limiting.** crates.io allows a burst of new crates and
then roughly one per ten minutes. A six-crate workspace hits it — ours
failed on the sixth and most important one with `429 Too Many Requests`,
after the other five had published. The version is not consumed by a
failed upload, so the fix is to wait and retry that crate alone.
`publish_with_retry` in the script now greps for `429 Too Many Requests`,
parses the retry time out of the message and sleeps until it. Publishing a
new *version* of an existing crate is not limited, so this is a
first-release problem only.

**Order is not optional.** Each crate must be on crates.io before anything
depending on it can even be packaged, and the sparse index is a CDN, so
`wait_for_index` polls `https://index.crates.io/…` for the exact version
before continuing.

The fixed order, from `CRATES=(…)` in the script:

```text
cgg-core → cgg-walk → cgg-format → cgg-lang → cgg-resolve → cgg → cgg-taint-trace
```

`cgg-py`, `cgg-ffi` and `cgg-node` are `publish = false`: the artifact
anyone wants from those is a wheel, a shared library and an npm package,
not a crate.

> **Publishing is forever.** A version can be yanked but never deleted,
> and the name is claimed permanently. Dry run first.

The `crates` job in `.github/workflows/release.yml` publishes this, gated
on `needs: publish` so it cannot run unless PyPI, npm and the GitHub
release all succeeded.

It needs a **`CARGO_REGISTRY_TOKEN`** repository secret (Settings >
Secrets and variables > Actions). A `preflight` job asserts that secret
and the other two exist *before* anything publishes — a credential that
is knowable up front should not surface as a failure after three of four
registries have already shipped.

The script is still the manual path and is unchanged for human use — it
asks you to type the version. `--yes` skips that prompt and exists for
CI, which has no tty.

Because a version can never be re-uploaded, the script is **resumable**:
`already uploaded` counts as success, so a run that dies after three of
six crates can be re-run to finish the rest instead of stranding the
workspace half-published against a spent version number.

---

## 2. PyPI — published (all five wheel platforms)

Live: <https://pypi.org/project/cgg-callgraphgenerator/>

```bash
pip install cgg-callgraphgenerator
```

Every release since 0.13.3 carries the full set the matrix builds — five abi3 wheels
(`manylinux_2_17_x86_64`, `manylinux_2_28_aarch64`, `macosx_10_12_x86_64`,
`macosx_11_0_arm64`, `win_amd64`) plus an sdist. Earlier releases are
thinner: 0.6.2 and 0.6.3 went up by hand and carry one Linux wheel and no
sdist, which is why `pip install` failed on macOS and Windows until 0.6.4
tagged and let CI upload everything.

```bash
curl -s https://pypi.org/pypi/cgg-callgraphgenerator/json \
  | jq '.releases | map_values(map(.filename))'
```

`abi3-py39` means **one wheel per platform covers every CPython ≥ 3.9**, so
the matrix is platforms, not platform × Python version — five wheels in
`release.yml`, not thirty-five.

### The name

**Distribution `cgg-callgraphgenerator`, import `cgg`.** PyPI's `cgg` is an
unrelated GGUF tool, so the short name was never available. npm's `cgg` is
taken too — a ChampionGG API wrapper, five versions, untouched since 2022 —
which is why the Node package carries the same long name.

```bash
curl -s https://registry.npmjs.org/cgg | jq '{name, description}'
```

The PyPI package also ships a top-level `cgg` module, so the import names
collide. We took the collision knowingly: `import cgg` matches the CLI, the
crate and every example, and Python separates distribution from import name
routinely. The cost is that **the two packages must not share an
environment** — both write to `site-packages/cgg/` and pip will not stop
you. Documented in the README and the module README.

`cgg-callgraphgen` is also free if the shorter form is ever preferred; only
`[project].name` changes.

### Building a wheel PyPI will accept

**PyPI rejects plain `linux_x86_64` wheels.** Only `manylinux`-tagged ones
are accepted, and a wheel built on a modern box links a glibc newer than
most users have. Build in maturin's container instead:

```bash
docker run --rm -v "$PWD:/io" -w /io \
  -e CARGO_HOME=/io/target/manylinux-cargo \
  -e CARGO_TARGET_DIR=/io/target/manylinux \
  ghcr.io/pyo3/maturin build --release \
  -m crates/cgg-py/Cargo.toml --out /io/dist
```

Run it as **root** (the default). Passing `--user` fails with
`Permission denied` starting `cargo metadata`, because the toolchain in the
image is root-owned. Chown the outputs back afterwards:

```bash
docker run --rm -v "$PWD:/io" --entrypoint chown ghcr.io/pyo3/maturin \
  -R "$(id -u):$(id -g)" /io/dist /io/target/manylinux /io/target/manylinux-cargo
```

`scripts/publish-python.sh` wraps both steps, asserts the wheel is
manylinux-tagged, checks the wheel's embedded description still matches
`README.md` on disk — 0.6.1 shipped a stale one telling everyone to
`pip install cgg`, the wrong project, and PyPI metadata cannot be edited
after upload — then installs it into a venv, runs pytest and twine.

### Upload

```bash
scripts/publish-python.sh --check    # build + twine check, no upload
scripts/publish-python.sh            # uploads, asks you to confirm
```

Needs a token at <https://pypi.org/manage/account/token/> in
`~/.pypi.token` (or `$PYPI_TOKEN_FILE`). Scope it to the project after the
first upload; the first one needs an account-wide token because the project
does not exist yet.

**Size.** The published 0.6.5 wheel is **10.1 MB** compressed and unpacks to
**104 MB**, essentially all of it `cgg/_cgg.abi3.so` at 103.9 MB. PyPI's
limit applies to the uploaded file, which is the 10.1 MB one, and the
default cap is 100 MiB — so there is an order of magnitude of headroom, but
the grammars (50 languages now) are what fill it. Add more carefully.

---

## 2b. Releasing from a tag (CI)

`.github/workflows/release.yml` triggers on `push` of a `v*` tag and on
`workflow_dispatch`. Eight jobs:

| Job | Matrix | Produces |
| --- | --- | --- |
| `wheels` | linux x86_64/aarch64, macOS x86_64/arm64, windows x64 | 5 abi3 wheels, smoke-tested by importing and analysing |
| `sdist` | — | source distribution |
| `node` | linux x64/arm64-gnu, darwin x64/arm64, win32 x64-msvc | 5 `.node` binaries, smoke-tested by `require()` + analyse |
| `binaries` | linux x86_64/aarch64, macOS arm64, windows x64 | `cgg` + `cgg-taint-trace` + `libcgg`/`cgg.dll` + `cgg.h` + licences, one tar.gz per platform |
| `preflight` | — | fails unless all three publish secrets exist |
| `package-verify` | — | `cargo package --workspace` (verified) of every publishable crate |
| `publish` | needs the six above | GitHub release assets, PyPI upload, npm publish |
| `crates` | needs `publish` | `scripts/publish-crates.sh --yes`, then reads each crate back from crates.io |

`NPM_TOKEN`, `PYPI_API_TOKEN` and `CARGO_REGISTRY_TOKEN` exist as
repository secrets and the `release` environment exists, so a tag
publishes without anyone holding a token locally. The environment
currently has **no protection rules** — add an approval gate in repo
settings if you want one; the `publish` and `crates` jobs already target
it.

```bash
gh api repos/NeuralNotwerk/cgg/actions/secrets -q '.secrets[].name'
gh api repos/NeuralNotwerk/cgg/environments \
  -q '.environments[] | "\(.name) rules=\(.protection_rules|length)"'
```

```bash
git tag -a vX.Y.Z -m "…" && git push origin vX.Y.Z
```

`workflow_dispatch` runs the identical matrix and publishes **nothing** —
the publish job is `if: startsWith(github.ref, 'refs/tags/v')`. Dispatch
first; a tag is the expensive way to discover a typo. Run 31554017653 is
the reference green dispatch: all 14 build jobs succeeded in about five
minutes and `publish` was skipped, exactly as designed.

**A dispatch can also hang rather than fail.** Four of them stalled
indefinitely on `wheel (macos-x86_64)` and `node (darwin-x64)` waiting for
macOS runners that never got allocated, and GitHub expired them at the 24h
limit with every other job already green. If a run sits in `queued` for
hours, that is what it is — cancel it and re-dispatch rather than waiting.
The v0.6.5 tag run hit the same matrix and finished in 8 minutes, so it is
capacity, not configuration.

```bash
gh run list --workflow=release.yml -L 1
gh run view 31554017653 --json jobs -q '.jobs[] | "\(.name) \(.conclusion)"'
```

Two things to know about the tag path:

* **crates.io goes last.** The `crates` job publishes it only after
  `publish` succeeds; if that job is skipped or fails, run
  `scripts/publish-crates.sh` by hand. See §1.
* **Re-running a tag.** PyPI's step sets `skip-existing: true`, so an
  already-uploaded file is skipped rather than failing. npm has no
  equivalent: a version already on the registry makes the npm step fail.
  Do not publish a version locally and then tag it.

The PyPI step still passes `password: ${{ secrets.PYPI_API_TOKEN }}`.
Trusted publishing would remove the token entirely — configure the
publisher at
<https://pypi.org/manage/project/cgg-callgraphgenerator/settings/publishing/>
(owner `NeuralNotwerk`, repo `cgg`, workflow `release.yml`, environment
`release`) and delete that line.

---

## 3. Prebuilt binaries on GitHub Releases — published

The `binaries` job builds the CLI and the C ABI for linux-x86_64,
linux-aarch64, macos-arm64 and windows-x64, packs each with `cgg.h`,
`README.md` and both licences into `cgg-<tag>-<platform>.tar.gz`, and
`publish` attaches them with `softprops/action-gh-release`. Releases before
v0.6.4 have no assets, because they predate that workflow.

Note the current archive naming is one tar.gz per platform containing both
the CLI and `libcgg` — not the separate `cgg-…`/`libcgg-…` archives an
earlier draft of this document proposed. If you want them split, change the
`Package` step; nothing downstream depends on the current shape yet.

Attached binaries are also what a Homebrew tap or a Scoop manifest would
point at; none is maintained in this repo.

---

## 4. npm — published

`cgg-callgraphgenerator` plus five platform packages
(`-linux-x64-gnu`, `-linux-arm64-gnu`, `-darwin-x64`, `-darwin-arm64`,
`-win32-x64-msvc`), listed as `optionalDependencies` so npm installs only
the one matching the host. Verified from a bare container: `npm install`
pulls **two** packages and nothing else.

```bash
cd crates/cgg-node
npx --yes --package=@napi-rs/cli@3.8.5 -- napi build --platform --release
node --test tests/*.test.js     # includes parity against target/release/cgg
```

### The token has to be able to CREATE packages

Two different 403s stand between a fresh token and a first publish, and
the second one is easy to misread.

**A classic read/publish token** on a 2FA-protected account:

```text
403 … Two-factor authentication or granular access token with bypass
2fa enabled is required to publish packages.
```

**A granular token scoped to "Only select packages"**:

```text
403 Forbidden - PUT … - You may not perform that action with these
credentials.
```

The second is the trap: publishing a name that does not exist yet is a
package *creation*, and you cannot pre-select a package that does not
exist. Use a classic **Automation** token, or a granular token with
*Packages and scopes: Read and write* over **all packages**. Once the six
names exist, a narrower granular token can take over.

### Two things that cost a tagged release to find

* **`napi artifacts` is not optional.** `prepublish` validates that every
  `npm/<triple>/` package already contains its `.node` and aborts with
  "Release package … is incomplete" otherwise. Copying the artifacts to
  the crate root is not enough.
* **There is no `--skip-gh-release`.** `--gh-release` is opt-in in
  `@napi-rs/cli` v3; passing the skip form aborts the job.

---

## What this project does not publish

The C ABI (`crates/cgg-ffi`) is deliberately shaped so that a .NET, Java
or Go binding is a source-only wrapper over one shared library.
